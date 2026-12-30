use crate::{http::map_error, keys::ApiKeyPool};
use reqwest::{
    RequestBuilder, StatusCode, Url,
    multipart::{Form, Part},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use supermooo_core::AppResult;
use supermooo_data::secrets::{Secret, SecretStore};
use supermooo_infrastructure::{
    cancellation::{Cancellation, Cancelled},
    network::router::{GlobalHttp, NetworkRouter},
};

pub const MAX_AUDIO: usize = 100 * 1024 * 1024;
const MAX_JSON: usize = 4 * 1024 * 1024;
const STABLE: &str = "https://api.stability.ai/v2beta/audio";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Eleven,
    Stability,
    Ace,
}

impl Provider {
    pub fn parse(id: &str) -> AppResult<Self> {
        match id {
            "elevenlabs" => Ok(Self::Eleven),
            "stability" => Ok(Self::Stability),
            "ace-step" => Ok(Self::Ace),
            _ => Err("Chọn Eleven Music, Stable Audio hoặc ACE-Step.".into()),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Eleven => "elevenlabs",
            Self::Stability => "stability",
            Self::Ace => "ace-step",
        }
    }
}

pub fn ace_base(input: &str) -> AppResult<Url> {
    let base = Url::parse(input.trim()).map_err(|_| "Địa chỉ ACE-Step không hợp lệ.")?;
    let loopback = base.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if base.scheme() != "http"
        || !loopback
        || !base.username().is_empty()
        || base.password().is_some()
        || matches!(base.port(), Some(18089..=18091))
        || base.path() != "/"
        || base.query().is_some()
        || base.fragment().is_some()
    {
        return Err(
            "ACE-Step cần URL HTTP loopback riêng, không dùng cổng TTS 18089–18091.".into(),
        );
    }
    Ok(base)
}

pub struct Reference {
    pub name: String,
    pub bytes: Vec<u8>,
    pub wav: bool,
}

impl Reference {
    fn part(self) -> AppResult<Part> {
        let mime = if self.wav { "audio/wav" } else { "audio/mpeg" };
        Ok(Part::bytes(self.bytes)
            .file_name(self.name)
            .mime_str(mime)?)
    }
}

pub struct Request<'a> {
    pub prompt: &'a str,
    pub lyrics: &'a str,
    pub model: &'a str,
    pub seconds: i64,
    pub instrumental: bool,
    pub seed: Option<i64>,
    pub strength: f64,
    pub thinking: bool,
    pub reference: Option<Reference>,
}

impl Request<'_> {
    pub fn validate(&self, provider: Provider) -> AppResult<()> {
        let (max_prompt, min, max) = match provider {
            Provider::Eleven => (4_100, 3, 600),
            Provider::Stability => (10_000, 1, 380),
            Provider::Ace => (10_000, 10, 600),
        };
        if self.prompt.trim().is_empty() || self.prompt.encode_utf16().count() > max_prompt {
            return Err(format!("Mô tả nhạc cần từ 1 đến {max_prompt} ký tự.").into());
        }
        if !(min..=max).contains(&self.seconds) {
            return Err(format!("Dịch vụ nhận thời lượng {min}–{max} giây.").into());
        }
        if !(0.0..=1.0).contains(&self.strength)
            || self
                .seed
                .is_some_and(|seed| i32::try_from(seed).is_err() || seed < 0)
        {
            return Err("Mức biến đổi phải từ 0 đến 1; seed từ 0 đến 2147483647.".into());
        }
        if !self.lyrics.trim().is_empty() {
            if self.instrumental {
                return Err("Bỏ chọn Nhạc không lời trước khi nhập lời nhạc.".into());
            }
            if provider != Provider::Ace {
                return Err(
                    "Dịch vụ này không nhận lời nhạc riêng. Dùng mô tả hoặc chọn ACE-Step.".into(),
                );
            }
        }
        if provider == Provider::Eleven {
            if self.seed.is_some() || self.reference.is_some() {
                return Err("Eleven Music không nhận seed hoặc nhạc tham chiếu.".into());
            }
            if !matches!(self.model, "music_v1" | "music_v2" | "music_v2_5") {
                return Err(
                    "Model Eleven Music phải là music_v1, music_v2 hoặc music_v2_5.".into(),
                );
            }
        }
        if provider == Provider::Stability && self.model != "stable-audio-3" {
            return Err("Stable Audio hỗ trợ model stable-audio-3.".into());
        }
        Ok(())
    }
}

pub enum Submitted {
    Audio(Vec<u8>, Option<String>),
    Pending(String),
}

pub struct Session {
    route: GlobalHttp,
    provider: Provider,
    key: Option<Secret>,
    ace_base: Option<Url>,
}

impl Session {
    pub async fn connect(
        router: Arc<NetworkRouter>,
        secrets: SecretStore,
        provider: Provider,
        ace_base: Option<Url>,
        cancel: &Cancellation,
    ) -> AppResult<Self> {
        cancel.check()?;
        let key = tokio::task::spawn_blocking(move || -> AppResult<Option<Secret>> {
            let prefix = format!("{}#", provider.id());
            for info in secrets.list("ai")? {
                if info.status == "ok"
                    && (info.name == provider.id() || info.name.starts_with(&prefix))
                    && let Some(secret) = secrets.get("ai", &info.name)?
                    && !secret.as_str()?.is_empty()
                {
                    return Ok(Some(secret));
                }
            }
            Ok(None)
        })
        .await??;
        if key.is_none() && provider != Provider::Ace {
            return Err(format!("Nhập API key {} tại Cài đặt → API key.", provider.id()).into());
        }
        Ok(Self {
            route: router.acquire(cancel).await?,
            provider,
            key,
            ace_base,
        })
    }

    fn ace_url(&self, path: &str) -> AppResult<Url> {
        Ok(self
            .ace_base
            .as_ref()
            .ok_or("Thiếu địa chỉ ACE-Step.")?
            .join(path)?)
    }

    pub async fn submit(
        &self,
        request: Request<'_>,
        claim: impl FnOnce() -> AppResult<()>,
        cancel: &Cancellation,
    ) -> AppResult<Submitted> {
        request.validate(self.provider)?;
        let client = &self.route.client;
        let post = match self.provider {
            Provider::Eleven => client.post("https://api.elevenlabs.io/v1/music?output_format=mp3_44100_128")
                .json(&json!({"prompt":request.prompt, "model_id":request.model,
                    "music_length_ms":request.seconds * 1000, "force_instrumental":request.instrumental})),
            Provider::Stability => {
                let mut form = Form::new().text("prompt", request.prompt.to_owned())
                    .text("duration", request.seconds.to_string()).text("output_format", "mp3")
                    .text("model", request.model.to_owned());
                if let Some(seed) = request.seed { form = form.text("seed", seed.to_string()); }
                let kind = if let Some(reference) = request.reference {
                    form = form.text("strength", request.strength.to_string()).part("audio", reference.part()?);
                    "audio-to-audio"
                } else { "text-to-audio" };
                client.post(format!("{STABLE}/stable-audio/{kind}")).header("Accept", "audio/*").multipart(form)
            }
            Provider::Ace => {
                let lyrics = if request.instrumental { "[Instrumental]" } else { request.lyrics };
                let mut form = Form::new().text("prompt", request.prompt.to_owned()).text("lyrics", lyrics.to_owned())
                    .text("audio_duration", request.seconds.to_string()).text("batch_size", "1")
                    .text("audio_format", "mp3").text("thinking", request.thinking.to_string())
                    .text("use_random_seed", request.seed.is_none().to_string());
                if !request.model.is_empty() { form = form.text("model", request.model.to_owned()); }
                if let Some(seed) = request.seed { form = form.text("seed", seed.to_string()); }
                if let Some(reference) = request.reference {
                    form = form.text("task_type", "cover").text("audio_cover_strength", request.strength.to_string())
                        .part("src_audio", reference.part()?);
                }
                client.post(self.ace_url("release_task")?).multipart(form)
            }
        };
        cancel.check()?;
        claim()?;
        let audio = self.provider == Provider::Eleven;
        let limit = if self.provider == Provider::Ace {
            MAX_JSON
        } else {
            MAX_AUDIO
        };
        let (status, body, song_id) = self.send(post, limit, cancel).await?;
        if audio
            || self.provider == Provider::Stability
                && status == StatusCode::OK
                && body.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{')
        {
            return Ok(Submitted::Audio(body, song_id));
        }
        let value: Value = serde_json::from_slice(&body)?;
        let task = match self.provider {
            Provider::Stability => &value["id"],
            Provider::Ace => value.pointer("/data/task_id").unwrap_or(&value["task_id"]),
            Provider::Eleven => unreachable!(),
        };
        let id = task
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 512)
            .ok_or("Dịch vụ không trả mã tác vụ hợp lệ.")?;
        Ok(Submitted::Pending(id.to_owned()))
    }

    pub async fn poll(&self, id: &str, cancel: &Cancellation) -> AppResult<Vec<u8>> {
        let client = &self.route.client;
        let (request, limit, interval) = match self.provider {
            Provider::Eleven => return Err("Mở thư viện ElevenLabs để tải bài đã gửi.".into()),
            Provider::Stability => {
                let mut url = Url::parse(&format!("{STABLE}/results"))?;
                url.path_segments_mut()
                    .map_err(|_| "Đường dẫn Stable Audio không hợp lệ.")?
                    .push(id);
                (client.get(url).header("Accept", "audio/*"), MAX_AUDIO, 10)
            }
            Provider::Ace => (
                client
                    .post(self.ace_url("query_result")?)
                    .json(&json!({"task_id_list":[id]})),
                MAX_JSON,
                3,
            ),
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(45 * 60);
        loop {
            let (status, body, _) = self
                .send(
                    request
                        .try_clone()
                        .ok_or("Không tạo được yêu cầu kiểm tra tác vụ.")?,
                    limit,
                    cancel,
                )
                .await?;
            if self.provider == Provider::Stability {
                if status == StatusCode::OK {
                    return Ok(body);
                }
                if status != StatusCode::ACCEPTED {
                    return Err("Stable Audio trả trạng thái không hợp lệ.".into());
                }
            } else {
                let value: Value = serde_json::from_slice(&body)?;
                let item = value
                    .pointer("/data/0")
                    .ok_or("ACE-Step không tìm thấy tác vụ đã lưu.")?;
                match item["status"].as_i64() {
                    Some(0) => {}
                    Some(1) => {
                        let result: Value = serde_json::from_str(
                            item["result"]
                                .as_str()
                                .ok_or("ACE-Step thiếu kết quả audio.")?,
                        )?;
                        let file = result
                            .pointer("/0/file")
                            .and_then(Value::as_str)
                            .ok_or("ACE-Step thiếu URL audio.")?;
                        let url = self.ace_url(file)?;
                        if url.origin() != self.ace_url("")?.origin()
                            || url.path() != "/v1/audio"
                            || !url.username().is_empty()
                            || url.password().is_some()
                        {
                            return Err("ACE-Step trả URL audio ngoài máy chủ đã cấu hình.".into());
                        }
                        return Ok(self.send(client.get(url), MAX_AUDIO, cancel).await?.1);
                    }
                    Some(2) => return Err("ACE-Step báo tác vụ thất bại.".into()),
                    _ => return Err("ACE-Step trả trạng thái tác vụ không hợp lệ.".into()),
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err("Hết thời gian chờ. Chạy lại cùng thông số để tiếp tục tác vụ.".into());
            }
            tokio::select! {
                _ = cancel.cancelled() => return Err(Cancelled.into()),
                _ = tokio::time::sleep(Duration::from_secs(interval)) => {}
            }
        }
    }

    async fn send(
        &self,
        request: RequestBuilder,
        limit: usize,
        cancel: &Cancellation,
    ) -> AppResult<(StatusCode, Vec<u8>, Option<String>)> {
        let request = match &self.key {
            Some(key) if self.provider == Provider::Eleven => {
                request.header("xi-api-key", key.as_str()?)
            }
            Some(key) => request.bearer_auth(key.as_str()?),
            None => request,
        };
        self.route
            .run(
                async {
                    let seconds = if self.provider == Provider::Eleven {
                        240
                    } else {
                        120
                    };
                    let mut response = request
                        .timeout(Duration::from_secs(seconds))
                        .send()
                        .await
                        .map_err(|_| "Kết nối dịch vụ nhạc bị gián đoạn.")?;
                    let status = response.status();
                    if !status.is_success() {
                        return Err(map_error(self.provider.id(), status.as_u16(), "").into());
                    }
                    let limit = if status == StatusCode::ACCEPTED {
                        MAX_JSON
                    } else {
                        limit
                    };
                    let song_id = response
                        .headers()
                        .get("song-id")
                        .and_then(|id| id.to_str().ok())
                        .filter(|id| !id.is_empty() && id.len() <= 512)
                        .map(str::to_owned);
                    if response
                        .content_length()
                        .is_some_and(|size| size > limit as u64)
                    {
                        return Err("Kết quả nhạc vượt giới hạn dung lượng.".into());
                    }
                    let mut body = Vec::new();
                    while let Some(chunk) = response
                        .chunk()
                        .await
                        .map_err(|_| "Không tải hết kết quả nhạc.")?
                    {
                        if body.len().saturating_add(chunk.len()) > limit {
                            return Err("Kết quả nhạc vượt giới hạn dung lượng.".into());
                        }
                        body.extend_from_slice(&chunk);
                    }
                    Ok((status, body, song_id))
                },
                cancel,
            )
            .await
    }
}

pub async fn check(
    provider: Provider,
    base: Option<Url>,
    keys: Arc<ApiKeyPool>,
    router: Arc<NetworkRouter>,
    cancel: &Cancellation,
) -> AppResult<&'static str> {
    if provider != Provider::Ace {
        return if keys.has_key(provider.id(), cancel).await? {
            Ok("Đã có API key. Hạn mức và quyền tạo nhạc chưa được xác minh.")
        } else {
            Err("Nhập API key tại Cài đặt → API key.".into())
        };
    }
    let route = router.acquire(cancel).await?;
    let url = base.ok_or("Thiếu địa chỉ ACE-Step.")?.join("health")?;
    route
        .run(
            async {
                let response = route
                    .client
                    .get(url)
                    .timeout(Duration::from_secs(10))
                    .send()
                    .await
                    .map_err(|_| "Không kết nối được ACE-Step. Kiểm tra URL và API server.")?;
                if !response.status().is_success() {
                    return Err(format!("ACE-Step trả HTTP {}.", response.status()).into());
                }
                Ok("ACE-Step đang phản hồi.")
            },
            cancel,
        )
        .await
}
