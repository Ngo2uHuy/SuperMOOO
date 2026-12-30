use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use supermooo_ai::{
    error::{ProviderError, ProviderErrorKind},
    tts::{
        native::{TtsRequest, TtsResult, cleanup},
        service::TtsService,
        tags, wav,
    },
};
use supermooo_core::{AppResult, languages, paths::AppPaths, platform};
use supermooo_infrastructure::cancellation::{Cancellation, Cancelled};
use supermooo_media::{
    dub::{self, DubSegment},
    effects,
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    overlay::TemporaryDirectory,
    speech::{self, SpeechBlock},
    tools::tempo_chain,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StudioRequest {
    pub text: String,
    pub voice_id: String,
    pub language: Option<String>,
    pub speed: f64,
    pub pitch_semitones: f64,
    pub effect_id: Option<String>,
    pub effect_pitch_semitones: f64,
    pub format: String,
    pub output_path: PathBuf,
    pub protect_output: bool,
}
impl Default for StudioRequest {
    fn default() -> Self {
        Self {
            text: String::new(),
            voice_id: "cpp_vieneu_minh_quan_pro".into(),
            language: None,
            speed: 1.0,
            pitch_semitones: 0.0,
            effect_id: None,
            effect_pitch_semitones: 0.0,
            format: "wav".into(),
            output_path: PathBuf::new(),
            protect_output: false,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioCue {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub ends_paragraph: bool,
    pub pause_after: Option<f64>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioResult {
    pub preview_path: Option<PathBuf>,
    pub path: PathBuf,
    pub duration_seconds: f64,
    pub provider: String,
    pub voice_id: String,
    pub block_count: usize,
    pub cues: Vec<StudioCue>,
}
struct Clip {
    result: TtsResult,
    block: SpeechBlock,
}
pub async fn synthesize_script(
    paths: &AppPaths,
    tts: &Arc<TtsService>,
    ffmpeg: &Arc<FfmpegRunner>,
    request: &StudioRequest,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<StudioResult> {
    validate(request)?;
    synthesize_on_route(paths, tts, ffmpeg, request, None, progress, cancel).await
}

pub(crate) async fn synthesize_on_route(
    paths: &AppPaths,
    tts: &Arc<TtsService>,
    ffmpeg: &Arc<FfmpegRunner>,
    request: &StudioRequest,
    route: Option<&(String, String)>,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<StudioResult> {
    cancel.check()?;
    let blocks = speech::split_speech(&request.text);
    if blocks.is_empty() {
        return Err("Không có câu nào để tạo giọng đọc.".into());
    }
    if let Some(language) = &request.language {
        for (index, block) in blocks.iter().enumerate() {
            if !languages::script_matches(&tags::strip(&block.text)?, language)? {
                return Err(format!(
                    "Câu {}/{} không phải {}; sửa nội dung hoặc chọn ngôn ngữ đọc phù hợp.",
                    index + 1,
                    blocks.len(),
                    languages::text_language(language)?
                )
                .into());
            }
        }
    }
    let route = match route {
        Some(route) => route.clone(),
        None => {
            tts.route(&request.voice_id, request.language.as_deref(), cancel)
                .await?
        }
    };
    let supports_rate = tts.supports_rate(&route.1);
    let work = TemporaryDirectory::new(paths, "aivs-voice")?;
    let total_blocks = blocks.len();
    let mut clips = Vec::with_capacity(total_blocks);
    for (index, block) in blocks.into_iter().enumerate() {
        cancel.check()?;
        if let Some(progress) = &progress {
            progress(
                0.8 * index as f64 / total_blocks as f64,
                &format!("Tạo giọng {}/{total_blocks}", index + 1),
            );
        }
        let output = work.path().join(format!("seg_{:04}.wav", index + 1));
        let input = TtsRequest {
            text: block.text.clone(),
            voice_id: request.voice_id.clone(),
            output_path: output.clone(),
            language: request.language.clone(),
            rate: if supports_rate { request.speed } else { 1.0 },
            pitch_semitones: request.pitch_semitones,
        };
        let mut result = synthesize_with_retry(tts, &input, &route, cancel)
            .await
            .map_err(|error| {
                format!(
                    "Lỗi tạo giọng đọc câu {}/{total_blocks}: {error}",
                    index + 1
                )
            })?;
        if !supports_rate {
            result = apply_speed(ffmpeg, result, request.speed, cancel).await?;
        }
        clips.push(Clip { result, block });
    }
    let edge_paths: Vec<_> = clips.iter().map(|clip| clip.result.path.clone()).collect();
    let edges = tokio::task::spawn_blocking(move || {
        edge_paths
            .iter()
            .map(|path| wav::edge_silence(path, -40.0))
            .collect::<AppResult<Vec<_>>>()
    })
    .await??;
    let mut cursor = 0.0;
    let mut cues = Vec::new();
    let mut segments = Vec::new();
    for (index, clip) in clips.iter().enumerate() {
        let (lead, tail) = edges[index];
        let spoken = (clip.result.duration_seconds - lead - tail).max(0.1);
        let start = cursor + if spoken > 0.1 { lead } else { 0.0 };
        cues.push(StudioCue {
            start: (start * 1000.0).round() / 1000.0,
            end: ((start + spoken) * 1000.0).round() / 1000.0,
            text: tags::strip(&clip.block.text)?,
            ends_paragraph: clip.block.ends_paragraph,
            pause_after: clip.block.pause_after,
        });
        segments.push(DubSegment {
            path: clip.result.path.clone(),
            start: cursor,
        });
        cursor += clip.result.duration_seconds;
        if index + 1 < clips.len() {
            let target = clip
                .block
                .pause_after
                .unwrap_or(if clip.block.ends_paragraph { 0.7 } else { 0.5 });
            cursor += (target - tail - edges[index + 1].0).max(0.0);
        }
    }
    let dub = work.path().join("dub.wav");
    dub::assemble(
        paths,
        ffmpeg,
        &segments,
        cursor,
        &dub,
        48000,
        scaled(&progress, 0.8, 0.1),
        cancel,
    )
    .await?;
    let mut source = dub;
    if let Some(filter) = effects::filter(
        request.effect_id.as_deref(),
        request.effect_pitch_semitones,
        48000,
    )? {
        let effect = work.path().join("effect.wav");
        ffmpeg
            .run(
                FfmpegJob::new(
                    vec![
                        "-i".into(),
                        source.as_os_str().to_owned(),
                        "-af".into(),
                        filter.into(),
                        "-c:a".into(),
                        "pcm_s16le".into(),
                    ],
                    Some(effect.clone()),
                    Some(cursor),
                    "Đổi giọng",
                ),
                scaled(&progress, 0.9, 0.05),
                cancel,
            )
            .await?;
        source = effect;
    }
    let output = std::path::absolute(&request.output_path)?;
    tokio::fs::create_dir_all(output.parent().ok_or("Thiếu thư mục xuất giọng.")?).await?;
    let temporary = output.with_extension(format!("{}.{}", platform::new_id()?, request.format));
    let export = async {
        let codec: &[&str] = match request.format.as_str() {
            "wav" => &["-c:a", "pcm_s16le"],
            "mp3" => &["-c:a", "libmp3lame", "-b:a", "192k"],
            "flac" => &["-c:a", "flac"],
            _ => return Err("Định dạng phải là wav, mp3 hoặc flac.".into()),
        };
        let mut args = vec!["-i".into(), source.as_os_str().to_owned(), "-vn".into()];
        args.extend(codec.iter().map(|value| (*value).into()));
        ffmpeg
            .run(
                FfmpegJob::new(args, Some(temporary.clone()), Some(cursor), "Xuất âm thanh"),
                scaled(&progress, 0.95, 0.05),
                cancel,
            )
            .await?;
        let path = source.clone();
        let (duration_seconds, _) =
            tokio::task::spawn_blocking(move || wav::describe_file(&path)).await??;
        cancel.check()?;
        if request.protect_output {
            platform::publish_new(&temporary, &output)?;
        } else {
            tokio::fs::rename(&temporary, &output).await?;
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(duration_seconds)
    }
    .await;
    cleanup(&temporary).await;
    let duration_seconds = export?;
    let preview_path = preview_wav(paths, &source, &output, &request.format).await;
    Ok(StudioResult {
        preview_path,
        path: output,
        duration_seconds,
        provider: route.0,
        voice_id: route.1,
        block_count: clips.len(),
        cues,
    })
}
pub(crate) async fn preview_wav(
    paths: &AppPaths,
    source: &Path,
    output: &Path,
    format: &str,
) -> Option<PathBuf> {
    if format == "wav" {
        Some(output.to_owned())
    } else {
        match async {
            let preview = paths
                .cache("preview")
                .join(format!("audio-{}.wav", platform::new_id()?));
            tokio::fs::create_dir_all(preview.parent().ok_or("Thiếu thư mục nghe thử.")?).await?;
            tokio::fs::copy(source, &preview).await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(preview)
        }
        .await
        {
            Ok(preview) => Some(preview),
            Err(error) => {
                eprintln!("Đã xuất audio nhưng không tạo được bản nghe thử WAV: {error}");
                None
            }
        }
    }
}
pub(crate) fn scaled(progress: &Option<Progress>, base: f64, range: f64) -> Option<Progress> {
    progress.as_ref().map(|progress| {
        let progress = progress.clone();
        Arc::new(move |fraction: f64, message: &str| progress(base + range * fraction, message))
            as Progress
    })
}
pub(crate) async fn synthesize_with_retry(
    tts: &TtsService,
    input: &TtsRequest,
    route: &(String, String),
    cancel: &Cancellation,
) -> AppResult<TtsResult> {
    synthesize_with_policy(tts, input, route, 2, 500, cancel).await
}
pub(crate) async fn synthesize_with_policy(
    tts: &TtsService,
    input: &TtsRequest,
    route: &(String, String),
    retries: u32,
    retry_delay_ms: u64,
    cancel: &Cancellation,
) -> AppResult<TtsResult> {
    for attempt in 0..=retries {
        cancel.check()?;
        match tts
            .synthesize_using_route(input, None, Some(route), cancel)
            .await
        {
            Ok(result) => return Ok(result),
            Err(error) => {
                if cancel.is_cancelled() || attempt == retries {
                    return Err(error);
                }
                let rate_limited = error
                    .downcast_ref::<ProviderError>()
                    .is_some_and(|error| error.kind == ProviderErrorKind::RateLimited);
                let delay = if rate_limited {
                    Duration::from_secs(61)
                } else {
                    Duration::from_millis(retry_delay_ms * u64::from(attempt + 1))
                };
                tokio::select! {biased;_=cancel.cancelled()=>return Err(Cancelled.into()),()=tokio::time::sleep(delay)=>{}};
            }
        }
    }
    unreachable!()
}
pub async fn apply_speed(
    ffmpeg: &FfmpegRunner,
    result: TtsResult,
    speed: f64,
    cancel: &Cancellation,
) -> AppResult<TtsResult> {
    if !speed.is_finite() || !(0.5..=2.0).contains(&speed) {
        return Err("Tốc độ phải từ 0,5 đến 2.".into());
    }
    if (speed - 1.0).abs() < 0.001 {
        return Ok(result);
    }
    let output = result.path.with_extension("speed.wav");
    let mut job = FfmpegJob::new(
        vec![
            "-i".into(),
            result.path.as_os_str().to_owned(),
            "-af".into(),
            tempo_chain(speed)?.into(),
            "-c:a".into(),
            "pcm_s16le".into(),
        ],
        Some(output.clone()),
        Some(result.duration_seconds / speed),
        "Tốc độ đọc",
    );
    job.light = result.duration_seconds <= 15.0;
    ffmpeg.run(job, None, cancel).await?;
    let path = output.clone();
    let (duration_seconds, sample_rate) =
        tokio::task::spawn_blocking(move || wav::describe_file(&path)).await??;
    Ok(TtsResult {
        path: output,
        duration_seconds,
        sample_rate,
    })
}
pub fn validate(request: &StudioRequest) -> AppResult<()> {
    if request.text.trim().is_empty() {
        return Err("Nhập văn bản cần đọc.".into());
    }
    if request.text.encode_utf16().count() > 20_000 {
        return Err("Kịch bản tối đa 20.000 ký tự.".into());
    }
    if request.voice_id.trim().is_empty() {
        return Err("Chọn giọng đọc.".into());
    }
    if !request.speed.is_finite()
        || !(0.5..=2.0).contains(&request.speed)
        || !request.pitch_semitones.is_finite()
        || request.pitch_semitones.abs() > 12.0
        || !request.effect_pitch_semitones.is_finite()
        || request.effect_pitch_semitones.abs() > 12.0
    {
        return Err("Tốc độ phải từ 0,5–2 và cao độ trong ±12 nửa cung.".into());
    }
    if !["wav", "mp3", "flac"].contains(&request.format.as_str()) {
        return Err("Định dạng phải là wav, mp3 hoặc flac.".into());
    }
    if request.output_path.as_os_str().is_empty() {
        return Err("Chọn đường dẫn xuất audio.".into());
    }
    effects::filter(
        request.effect_id.as_deref(),
        request.effect_pitch_semitones,
        48000,
    )?;
    Ok(())
}
