use super::{
    native::{self, TtsRequest, TtsResult},
    routing,
    voices::VoiceInfo,
    wav,
};
use crate::{
    error::{ProviderError, ProviderErrorKind},
    http::{AiHttp, AiRequest},
    keys::ApiKeyPool,
    settings::AiModelsSettings,
    translation::split_text,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{Method, header::HeaderName};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use supermooo_core::{AppResult, languages, platform};
use supermooo_data::{
    secrets::Secret,
    settings::{SettingsStore, field},
};
use supermooo_infrastructure::{cancellation::Cancellation, network::router::NetworkRouter};

const MAX_AUDIO: usize = 64 * 1024 * 1024;
pub const OPENAI_VOICES: &[&str] = &[
    "marin", "cedar", "coral", "alloy", "ash", "ballad", "echo", "fable", "nova", "onyx", "sage",
    "shimmer", "verse",
];
pub const GEMINI_VOICES: &[&str] = &[
    "Kore", "Puck", "Charon", "Fenrir", "Aoede", "Leda", "Orus", "Zephyr",
];
const ELEVEN_DEFAULT: &str = "JBFqnCBsd6RMkjVDRZzb";
pub struct CloudTts {
    http: Arc<AiHttp>,
    keys: Arc<ApiKeyPool>,
    settings: SettingsStore,
    eleven_voices: tokio::sync::Mutex<Option<Vec<VoiceInfo>>>,
    google_voices: tokio::sync::Mutex<Option<Vec<VoiceInfo>>>,
}
impl CloudTts {
    pub fn new(
        network: Arc<NetworkRouter>,
        keys: Arc<ApiKeyPool>,
        settings: SettingsStore,
    ) -> Arc<Self> {
        Arc::new(Self {
            http: AiHttp::new(network),
            keys,
            settings,
            eleven_voices: tokio::sync::Mutex::new(None),
            google_voices: tokio::sync::Mutex::new(None),
        })
    }
    async fn request(
        &self,
        provider: &str,
        request: AiRequest,
        maximum: usize,
        timeout: Duration,
        cancel: &Cancellation,
    ) -> AppResult<Vec<u8>> {
        self.keys
            .execute(provider, false, cancel, |key: Option<Arc<Secret>>| {
                let mut copy = AiRequest {
                    method: request.method.clone(),
                    url: request.url.clone(),
                    headers: request.headers.clone(),
                    body: request.body.clone(),
                };
                async move {
                    let key = key.ok_or("Chưa có API key TTS.")?;
                    copy = match provider {
                        "openai" => copy.bearer(key.as_str()?)?,
                        "elevenlabs" => copy
                            .secret_header(HeaderName::from_static("xi-api-key"), key.as_str()?)?,
                        _ => copy.secret_header(
                            HeaderName::from_static("x-goog-api-key"),
                            key.as_str()?,
                        )?,
                    };
                    self.http
                        .send(provider, copy, timeout, maximum, cancel)
                        .await
                }
            })
            .await
    }
    async fn json(
        &self,
        provider: &str,
        request: AiRequest,
        maximum: usize,
        timeout: Duration,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let bytes = self
            .request(provider, request, maximum, timeout, cancel)
            .await?;
        serde_json::from_slice(&bytes)
            .map_err(|_| bad(provider, "Dịch vụ TTS không trả JSON hợp lệ."))
    }
    pub async fn voices(
        &self,
        provider: &str,
        language: Option<&str>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<VoiceInfo>> {
        cancel.check()?;
        match provider {
            "openai" | "gemini" => Ok(if provider == "openai" {
                OPENAI_VOICES
            } else {
                GEMINI_VOICES
            }
            .iter()
            .map(|name| {
                info(
                    provider,
                    name,
                    &format!("{name} · {provider}"),
                    "auto",
                    "",
                    false,
                )
            })
            .collect()),
            "elevenlabs" => {
                let mut cached = self.eleven_voices.lock().await;
                if let Some(voices) = &*cached {
                    return Ok(voices.clone());
                }
                let mut voices = vec![info(
                    provider,
                    ELEVEN_DEFAULT,
                    "George · ElevenLabs",
                    "auto",
                    "",
                    false,
                )];
                if !self.keys.has_key(provider, cancel).await? {
                    return Ok(voices);
                }
                let mut token: Option<String> = None;
                for _ in 0..10 {
                    let mut url = reqwest::Url::parse(
                        "https://api.elevenlabs.io/v2/voices?page_size=100&include_total_count=false",
                    )?;
                    if let Some(token) = &token {
                        url.query_pairs_mut().append_pair("next_page_token", token);
                    }
                    let value = self
                        .json(
                            provider,
                            AiRequest::json(Method::GET, url.as_str(), None),
                            8 * 1024 * 1024,
                            Duration::from_secs(60),
                            cancel,
                        )
                        .await?;
                    for row in value
                        .get("voices")
                        .and_then(Value::as_array)
                        .ok_or_else(|| {
                            bad(provider, "ElevenLabs không trả danh sách giọng hợp lệ.")
                        })?
                    {
                        let Some(id) = row
                            .get("voice_id")
                            .and_then(Value::as_str)
                            .filter(|id| valid_eleven_id(id) && *id != ELEVEN_DEFAULT)
                        else {
                            continue;
                        };
                        let cloned = row
                            .get("category")
                            .and_then(Value::as_str)
                            .is_some_and(|category| matches!(category, "cloned" | "professional"));
                        voices.push(info(
                            provider,
                            id,
                            &format!(
                                "{} · ElevenLabs",
                                row.get("name").and_then(Value::as_str).unwrap_or(id)
                            ),
                            "auto",
                            "",
                            cloned,
                        ));
                    }
                    if value.get("has_more").and_then(Value::as_bool) != Some(true) {
                        break;
                    }
                    token = value
                        .get("next_page_token")
                        .and_then(Value::as_str)
                        .filter(|token| !token.is_empty())
                        .map(str::to_owned);
                    if token.is_none() {
                        break;
                    }
                }
                *cached = Some(voices.clone());
                Ok(voices)
            }
            "google" => {
                let mut cached = self.google_voices.lock().await;
                if cached.is_none() {
                    let fallback = vec![info(
                        provider,
                        "vi-VN-Neural2-A",
                        "vi-VN-Neural2-A · Google",
                        "vi-VN",
                        "female",
                        false,
                    )];
                    let mut voices = Vec::new();
                    if self.keys.has_key(provider, cancel).await? {
                        let value = self
                            .json(
                                provider,
                                AiRequest::json(
                                    Method::GET,
                                    "https://texttospeech.googleapis.com/v1/voices",
                                    None,
                                ),
                                8 * 1024 * 1024,
                                Duration::from_secs(60),
                                cancel,
                            )
                            .await?;
                        for row in
                            value
                                .get("voices")
                                .and_then(Value::as_array)
                                .ok_or_else(|| {
                                    bad(provider, "Google TTS không trả danh sách giọng hợp lệ.")
                                })?
                        {
                            let Some(name) = row.get("name").and_then(Value::as_str) else {
                                continue;
                            };
                            let Some(locale) = row
                                .get("languageCodes")
                                .and_then(Value::as_array)
                                .and_then(|codes| codes.first())
                                .and_then(Value::as_str)
                            else {
                                continue;
                            };
                            voices.push(info(
                                provider,
                                name,
                                &format!("{name} · Google"),
                                locale,
                                &row.get("ssmlGender")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_lowercase(),
                                false,
                            ));
                        }
                    }
                    *cached = Some(if voices.is_empty() { fallback } else { voices });
                }
                let mut voices = cached.clone().unwrap_or_default();
                if let Some(language) = language {
                    let locale = languages::locale_code(language)?;
                    let primary = locale.split('-').next().unwrap_or("auto");
                    voices.retain(|voice| {
                        voice
                            .locale
                            .split('-')
                            .next()
                            .is_some_and(|code| code.eq_ignore_ascii_case(primary))
                    });
                }
                Ok(voices)
            }
            _ => Err("Provider TTS cloud không được hỗ trợ.".into()),
        }
    }
    pub async fn synthesize(
        &self,
        request: &TtsRequest,
        cancel: &Cancellation,
    ) -> AppResult<TtsResult> {
        let provider = routing::provider_for(&request.voice_id)
            .filter(|provider| ["openai", "gemini", "elevenlabs", "google"].contains(provider))
            .ok_or("Chọn giọng TTS cloud hợp lệ.")?;
        let text = request.text.trim();
        if text.is_empty() || text.encode_utf16().count() > 20_000 {
            return Err("Văn bản cần từ 1 đến 20.000 ký tự.".into());
        }
        let voice = request
            .voice_id
            .strip_prefix(&format!("{provider}_"))
            .ok_or("ID giọng cloud không hợp lệ.")?;
        let configured: AiModelsSettings = serde_json::from_value(self.settings.get("ai.models")?)?;
        let default = match provider {
            "openai" => "gpt-4o-mini-tts",
            "gemini" => "gemini-3.8-flash-lite-tts",
            "elevenlabs" => "eleven_flash_v2_5",
            _ => "",
        };
        let model =
            if configured.tts_provider == provider && !configured.tts_model.trim().is_empty() {
                configured.tts_model.as_str()
            } else {
                default
            };
        let mut clips = Vec::new();
        let mut total = 0usize;
        for text in split_text(
            text,
            if ["gemini", "elevenlabs"].contains(&provider) {
                3500
            } else {
                1200
            },
        ) {
            cancel.check()?;
            let wav = self
                .chunk(
                    provider,
                    voice,
                    model,
                    &text,
                    request.language.as_deref(),
                    request.rate,
                    &configured,
                    cancel,
                )
                .await?;
            total = total.saturating_add(wav.len());
            if total > 256 * 1024 * 1024 {
                return Err("Audio cloud quá lớn; chia kịch bản thành các phần ngắn hơn.".into());
            }
            clips.push(wav);
        }
        let bytes = wav::concat(&clips).map_err(|_| {
            bad(
                provider,
                "Dịch vụ TTS trả audio không hợp lệ hoặc các khối khác định dạng.",
            )
        })?;
        let (duration_seconds, sample_rate) = wav::describe(&bytes)
            .map_err(|_| bad(provider, "Dịch vụ TTS trả audio rỗng hoặc không phải WAV."))?;
        let output = std::path::absolute(&request.output_path)?;
        tokio::fs::create_dir_all(output.parent().ok_or("Thiếu thư mục xuất audio.")?).await?;
        let temporary = output.with_extension(format!("{}.cloud.part", platform::new_id()?));
        let write = async {
            tokio::fs::write(&temporary, bytes).await?;
            cancel.check()?;
            tokio::fs::rename(&temporary, &output).await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        }
        .await;
        native::cleanup(&temporary).await;
        write?;
        Ok(TtsResult {
            path: output,
            duration_seconds,
            sample_rate,
        })
    }
    #[allow(clippy::too_many_arguments)]
    async fn chunk(
        &self,
        provider: &str,
        voice: &str,
        model: &str,
        text: &str,
        language: Option<&str>,
        rate: f64,
        configured: &AiModelsSettings,
        cancel: &Cancellation,
    ) -> AppResult<Vec<u8>> {
        let timeout = Duration::from_secs(300);
        let read_language = || languages::text_language(language.unwrap_or("vi"));
        match provider {
            "openai" => {
                if !OPENAI_VOICES.contains(&voice) {
                    return Err("Chọn giọng OpenAI hợp lệ.".into());
                }
                let base = configured.open_ai_tts_url.trim().trim_end_matches('/');
                let base = if base.is_empty() {
                    "https://api.openai.com/v1"
                } else {
                    base
                };
                self.request(provider,AiRequest::json(Method::POST,format!("{base}/audio/speech"),Some(json!({"model":model,"input":text,"voice":voice,"speed":rate.clamp(0.25,4.0),"response_format":"wav","instructions":format!("Read naturally in {}.",read_language()?)}))),MAX_AUDIO,timeout,cancel).await
            }
            "gemini" => {
                if !GEMINI_VOICES.contains(&voice) {
                    return Err("Chọn giọng Gemini hợp lệ.".into());
                }
                let body = json!({"model":model,"input":[{"type":"user_input","content":[{"type":"text","text":text,"annotations":[{"type":"speech_metadata","style":format!("Read naturally in {}.",read_language()?)}]}]}],"response_format":{"type":"audio"},"generation_config":{"speech_config":[{"voice":voice}]}});
                let value = self
                    .json(
                        provider,
                        AiRequest::json(
                            Method::POST,
                            "https://generativelanguage.googleapis.com/v1beta/interactions",
                            Some(body),
                        ),
                        96 * 1024 * 1024,
                        timeout,
                        cancel,
                    )
                    .await?;
                parse_gemini_audio(&value)
            }
            "elevenlabs" => {
                if !valid_eleven_id(voice) {
                    return Err(
                        "ElevenLabs voice ID cần 10–64 chữ/số, với tiền tố elevenlabs_.".into(),
                    );
                }
                if !["eleven_flash_v2_5", "eleven_v3"].contains(&model) {
                    return Err("Chọn model ElevenLabs REST TTS được hỗ trợ.".into());
                }
                let locale = languages::locale_code(language.unwrap_or("auto"))?;
                let code = locale.split('-').next().unwrap_or("auto");
                let code = if code == "tl" { "fil" } else { code };
                if model == "eleven_flash_v2_5"
                    && code != "auto"
                    && ![
                        "en", "ja", "zh", "de", "hi", "fr", "ko", "pt", "it", "es", "id", "nl",
                        "tr", "fil", "pl", "sv", "bg", "ro", "ar", "cs", "el", "fi", "hr", "ms",
                        "sk", "da", "ta", "uk", "ru", "hu", "no", "vi",
                    ]
                    .contains(&code)
                {
                    return Err("Eleven Flash v2.5 chưa hỗ trợ ngôn ngữ này; chọn Eleven v3 hoặc dịch vụ TTS khác.".into());
                }
                let mut body = json!({"text":text,"model_id":model});
                if code != "auto" {
                    body["language_code"] = code.into();
                }
                if model != "eleven_v3" {
                    let settings = self.settings.get("tts.elevenlabs")?;
                    let get = |name, default| {
                        field(&settings, name)
                            .and_then(Value::as_f64)
                            .unwrap_or(default)
                            .clamp(0.0, 1.0)
                    };
                    body["voice_settings"] = json!({"stability":get("Stability",0.4),"similarity_boost":get("SimilarityBoost",0.8),"style":get("Style",0.2)});
                }
                let pcm=self.request(provider,AiRequest::json(Method::POST,format!("https://api.elevenlabs.io/v1/text-to-speech/{voice}?output_format=pcm_24000"),Some(body)),MAX_AUDIO,timeout,cancel).await?;
                if pcm.is_empty()
                    || !pcm.len().is_multiple_of(2)
                    || pcm.starts_with(b"RIFF")
                    || wav::looks_like_container(&pcm)
                {
                    return Err(bad(provider, "ElevenLabs không trả PCM16 audio hợp lệ."));
                }
                wav::from_pcm16(&pcm, 24000, 1)
            }
            "google" => {
                let parts: Vec<_> = voice.split('-').collect();
                if parts.len() < 3 {
                    return Err(
                        "Giọng Google dạng vi-VN-Neural2-A (mã ngôn ngữ-mã vùng-tên).".into(),
                    );
                }
                let body = json!({"input":{"text":text},"voice":{"languageCode":format!("{}-{}",parts[0],parts[1]),"name":voice},"audioConfig":{"audioEncoding":"LINEAR16","speakingRate":rate.clamp(0.25,4.0)}});
                let value = self
                    .json(
                        provider,
                        AiRequest::json(
                            Method::POST,
                            "https://texttospeech.googleapis.com/v1/text:synthesize",
                            Some(body),
                        ),
                        96 * 1024 * 1024,
                        timeout,
                        cancel,
                    )
                    .await?;
                decode(
                    provider,
                    value
                        .get("audioContent")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                )
            }
            _ => Err("Provider cloud không hợp lệ.".into()),
        }
    }
    pub fn cache_stamp(&self) -> AppResult<String> {
        let models: AiModelsSettings = serde_json::from_value(self.settings.get("ai.models")?)?;
        platform::sha256(&serde_json::to_vec(
            &json!({"RateVersion":1,"TtsProvider":models.tts_provider,"TtsModel":models.tts_model,"OpenAiTtsUrl":models.open_ai_tts_url,"ElevenLabs":self.settings.get("tts.elevenlabs")?}),
        )?)
    }
}
fn info(
    provider: &str,
    id: &str,
    name: &str,
    locale: &str,
    gender: &str,
    is_cloned: bool,
) -> VoiceInfo {
    VoiceInfo {
        id: format!("{provider}_{id}"),
        provider_id: provider.into(),
        name: name.into(),
        locale: locale.into(),
        gender: gender.into(),
        is_cloned,
    }
}
fn valid_eleven_id(id: &str) -> bool {
    (10..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}
fn bad(provider: &str, message: &str) -> Box<dyn std::error::Error + Send + Sync> {
    ProviderError::new(provider, ProviderErrorKind::BadResponse, message).into()
}
fn decode(provider: &str, data: &str) -> AppResult<Vec<u8>> {
    let compact: Vec<_> = data.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let bytes = STANDARD
        .decode(compact)
        .map_err(|_| bad(provider, "Dịch vụ TTS không trả audio mã hoá hợp lệ."))?;
    if bytes.len() > MAX_AUDIO {
        return Err(bad(provider, "Audio TTS vượt giới hạn dung lượng."));
    }
    Ok(bytes)
}
pub fn parse_gemini_audio(root: &Value) -> AppResult<Vec<u8>> {
    let audio = root
        .get("output_audio")
        .filter(|value| value.is_object())
        .or_else(|| {
            root.get("steps")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|step| step.get("content").and_then(Value::as_array))
                .flatten()
                .find(|audio| {
                    audio.get("type").and_then(Value::as_str) == Some("audio")
                        && audio.get("data").is_some()
                })
        })
        .or_else(|| {
            root.get("outputs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|audio| {
                    audio.get("type").and_then(Value::as_str) == Some("audio")
                        && audio.get("data").is_some()
                })
        })
        .or_else(|| {
            root.get("candidates")
                .and_then(Value::as_array)
                .and_then(|rows| rows.first())
                .and_then(|candidate| candidate.get("content"))
                .and_then(|content| content.get("parts"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find_map(|part| part.get("inlineData").filter(|part| part.is_object()))
        })
        .ok_or_else(|| bad("gemini", "Gemini không trả audio."))?;
    let data = decode(
        "gemini",
        audio.get("data").and_then(Value::as_str).unwrap_or(""),
    )?;
    if data.is_empty() {
        return Err(bad("gemini", "Gemini trả audio rỗng."));
    }
    if data.starts_with(b"RIFF") {
        return Ok(data);
    }
    if wav::looks_like_container(&data) {
        return Err(bad("gemini", "Gemini trả định dạng audio không hỗ trợ."));
    }
    let mime = audio
        .get("mimeType")
        .or_else(|| audio.get("mime_type"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let rate = mime
        .split_once("rate=")
        .map(|(_, rate)| {
            rate.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        })
        .filter(|rate| !rate.is_empty())
        .map(|rate| rate.parse::<u32>())
        .transpose()
        .map_err(|_| bad("gemini", "Tần số audio Gemini không hợp lệ."))?
        .unwrap_or(24000);
    wav::from_pcm16(&data, rate, 1)
}
pub fn is_cloud(provider: &str) -> bool {
    ["openai", "gemini", "elevenlabs", "google"].contains(&provider)
}
