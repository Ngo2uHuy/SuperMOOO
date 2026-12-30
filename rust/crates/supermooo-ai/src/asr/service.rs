use super::{AsrOptions, AsrProgress, LocalWhisperAsr, Transcript, TranscriptSegment};
use crate::{
    error::{ProviderError, ProviderErrorKind},
    http::{AiHttp, AiRequest},
    keys::ApiKeyPool,
    settings::AiModelsSettings,
    tts::wav,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{
    Method,
    header::HeaderName,
    multipart::{Form, Part},
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::Duration};
use supermooo_core::{AppResult, languages::locale_code};
use supermooo_data::settings::SettingsStore;
use supermooo_infrastructure::cancellation::Cancellation;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};

const SAMPLE_RATE: u32 = 16_000;
const BYTES_PER_SECOND: usize = SAMPLE_RATE as usize * 2;
const CHUNK_BYTES: usize = 600 * BYTES_PER_SECOND;
// Base64 làm payload Gemini lớn hơn WAV; giữ cả JSON dưới giới hạn inline 20 MB.
const GEMINI_CHUNK_BYTES: usize = 420 * BYTES_PER_SECOND;
const TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AsrProvider {
    Whisper,
    OpenAi,
    Groq,
    Gemini,
}

impl AsrProvider {
    pub const CHOICES: &[(&str, &str)] = &[
        ("local.whisper", "Whisper local"),
        ("groq", "Groq"),
        ("openai", "OpenAI"),
        ("gemini", "Gemini"),
    ];

    pub fn parse(id: &str) -> AppResult<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "local.whisper" | "local" | "whisper" | "local_whisper" | "local-whisper"
            | "faster_whisper" | "faster-whisper" => Ok(Self::Whisper),
            "openai" => Ok(Self::OpenAi),
            "groq" => Ok(Self::Groq),
            "gemini" => Ok(Self::Gemini),
            _ => Err(format!("Nhà cung cấp nhận diện '{id}' không hợp lệ.").into()),
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Whisper => "local.whisper",
            Self::OpenAi => "openai",
            Self::Groq => "groq",
            Self::Gemini => "gemini",
        }
    }

    pub const fn default_model(self) -> &'static str {
        match self {
            Self::Whisper => "turbo",
            Self::OpenAi => "whisper-1",
            Self::Groq => "whisper-large-v3-turbo",
            Self::Gemini => "gemini-3.8-flash",
        }
    }

    pub fn is_cloud(self) -> bool {
        self != Self::Whisper
    }

    fn bad_response(self, message: &str) -> ProviderError {
        ProviderError::new(self.id(), ProviderErrorKind::BadResponse, message)
    }
}

#[derive(Clone)]
pub struct AsrService {
    pub local: LocalWhisperAsr,
    settings: SettingsStore,
    keys: Arc<ApiKeyPool>,
    http: Arc<AiHttp>,
}

impl AsrService {
    pub fn new(
        local: LocalWhisperAsr,
        settings: SettingsStore,
        keys: Arc<ApiKeyPool>,
        http: Arc<AiHttp>,
    ) -> Self {
        Self {
            local,
            settings,
            keys,
            http,
        }
    }

    pub fn configure(&self, options: &mut AsrOptions) -> AppResult<AsrProvider> {
        let requested = options
            .provider
            .as_deref()
            .map(AsrProvider::parse)
            .transpose()?;
        let model = options.model.trim();
        let (provider, model) = if let Some(provider) = requested.filter(|_| !model.is_empty()) {
            (provider, model.to_owned())
        } else {
            let config: AiModelsSettings = serde_json::from_value(self.settings.get("ai.models")?)?;
            let configured = AsrProvider::parse(&config.asr_backend);
            let provider = match requested {
                Some(provider) => provider,
                None => AsrProvider::parse(&config.asr_backend)?,
            };
            let model =
                if model.is_empty() && configured.is_ok_and(|configured| configured == provider) {
                    config.asr_model.trim().to_owned()
                } else {
                    model.to_owned()
                };
            (provider, model)
        };
        let model = if model.is_empty() || provider.is_cloud() && model == "turbo" {
            provider.default_model().to_owned()
        } else {
            model
        };
        if provider == AsrProvider::Gemini
            && !model
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err("Tên model Gemini ASR không hợp lệ.".into());
        }
        options.provider = Some(provider.id().into());
        options.model = model;
        Ok(provider)
    }

    pub async fn transcribe(
        &self,
        audio: &Path,
        options: &AsrOptions,
        progress: Option<AsrProgress>,
        cancel: &Cancellation,
    ) -> AppResult<Transcript> {
        cancel.check()?;
        let mut options = options.clone();
        let service = self.clone();
        let (provider, mut options) = tokio::task::spawn_blocking(move || {
            service
                .configure(&mut options)
                .map(|provider| (provider, options))
        })
        .await??;
        let locale = locale_code(&options.language)?;
        let language = match locale.split('-').next().unwrap_or("auto") {
            "auto" => "",
            "fil" => "tl",
            "arb" => "ar",
            "cmn" => "zh",
            "nb" => "no",
            "iw" => "he",
            code => code,
        };
        if provider == AsrProvider::Whisper {
            options.language = language.into();
            return self
                .local
                .transcribe(audio, &options, progress, cancel)
                .await;
        }

        let mut file = tokio::fs::File::open(audio).await?;
        let length = wave_data(&mut file, cancel).await?;
        let duration = length as f64 / BYTES_PER_SECOND as f64;
        let mut transcript = Transcript {
            language: if language.is_empty() {
                "auto"
            } else {
                language
            }
            .into(),
            duration_seconds: duration,
            segments: Vec::new(),
        };
        let chunk_bytes = if provider == AsrProvider::Gemini {
            GEMINI_CHUNK_BYTES
        } else {
            CHUNK_BYTES
        };
        let mut pcm = vec![0; length.min(chunk_bytes)];
        for offset in (0..length).step_by(chunk_bytes) {
            cancel.check()?;
            let size = (length - offset).min(chunk_bytes);
            file.read_exact(&mut pcm[..size]).await?;
            let chunk = wav::from_pcm16(&pcm[..size], SAMPLE_RATE, 1)?;
            let chunk_seconds = size as f64 / BYTES_PER_SECOND as f64;
            let offset = offset as f64 / BYTES_PER_SECOND as f64;
            let response = self
                .keys
                .execute(provider.id(), false, cancel, |key| {
                    let chunk = &chunk;
                    let model = options.model.as_str();
                    async move {
                        let key = key.ok_or("Chưa có API key nhận diện.")?;
                        self.request(provider, key.as_str()?, chunk, model, language, cancel)
                            .await
                    }
                })
                .await?;
            let gemini;
            let items = if provider == AsrProvider::Gemini {
                let text = response["candidates"][0]["content"]["parts"][0]["text"]
                    .as_str()
                    .ok_or_else(|| provider.bad_response("Gemini không trả phụ đề."))?;
                gemini = serde_json::from_str::<Value>(text).map_err(|_| {
                    provider.bad_response("Gemini trả phụ đề không đúng định dạng JSON.")
                })?;
                gemini.as_array()
            } else {
                if let Some(code) = response["language"].as_str().filter(|code| {
                    (2..=3).contains(&code.len())
                        && code.bytes().all(|byte| byte.is_ascii_alphabetic())
                }) {
                    transcript.language = code.to_ascii_lowercase();
                }
                response["segments"].as_array()
            }
            .ok_or_else(|| provider.bad_response("Dịch vụ ASR không trả phụ đề có timestamp."))?;
            for item in items {
                let text = item["text"].as_str().unwrap_or_default().trim();
                if text.is_empty() {
                    continue;
                }
                let start = item["start"].as_f64().unwrap_or(f64::NAN);
                let end = item["end"].as_f64().unwrap_or(f64::NAN);
                if !start.is_finite()
                    || !end.is_finite()
                    || start < 0.0
                    || start >= chunk_seconds
                    || end <= start
                {
                    return Err(provider
                        .bad_response("Dịch vụ ASR trả timestamp không hợp lệ.")
                        .into());
                }
                let round = |seconds: f64| (seconds * 1000.0).round_ties_even() / 1000.0;
                let start = round(offset + start);
                let end = round((offset + end).min(duration)).min(duration);
                if end <= start {
                    return Err(provider
                        .bad_response("Dịch vụ ASR trả đoạn quá ngắn hoặc ngoài timeline.")
                        .into());
                }
                transcript.segments.push(TranscriptSegment {
                    index: i32::try_from(transcript.segments.len() + 1)?,
                    start,
                    end,
                    text: text.into(),
                    words: Vec::new(),
                    avg_logprob: 0.0,
                    no_speech_prob: 0.0,
                });
            }
            if let Some(progress) = &progress {
                let done = (offset + chunk_seconds).min(duration);
                progress(
                    done / duration,
                    &format!("Nhận diện cloud: {done:.0}/{duration:.0}s"),
                );
            }
        }
        Ok(transcript)
    }

    async fn request(
        &self,
        provider: AsrProvider,
        key: &str,
        chunk: &[u8],
        model: &str,
        language: &str,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        if provider == AsrProvider::Gemini {
            let language = if language.is_empty() {
                String::new()
            } else {
                format!(" in language '{language}'")
            };
            let prompt = format!(
                "Transcribe this audio verbatim{language}. Return only a JSON array of objects {{\"start\": seconds, \"end\": seconds, \"text\": string}} covering the speech in order; start/end are seconds from the beginning of this audio."
            );
            let request = AiRequest::json(Method::POST,
                format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"),
                Some(json!({"contents":[{"parts":[{"text":prompt},{"inline_data":{"mime_type":"audio/wav","data":STANDARD.encode(chunk)}}]}],"generationConfig":{"responseMimeType":"application/json","temperature":0}})))
                .secret_header(HeaderName::from_static("x-goog-api-key"), key)?;
            return self
                .http
                .json(provider.id(), request, TIMEOUT, cancel)
                .await;
        }
        let url = match provider {
            AsrProvider::OpenAi => "https://api.openai.com/v1/audio/transcriptions",
            AsrProvider::Groq => "https://api.groq.com/openai/v1/audio/transcriptions",
            _ => return Err("Nhà cung cấp ASR không hỗ trợ multipart.".into()),
        };
        let mut form = Form::new()
            .text("model", model.to_owned())
            .text("response_format", "verbose_json")
            .text("timestamp_granularities[]", "segment")
            .text("temperature", "0")
            .part(
                "file",
                Part::bytes(chunk.to_vec())
                    .file_name("audio.wav")
                    .mime_str("audio/wav")?,
            );
        if !language.is_empty() {
            form = form.text("language", language.to_owned());
        }
        let request = AiRequest::json(Method::POST, url, None).bearer(key)?;
        let response = self
            .http
            .send_multipart(provider.id(), request, form, TIMEOUT, cancel)
            .await?;
        serde_json::from_slice(&response).map_err(|_| {
            provider
                .bad_response("Dịch vụ ASR không trả JSON hợp lệ.")
                .into()
        })
    }
}

async fn wave_data(file: &mut tokio::fs::File, cancel: &Cancellation) -> AppResult<usize> {
    let mut header = [0; 12];
    file.read_exact(&mut header).await?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
        return Err("ASR cloud cần WAV PCM 16 kHz mono.".into());
    }
    let file_size = file.metadata().await?.len();
    let limit = (u64::from(u32::from_le_bytes(header[4..8].try_into()?)) + 8).min(file_size);
    let mut position = 12_u64;
    let mut pcm = false;
    while position + 8 <= limit {
        cancel.check()?;
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk).await?;
        let size = u32::from_le_bytes(chunk[4..].try_into()?);
        position += 8;
        if position + u64::from(size) > limit {
            break;
        }
        match &chunk[..4] {
            b"fmt " if size >= 16 => {
                let mut format = [0; 16];
                file.read_exact(&mut format).await?;
                pcm = format[..4] == [1, 0, 1, 0]
                    && u32::from_le_bytes(format[4..8].try_into()?) == SAMPLE_RATE
                    && format[12..] == [2, 0, 16, 0];
            }
            b"data" if pcm && size > 0 && size.is_multiple_of(2) => return Ok(size as usize),
            _ => {}
        }
        position += u64::from(size) + u64::from(size & 1);
        file.seek(SeekFrom::Start(position)).await?;
    }
    Err("WAV rỗng, bị cắt hoặc không phải PCM 16 kHz mono 16 bit.".into())
}
