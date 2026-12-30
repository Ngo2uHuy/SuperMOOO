use crate::{connections::read_publish_settings, oauth_connect::connection_mode};
use reqwest::header::{COOKIE, HeaderValue, USER_AGENT};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use std::{
    borrow::Cow,
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
};
use supermooo_core::{AppResult, publishing::ConnectionMode};
use supermooo_data::{Database, secrets::SecretStore};
use supermooo_infrastructure::{cancellation::Cancellation, network::account_route::AccountRoutes};

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredPlatform<'a> {
    Number(u8),
    Name(#[serde(borrow)] Cow<'a, str>),
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StoredSession<'a> {
    #[serde(alias = "platform", borrow)]
    platform: StoredPlatform<'a>,
    #[serde(default, alias = "userAgent", borrow)]
    user_agent: Cow<'a, str>,
    #[serde(alias = "cookies", borrow)]
    cookies: Vec<StoredCookie<'a>>,
}

#[derive(Deserialize)]
struct StoredCookie<'a> {
    #[serde(alias = "Name", borrow)]
    name: Cow<'a, str>,
    #[serde(alias = "Value", borrow)]
    value: Cow<'a, str>,
    #[serde(alias = "Domain", borrow)]
    domain: Cow<'a, str>,
    #[serde(alias = "Path", borrow)]
    path: Cow<'a, str>,
    #[serde(alias = "Expires")]
    expires: f64,
}

struct SessionRequest {
    url: &'static str,
    cookies: HeaderValue,
    user_agent: HeaderValue,
}

pub async fn check_http(
    database: &Database,
    routes: &Arc<AccountRoutes>,
    id: &str,
    cancel: &Cancellation,
) -> AppResult<String> {
    cancel.check()?;
    let database = database.clone();
    let account = id.to_owned();
    let request = tokio::task::spawn_blocking(move || load(&database, &account)).await??;
    let route = routes.acquire(id, cancel).await?;
    let result = route.run(async {
        route.reverify(cancel).await?;
        let response = route
            .client
            .get(request.url)
            .header(COOKIE, request.cookies)
            .header(USER_AGENT, request.user_agent)
            .send()
            .await
            .map_err(|_| "Không nhận được phản hồi HTTP qua tuyến của tài khoản.")?;
        let status = response.status().as_u16();
        Ok(match status {
            401 | 403 => "Nền tảng từ chối phiên HTTP. Hãy đăng nhập hoặc xác minh lại.".into(),
            429 => "Nền tảng đang giới hạn tốc độ. Hãy chờ trước khi kiểm tra lại.".into(),
            300..=399 => "Nền tảng yêu cầu chuyển hướng. Chưa xác nhận phiên đăng nhập.".into(),
            200..=299 => "Đã nhận phản hồi qua tuyến của tài khoản. Chưa xác nhận đăng nhập hay quyền đăng bài.".into(),
            _ => format!("Kiểm tra phiên trả HTTP {status}. Chưa xác nhận phiên đăng nhập."),
        })
    }, cancel).await;
    match (result, route.release().await) {
        (Ok(message), Ok(())) => Ok(message),
        (Ok(message), Err(error)) => {
            Err(format!("{message} Chưa khôi phục được tuyến mạng: {error}").into())
        }
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(cleanup)) => {
            Err(format!("{error} Chưa khôi phục được tuyến mạng: {cleanup}").into())
        }
    }
}

pub async fn capture(
    database: &Database,
    profile: &Path,
    connection_id: &str,
    platform: &str,
    started: SystemTime,
    cancel: &Cancellation,
) -> AppResult<String> {
    cancel.check()?;
    let (code, base) = match platform {
        "YouTube" => (0, "youtube.com"),
        "Facebook" => (1, "facebook.com"),
        "TikTok" => (3, "tiktok.com"),
        _ => return Err("Nền tảng này chưa hỗ trợ phiên web.".into()),
    };
    let site_url = home_url(platform)?;
    let marker_path = profile.join("DevToolsActivePort");
    let marker_metadata = tokio::fs::symlink_metadata(&marker_path)
        .await
        .map_err(|_| "Hồ sơ trình duyệt chưa mở kênh DevTools.")?;
    if !marker_metadata.is_file()
        || marker_metadata.modified()? < started
        || marker_metadata.len() > 512
    {
        return Err("Kênh DevTools không thuộc cửa sổ vừa mở. Đóng và mở lại hồ sơ.".into());
    }
    let marker = tokio::fs::read_to_string(marker_path).await?;
    let mut marker = marker.lines();
    let port = marker
        .next()
        .and_then(|line| line.trim().parse::<u16>().ok())
        .filter(|port| *port != 0)
        .ok_or("Hồ sơ trình duyệt chưa mở kênh DevTools.")?;
    let browser_path = marker
        .next()
        .filter(|line| line.starts_with("/devtools/browser/"))
        .ok_or("Kênh DevTools thiếu mã phiên của hồ sơ.")?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(4))
        .build()?;
    let version: serde_json::Value = client
        .get(format!("http://127.0.0.1:{port}/json/version"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let expected = format!("ws://127.0.0.1:{port}{browser_path}");
    if version["webSocketDebuggerUrl"].as_str() != Some(expected.as_str()) {
        return Err("Kênh DevTools không thuộc hồ sơ vừa mở.".into());
    }
    let user_agent = version["User-Agent"]
        .as_str()
        .filter(|value| {
            !value.is_empty() && value.len() <= 512 && HeaderValue::from_str(value).is_ok()
        })
        .ok_or("Không tìm thấy thông tin trình duyệt hợp lệ.")?;
    let targets: Vec<serde_json::Value> = client
        .get(format!("http://127.0.0.1:{port}/json/list"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let page = targets
        .iter()
        .find(|target| {
            target["type"] == "page"
                && target["url"]
                    .as_str()
                    .and_then(|url| reqwest::Url::parse(url).ok())
                    .is_some_and(|url| {
                        url.scheme() == "https"
                            && url
                                .host_str()
                                .is_some_and(|host| domain_matches(host, base))
                    })
        })
        .and_then(|target| target["id"].as_str())
        .filter(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
        .ok_or("Không tìm thấy trang tài khoản trong hồ sơ trình duyệt.")?;
    let page_id = page.to_owned();
    cancel.check()?;
    let cookies = tokio::task::spawn_blocking(move || {
        #[cfg(windows)]
        {
            supermooo_infrastructure::read_site_cookies(port, &page_id, site_url)
        }
        #[cfg(not(windows))]
        {
            let _ = (port, page_id, site_url);
            Err("Capture phiên web chỉ hỗ trợ Windows.".into())
        }
    })
    .await??;
    let now = chrono::Utc::now().timestamp() as f64;
    let mut saved = Vec::new();
    for cookie in cookies {
        let name = cookie["name"].as_str().unwrap_or_default();
        let value = cookie["value"].as_str().unwrap_or_default();
        let domain = cookie["domain"].as_str().unwrap_or_default();
        let path = cookie["path"].as_str().unwrap_or("/");
        let expires = cookie["expires"].as_f64().unwrap_or(0.0);
        if name.is_empty()
            || name.len() > 512
            || value.is_empty()
            || value.len() > 64 * 1024
            || domain.len() > 255
            || path != "/"
            || [name, value, domain, path]
                .iter()
                .any(|text| text.chars().any(char::is_control))
            || (expires > 0.0 && expires <= now)
            || !domain_matches(domain.trim_start_matches('.'), base)
        {
            continue;
        }
        saved.push(serde_json::json!({
            "name": name,
            "value": value,
            "domain": domain,
            "path": path,
            "expires": expires,
            "secure": cookie["secure"].as_bool().unwrap_or_default(),
            "httpOnly": cookie["httpOnly"].as_bool().unwrap_or_default(),
            "sameSite": cookie["sameSite"].as_str().unwrap_or("Lax"),
        }));
    }
    let has = |name: &str| saved.iter().any(|cookie| cookie["name"] == name);
    let logged_in = match code {
        0 => has("SAPISID") || has("__Secure-3PAPISID"),
        1 => has("c_user") && has("xs"),
        _ => has("sessionid") || has("sessionid_ss"),
    };
    if !logged_in {
        return Err(
            "Không tìm thấy cookie đăng nhập còn hạn. Hãy đăng nhập trong hồ sơ rồi thử lại."
                .into(),
        );
    }
    let stored = serde_json::json!({
        "Platform": code,
        "UserAgent": user_agent,
        "Cookies": saved,
        "SessionFields": {},
        "SavedUtc": chrono::Utc::now(),
    });
    cancel.check()?;
    let mut connection = database.open()?;
    let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mode = connection_mode(&read_publish_settings(&tx)?, connection_id)?;
    let same_platform: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pub_connections WHERE id=?1 AND platform=?2)",
        rusqlite::params![connection_id, platform],
        |row| row.get(0),
    )?;
    if mode != ConnectionMode::WebSession || !same_platform {
        return Err("Tài khoản đã đổi trong lúc lưu phiên. Hãy mở lại hồ sơ.".into());
    }
    SecretStore::set_in_transaction(
        &tx,
        &format!("web-session:{connection_id}"),
        "cookies",
        &serde_json::to_string(&stored)?,
        "ready",
    )?;
    tx.commit()?;
    Ok("Đã lưu phiên web mã hóa từ hồ sơ trình duyệt.".into())
}

pub fn home_url(platform: &str) -> AppResult<&'static str> {
    Ok(match platform {
        "YouTube" => "https://studio.youtube.com/",
        "Facebook" => "https://www.facebook.com/",
        "TikTok" => "https://www.tiktok.com/",
        _ => return Err("Nền tảng này chưa hỗ trợ phiên web.".into()),
    })
}

fn load(database: &Database, id: &str) -> AppResult<SessionRequest> {
    let connection = database.open_read_only()?;
    if connection_mode(&read_publish_settings(&connection)?, id)? != ConnectionMode::WebSession {
        return Err("Hãy chọn phương án Phiên web trước khi kiểm tra phiên HTTP.".into());
    }
    let platform: String = connection
        .query_row(
            "SELECT platform FROM pub_connections WHERE id=?1",
            [id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or("Không tìm thấy tài khoản.")?;
    let (code, base, host, url) = match platform.as_str() {
        "YouTube" => (
            0,
            "youtube.com",
            "studio.youtube.com",
            "https://studio.youtube.com/",
        ),
        "Facebook" => (
            1,
            "facebook.com",
            "www.facebook.com",
            "https://www.facebook.com/",
        ),
        "TikTok" => (3, "tiktok.com", "www.tiktok.com", "https://www.tiktok.com/"),
        _ => return Err("Nền tảng này chưa hỗ trợ phiên web.".into()),
    };
    let raw = SecretStore::new(database.clone())
        .get(&format!("web-session:{id}"), "cookies")?
        .ok_or("Tài khoản chưa có phiên web đã lưu.")?;
    let mut session: StoredSession<'_> = serde_json::from_str(raw.as_str()?)
        .map_err(|_| "Không đọc được phiên web đã lưu. Hãy đăng nhập lại.")?;
    let same_platform = match &session.platform {
        StoredPlatform::Number(value) => *value == code,
        StoredPlatform::Name(value) => value.eq_ignore_ascii_case(&platform),
    };
    if !same_platform {
        return Err("Phiên web đã lưu thuộc nền tảng khác. Hãy đăng nhập lại.".into());
    }

    let now = chrono::Utc::now().timestamp() as f64;
    session.cookies.retain(|cookie| {
        cookie.expires.is_finite()
            && (cookie.expires <= 0.0 || cookie.expires > now)
            && !cookie.value.is_empty()
            && domain_matches(cookie.domain.trim_start_matches('.'), base)
    });
    let has = |name| session.cookies.iter().any(|cookie| cookie.name == name);
    let logged_in = match code {
        0 => has("SAPISID") || has("__Secure-3PAPISID"),
        1 => has("c_user") && has("xs"),
        _ => has("sessionid") || has("sessionid_ss"),
    };
    if !logged_in {
        return Err("Phiên web thiếu cookie đăng nhập còn hạn. Hãy đăng nhập lại.".into());
    }

    // Trang chủ HTTPS có path "/". Cookie host-only phải khớp tên máy chủ đầy đủ.
    let mut header = String::new();
    for cookie in session.cookies.iter().filter(|cookie| {
        cookie.path == "/"
            && cookie.domain.strip_prefix('.').map_or_else(
                || cookie.domain.eq_ignore_ascii_case(host),
                |domain| domain_matches(host, domain),
            )
    }) {
        let valid_name = cookie
            .name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_|\x60~".contains(&b));
        let valid_value = cookie
            .value
            .bytes()
            .all(|b| matches!(b, 0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e));
        if cookie.name.is_empty() || !valid_name || !valid_value {
            return Err("Phiên web chứa cookie không hợp lệ. Hãy đăng nhập lại.".into());
        }
        if !header.is_empty() {
            header.push_str("; ");
        }
        header.push_str(&cookie.name);
        header.push('=');
        header.push_str(&cookie.value);
    }
    if header.is_empty() {
        return Err("Phiên web chưa có cookie phù hợp với trang chủ nền tảng.".into());
    }
    let mut cookies = HeaderValue::from_maybe_shared(header)
        .map_err(|_| "Phiên web chứa cookie không hợp lệ.")?;
    cookies.set_sensitive(true);
    let user_agent = HeaderValue::from_str(&session.user_agent)
        .map_err(|_| "Phiên web đã lưu có thông tin trình duyệt không hợp lệ.")?;
    Ok(SessionRequest {
        url,
        cookies,
        user_agent,
    })
}

fn domain_matches(host: &str, domain: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let domain = domain.to_ascii_lowercase();
    host == domain
        || host
            .strip_suffix(&domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}
