use super::{Backend, MusicProject, MusicTrack};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    path::Path,
};
use supermooo_ai::music::{self, MAX_AUDIO, Provider, Reference, Request, Session, Submitted};
use supermooo_core::{AppResult, platform};
use supermooo_data::{secrets::SecretStore, settings::field};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::overlay::TemporaryDirectory;
use supermooo_workflows::subtitles::atomic_write;

#[path = "music_generation/legacy.rs"]
mod legacy;

const DEFAULT_ACE_URL: &str = "http://127.0.0.1:8001";

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Ledger {
    remote_id: Option<String>,
}

pub(crate) async fn generate(
    backend: &Backend,
    path: &Path,
    project: &mut MusicProject,
    track_index: Option<usize>,
    cancel: &Cancellation,
) -> AppResult<usize> {
    if project.tracks.is_empty() {
        return Err("Thêm bài nhạc trước khi tạo.".into());
    }
    let indexes = match track_index {
        Some(index) if index < project.tracks.len() => index..index + 1,
        Some(_) => return Err("Bài nhạc không tồn tại trong playlist.".into()),
        None => 0..project.tracks.len(),
    };
    let assets = std::path::absolute(path)?
        .with_extension("assets")
        .join(&project.id);
    std::fs::create_dir_all(&assets)?;
    let _project_lock = lock(&assets.join("generate.lock"))?;
    let settings = backend.settings.get("ai.music")?;
    let mut generated = 0;
    for index in indexes {
        cancel.check()?;
        let track = &mut project.tracks[index];
        if track.provider_id == "import" {
            if !track.audio_path.as_ref().is_some_and(|path| path.is_file()) {
                return Err(format!("Không tìm thấy nhạc đã nhập: {}", track.title).into());
            }
            continue;
        }
        if generate_track(backend, track, &assets, &settings, cancel).await? {
            generated += 1;
            super::write_project(path, project)?;
        }
    }
    Ok(generated)
}

async fn generate_track(
    backend: &Backend,
    track: &mut MusicTrack,
    assets: &Path,
    settings: &Value,
    cancel: &Cancellation,
) -> AppResult<bool> {
    if track.id.len() != 32 || !track.id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Mã bài nhạc không hợp lệ.".into());
    }
    let provider = Provider::parse(&track.provider_id)?;
    let selected_model = track
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let eleven_model = field(settings, "ElevenModel").and_then(Value::as_str);
    let model = selected_model.unwrap_or_else(|| match provider {
        Provider::Eleven => eleven_model.unwrap_or("music_v1"),
        Provider::Stability => "stable-audio-3",
        Provider::Ace => field(settings, "AceStepModel")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    });
    let thinking = provider == Provider::Ace
        && field(settings, "AceStepThinking")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let reference = match track.source_audio_path.as_deref() {
        Some(path) => Some(read_reference(backend, provider, path, cancel).await?),
        None => None,
    };
    let source_hash = reference
        .as_ref()
        .map(|file| platform::sha256(&file.bytes))
        .transpose()?;
    let legacy = legacy::Request {
        track,
        model: Some(model),
        source_hash: source_hash.as_deref(),
    };
    if let Some(key) = &track.generation_key
        && key.len() == 64
        && track
            .audio_path
            .as_ref()
            .is_some_and(|audio| audio.is_file())
        && *key == legacy.project_key()?
    {
        return Ok(false);
    }
    let base = (provider == Provider::Ace)
        .then(|| ace_base(settings))
        .transpose()?;
    let mut request = Request {
        prompt: track.prompt.trim(),
        lyrics: &track.lyrics,
        model,
        seconds: track.requested_duration_seconds.round_ties_even() as i64,
        instrumental: track.instrumental,
        seed: track.seed,
        strength: track.strength,
        thinking,
        reference,
    };
    request.validate(provider)?;
    let cache = backend.paths.cache("music");
    if provider == Provider::Eleven && selected_model.is_none() && eleven_model.is_none() {
        // v69 dùng model mặc định khác. Giữ mã tác vụ đã được lưu trước khi đổi mặc định.
        const V69_MODEL: &str = "music_v2_5";
        let old = cache.join(format!(
            "rust-v1-{}",
            request_hash(provider, &request, V69_MODEL, None, None)?
        ));
        if old.with_extension("json").try_exists()? || old.with_extension("mp3").try_exists()? {
            request.model = V69_MODEL;
        }
    }
    let model = request.model.to_owned();
    let hash = request_hash(
        provider,
        &request,
        &model,
        source_hash.as_deref(),
        base.as_ref().map(|url| url.as_str()),
    )?;
    let generation = format!("rust-v1:{hash}");
    if track.generation_key.as_deref() == Some(generation.as_str())
        && track.audio_path.as_ref().is_some_and(|file| file.is_file())
    {
        return Ok(false);
    }

    std::fs::create_dir_all(&cache)?;
    let stem = cache.join(format!("rust-v1-{hash}"));
    let _cache_lock = lock(&stem.with_extension("lock"))?;
    let ledger_path = stem.with_extension("json");
    let audio = stem.with_extension("mp3");
    let mut ledger = match std::fs::read(&ledger_path) {
        Ok(bytes) => Some(serde_json::from_slice::<Ledger>(&bytes)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };

    let wpf = if ledger.is_none() && !audio.is_file() {
        let endpoint = base
            .as_ref()
            .map(|_| configured_ace_url(settings).trim().trim_end_matches('/'));
        legacy.cache(&cache, &model, endpoint, thinking)?
    } else {
        None
    };
    if let Some(cached) = &wpf {
        if cached.audio_path.is_none() && cached.remote_id.is_none() {
            return Err("Yêu cầu nhạc WPF trước có thể đã được gửi. Kiểm tra thư viện nhà cung cấp trước khi tạo phiên bản mới.".into());
        }
        let state = Ledger {
            remote_id: cached.remote_id.clone(),
        };
        if cached.audio_path.is_none() {
            save_ledger(&ledger_path, &state)?;
        }
        ledger = Some(state);
    }
    let legacy_audio = wpf.as_ref().and_then(|cached| cached.audio_path.as_deref());
    let cached_audio = legacy_audio.unwrap_or(&audio);
    let duration = if legacy_audio.is_some() || audio.is_file() {
        if std::fs::metadata(cached_audio)?.len() > MAX_AUDIO as u64 {
            return Err("Cache nhạc vượt giới hạn 100 MB.".into());
        }
        audio_duration(backend, cached_audio, cancel).await?
    } else {
        let session = Session::connect(
            backend.network.clone(),
            SecretStore::new(backend.database.clone()),
            provider,
            base,
            cancel,
        )
        .await?;
        let bytes = if let Some(state) = &ledger {
            let id = state.remote_id.as_deref().ok_or(
                "Yêu cầu nhạc trước có thể đã được gửi. Kiểm tra thư viện nhà cung cấp trước khi tạo phiên bản mới.",
            )?;
            session.poll(id, cancel).await?
        } else {
            let limit = field(settings, "CacheLimitMb")
                .and_then(Value::as_u64)
                .unwrap_or(2048)
                .clamp(128, 16384);
            let submitted = session
                .submit(
                    request,
                    || {
                        let _reserve = lock(&cache.join("reserve.lock"))?;
                        let mut used = 0_u64;
                        for entry in std::fs::read_dir(&cache)? {
                            let metadata = entry?.metadata()?;
                            if metadata.is_file() {
                                used = used.saturating_add(metadata.len());
                            }
                        }
                        if used.saturating_add(MAX_AUDIO as u64) > limit * 1024 * 1024 {
                            return Err(
                                "Cache nhạc đã đạt giới hạn. Kiểm tra dung lượng tại Cài đặt."
                                    .into(),
                            );
                        }
                        save_ledger(&ledger_path, &Ledger::default())
                    },
                    cancel,
                )
                .await?;
            let (bytes, remote_id) = match submitted {
                Submitted::Pending(id) => {
                    let state = Ledger {
                        remote_id: Some(id.clone()),
                    };
                    save_ledger(&ledger_path, &state)?;
                    ledger = Some(state);
                    (session.poll(&id, cancel).await?, None)
                }
                Submitted::Audio(bytes, remote_id) => (bytes, remote_id),
            };
            if let Some(id) = remote_id {
                let state = Ledger {
                    remote_id: Some(id),
                };
                save_ledger(&ledger_path, &state)?;
                ledger = Some(state);
            }
            bytes
        };
        if bytes.len() <= 128 || bytes.len() > MAX_AUDIO {
            return Err("Provider trả file nhạc rỗng hoặc vượt giới hạn 100 MB.".into());
        }
        let stage = TemporaryDirectory::new_in(&cache, "music-audio")?;
        let candidate = stage.path().join("audio.mp3");
        std::fs::write(&candidate, bytes)?;
        let duration = audio_duration(backend, &candidate, cancel).await?;
        cancel.check()?;
        std::fs::rename(candidate, &audio)?;
        duration
    };

    let output = assets.join("audio").join(format!("{hash}.mp3"));
    if !output.is_file() {
        let mut bytes = Vec::new();
        File::open(cached_audio)?
            .take(MAX_AUDIO as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_AUDIO {
            return Err("Cache nhạc vượt giới hạn 100 MB.".into());
        }
        atomic_write(&output, &bytes)?;
    }
    cancel.check()?;
    if track.audio_path.as_ref() != Some(&output) {
        track.normalized_audio_path = None;
        track.output_video_path = None;
    }
    track.audio_path = Some(output);
    track.duration_seconds = duration;
    track.model = (!model.is_empty()).then_some(model);
    track.generation_key = Some(generation);
    track.provider_task_id = ledger.and_then(|state| state.remote_id);
    track.license_note = Some("Quyền thương mại phụ thuộc gói tài khoản và điều khoản provider tại thời điểm tạo; kiểm tra trước khi đăng.".into());
    let manifest = assets.join(format!("{}.json", track.id));
    track.manifest_path = Some(manifest.clone());
    atomic_write(&manifest, &serde_json::to_vec_pretty(track)?)?;
    Ok(true)
}

fn save_ledger(path: &Path, ledger: &Ledger) -> AppResult<()> {
    atomic_write(path, &serde_json::to_vec(ledger)?)
}

fn request_hash(
    provider: Provider,
    request: &Request<'_>,
    model: &str,
    source_hash: Option<&str>,
    endpoint: Option<&str>,
) -> AppResult<String> {
    platform::sha256(&serde_json::to_vec(&json!({
        "provider": provider.id(), "model": model, "prompt": request.prompt,
        "lyrics": request.lyrics, "seconds": request.seconds, "instrumental": request.instrumental,
        "seed": request.seed, "sourceHash": source_hash,
        "strength": request.reference.as_ref().map(|_| request.strength),
        "thinking": request.thinking, "endpoint": endpoint,
    }))?)
}

fn lock(path: &Path) -> AppResult<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    file.try_lock()
        .map_err(|error| format!("Tác vụ nhạc đang dùng dữ liệu này: {error}"))?;
    Ok(file)
}

fn configured_ace_url(settings: &Value) -> &str {
    field(settings, "AceStepUrl")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_ACE_URL)
}

fn ace_base(settings: &Value) -> AppResult<supermooo_ai::reqwest::Url> {
    music::ace_base(configured_ace_url(settings))
}

pub(crate) async fn check(
    backend: &Backend,
    id: &str,
    cancel: &Cancellation,
) -> AppResult<&'static str> {
    let provider = Provider::parse(id)?;
    let base = if provider == Provider::Ace {
        Some(ace_base(&backend.settings.get("ai.music")?)?)
    } else {
        None
    };
    music::check(
        provider,
        base,
        backend.llm.keys.clone(),
        backend.network.clone(),
        cancel,
    )
    .await
}

async fn read_reference(
    backend: &Backend,
    provider: Provider,
    path: &Path,
    cancel: &Cancellation,
) -> AppResult<Reference> {
    if provider == Provider::Eleven {
        return Err("Eleven Music không nhận nhạc tham chiếu.".into());
    }
    let file = File::open(path).map_err(|_| "Không tìm thấy file nhạc tham chiếu.")?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_AUDIO as u64 {
        return Err("File nhạc tham chiếu phải tồn tại và có dung lượng tối đa 100 MB.".into());
    }
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if provider == Provider::Stability && !matches!(extension.as_str(), "mp3" | "wav") {
        return Err("Stable Audio nhận mẫu MP3 hoặc WAV.".into());
    }
    let duration = audio_duration(backend, path, cancel).await?;
    if provider == Provider::Stability && !(6.0..=380.0).contains(&duration) {
        return Err("Mẫu Stable Audio phải dài 6–380 giây.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_AUDIO as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.is_empty() || bytes.len() > MAX_AUDIO {
        return Err("File nhạc tham chiếu vượt giới hạn hoặc rỗng.".into());
    }
    Ok(Reference {
        name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        bytes,
        wav: extension == "wav",
    })
}

async fn audio_duration(backend: &Backend, path: &Path, cancel: &Cancellation) -> AppResult<f64> {
    let info = backend.probe.probe(path, cancel).await?;
    if info.audio.is_none() || !info.duration_seconds.is_finite() || info.duration_seconds <= 0.0 {
        return Err("File nhạc không có âm thanh hợp lệ.".into());
    }
    Ok(info.duration_seconds)
}
