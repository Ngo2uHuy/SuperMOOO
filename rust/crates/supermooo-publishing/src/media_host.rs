use crate::connections::read_publish_settings;
use chrono::{DateTime, Utc};
use reqwest::{
    Body, Client, Method, RequestBuilder, Url,
    header::{AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, HeaderValue},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fmt::Write, time::Duration};
use supermooo_core::{AppResult, now_ms, platform};
use supermooo_data::{Database, secrets::SecretStore, settings::field};
use supermooo_infrastructure::cancellation::{Cancellation, Cancelled};
use tokio::fs::File;

const VAULT_KEY: &str = "media-host-credentials";
const ALGORITHM: &str = "AWS4-HMAC-SHA256";
const UNSIGNED: &str = "UNSIGNED-PAYLOAD";
const EMPTY_SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
pub const MISSING: &str =
    "Instagram cần media host S3, R2 hoặc MinIO qua HTTPS. Cấu hình trong Cài đặt → Đăng bài.";

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaHostSettings {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub path_style: bool,
    pub prefix: String,
    pub hours: u32,
    pub has_credentials: bool,
}

impl Default for MediaHostSettings {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            region: "auto".into(),
            bucket: String::new(),
            path_style: true,
            prefix: "centerpost-tmp/".into(),
            hours: 2,
            has_credentials: false,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Credentials {
    #[serde(alias = "accessKeyId")]
    access_key_id: String,
    #[serde(alias = "secretAccessKey")]
    secret_access_key: String,
}

pub struct MediaHost {
    settings: MediaHostSettings,
    endpoint: Url,
    credentials: Credentials,
}

fn credentials(database: &Database) -> AppResult<Option<Credentials>> {
    let Some(raw) = SecretStore::new(database.clone()).get("publishing", VAULT_KEY)? else {
        return Ok(None);
    };
    Ok(serde_json::from_str(raw.as_str()?).ok())
}

fn from_settings(value: &Value) -> MediaHostSettings {
    let defaults = MediaHostSettings::default();
    let values = field(value, "Values");
    let get = |key: &str| values.and_then(|value| value.get(key));
    let text = |key: &str| get(key).and_then(Value::as_str).unwrap_or_default().trim();
    let valid_text = |key, default: String| {
        let value = text(key);
        if value.is_empty() {
            default
        } else {
            value.to_owned()
        }
    };
    MediaHostSettings {
        endpoint: text("media_host_endpoint").into(),
        region: valid_text("media_host_region", defaults.region),
        bucket: text("media_host_bucket").into(),
        path_style: get("media_host_path_style")
            .and_then(|value| {
                value.as_bool().or_else(|| {
                    value
                        .as_str()
                        .map(|value| value.eq_ignore_ascii_case("true"))
                })
            })
            .unwrap_or(true),
        prefix: valid_text("media_host_prefix", defaults.prefix),
        hours: get("media_host_url_hours")
            .and_then(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()))
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(defaults.hours),
        has_credentials: false,
    }
}

impl MediaHostSettings {
    pub fn load(database: &Database) -> AppResult<Self> {
        let mut settings = from_settings(&read_publish_settings(&database.open_read_only()?)?);
        settings.has_credentials = credentials(database)?.is_some_and(|value| value.valid());
        Ok(settings)
    }

    pub fn prepare(
        mut self,
        database: &Database,
        access: &str,
        secret: &str,
    ) -> AppResult<MediaHost> {
        self.endpoint = self.endpoint.trim().trim_end_matches('/').into();
        self.bucket = self.bucket.trim().into();
        self.region = self.region.trim().into();
        self.prefix = self.prefix.trim().into();
        if self.region.is_empty() {
            self.region = "auto".into();
        }
        if self.prefix.is_empty() {
            self.prefix = Self::default().prefix;
        }
        let endpoint = self.validate_endpoint()?;
        let old = credentials(database)?;
        let credentials = Credentials {
            access_key_id: if access.trim().is_empty() {
                old.as_ref()
                    .map(|value| value.access_key_id.clone())
                    .unwrap_or_default()
            } else {
                access.trim().into()
            },
            secret_access_key: if secret.trim().is_empty() {
                old.map(|value| value.secret_access_key).unwrap_or_default()
            } else {
                secret.trim().into()
            },
        };
        if !credentials.valid() {
            return Err("Access key ID hoặc secret access key của media host chưa hợp lệ.".into());
        }
        Ok(MediaHost {
            settings: self,
            endpoint,
            credentials,
        })
    }

    pub fn save(self, database: &Database, access: String, secret: String) -> AppResult<()> {
        let mut db = database.open()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let MediaHost {
            settings,
            credentials,
            ..
        } = self.prepare(database, &access, &secret)?;
        let mut data = read_publish_settings(&tx)?;
        let root = data
            .as_object_mut()
            .ok_or("Cài đặt đăng bài không hợp lệ.")?;
        let key = root
            .keys()
            .find(|key| key.eq_ignore_ascii_case("Values"))
            .cloned()
            .unwrap_or_else(|| "Values".into());
        let values = root
            .entry(key)
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or("Cài đặt đăng bài không hợp lệ.")?;
        for (key, value) in [
            ("media_host_endpoint", settings.endpoint),
            ("media_host_region", settings.region),
            ("media_host_bucket", settings.bucket),
            ("media_host_path_style", settings.path_style.to_string()),
            ("media_host_prefix", settings.prefix),
            ("media_host_url_hours", settings.hours.to_string()),
        ] {
            values.insert(key.into(), Value::String(value));
        }
        SecretStore::set_in_transaction(
            &tx,
            "publishing",
            VAULT_KEY,
            &serde_json::to_string(&credentials)?,
            "ok",
        )?;
        tx.execute(
            "INSERT INTO app_setting(key,value_json,updated_at) VALUES ('publishing',?1,?2)
             ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,updated_at=excluded.updated_at",
            rusqlite::params![data.to_string(), now_ms()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn clear(database: &Database) -> AppResult<()> {
        let mut connection = database.open()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        transaction.execute(
            "DELETE FROM secret WHERE scope='publishing' AND name=?1",
            [VAULT_KEY],
        )?;
        let mut settings = read_publish_settings(&transaction)?;
        let root = settings
            .as_object_mut()
            .ok_or("Cài đặt đăng bài không hợp lệ.")?;
        let key = root
            .keys()
            .find(|key| key.eq_ignore_ascii_case("Values"))
            .cloned()
            .unwrap_or_else(|| "Values".into());
        let values = root
            .entry(key)
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or("Cài đặt đăng bài không hợp lệ.")?;
        values.insert("media_host_endpoint".into(), Value::String(String::new()));
        values.insert("media_host_bucket".into(), Value::String(String::new()));
        transaction.execute(
            "INSERT INTO app_setting(key,value_json,updated_at) VALUES ('publishing',?1,?2)
             ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,updated_at=excluded.updated_at",
            rusqlite::params![settings.to_string(), now_ms()],
        )?;
        transaction.commit()?;
        Ok(())
    }

    fn validate_endpoint(&self) -> AppResult<Url> {
        let endpoint =
            Url::parse(&self.endpoint).map_err(|_| "Endpoint media host phải là URL HTTPS.")?;
        if endpoint.scheme() != "https"
            || endpoint.host_str().is_none()
            || endpoint.path() != "/"
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || (!self.path_style && endpoint.domain().is_none())
        {
            return Err("Endpoint media host chỉ nhận HTTPS với tên host và cổng tuỳ chọn.".into());
        }
        if !(3..=63).contains(&self.bucket.len())
            || !self.bucket.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b".-".contains(&byte)
            })
            || !self
                .bucket
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || !self
                .bucket
                .as_bytes()
                .last()
                .is_some_and(u8::is_ascii_alphanumeric)
            || self.bucket.contains("..")
        {
            return Err("Tên bucket media host không hợp lệ.".into());
        }
        if self.region.is_empty()
            || !self
                .region
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err("Region media host không hợp lệ.".into());
        }
        if !safe_key(&self.prefix) || !(1..=24).contains(&self.hours) {
            return Err("Tiền tố hoặc hạn URL của media host không hợp lệ.".into());
        }
        Ok(endpoint)
    }
}

impl Credentials {
    fn valid(&self) -> bool {
        (3..=128).contains(&self.access_key_id.len())
            && (8..=256).contains(&self.secret_access_key.len())
            && self
                .access_key_id
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && !b"/\\,\" ".contains(&byte))
            && self
                .secret_access_key
                .bytes()
                .all(|byte| byte.is_ascii_graphic())
    }
}

impl MediaHost {
    pub fn load(database: &Database) -> AppResult<Option<Self>> {
        let settings = read_publish_settings(&database.open_read_only()?)?;
        Self::from_config(database, &settings)
    }

    pub(crate) fn from_config(database: &Database, config: &Value) -> AppResult<Option<Self>> {
        let settings = from_settings(config);
        let Ok(endpoint) = settings.validate_endpoint() else {
            return Ok(None);
        };
        let Some(credentials) = credentials(database)?.filter(Credentials::valid) else {
            return Ok(None);
        };
        Ok(Some(Self {
            settings,
            endpoint,
            credentials,
        }))
    }

    pub async fn put(
        &self,
        client: &Client,
        key: &str,
        file: File,
        size: u64,
        content_type: &str,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let request = self
            .signed(client, Method::PUT, key, UNSIGNED)?
            .header(CONTENT_LENGTH, size)
            .header(CONTENT_TYPE, content_type)
            .timeout(Duration::from_secs(1800))
            .body(Body::from(file));
        let code = send(request, cancel).await?;
        if !code.is_success() {
            return Err(format!("Media host từ chối tải tệp lên (HTTP {code}).").into());
        }
        Ok(())
    }

    pub async fn delete(&self, client: &Client, key: &str, cancel: &Cancellation) -> AppResult<()> {
        let code = send(
            self.signed(client, Method::DELETE, key, EMPTY_SHA)?
                .timeout(Duration::from_secs(60)),
            cancel,
        )
        .await?;
        if !code.is_success() && code != reqwest::StatusCode::NOT_FOUND {
            return Err(format!("Media host chưa dọn được tệp tạm (HTTP {code}).").into());
        }
        Ok(())
    }

    pub fn read_url(&self, key: &str) -> AppResult<Url> {
        let mut url = self.locate(key)?;
        let date = Utc::now();
        let amz_date = date.format("%Y%m%dT%H%M%SZ").to_string();
        let scope = self.scope(date);
        let query = [
            ("X-Amz-Algorithm", ALGORITHM.to_owned()),
            (
                "X-Amz-Credential",
                format!("{}/{scope}", self.credentials.access_key_id),
            ),
            ("X-Amz-Date", amz_date),
            ("X-Amz-Expires", (self.settings.hours * 3600).to_string()),
            ("X-Amz-SignedHeaders", "host".into()),
        ];
        let mut canonical_query = query
            .iter()
            .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
            .collect::<Vec<_>>();
        canonical_query.sort_unstable();
        let canonical_query = canonical_query.join("&");
        let canonical = format!(
            "GET\n{}\n{canonical_query}\nhost:{}\n\nhost\n{UNSIGNED}",
            url.path(),
            authority(&url)
        );
        let signature = self.signature(date, &scope, &canonical)?;
        url.set_query(Some(&format!(
            "{canonical_query}&X-Amz-Signature={signature}"
        )));
        Ok(url)
    }

    pub async fn test(&self, client: &Client, cancel: &Cancellation) -> AppResult<()> {
        let id = platform::new_id()?;
        let key = format!("centerpost-test-{id}.txt");
        let content = format!("SuperMOOO media host test {id}");
        let timeout = Duration::from_secs(20);
        let hash = format!("{:x}", Sha256::digest(content.as_bytes()));
        let upload = self
            .signed(client, Method::PUT, &key, &hash)?
            .header(CONTENT_TYPE, "text/plain")
            .timeout(timeout)
            .body(content.clone());
        let result = async {
            let status = send(upload, cancel).await?;
            if !status.is_success() {
                return Err(format!("Không tải được tệp thử lên media host (HTTP {status}).").into());
            }
            let url = self.read_url(&key)?;
            let mut response = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Cancelled.into()),
                result = client.get(url).timeout(timeout).send() => {
                    result.map_err(|error| format!("Không đọc được URL có chữ ký: {}", error.without_url()))?
                }
            };
            if !response.status().is_success() {
                return Err(
                    format!("Không đọc được URL có chữ ký (HTTP {}).", response.status()).into(),
                );
            }
            let mut offset = 0usize;
            while let Some(chunk) = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Cancelled.into()),
                result = response.chunk() => {
                    result.map_err(|error| format!("Không đọc được nội dung tệp thử: {}", error.without_url()))?
                }
            } {
                let end = offset.saturating_add(chunk.len());
                if content.as_bytes().get(offset..end) != Some(chunk.as_ref()) {
                    return Err("Nội dung tệp thử đọc về không khớp.".into());
                }
                offset = end;
            }
            if offset != content.len() {
                return Err("Nội dung tệp thử đọc về không khớp.".into());
            }
            Ok(())
        }
        .await;
        let cleanup = self.delete(client, &key, cancel).await;
        result.and(cleanup)
    }

    fn locate(&self, key: &str) -> AppResult<Url> {
        if !safe_key(key) {
            return Err("Tên tệp trên media host không hợp lệ.".into());
        }
        let mut url = self.endpoint.clone();
        let full_key = format!("{}{}", self.settings.prefix, key);
        if self.settings.path_style {
            url.set_path(&format!("/{}/{full_key}", self.settings.bucket));
        } else {
            let host = url.host_str().ok_or("Media host thiếu tên host.")?;
            url.set_host(Some(&format!("{}.{host}", self.settings.bucket)))?;
            url.set_path(&format!("/{full_key}"));
        }
        Ok(url)
    }

    fn signed(
        &self,
        client: &Client,
        method: Method,
        key: &str,
        hash: &str,
    ) -> AppResult<RequestBuilder> {
        let url = self.locate(key)?;
        let date = Utc::now();
        let amz_date = date.format("%Y%m%dT%H%M%SZ").to_string();
        let scope = self.scope(date);
        let signed = "host;x-amz-content-sha256;x-amz-date";
        let canonical = format!(
            "{method}\n{}\n\nhost:{}\nx-amz-content-sha256:{hash}\nx-amz-date:{amz_date}\n\n{signed}\n{hash}",
            url.path(),
            authority(&url)
        );
        let signature = self.signature(date, &scope, &canonical)?;
        let mut auth = HeaderValue::try_from(format!(
            "{ALGORITHM} Credential={}/{scope},SignedHeaders={signed},Signature={signature}",
            self.credentials.access_key_id
        ))?;
        auth.set_sensitive(true);
        Ok(client
            .request(method, url)
            .header(AUTHORIZATION, auth)
            .header("x-amz-content-sha256", hash)
            .header("x-amz-date", amz_date))
    }

    fn scope(&self, date: DateTime<Utc>) -> String {
        format!(
            "{}/{}/s3/aws4_request",
            date.format("%Y%m%d"),
            self.settings.region
        )
    }

    fn signature(&self, date: DateTime<Utc>, scope: &str, canonical: &str) -> AppResult<String> {
        let date_key = platform::hmac_sha256(
            format!("AWS4{}", self.credentials.secret_access_key).as_bytes(),
            date.format("%Y%m%d").to_string().as_bytes(),
        )?;
        let region_key = platform::hmac_sha256(&date_key, self.settings.region.as_bytes())?;
        let service_key = platform::hmac_sha256(&region_key, b"s3")?;
        let key = platform::hmac_sha256(&service_key, b"aws4_request")?;
        let digest = Sha256::digest(canonical.as_bytes());
        let input = format!(
            "{ALGORITHM}\n{}\n{scope}\n{digest:x}",
            date.format("%Y%m%dT%H%M%SZ")
        );
        Ok(hex(&platform::hmac_sha256(&key, input.as_bytes())?))
    }
}

pub(crate) fn object_key(connection: &str, id: &str, hash: &str, extension: &str) -> String {
    let digest = Sha256::digest(format!("{connection}\n{id}\n{hash}").as_bytes());
    format!("{}{extension}", hex(&digest[..16]))
}

fn authority(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    url.port()
        .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"))
}

fn safe_key(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('/')
        && !value.contains("..")
        && value.split('/').all(|part| part != ".")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-/".contains(&byte))
}

fn encode(value: &str) -> String {
    let mut result = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            result.push(char::from(byte));
        } else {
            let _ = write!(result, "%{byte:02X}");
        }
    }
    result
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn send(request: RequestBuilder, cancel: &Cancellation) -> AppResult<reqwest::StatusCode> {
    let response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(Cancelled.into()),
        result = request.send() => result.map_err(|error| format!("Không kết nối được media host: {}", error.without_url()))?,
    };
    Ok(response.status())
}
