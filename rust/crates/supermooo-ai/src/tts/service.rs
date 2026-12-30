use super::{
    native::{self, NativeTtsProvider, TtsRequest, TtsResult},
    routing, wav,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{path::PathBuf, sync::Arc};
use supermooo_core::{AppResult, languages, platform};
use supermooo_data::settings::{SettingsStore, field};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::ffmpeg::{FfmpegJob, FfmpegRunner};

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct VoiceTone {
    #[serde(alias = "pitchSemitones")]
    pub pitch_semitones: f64,
    #[serde(alias = "warmth")]
    pub warmth: f64,
    #[serde(alias = "brightness")]
    pub brightness: f64,
}
impl VoiceTone {
    pub fn clamp(self) -> AppResult<Self> {
        if [self.pitch_semitones, self.warmth, self.brightness]
            .iter()
            .any(|value| !value.is_finite())
        {
            return Err("Chất giọng phải là số hữu hạn.".into());
        }
        Ok(Self {
            pitch_semitones: self.pitch_semitones.clamp(-6.0, 6.0),
            warmth: self.warmth.clamp(-6.0, 6.0),
            brightness: self.brightness.clamp(-6.0, 6.0),
        })
    }
    pub fn is_neutral(self) -> bool {
        self.pitch_semitones.abs() < 0.01
            && self.warmth.abs() < 0.01
            && self.brightness.abs() < 0.01
    }
    pub fn filter(self, sample_rate: u32) -> AppResult<Option<String>> {
        let tone = self.clamp()?;
        if tone.is_neutral() {
            return Ok(None);
        }
        let number = |value: f64| {
            format!("{value:.6}")
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned()
        };
        let mut chain = Vec::new();
        if tone.pitch_semitones.abs() >= 0.01 {
            let ratio = 2f64.powf(tone.pitch_semitones / 12.0);
            chain.extend([
                format!("asetrate={sample_rate}*{}", number(ratio)),
                format!("aresample={sample_rate}"),
                format!("atempo={}", number(1.0 / ratio)),
            ]);
        }
        if tone.warmth.abs() >= 0.01 {
            chain.push(format!("bass=g={}:f=180", number(tone.warmth)));
        }
        if tone.brightness.abs() >= 0.01 {
            chain.push(format!("treble=g={}:f=4000", number(tone.brightness)));
        }
        if tone.warmth > 0.0 || tone.brightness > 0.0 {
            chain.push("alimiter=limit=0.95:level=disabled".into());
        }
        Ok(Some(chain.join(",")))
    }
}
pub struct TtsService {
    pub cloud: Arc<super::cloud::CloudTts>,
    pub native: Arc<NativeTtsProvider>,
    settings: SettingsStore,
    pub(super) ffmpeg: Arc<FfmpegRunner>,
}
impl TtsService {
    pub fn new(
        native: Arc<NativeTtsProvider>,
        cloud: Arc<super::cloud::CloudTts>,
        settings: SettingsStore,
        ffmpeg: Arc<FfmpegRunner>,
    ) -> Arc<Self> {
        Arc::new(Self {
            cloud,
            native,
            settings,
            ffmpeg,
        })
    }
    pub fn tone(&self, voice: &str) -> AppResult<VoiceTone> {
        let settings = self.settings.get("tts.tones")?;
        Ok(field(&settings, "Voices")
            .and_then(|voices| voices.get(voice))
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()?
            .unwrap_or_default())
    }
    pub fn save_tone(&self, voice: &str, tone: VoiceTone) -> AppResult<()> {
        let tone = tone.clamp()?;
        self.settings.update_object("tts.tones", |root| {
            let key = root
                .keys()
                .find(|key| key.eq_ignore_ascii_case("Voices"))
                .cloned()
                .unwrap_or_else(|| "Voices".into());
            let voices = root
                .entry(key)
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or("Cài đặt chất giọng không hợp lệ.")?;
            if tone.is_neutral() {
                voices.remove(voice);
            } else {
                voices.insert(voice.into(), serde_json::to_value(tone)?);
            }
            Ok(())
        })
    }
    pub async fn route(
        &self,
        voice: &str,
        language: Option<&str>,
        cancel: &Cancellation,
    ) -> AppResult<(String, String)> {
        cancel.check()?;
        let (provider, voice) = routing::migrate(None, voice, "host")?;
        if provider == routing::SUPERTONIC {
            let settings = self.native.runtime.effective_settings()?;
            let locale = languages::locale_code(language.unwrap_or(&settings.language))?;
            if locale == "auto" {
                return Err("Chọn ngôn ngữ đọc cụ thể cho giọng Supertonic đã lưu.".into());
            }
            let target = routing::pick(&locale)?;
            let female = voice.starts_with("cpp_supertonic_f");
            let voice = routing::voice_for(target, &locale, female)?
                .ok_or("Chưa có giọng mặc định cho ngôn ngữ này.")?;
            return Ok((target.into(), voice));
        }
        if !provider.starts_with("native.") || language.is_none() {
            return Ok((provider, voice));
        }
        let locale = languages::locale_code(language.unwrap_or("auto"))?;
        let speech = languages::speech_code(&locale)?;
        let target = routing::pick(&locale)?.to_owned();
        if speech == "auto" || target == provider {
            return Ok((provider, voice));
        }
        if let Some((_, id)) = voice.split_once("_clone_") {
            let prefix = match target.as_str() {
                routing::VIENEU => "cpp_vieneu_",
                routing::OMNIVOICE => "cpp_omni_",
                routing::COSY => "cpp_cosy_",
                routing::CHATTERBOX => "cpp_chatterbox_",
                routing::BREEZE => "cpp_breeze_",
                routing::IRODORI => "cpp_irodori_",
                _ => return Err("Giọng clone không có đường đọc cho model ngôn ngữ này.".into()),
            };
            return Ok((target, format!("{prefix}clone_{id}")));
        }
        if target == routing::VIENEU
            && let Some(gender @ ("male" | "female")) =
                voice.strip_prefix("cpp_omni_international_")
        {
            return Ok((target, format!("cpp_vieneu_international_{gender}")));
        }
        let current = self
            .native
            .voice(
                provider
                    .strip_prefix("native.")
                    .ok_or("Provider native không hợp lệ.")?,
                &voice,
            )
            .await;
        let current = match current {
            Ok(voice) => Some(voice),
            Err(_) if provider == routing::VIENEU => None,
            Err(error) => return Err(error),
        };
        let female = current.map_or_else(
            || voice == routing::vieneu_voice(true),
            |voice| voice.gender == "female",
        );
        let routed = routing::voice_for(&target, &locale, female)?
            .ok_or("Chưa có giọng mặc định cho ngôn ngữ này.")?;
        Ok((target, routed))
    }
    pub async fn synthesize(
        &self,
        request: &TtsRequest,
        tone: Option<VoiceTone>,
        cancel: &Cancellation,
    ) -> AppResult<TtsResult> {
        self.synthesize_using_route(request, tone, None, cancel)
            .await
    }
    pub fn supports_rate(&self, voice: &str) -> bool {
        routing::provider_for(voice)
            .is_some_and(|provider| ["openai", "google", "edge"].contains(&provider))
    }
    pub async fn synthesize_using_route(
        &self,
        request: &TtsRequest,
        tone: Option<VoiceTone>,
        fixed_route: Option<&(String, String)>,
        cancel: &Cancellation,
    ) -> AppResult<TtsResult> {
        let text = request.text.trim();
        if text.is_empty() || text.encode_utf16().count() > 20_000 {
            return Err("Văn bản cần từ 1 đến 20.000 ký tự.".into());
        }
        if !request.rate.is_finite() || request.rate <= 0.0 || !request.pitch_semitones.is_finite()
        {
            return Err("Tốc độ/cao độ giọng không hợp lệ.".into());
        }
        if request.output_path.as_os_str().is_empty() {
            return Err("Chọn đường dẫn xuất WAV.".into());
        }
        let tone = match tone {
            Some(tone) => tone,
            None => self.tone(&request.voice_id)?,
        }
        .clamp()?;
        let (provider, voice) = match fixed_route {
            Some((provider, voice)) => {
                if routing::provider_for(voice) != Some(provider.as_str()) {
                    return Err("Giọng không khớp provider đã khoá cho tác vụ.".into());
                }
                (provider.clone(), voice.clone())
            }
            None => {
                self.route(&request.voice_id, request.language.as_deref(), cancel)
                    .await?
            }
        };
        if !provider.starts_with("native.") && !super::cloud::is_cloud(&provider) {
            return Err(
                format!("Provider TTS {provider} chưa được nối trong bản Rust hiện tại.").into(),
            );
        }
        let mut request = request.clone();
        request.text = if super::cloud::is_cloud(&provider) {
            super::tags::strip(text)?
        } else {
            text.into()
        };
        if request.text.is_empty() {
            return Err("Câu chỉ có thẻ cảm xúc, không có chữ để đọc.".into());
        }
        request.voice_id = voice;
        let stamp = if super::cloud::is_cloud(&provider) {
            self.cloud.cache_stamp()?
        } else {
            self.native.cache_stamp(&request).await?
        };
        let key = format!(
            "{provider}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{stamp}\u{1f}{}",
            request.voice_id,
            request.language.as_deref().unwrap_or(""),
            request.rate,
            request.pitch_semitones,
            request.text
        );
        let cached = self
            .native
            .runtime
            .paths
            .cache("tts")
            .join(format!("{}.wav", platform::sha256(key.as_bytes())?));
        let output = std::path::absolute(&request.output_path)?;
        tokio::fs::create_dir_all(output.parent().ok_or("Thiếu thư mục xuất WAV.")?).await?;
        let mut hit = None;
        if cached.is_file() {
            let path = cached.clone();
            if let Ok((duration_seconds, sample_rate)) =
                tokio::task::spawn_blocking(move || wav::describe_file(&path)).await?
            {
                cancel.check()?;
                if cached == output || tokio::fs::copy(&cached, &output).await.is_ok() {
                    hit = Some(TtsResult {
                        path: output,
                        duration_seconds,
                        sample_rate,
                    });
                }
            }
        }
        let result = if let Some(hit) = hit {
            hit
        } else {
            let result = if super::cloud::is_cloud(&provider) {
                self.cloud.synthesize(&request, cancel).await?
            } else {
                self.native.synthesize(&request, cancel).await?
            };
            if let Err(error) = async {
                tokio::fs::create_dir_all(cached.parent().ok_or("Thiếu thư mục cache TTS.")?)
                    .await?;
                tokio::fs::copy(&result.path, &cached).await?;
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
            }
            .await
            {
                eprintln!("Không lưu được cache TTS: {error}");
            }
            result
        };
        self.apply_tone(result, tone, cancel).await
    }
    pub async fn preview(
        &self,
        voice: &str,
        language: Option<&str>,
        tone: Option<VoiceTone>,
        cancel: &Cancellation,
    ) -> AppResult<TtsResult> {
        let config = self.native.runtime.effective_settings()?;
        let locale = language.unwrap_or(&config.language);
        let output = self
            .native
            .runtime
            .paths
            .cache("preview")
            .join(format!("preview-{}.wav", platform::new_id()?));
        self.synthesize(
            &TtsRequest {
                text: languages::sample_text(locale)?.into(),
                voice_id: voice.into(),
                output_path: output,
                language: Some(locale.into()),
                ..Default::default()
            },
            tone,
            cancel,
        )
        .await
    }
    pub async fn warm(
        &self,
        voice: &str,
        language: Option<&str>,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let (provider, _) = self.route(voice, language, cancel).await?;
        if super::cloud::is_cloud(&provider) {
            return Ok(());
        }
        let config = self.native.runtime.effective_settings()?;
        let locale = language.unwrap_or(&config.language);
        let (provider, voice) = self.route(voice, Some(locale), cancel).await?;
        if !provider.starts_with("native.") {
            return Err(
                format!("Provider TTS {provider} chưa được nối trong bản Rust hiện tại.").into(),
            );
        }
        let result = self
            .native
            .synthesize(
                &TtsRequest {
                    text: languages::sample_text(locale)?.into(),
                    voice_id: voice,
                    language: Some(locale.into()),
                    output_path: self
                        .preview_path()
                        .join(format!("warm-{}.wav", platform::new_id()?)),
                    ..Default::default()
                },
                cancel,
            )
            .await?;
        native::cleanup(&result.path).await;
        Ok(())
    }
    async fn apply_tone(
        &self,
        result: TtsResult,
        tone: VoiceTone,
        cancel: &Cancellation,
    ) -> AppResult<TtsResult> {
        let Some(filter) = tone.filter(result.sample_rate)? else {
            return Ok(result);
        };
        let temporary = result
            .path
            .with_extension(format!("{}.tone.wav", platform::new_id()?));
        let apply = async {
            let mut job = FfmpegJob::new(
                vec![
                    "-i".into(),
                    result.path.as_os_str().to_owned(),
                    "-af".into(),
                    filter.into(),
                    "-ar".into(),
                    result.sample_rate.to_string().into(),
                    "-c:a".into(),
                    "pcm_s16le".into(),
                ],
                Some(temporary.clone()),
                Some(result.duration_seconds),
                "Áp chất giọng",
            );
            job.light = result.duration_seconds <= 15.0;
            self.ffmpeg.run(job, None, cancel).await?;
            cancel.check()?;
            tokio::fs::rename(&temporary, &result.path).await?;
            let path = result.path.clone();
            let (duration_seconds, sample_rate) =
                tokio::task::spawn_blocking(move || wav::describe_file(&path)).await??;
            Ok(TtsResult {
                path: result.path,
                duration_seconds,
                sample_rate,
            })
        }
        .await;
        native::cleanup(&temporary).await;
        apply
    }
    pub fn preview_path(&self) -> PathBuf {
        self.native.runtime.paths.cache("preview")
    }
}
