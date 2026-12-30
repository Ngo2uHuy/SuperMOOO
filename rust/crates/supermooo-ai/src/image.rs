use crate::{
    error::{ProviderError, ProviderErrorKind},
    http::{AiHttp, AiRequest},
    keys::ApiKeyPool,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::Method;
use std::sync::Arc;
use std::time::Duration;
use supermooo_core::AppResult;
use supermooo_infrastructure::{cancellation::Cancellation, network::router::NetworkRouter};

pub struct ImageRequest {
    pub base_url: String,
    pub model: String,
    pub prompt: String,
    pub width: i32,
    pub height: i32,
    pub seed: Option<u32>,
}

static POLLINATIONS_LAST_START: tokio::sync::Mutex<Option<tokio::time::Instant>> =
    tokio::sync::Mutex::const_new(None);

pub async fn pollinations(
    keys: Arc<ApiKeyPool>,
    router: Arc<NetworkRouter>,
    request: ImageRequest,
    interval_seconds: u64,
    cancel: &Cancellation,
) -> AppResult<Vec<u8>> {
    use supermooo_infrastructure::cancellation::Cancelled;
    use tokio::time::{Instant, sleep_until};
    let prompt: String = request.prompt.trim().chars().take(1500).collect();
    if prompt.is_empty() {
        return Err("Prompt ảnh trống.".into());
    }
    let mut url = reqwest::Url::parse("https://image.pollinations.ai/prompt")
        .map_err(|_| "URL Pollinations không hợp lệ.")?;
    url.path_segments_mut()
        .map_err(|_| "Không tạo được URL Pollinations.")?
        .push(&prompt);
    url.query_pairs_mut()
        .append_pair("width", &request.width.clamp(256, 2048).to_string())
        .append_pair("height", &request.height.clamp(256, 2048).to_string())
        .append_pair("nologo", "true")
        .append_pair("model", &request.model);
    if let Some(seed) = request.seed {
        url.query_pairs_mut().append_pair("seed", &seed.to_string());
    }
    let http = AiHttp::new(router);
    let interval = Duration::from_secs(if keys.has_key("pollinations", cancel).await? {
        interval_seconds.clamp(1, 3600)
    } else {
        45
    });
    let mut lane = tokio::select! {
        _ = cancel.cancelled() => return Err(Cancelled.into()),
        lane = POLLINATIONS_LAST_START.lock() => lane,
    };
    let mut retries = 3;
    loop {
        if let Some(start) = *lane {
            tokio::select! {
                _ = cancel.cancelled() => return Err(Cancelled.into()),
                _ = sleep_until(start + interval) => {}
            }
        }
        *lane = Some(Instant::now());
        let result = keys
            .execute("pollinations", true, cancel, |key| {
                let http = http.clone();
                let url = url.clone();
                async move {
                    let mut request = AiRequest::json(Method::GET, url, None);
                    if let Some(key) = key {
                        request = request.bearer(key.as_str()?)?;
                    }
                    http.send(
                        "pollinations",
                        request,
                        Duration::from_secs(180),
                        32 * 1024 * 1024,
                        cancel,
                    )
                    .await
                }
            })
            .await;
        if retries == 0
            || !result
                .as_ref()
                .err()
                .and_then(|error| error.downcast_ref::<ProviderError>())
                .is_some_and(|error| {
                    matches!(
                        error.kind,
                        ProviderErrorKind::RateLimited | ProviderErrorKind::QuotaExceeded
                    )
                })
        {
            return result;
        }
        retries -= 1;
    }
}

pub async fn sdwebui(
    router: Arc<NetworkRouter>,
    request: ImageRequest,
    cancel: &Cancellation,
) -> AppResult<Vec<u8>> {
    let endpoint = format!(
        "{}/sdapi/v1/txt2img",
        request.base_url.trim_end_matches('/')
    );
    let scale = (1024.0 / f64::from(request.width.max(request.height))).min(1.0);
    let round = |pixels| ((f64::from(pixels) * scale / 64.0).round_ties_even() as u32).max(1) * 64;
    let mut body = serde_json::json!({
        "prompt":request.prompt, "negative_prompt":"text, watermark, blurry, photo, realistic, 3d",
        "width":round(request.width), "height":round(request.height), "steps":25,
        "seed":request.seed.map_or(-1, i64::from)
    });
    if !request.model.trim().is_empty() {
        body["override_settings"] = serde_json::json!({"sd_model_checkpoint":request.model});
    }
    let bytes = AiHttp::new(router)
        .send(
            "sdwebui",
            AiRequest::json(Method::POST, endpoint, Some(body)),
            Duration::from_secs(600),
            32 * 1024 * 1024,
            cancel,
        )
        .await?;
    let json: serde_json::Value = serde_json::from_slice(&bytes)?;
    let data = json
        .pointer("/images/0")
        .and_then(serde_json::Value::as_str)
        .ok_or("Stable Diffusion WebUI không trả ảnh.")?;
    Ok(STANDARD.decode(data)?)
}

pub async fn openai(
    keys: Arc<ApiKeyPool>,
    router: Arc<NetworkRouter>,
    request: ImageRequest,
    cancel: &Cancellation,
) -> AppResult<Vec<u8>> {
    let http = AiHttp::new(router);
    let endpoint = format!(
        "{}/images/generations",
        request.base_url.trim_end_matches('/')
    );
    keys.execute("openai", false, cancel, move |key| {
        let http = http.clone();
        let endpoint = endpoint.clone();
        let model = request.model.clone();
        let prompt = request.prompt.clone();
        let width = request.width;
        let height = request.height;
        async move {
            let key = key.ok_or("Thiếu API key OpenAI.")?;
            let request = AiRequest::json(
                Method::POST,
                endpoint,
                Some(serde_json::json!({
                    "model": model,
                    "prompt": prompt,
                    "n": 1,
                    "size": pick_size(&model, width, height),
                })),
            )
            .bearer(key.as_str()?)?;
            let value = http
                .json("openai", request, Duration::from_secs(240), cancel)
                .await?;
            if let Some(data) = value
                .pointer("/data/0/b64_json")
                .and_then(serde_json::Value::as_str)
            {
                return STANDARD
                    .decode(data)
                    .map_err(|_| "OpenAI trả ảnh base64 không hợp lệ.".into());
            }
            let url = value
                .pointer("/data/0/url")
                .and_then(serde_json::Value::as_str)
                .ok_or("OpenAI không trả URL ảnh.")?;
            http.send(
                "openai",
                AiRequest::json(Method::GET, url, None),
                Duration::from_secs(120),
                32 * 1024 * 1024,
                cancel,
            )
            .await
        }
    })
    .await
}

pub async fn gemini(
    keys: Arc<ApiKeyPool>,
    router: Arc<NetworkRouter>,
    request: ImageRequest,
    cancel: &Cancellation,
) -> AppResult<Vec<u8>> {
    let http = AiHttp::new(router);
    let endpoint = format!(
        "{}/models/{}:generateContent",
        request.base_url.trim_end_matches('/'),
        request.model
    );
    let aspect = if request.width as f64 / request.height as f64 > 1.2 {
        "16:9"
    } else if request.width as f64 / (request.height as f64) < 0.83 {
        "9:16"
    } else {
        "1:1"
    };
    keys.execute("gemini", false, cancel, move |key| {
        let http = http.clone();
        let endpoint = endpoint.clone();
        let prompt = request.prompt.clone();
        async move {
            let key = key.ok_or("Thiếu API key Gemini.")?;
            let mut url = reqwest::Url::parse(&endpoint).map_err(|_| "URL Gemini không hợp lệ.")?;
            url.query_pairs_mut().append_pair("key", key.as_str()?);
            let request = AiRequest::json(
                Method::POST,
                url,
                Some(serde_json::json!({
                    "contents": [{"parts": [{"text": prompt}]}],
                    "generationConfig": {"responseModalities": ["IMAGE"], "imageConfig": {"aspectRatio": aspect}}
                })),
            );
            let value = http
                .json("gemini", request, Duration::from_secs(240), cancel)
                .await?;
            let data = value
                .pointer("/candidates/0/content/parts")
                .and_then(serde_json::Value::as_array)
                .and_then(|parts| {
                    parts.iter().find_map(|part| {
                        part.pointer("/inlineData/data")
                            .and_then(serde_json::Value::as_str)
                    })
                })
                .ok_or("Gemini không trả dữ liệu ảnh.")?;
            STANDARD
                .decode(data)
                .map_err(|_| "Gemini trả ảnh base64 không hợp lệ.".into())
        }
    })
    .await
}

fn pick_size(model: &str, width: i32, height: i32) -> &'static str {
    if model.to_ascii_lowercase().contains("dall-e-2") {
        return "1024x1024";
    }
    if width as f64 / height as f64 > 1.2 {
        "1536x1024"
    } else if width as f64 / (height as f64) < 0.83 {
        "1024x1536"
    } else {
        "1024x1024"
    }
}
