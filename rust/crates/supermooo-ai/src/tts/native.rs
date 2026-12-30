use super::{
    routing,
    runtime::NativeTtsRuntime,
    settings::TtsNativeSettings,
    tags,
    voices::{NativeVoice, NativeVoices, accent},
    wav,
};
use crate::error::{ProviderError, ProviderErrorKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::{AppResult, languages, platform};
use supermooo_infrastructure::cancellation::{Cancellation, Cancelled};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TtsRequest {
    pub text: String,
    pub voice_id: String,
    pub output_path: PathBuf,
    pub language: Option<String>,
    pub rate: f64,
    pub pitch_semitones: f64,
}
impl Default for TtsRequest {
    fn default() -> Self {
        Self {
            text: String::new(),
            voice_id: routing::vieneu_voice(false).into(),
            output_path: PathBuf::new(),
            language: None,
            rate: 1.0,
            pitch_semitones: 0.0,
        }
    }
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsResult {
    pub path: PathBuf,
    pub duration_seconds: f64,
    pub sample_rate: u32,
}
pub struct NativeTtsProvider {
    pub runtime: Arc<NativeTtsRuntime>,
    pub voices: NativeVoices,
    anchor_gate: tokio::sync::Mutex<()>,
}
impl NativeTtsProvider {
    pub fn new(runtime: Arc<NativeTtsRuntime>, voices: NativeVoices) -> Arc<Self> {
        Arc::new(Self {
            runtime,
            voices,
            anchor_gate: tokio::sync::Mutex::new(()),
        })
    }
    pub async fn voice(&self, family: &str, id: &str) -> AppResult<NativeVoice> {
        let (voices, family, id) = (self.voices.clone(), family.to_owned(), id.to_owned());
        tokio::task::spawn_blocking(move || {
            voices
                .load(&family, None)?
                .into_iter()
                .find(|voice| voice.id == id)
                .ok_or_else(|| {
                    "Giọng native không tồn tại; cập nhật danh sách hoặc cài giọng mẫu.".into()
                })
        })
        .await?
    }
    pub async fn synthesize(
        &self,
        request: &TtsRequest,
        cancel: &Cancellation,
    ) -> AppResult<TtsResult> {
        cancel.check()?;
        let text = request.text.trim();
        if text.is_empty() || text.encode_utf16().count() > 20_000 {
            return Err("Văn bản cần từ 1 đến 20.000 ký tự.".into());
        }
        let provider = routing::provider_for(&request.voice_id)
            .ok_or("Không xác định được provider của giọng.")?;
        let family = provider
            .strip_prefix("native.")
            .ok_or("Giọng không thuộc provider native.")?;
        if family == "vieneu" {
            if !self.runtime.vina_ready() {
                return Err(
                    "Chưa có Vina-TTS Micro. Cài model trong S16 rồi khởi động lại SuperMOOO."
                        .into(),
                );
            }
            if let Some(language) = request.language.as_deref()
                && !matches!(languages::speech_code(language)?.as_str(), "vi" | "auto")
            {
                return Err("Vina-TTS chỉ hỗ trợ đọc tiếng Việt.".into());
            }
            if super::vina::preset(&request.voice_id).is_some() {
                return super::vina::synthesize(&self.runtime, request, None, cancel).await;
            }
            let mut voice = self.voice(family, &request.voice_id).await?;
            if voice.designed {
                let config = self.runtime.effective_settings()?;
                voice = self.anchor(&voice, "vi", "vi", &config, cancel).await?;
            }
            let reference = voice
                .voice_ref
                .as_deref()
                .ok_or("Giọng Vina-TTS thiếu audio mẫu.")?;
            return super::vina::synthesize(&self.runtime, request, Some(reference), cancel).await;
        }
        let mut voice = self.voice(family, &request.voice_id).await?;
        let config = self.runtime.effective_settings()?;
        let requested = languages::locale_code(request.language.as_deref().unwrap_or(
            if voice.locale != "auto" {
                &voice.locale
            } else {
                &config.language
            },
        ))?;
        let speech = languages::speech_code(&requested)?;
        if !routing::supports(provider, &speech) {
            return Err(
                format!("{family} chưa hỗ trợ ngôn ngữ {speech}; chọn giọng OmniVoice.").into(),
            );
        }
        if speech != "auto"
            && voice.designed
            && voice.language != "auto"
            && voice.language != speech
        {
            return Err(
                "Ngôn ngữ đọc không khớp giọng mẫu; chọn giọng đúng ngôn ngữ hoặc giọng Quốc tế."
                    .into(),
            );
        }
        if !self.runtime.installed(family, &config) {
            return Err(
                format!("Chưa cài đầy đủ {family} native (server, model, phát âm).").into(),
            );
        }
        if voice.designed && family != "omnivoice" && !self.runtime.installed("omnivoice", &config)
        {
            return Err(format!("Giọng dựng sẵn của {family} cần OmniVoice để tạo giọng mẫu; cài OmniVoice hoặc chọn giọng clone.").into());
        }
        if voice.designed {
            voice = self
                .anchor(&voice, &requested, &speech, &config, cancel)
                .await?;
        }
        let spoken = tags::strip(text)?;
        if spoken.is_empty() {
            return Err("Câu chỉ có thẻ cảm xúc, không có chữ để đọc.".into());
        }
        let payload = build_payload(
            family,
            &voice,
            &tags::render(text, Some(family))?,
            &requested,
            &speech,
            &config,
        )?;
        let output = std::path::absolute(&request.output_path)?;
        let temporary = output.with_extension(format!("{}.tts.wav", platform::new_id()?));
        let result=async{
            let minimum=tags::minimum_duration(&spoken);
            for attempt in 0..=1{
                self.runtime.synthesize(&payload,&temporary,cancel).await?;
                let path=temporary.clone();let (duration_seconds,sample_rate)=tokio::task::spawn_blocking(move||wav::describe_file(&path)).await??;
                if duration_seconds>=minimum{
                    cancel.check()?;tokio::fs::rename(&temporary,&output).await?;
                    return Ok(TtsResult{path:output,duration_seconds,sample_rate});
                }
                if attempt==1{return Err(ProviderError::new(provider,ProviderErrorKind::BadResponse,format!("{family} trả audio quá ngắn ({duration_seconds:.2} s) hai lần; khởi động lại server TTS rồi chạy lại.")).into());}
            }
            Err("Không tổng hợp được giọng.".into())
        }.await;
        cleanup(&temporary).await;
        result
    }
    async fn anchor(
        &self,
        voice: &NativeVoice,
        requested: &str,
        speech: &str,
        config: &TtsNativeSettings,
        cancel: &Cancellation,
    ) -> AppResult<NativeVoice> {
        let sample = languages::sample_text(requested)?;
        let text = languages::anchor_text(requested)?;
        let tail = languages::anchor_tail(requested)?;
        let mut omni = voice.clone();
        let suffix = voice
            .id
            .strip_prefix("cpp_")
            .and_then(|id| id.split_once('_'))
            .ok_or("ID giọng neo không hợp lệ.")?
            .1;
        omni.id = format!("cpp_omni_{suffix}");
        #[derive(Serialize)]
        struct AnchorKey<'a> {
            #[serde(rename = "Id")]
            id: &'a str,
            #[serde(rename = "Instruct")]
            instruct: &'a Option<String>,
            #[serde(rename = "Seed")]
            seed: Option<i32>,
            requested: &'a str,
            #[serde(rename = "Steps")]
            steps: i32,
            #[serde(rename = "ChunkSize")]
            chunk_size: i32,
            model: i64,
        }
        let key = serde_json::to_vec(&AnchorKey {
            id: &omni.id,
            instruct: &omni.instruct,
            seed: omni.seed,
            requested,
            steps: config.steps,
            chunk_size: config.chunk_size,
            model: last_write_ticks(&self.runtime.model_path("omnivoice")?),
        })?;
        let hash = platform::sha256(&key)?;
        let stem = format!("{}_{requested}_{}", omni.id, &hash[..12]);
        let root = self.runtime.anchors_dir();
        let short = root.join(format!("{stem}.wav"));
        let anchor = root.join(format!(
            "{stem}_{}.wav",
            &platform::sha256(tail.as_bytes())?[..8]
        ));
        let _gate = tokio::select! {biased;_=cancel.cancelled()=>return Err(Cancelled.into()),guard=self.anchor_gate.lock()=>guard};
        if !anchor.is_file() {
            tokio::fs::create_dir_all(&root).await?;
            let temporary = anchor.with_extension(format!("{}.tmp.wav", platform::new_id()?));
            let generated = async {
                if short.is_file() {
                    let mut continuation = omni.clone();
                    continuation.instruct = None;
                    continuation.voice_ref = Some(short.clone());
                    continuation.reference_text = Some(sample.into());
                    self.runtime
                        .synthesize(
                            &build_payload(
                                "omnivoice",
                                &continuation,
                                tail,
                                requested,
                                speech,
                                config,
                            )?,
                            &temporary,
                            cancel,
                        )
                        .await?;
                    let path = temporary.clone();
                    if tokio::task::spawn_blocking(move || wav::describe_file(&path))
                        .await??
                        .0
                        < 1.0
                    {
                        return Err("OmniVoice tạo giọng neo lỗi (audio rỗng); chạy lại.".into());
                    }
                    let joined = wav::concat(&[
                        tokio::fs::read(&short).await?,
                        tokio::fs::read(&temporary).await?,
                    ])?;
                    tokio::fs::write(&temporary, joined).await?;
                } else {
                    self.runtime
                        .synthesize(
                            &build_payload("omnivoice", &omni, &text, requested, speech, config)?,
                            &temporary,
                            cancel,
                        )
                        .await?;
                }
                cancel.check()?;
                tokio::fs::rename(&temporary, &anchor).await?;
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
            }
            .await;
            cleanup(&temporary).await;
            generated?;
        }
        let mut result = voice.clone();
        result.instruct = None;
        result.voice_ref = Some(anchor);
        result.reference_text = Some(text);
        Ok(result)
    }
    pub async fn cache_stamp(&self, request: &TtsRequest) -> AppResult<String> {
        let provider = routing::provider_for(&request.voice_id).ok_or("Giọng không hợp lệ.")?;
        let family = provider
            .strip_prefix("native.")
            .ok_or("Giọng không thuộc native.")?;
        if family == "vieneu" {
            if !self.runtime.vina_ready() {
                return Err(
                    "Chưa có Vina-TTS Micro. Cài model trong S16 rồi khởi động lại SuperMOOO."
                        .into(),
                );
            }
            let mut stamp = super::vina::cache_stamp(&self.runtime.paths)?;
            if super::vina::preset(&request.voice_id).is_none() {
                let voice = self.voice(family, &request.voice_id).await?;
                if let Some(reference) = voice.voice_ref {
                    stamp.push_str(&last_write_ticks(&reference).to_string());
                }
            }
            return Ok(stamp);
        }
        let voice = self.voice(family, &request.voice_id).await?;
        let config = self.runtime.effective_settings()?;
        let paths = [
            Some(self.runtime.model_path(family)?),
            if super::settings::CPU_FAMILIES.contains(&family) {
                self.runtime.runtime_exe("cpu", family)
            } else {
                None
            },
            if voice.designed && family != "omnivoice" {
                Some(self.runtime.model_path("omnivoice")?)
            } else {
                None
            },
            voice.voice_ref.clone(),
        ];
        let stamps:Vec<_>=paths.into_iter().flatten().filter_map(|path|std::fs::metadata(&path).ok().map(|metadata|json!({"path":path,"Ticks":last_write_ticks(&path),"Length":metadata.len()}))).collect();
        let mut mode = if voice.designed { "anchor-v2" } else { "" }.to_owned();
        if self.runtime.uses_vulkan(family, &config) {
            mode.push_str("+vulkan");
        }
        let chunk_size = if ["omnivoice", "cosyvoice3"].contains(&family) || voice.designed {
            config.chunk_size
        } else {
            0
        };
        let steps = if family == "omnivoice" || voice.designed {
            config.steps
        } else {
            0
        };
        let mut cache_voice = serde_json::to_value(voice)?;
        // Các khóa rỗng này giữ nguyên khóa cache đã tạo trước khi bỏ VieNeu GGUF.
        cache_voice["ReferenceCodesFile"] = Value::Null;
        cache_voice["SpeakerEmbeddingFile"] = Value::Null;
        platform::sha256(&serde_json::to_vec(&json!({
            "config": {"Language": config.language, "ChunkSize": chunk_size, "Steps": steps},
            "voice": cache_voice,
            "stamps": stamps,
            "mode": mode,
        }))?)
    }
}
fn build_payload(
    family: &str,
    voice: &NativeVoice,
    text: &str,
    requested: &str,
    speech: &str,
    config: &TtsNativeSettings,
) -> AppResult<Value> {
    let mut payload =
        json!({"model":family,"input":text,"response_format":"wav","language":speech});
    match family {
        "qwen3" => {
            payload["seed"] = voice.seed.unwrap_or(42).into();
            payload["options"] = json!({"voice_id":voice.id.strip_prefix("cpp_qwen3_").ok_or("ID giọng Qwen3 không hợp lệ.")?});
        }
        "chatterbox" | "breeze" => {
            payload["voice_ref"] = json!(voice.voice_ref);
            payload["seed"] = voice.seed.unwrap_or(42).into();
            if family == "breeze" {
                payload["reference_text"] = json!(voice.reference_text);
            }
        }
        "cosyvoice3" | "irodori" => {
            payload["voice_ref"] = json!(voice.voice_ref);
            if family == "irodori" {
                payload["language"] = "ja".into();
                payload["options"] = json!({"num_inference_steps":20});
            } else {
                let zero_shot = voice
                    .reference_text
                    .as_ref()
                    .is_some_and(|text| !text.is_empty())
                    && (voice.language == "auto" || voice.language == speech);
                payload["options"] = json!({"template_name":if zero_shot{"zero_shot"}else{"cross_lingual"},"text_chunk_size":config.chunk_size});
                if zero_shot {
                    payload["reference_text"] = json!(voice.reference_text);
                }
            }
            if let Some(seed) = voice.seed {
                payload["seed"] = seed.into();
            }
        }
        "omnivoice" => {
            payload["options"] = json!({
                "text_chunk_size": config.chunk_size,
                "num_inference_steps": config.steps,
            });
            if let Some(seed) = voice.seed {
                payload["seed"] = seed.into();
            }
            if let Some(instruct) = voice.instruct.as_ref().filter(|value| !value.is_empty()) {
                let desired = accent(requested);
                payload["instructions"] =
                    if voice.designed && speech == "en" && !desired.is_empty() {
                        instruct
                            .split(',')
                            .map(str::trim)
                            .filter(|part| !part.contains("accent"))
                            .chain(std::iter::once(desired))
                            .collect::<Vec<_>>()
                            .join(", ")
                    } else {
                        instruct.clone()
                    }
                    .into();
            }
            if let Some(reference) = &voice.voice_ref {
                payload["voice_ref"] = json!(reference);
            }
            if let Some(reference) = voice
                .reference_text
                .as_ref()
                .filter(|value| !value.is_empty())
            {
                payload["reference_text"] = reference.clone().into();
            }
        }
        _ => return Err("Model TTS không được hỗ trợ.".into()),
    }
    Ok(payload)
}
pub fn last_write_ticks(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |time| {
            621_355_968_000_000_000
                + (time.as_secs().min((i64::MAX / 10_000_000) as u64) as i64) * 10_000_000
                + i64::from(time.subsec_nanos() / 100)
        })
}
pub async fn cleanup(path: &Path) {
    if let Err(error) = tokio::fs::remove_file(path).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("Không dọn được file TTS tạm: {error}");
    }
}
