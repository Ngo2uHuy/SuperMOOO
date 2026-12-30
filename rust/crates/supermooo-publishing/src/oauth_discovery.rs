use crate::oauth_provider::{META_API, OAuthProvider};
use crate::traffic::RequestContext;
use reqwest::Client;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use supermooo_core::AppResult;
use supermooo_infrastructure::cancellation::Cancellation;

pub struct LinkedDestination {
    pub platform: String,
    pub remote_id: String,
    pub title: String,
    pub url: Option<String>,
    pub uploads_playlist_id: Option<String>,
    pub attributes: BTreeMap<String, String>,
    pub token_ref: Option<String>,
    pub token: Option<String>,
}
pub struct DiscoveredAccount {
    pub external_id: String,
    pub destinations: Vec<LinkedDestination>,
    pub granted_scopes: Option<String>,
}

pub async fn discover(
    client: &Client,
    platform: &str,
    token: &str,
    cancel: &Cancellation,
    context: &RequestContext,
) -> AppResult<DiscoveredAccount> {
    match OAuthProvider::for_platform(platform)? {
        OAuthProvider::Google => {
            let context = context.clone().with_quota(1, "channels.list");
            let json = get(client, "https://www.googleapis.com/youtube/v3/channels?part=snippet,contentDetails,status&mine=true", token, cancel, OAuthProvider::Google, &context).await?;
            let mut destinations = Vec::new();
            for item in array(&json, "items")? {
                let Some(id) = string(item, "id") else {
                    continue;
                };
                let mut attributes = BTreeMap::new();
                for (source, key) in [
                    (
                        item.pointer("/status/longUploadsStatus"),
                        "longUploadsStatus",
                    ),
                    (item.pointer("/snippet/customUrl"), "customUrl"),
                ] {
                    if let Some(value) = source.and_then(Value::as_str) {
                        attributes.insert(key.into(), value.into());
                    }
                }
                destinations.push(LinkedDestination {
                    platform: platform.into(),
                    remote_id: id.into(),
                    title: item
                        .pointer("/snippet/title")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .into(),
                    url: Some(format!("https://www.youtube.com/channel/{id}")),
                    uploads_playlist_id: item
                        .pointer("/contentDetails/relatedPlaylists/uploads")
                        .and_then(Value::as_str)
                        .map(Into::into),
                    attributes,
                    token_ref: None,
                    token: None,
                });
            }
            let external_id = destinations
                .first()
                .ok_or("Tài khoản Google chưa có kênh YouTube; tạo kênh rồi kết nối lại.")?
                .remote_id
                .clone();
            Ok(DiscoveredAccount {
                external_id,
                destinations,
                granted_scopes: None,
            })
        }
        OAuthProvider::TikTok => {
            let json = get(
                client,
                "https://open.tiktokapis.com/v2/user/info/?fields=open_id,display_name,avatar_url",
                token,
                cancel,
                OAuthProvider::TikTok,
                context,
            )
            .await?;
            if json
                .pointer("/error/code")
                .and_then(Value::as_str)
                .is_some_and(|code| code != "ok")
            {
                return Err("TikTok từ chối đọc danh tính tài khoản.".into());
            }
            let user = json
                .pointer("/data/user")
                .ok_or("TikTok không trả thông tin tài khoản.")?;
            let id = string(user, "open_id").ok_or("TikTok không trả open_id.")?;
            Ok(DiscoveredAccount {
                external_id: id.into(),
                destinations: vec![LinkedDestination {
                    platform: platform.into(),
                    remote_id: id.into(),
                    title: string(user, "display_name").unwrap_or("TikTok").into(),
                    url: None,
                    uploads_playlist_id: None,
                    attributes: BTreeMap::new(),
                    token_ref: None,
                    token: None,
                }],
                granted_scopes: None,
            })
        }
        OAuthProvider::Meta => {
            let me = get(
                client,
                &format!("{META_API}/me?fields=id"),
                token,
                cancel,
                OAuthProvider::Meta,
                context,
            )
            .await?;
            let external_id = string(&me, "id")
                .ok_or("Meta không trả id tài khoản.")?
                .to_owned();
            let permissions = get(
                client,
                &format!("{META_API}/me/permissions?limit=100"),
                token,
                cancel,
                OAuthProvider::Meta,
                context,
            )
            .await?;
            let scopes: BTreeSet<_> = array(&permissions, "data")?
                .iter()
                .filter(|permission| string(permission, "status") == Some("granted"))
                .filter_map(|permission| string(permission, "permission"))
                .collect();
            let granted_scopes = Some(scopes.into_iter().collect::<Vec<_>>().join(" "));
            let mut destinations = Vec::new();
            let mut next = Some(format!(
                "{META_API}/me/accounts?fields=id,name,access_token,tasks,instagram_business_account%7Bid,username%7D&limit=100"
            ));
            let mut visited = BTreeSet::new();
            for _ in 0..100 {
                let Some(url) = next.take() else {
                    break;
                };
                if !visited.insert(url.clone()) {
                    return Err("Meta trả danh sách phân trang lặp lại.".into());
                }
                let pages = get(client, &url, token, cancel, OAuthProvider::Meta, context).await?;
                for page in array(&pages, "data")? {
                    let (Some(id), Some(page_token)) =
                        (string(page, "id"), string(page, "access_token"))
                    else {
                        continue;
                    };
                    let title = string(page, "name").unwrap_or(id);
                    let tasks: Vec<_> = page
                        .get("tasks")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect();
                    let can_publish = tasks
                        .iter()
                        .any(|task| matches!(*task, "CREATE_CONTENT" | "MANAGE"));
                    let mut attributes = BTreeMap::from([
                        ("pageId".into(), id.into()),
                        ("tokenRef".into(), id.into()),
                    ]);
                    if !can_publish {
                        attributes.insert("canPublish".into(), "false".into());
                    }
                    if platform == "Facebook" {
                        let mut attributes = attributes.clone();
                        attributes.insert("tasks".into(), tasks.join(","));
                        destinations.push(LinkedDestination {
                            platform: "Facebook".into(),
                            remote_id: id.into(),
                            title: title.into(),
                            url: Some(format!("https://www.facebook.com/{id}")),
                            uploads_playlist_id: None,
                            attributes,
                            token_ref: Some(id.into()),
                            token: Some(page_token.into()),
                        });
                    }
                    if let Some(instagram) = page.get("instagram_business_account")
                        && let Some(instagram_id) = string(instagram, "id")
                    {
                        attributes.insert("pageName".into(), title.into());
                        let username = string(instagram, "username");
                        destinations.push(LinkedDestination {
                            platform: "Instagram".into(),
                            remote_id: instagram_id.into(),
                            title: username
                                .map_or_else(|| instagram_id.into(), |name| format!("@{name}")),
                            url: username.map(|name| format!("https://www.instagram.com/{name}")),
                            uploads_playlist_id: None,
                            attributes,
                            token_ref: Some(id.into()),
                            token: Some(page_token.into()),
                        });
                    }
                }
                next = pages
                    .pointer("/paging/next")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            if next.is_some() {
                return Err("Danh sách Page vượt giới hạn phân trang; chưa lưu thay đổi.".into());
            }
            if destinations.is_empty() {
                return Err(if platform == "Instagram" {
                    "Không có Instagram business/creator liên kết với Page đã cấp quyền."
                } else {
                    "Bạn chưa cấp quyền Page nào cho app Meta."
                }
                .into());
            }
            Ok(DiscoveredAccount {
                external_id,
                destinations,
                granted_scopes,
            })
        }
    }
}

async fn get(
    client: &Client,
    url: &str,
    token: &str,
    cancel: &Cancellation,
    provider: OAuthProvider,
    context: &RequestContext,
) -> AppResult<Value> {
    if url.len() > 8192 {
        return Err("Địa chỉ API phân trang vượt giới hạn.".into());
    }
    let mut url = reqwest::Url::parse(url).map_err(|_| "Nền tảng trả địa chỉ API không hợp lệ.")?;
    let (host, prefix) = match provider {
        OAuthProvider::Google => ("www.googleapis.com", "/youtube/v3/"),
        OAuthProvider::Meta => ("graph.facebook.com", "/v26.0/"),
        OAuthProvider::TikTok => ("open.tiktokapis.com", "/v2/"),
    };
    if url.scheme() != "https"
        || url.host_str() != Some(host)
        || !url.path().starts_with(prefix)
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("Nền tảng trả địa chỉ API ngoài miền được hỗ trợ.".into());
    }
    // Meta có thể nhúng access_token trong paging.next; mọi token luôn đi ở header.
    let pairs: Vec<_> = url
        .query_pairs()
        .filter(|(key, _)| !key.eq_ignore_ascii_case("access_token"))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    url.set_query(None);
    if !pairs.is_empty() {
        url.query_pairs_mut().extend_pairs(pairs);
    }
    crate::http::request_json(
        client.get(url).bearer_auth(token),
        provider,
        2_097_152,
        cancel,
        Some(context),
    )
    .await
}
fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}
fn array<'a>(value: &'a Value, key: &str) -> AppResult<&'a [Value]> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| "Danh sách kênh do nền tảng trả về không đúng định dạng.".into())
}

pub fn capabilities(platform: &str, scope: &str, has_media_host: bool) -> Value {
    let scopes: BTreeSet<_> = scope
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|scope| !scope.is_empty())
        .collect();
    let need = |value: bool| {
        if value {
            "Supported"
        } else {
            "MissingPermission"
        }
    };
    let mut result = Vec::new();
    let mut add = |capability: &str, status: &str, note: Option<&str>| {
        result.push(json!({"capability":capability,"status":status,"note":note}))
    };
    let (upload, read, analytics, manage) = match platform {
        "YouTube" => (
            need(scopes.contains("https://www.googleapis.com/auth/youtube.upload")),
            need(scopes.contains("https://www.googleapis.com/auth/youtube.readonly")),
            need(scopes.contains("https://www.googleapis.com/auth/yt-analytics.readonly")),
            need(
                scopes.contains("https://www.googleapis.com/auth/youtube.force-ssl")
                    || scopes.contains("https://www.googleapis.com/auth/youtube"),
            ),
        ),
        "Facebook" => {
            let read =
                scopes.contains("pages_read_engagement") && scopes.contains("pages_show_list");
            (
                need(read && scopes.contains("pages_manage_posts")),
                need(read),
                need(read && scopes.contains("read_insights")),
                need(read && scopes.contains("pages_manage_metadata")),
            )
        }
        "Instagram" => {
            let read =
                scopes.contains("instagram_basic") && scopes.contains("pages_read_engagement");
            (
                if read && scopes.contains("instagram_content_publish") {
                    if has_media_host {
                        "Supported"
                    } else {
                        "RequiresManualStep"
                    }
                } else {
                    "MissingPermission"
                },
                need(read),
                need(read && scopes.contains("instagram_manage_insights")),
                "NotSupported",
            )
        }
        "TikTok" => {
            let upload = scopes.contains("video.upload") || scopes.contains("video.publish");
            (
                need(upload),
                need(upload),
                need(scopes.contains("video.list")),
                "NotSupported",
            )
        }
        _ => (
            "NotSupported",
            "NotSupported",
            "NotSupported",
            "NotSupported",
        ),
    };
    add(
        "UploadVideo",
        if platform == "TikTok"
            && scopes.contains("video.upload")
            && !scopes.contains("video.publish")
        {
            "RequiresManualStep"
        } else {
            upload
        },
        None,
    );
    if platform != "YouTube" {
        add(
            "UploadImages",
            if platform == "TikTok" && !has_media_host {
                "RequiresManualStep"
            } else {
                upload
            },
            if platform == "Instagram" {
                Some("Cần media host HTTPS công khai.")
            } else {
                None
            },
        );
    }
    add(
        "ResumableUpload",
        if platform == "Instagram" {
            "NotSupported"
        } else {
            upload
        },
        None,
    );
    add("ReadPublishStatus", read, None);
    add(
        "ScheduleNative",
        if matches!(platform, "YouTube" | "Facebook") {
            upload
        } else {
            "NotSupported"
        },
        None,
    );
    add(
        "ReconcilePost",
        if platform == "TikTok" {
            "NotSupported"
        } else {
            read
        },
        None,
    );
    add("ReadAnalytics", analytics, None);
    add("UpdateChannelInfo", manage, None);
    add("CreateChannel", "NotSupported", None);
    Value::Array(result)
}

pub fn has_media_host(database: &supermooo_data::Database, settings: &Value) -> AppResult<bool> {
    use supermooo_data::{secrets::SecretStore, settings::field};
    let values = field(settings, "Values");
    let get = |key: &str| {
        values
            .and_then(|values| values.get(key))
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let Ok(endpoint) = reqwest::Url::parse(get("media_host_endpoint")) else {
        return Ok(false);
    };
    let bucket = get("media_host_bucket");
    let region = get("media_host_region");
    let prefix = get("media_host_prefix");
    if endpoint.scheme() != "https"
        || endpoint.host_str().is_none()
        || !endpoint.path().trim_matches('/').is_empty()
        || endpoint.query().is_some()
        || !(3..=63).contains(&bucket.len())
        || !bucket.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')
        })
        || !bucket
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !bucket
            .as_bytes()
            .last()
            .is_some_and(u8::is_ascii_alphanumeric)
        || region.chars().any(char::is_whitespace)
        || !prefix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-/".contains(&byte))
    {
        return Ok(false);
    }
    let Some(secret) =
        SecretStore::new(database.clone()).get("publishing", "media-host-credentials")?
    else {
        return Ok(false);
    };
    let credentials: Value = match serde_json::from_str(secret.as_str()?) {
        Ok(credentials) => credentials,
        Err(_) => return Ok(false),
    };
    let (Some(access), Some(secret)) = (
        field(&credentials, "AccessKeyId").and_then(Value::as_str),
        field(&credentials, "SecretAccessKey").and_then(Value::as_str),
    ) else {
        return Ok(false);
    };
    Ok((3..=128).contains(&access.chars().count())
        && (8..=256).contains(&secret.chars().count())
        && !access.chars().any(char::is_whitespace)
        && !secret.chars().any(char::is_whitespace))
}
