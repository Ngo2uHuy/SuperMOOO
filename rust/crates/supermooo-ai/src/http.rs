use crate::error::{ProviderError, ProviderErrorKind};
use reqwest::{
    Method,
    header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue},
};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use supermooo_core::AppResult;
use supermooo_infrastructure::{
    cancellation::{Cancellation, Cancelled},
    network::router::NetworkRouter,
};

pub struct AiRequest {
    pub method: Method,
    pub url: String,
    pub headers: HeaderMap,
    pub body: Option<Value>,
}
impl AiRequest {
    pub fn json(method: Method, url: impl Into<String>, body: Option<Value>) -> Self {
        Self {
            method,
            url: url.into(),
            headers: HeaderMap::new(),
            body,
        }
    }
    pub fn secret_header(mut self, name: HeaderName, value: &str) -> AppResult<Self> {
        let mut value = HeaderValue::from_str(value)
            .map_err(|_| "Thông tin xác thực chứa ký tự không hợp lệ.")?;
        value.set_sensitive(true);
        self.headers.insert(name, value);
        Ok(self)
    }
    pub fn bearer(self, value: &str) -> AppResult<Self> {
        self.secret_header(AUTHORIZATION, &format!("Bearer {value}"))
    }
}
pub struct AiHttp {
    router: Arc<NetworkRouter>,
}
impl AiHttp {
    pub fn new(router: Arc<NetworkRouter>) -> Arc<Self> {
        Arc::new(Self { router })
    }
    pub async fn send(
        &self,
        provider: &str,
        request: AiRequest,
        timeout: Duration,
        maximum: usize,
        cancel: &Cancellation,
    ) -> AppResult<Vec<u8>> {
        self.send_request(provider, request, None, (timeout, maximum), cancel)
            .await
    }
    pub(crate) async fn send_multipart(
        &self,
        provider: &str,
        request: AiRequest,
        form: reqwest::multipart::Form,
        timeout: Duration,
        cancel: &Cancellation,
    ) -> AppResult<Vec<u8>> {
        self.send_request(provider, request, Some(form), (timeout, 8_388_608), cancel)
            .await
    }
    async fn send_request(
        &self,
        provider: &str,
        request: AiRequest,
        form: Option<reqwest::multipart::Form>,
        (timeout, maximum): (Duration, usize),
        cancel: &Cancellation,
    ) -> AppResult<Vec<u8>> {
        let url = reqwest::Url::parse(&request.url).map_err(|_| {
            ProviderError::new(
                provider,
                ProviderErrorKind::BadResponse,
                "Địa chỉ dịch vụ AI không hợp lệ.",
            )
        })?;
        if !matches!(url.scheme(), "https" | "http")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(ProviderError::new(
                provider,
                ProviderErrorKind::BadResponse,
                "Chỉ hỗ trợ URL AI HTTP/HTTPS không chứa tài khoản trong địa chỉ.",
            )
            .into());
        }
        let run = async {
            let route = self.router.acquire(cancel).await?;
            let mut builder = route
                .client
                .request(request.method, url)
                .headers(request.headers)
                .timeout(timeout);
            if let Some(body) = request.body {
                builder = builder.json(&body);
            }
            if let Some(form) = form {
                builder = builder.multipart(form);
            }
            let call = async {
                let mut response = builder
                    .send()
                    .await
                    .map_err(|error| network(provider, &error, timeout))?;
                let status = response.status();
                let limit = if status.is_success() { maximum } else { 65_536 };
                let mut bytes = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|error| network(provider, &error, timeout))?
                {
                    if bytes.len().saturating_add(chunk.len()) > limit {
                        return Err(ProviderError::new(
                            provider,
                            ProviderErrorKind::BadResponse,
                            "Kết quả vượt giới hạn dung lượng.",
                        )
                        .into());
                    }
                    bytes.extend_from_slice(&chunk);
                }
                if !status.is_success() {
                    return Err(map_error(
                        provider,
                        status.as_u16(),
                        &String::from_utf8_lossy(&bytes),
                    )
                    .into());
                }
                Ok(bytes)
            };
            route.run(call, cancel).await
        };
        tokio::select! {biased;_=cancel.cancelled()=>Err(Cancelled.into()),result=tokio::time::timeout(timeout,run)=>result.unwrap_or_else(|_|Err(ProviderError::new(provider,ProviderErrorKind::Timeout,format!("Dịch vụ {provider} quá thời gian ({}s); tác vụ chưa được tự động gửi lại.",timeout.as_secs())).into()))}
    }
    pub async fn json(
        &self,
        provider: &str,
        request: AiRequest,
        timeout: Duration,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let bytes = self
            .send(provider, request, timeout, 8_388_608, cancel)
            .await?;
        serde_json::from_slice(&bytes).map_err(|_| {
            ProviderError::new(
                provider,
                ProviderErrorKind::BadResponse,
                format!("{provider} không trả JSON hợp lệ."),
            )
            .into()
        })
    }
}
fn network(provider: &str, error: &reqwest::Error, timeout: Duration) -> ProviderError {
    if error.is_timeout() {
        ProviderError::new(
            provider,
            ProviderErrorKind::Timeout,
            format!(
                "Dịch vụ {provider} quá thời gian ({}s); tác vụ chưa được tự động gửi lại.",
                timeout.as_secs()
            ),
        )
    } else {
        ProviderError::new(
            provider,
            ProviderErrorKind::Network,
            format!(
                "Không kết nối được {provider}. Kiểm tra mạng/proxy; tác vụ chưa được tự động gửi lại."
            ),
        )
    }
}
pub fn map_error(provider: &str, status: u16, body: &str) -> ProviderError {
    use ProviderErrorKind::*;
    let (kind, message) = match status {
        400 if is_key_error(body) => (
            KeyInvalid,
            format!(
                "API key {provider} không hợp lệ hoặc đã hết hạn; nhập lại tại Cài đặt → API key."
            ),
        ),
        400 => (
            BadResponse,
            format!("{provider} từ chối yêu cầu (HTTP 400); kiểm tra model và tham số."),
        ),
        401 => (
            KeyInvalid,
            format!("API key {provider} không hợp lệ (HTTP 401)."),
        ),
        402 => (
            QuotaExceeded,
            format!("Tài khoản {provider} hết số dư (HTTP 402)."),
        ),
        403 => (
            Forbidden,
            format!(
                "{provider} từ chối quyền truy cập (HTTP 403): thiếu quyền hoặc model chưa được cấp."
            ),
        ),
        404 => (
            BadResponse,
            format!(
                "{provider}: model hoặc endpoint không tồn tại (HTTP 404); chọn model khác ở Cài đặt → Model AI."
            ),
        ),
        429 if ["quota", "billing", "insufficient", "exhausted"]
            .iter()
            .any(|word| body.to_ascii_lowercase().contains(word)) =>
        {
            (QuotaExceeded, format!("{provider} hết hạn mức (HTTP 429)."))
        }
        429 => (
            RateLimited,
            format!("{provider} giới hạn tốc độ (HTTP 429); chờ rồi thử lại."),
        ),
        500..=u16::MAX => (Network, format!("{provider} đang lỗi (HTTP {status}).")),
        _ => (BadResponse, format!("{provider} trả HTTP {status}.")),
    };
    ProviderError::new(provider, kind, message)
}
fn is_key_error(body: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    let root = if let Some(array) = value.as_array() {
        array.first().unwrap_or(&value)
    } else {
        &value
    };
    let error = root
        .get("error")
        .filter(|error| error.is_object())
        .unwrap_or(root);
    let known = [
        "API_KEY_INVALID",
        "API_KEY_EXPIRED",
        "INVALID_API_KEY",
        "EXPIRED_API_KEY",
    ];
    let mut reasons = vec![error.get("reason"), error.get("code")];
    if let Some(details) = error.get("details").and_then(Value::as_array) {
        reasons.extend(details.iter().map(|detail| detail.get("reason")));
    }
    if reasons
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|reason| known.contains(&reason.to_ascii_uppercase().as_str()))
    {
        return true;
    }
    let Some(message) = error.get("message").and_then(Value::as_str) else {
        return false;
    };
    let normalized = message.to_ascii_lowercase();
    let mut words = Vec::new();
    for word in normalized
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        if word == "apikey" {
            words.extend(["api", "key"]);
        } else {
            words.push(word);
        }
    }
    words.windows(3).any(|parts| {
        matches!(
            parts,
            ["invalid" | "expired" | "incorrect", "api", "key"]
                | ["api", "key", "invalid" | "expired"]
        )
    }) || words.windows(4).any(|parts| {
        matches!(
            parts,
            ["api", "key", "is", "invalid" | "expired"] | ["api", "key", "not", "valid"]
        )
    })
}
