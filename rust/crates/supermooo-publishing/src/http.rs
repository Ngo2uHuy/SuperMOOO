use crate::oauth_provider::OAuthProvider;
use chrono::{DateTime, Duration, Utc};
use reqwest::{
    Response, StatusCode,
    header::{HeaderMap, RETRY_AFTER},
};
use serde_json::Value;
use std::fmt;
use supermooo_core::AppResult;
use supermooo_infrastructure::cancellation::{Cancellation, Cancelled};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Auth,
    VerificationRequired,
    Permission,
    RateLimited,
    QuotaExceeded,
    Transient,
    Timeout,
    Policy,
    Validation,
    NotFound,
    BadResponse,
}

#[derive(Clone, Debug)]
pub struct PlatformError {
    pub provider: OAuthProvider,
    pub kind: ErrorKind,
    pub status: Option<u16>,
    pub code: Option<String>,
    pub retry_at: Option<DateTime<Utc>>,
}
impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self.kind {
            ErrorKind::Auth => {
                "từ chối token/thông tin OAuth; cần kết nối lại hoặc kiểm tra OAuth client"
            }
            ErrorKind::VerificationRequired => "yêu cầu bạn tự đăng nhập để xác minh tài khoản",
            ErrorKind::Permission => "chưa cấp đủ quyền cho thao tác này",
            ErrorKind::RateLimited => "yêu cầu chờ trước khi gọi lại",
            ErrorKind::QuotaExceeded => "đã hết quota hoặc giới hạn trong ngày",
            ErrorKind::Transient => "đang lỗi kết nối hoặc lỗi máy chủ tạm thời",
            ErrorKind::Timeout => "hết thời gian phản hồi",
            ErrorKind::Policy => "từ chối thao tác theo chính sách nền tảng",
            ErrorKind::Validation => "từ chối dữ liệu yêu cầu",
            ErrorKind::NotFound => "không tìm thấy tài nguyên yêu cầu",
            ErrorKind::BadResponse => "trả phản hồi không hợp lệ",
        };
        write!(f, "{} {message}", self.provider.name())?;
        if let Some(status) = self.status {
            write!(f, " (HTTP {status})")?;
        }
        if let Some(code) = &self.code {
            write!(f, " [{code}]")?;
        }
        Ok(())
    }
}
impl std::error::Error for PlatformError {}
impl PlatformError {
    pub fn network(provider: OAuthProvider, error: &reqwest::Error) -> Self {
        Self {
            provider,
            kind: if error.is_timeout() {
                ErrorKind::Timeout
            } else {
                ErrorKind::Transient
            },
            status: None,
            code: None,
            retry_at: None,
        }
    }
    pub fn bad_response(provider: OAuthProvider) -> Self {
        Self {
            provider,
            kind: ErrorKind::BadResponse,
            status: None,
            code: None,
            retry_at: None,
        }
    }
}

pub async fn request_json(
    request: reqwest::RequestBuilder,
    provider: OAuthProvider,
    maximum: usize,
    cancel: &Cancellation,
    context: Option<&crate::traffic::RequestContext>,
) -> AppResult<Value> {
    let call = async {
        if let Some(context) = context {
            context.consume_quota(cancel).await?;
        }
        let mut permit = context.map(|context| context.begin()).transpose()?;
        let response = match request.send().await {
            Ok(response) => {
                if let Some(permit) = permit.as_mut() {
                    permit.response(&response);
                }
                response
            }
            Err(error) => {
                if !cancel.is_cancelled()
                    && let Some(permit) = permit.as_mut()
                {
                    permit.network_failure();
                }
                return Err(PlatformError::network(provider, &error).into());
            }
        };
        let result = read_response(response, provider, maximum).await;
        if result.as_ref().is_err_and(|error| {
            error
                .downcast_ref::<PlatformError>()
                .is_some_and(|error| error.kind == ErrorKind::QuotaExceeded)
        }) && let Some(context) = context
        {
            context.mark_quota_exhausted(cancel).await?;
        }
        result
    };
    tokio::select! {biased;_=cancel.cancelled()=>Err(Cancelled.into()),result=call=>result}
}

pub async fn read_response(
    mut response: Response,
    provider: OAuthProvider,
    maximum: usize,
) -> AppResult<Value> {
    let status = response.status();
    let headers = response.headers().clone();
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| PlatformError::network(provider, &error))?
    {
        if body.len().saturating_add(chunk.len()) > maximum {
            if !status.is_success() {
                return Err(classify(provider, status, None, &headers).into());
            }
            return Err(PlatformError::bad_response(provider).into());
        }
        body.extend_from_slice(&chunk);
    }
    let json = if body.is_empty() {
        Ok(Value::Null)
    } else {
        serde_json::from_slice::<Value>(&body)
    };
    if !status.is_success() || json.as_ref().is_ok_and(has_error) {
        return Err(classify(provider, status, json.as_ref().ok(), &headers).into());
    }
    json.map_err(|_| PlatformError::bad_response(provider).into())
}

fn has_error(json: &Value) -> bool {
    match json.get("error") {
        None | Some(Value::Null) => false,
        Some(Value::String(error)) => !error.is_empty() && error != "ok",
        Some(Value::Object(error)) => error.get("code").and_then(Value::as_str) != Some("ok"),
        _ => true,
    }
}

fn classify(
    provider: OAuthProvider,
    status: StatusCode,
    json: Option<&Value>,
    headers: &HeaderMap,
) -> PlatformError {
    let http = status.as_u16();
    let root = json.and_then(|json| json.get("error"));
    let code = root
        .and_then(Value::as_str)
        .or_else(|| {
            root.and_then(|error| error.get("code"))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            root.and_then(|error| error.pointer("/errors/0/reason"))
                .and_then(Value::as_str)
        });
    let number = root
        .and_then(|error| error.get("code"))
        .and_then(Value::as_i64)
        .and_then(|number| i32::try_from(number).ok());
    let sub = root
        .and_then(|error| error.get("error_subcode"))
        .and_then(Value::as_i64)
        .and_then(|number| i32::try_from(number).ok());
    let fallback = || match http {
        401 => ErrorKind::Auth,
        403 => ErrorKind::Permission,
        404 => ErrorKind::NotFound,
        429 => ErrorKind::RateLimited,
        500.. => ErrorKind::Transient,
        400 => ErrorKind::Validation,
        _ => ErrorKind::BadResponse,
    };
    let kind = match provider {
        OAuthProvider::Google => match code {
            Some("invalid_grant" | "invalid_client" | "unauthorized_client" | "authError") => {
                ErrorKind::Auth
            }
            Some("quotaExceeded" | "dailyLimitExceeded") => ErrorKind::QuotaExceeded,
            Some("rateLimitExceeded" | "userRateLimitExceeded") => ErrorKind::RateLimited,
            Some("insufficientPermissions" | "forbidden") => ErrorKind::Permission,
            _ if http == 403 => ErrorKind::Auth,
            _ => fallback(),
        },
        OAuthProvider::Meta => match number {
            _ if matches!(sub, Some(459 | 464)) => ErrorKind::VerificationRequired,
            Some(190 | 102) => ErrorKind::Auth,
            Some(4 | 17 | 32 | 613 | 341 | 80001 | 80002) => ErrorKind::RateLimited,
            Some(368) => ErrorKind::Policy,
            Some(9) if sub == Some(2207042) => ErrorKind::QuotaExceeded,
            Some(10 | 200..=299) => ErrorKind::Permission,
            Some(506) => ErrorKind::Validation,
            Some(100) if sub == Some(33) => ErrorKind::NotFound,
            Some(1 | 2) => ErrorKind::Transient,
            _ if root
                .and_then(|error| error.get("is_transient"))
                .and_then(Value::as_bool)
                == Some(true) =>
            {
                ErrorKind::Transient
            }
            Some(100) => ErrorKind::Validation,
            _ => fallback(),
        },
        OAuthProvider::TikTok => match code {
            Some(
                "invalid_grant"
                | "invalid_client"
                | "unauthorized_client"
                | "access_denied"
                | "invalid_request"
                | "access_token_invalid",
            ) => ErrorKind::Auth,
            Some(
                "scope_not_authorized"
                | "token_not_authorized_for_specified_publish_id"
                | "url_ownership_unverified",
            ) => ErrorKind::Permission,
            Some("rate_limit_exceeded") => ErrorKind::RateLimited,
            Some(
                "spam_risk_too_many_posts"
                | "spam_risk_too_many_pending_share"
                | "reached_active_user_cap",
            ) => ErrorKind::QuotaExceeded,
            Some(
                "spam_risk_user_banned_from_posting"
                | "unaudited_client_can_only_post_to_private_accounts"
                | "spam_risk"
                | "spam_risk_text",
            ) => ErrorKind::Policy,
            Some("privacy_level_option_mismatch" | "invalid_param" | "invalid_params") => {
                ErrorKind::Validation
            }
            Some("invalid_publish_id") => ErrorKind::NotFound,
            Some("internal_error") => ErrorKind::Transient,
            _ => fallback(),
        },
    };
    let safe_code = if provider == OAuthProvider::Meta {
        number.map(|number| sub.map_or_else(|| number.to_string(), |sub| format!("{number}/{sub}")))
    } else {
        code.filter(|code| {
            matches!(
                *code,
                "invalid_grant"
                    | "invalid_client"
                    | "unauthorized_client"
                    | "authError"
                    | "quotaExceeded"
                    | "dailyLimitExceeded"
                    | "rateLimitExceeded"
                    | "userRateLimitExceeded"
                    | "insufficientPermissions"
                    | "forbidden"
                    | "invalid_token"
                    | "access_denied"
                    | "invalid_request"
                    | "access_token_invalid"
                    | "scope_not_authorized"
                    | "token_not_authorized_for_specified_publish_id"
                    | "url_ownership_unverified"
                    | "rate_limit_exceeded"
                    | "spam_risk_too_many_posts"
                    | "spam_risk_too_many_pending_share"
                    | "reached_active_user_cap"
                    | "spam_risk_user_banned_from_posting"
                    | "unaudited_client_can_only_post_to_private_accounts"
                    | "spam_risk"
                    | "spam_risk_text"
                    | "privacy_level_option_mismatch"
                    | "invalid_param"
                    | "invalid_params"
                    | "invalid_publish_id"
                    | "internal_error"
            )
        })
        .map(str::to_owned)
    };
    let retry_at = retry_after(headers).or_else(|| match (provider, kind) {
        (OAuthProvider::TikTok, ErrorKind::RateLimited) => Some(Utc::now() + Duration::minutes(1)),
        (OAuthProvider::TikTok, ErrorKind::QuotaExceeded) => Some(Utc::now() + Duration::hours(24)),
        (OAuthProvider::Meta, ErrorKind::RateLimited) => {
            meta_regain_access(headers).or_else(|| Some(Utc::now() + Duration::minutes(15)))
        }
        (OAuthProvider::Meta, ErrorKind::QuotaExceeded) => Some(Utc::now() + Duration::hours(1)),
        _ => None,
    });
    PlatformError {
        provider,
        kind,
        status: Some(http),
        code: safe_code,
        retry_at,
    }
}

fn meta_regain_access(headers: &HeaderMap) -> Option<DateTime<Utc>> {
    let mut minutes = 0_i64;
    for value in headers.get_all("X-Business-Use-Case-Usage") {
        let value = value.to_str().ok().filter(|value| value.len() <= 16_384);
        let Some(root) = value.and_then(|value| serde_json::from_str::<Value>(value).ok()) else {
            continue;
        };
        if let Some(object) = root.as_object() {
            for entries in object.values().filter_map(Value::as_array) {
                for entry in entries {
                    if let Some(value) = entry.get("estimated_time_to_regain_access") {
                        minutes = minutes.max(
                            value
                                .as_i64()
                                .or_else(|| {
                                    value.as_str().and_then(|value| value.parse::<i64>().ok())
                                })
                                .unwrap_or(0),
                        );
                    }
                }
            }
        }
    }
    if minutes <= 0 {
        return None;
    }
    Utc::now().checked_add_signed(Duration::try_minutes(minutes)?)
}

pub fn retry_after(headers: &HeaderMap) -> Option<DateTime<Utc>> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Utc::now() + Duration::seconds(seconds.min(86_400) as i64));
    }
    let now = Utc::now();
    DateTime::parse_from_rfc2822(value).ok().map(|value| {
        value
            .with_timezone(&Utc)
            .max(now)
            .min(now + Duration::hours(24))
    })
}
