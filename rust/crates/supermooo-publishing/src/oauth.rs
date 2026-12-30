use crate::{
    http::{self, PlatformError},
    oauth_provider::OAuthProvider,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Duration, Utc};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use supermooo_core::AppResult;
use supermooo_data::{Database, secrets::SecretStore};

pub struct Pkce;
impl Pkce {
    pub fn new_state() -> AppResult<String> {
        random_url_bytes(32)
    }
    pub fn new_verifier() -> AppResult<String> {
        random_url_bytes(48)
    }
    pub fn challenge_s256(verifier: &str) -> String {
        URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
    }
    pub fn challenge_hex(verifier: &str) -> String {
        hex_lower(&Sha256::digest(verifier.as_bytes()))
    }
}
fn random_url_bytes(length: usize) -> AppResult<String> {
    let mut bytes = vec![0_u8; length];
    getrandom::fill(&mut bytes).map_err(|_| "Không tạo được số ngẫu nhiên an toàn cho OAuth.")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct StoredOAuthToken {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_utc: Option<DateTime<Utc>>,
    pub scope: Option<String>,
    pub refresh_expires_utc: Option<DateTime<Utc>>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StoredOAuthClient {
    client_id: String,
    client_secret: String,
}

#[derive(Clone)]
pub struct OAuthVault {
    secrets: SecretStore,
}
impl OAuthVault {
    pub fn new(database: Database) -> Self {
        Self {
            secrets: SecretStore::new(database),
        }
    }
    pub fn save_client(
        &self,
        platform: &str,
        client_id: &str,
        client_secret: &str,
    ) -> AppResult<()> {
        let client_id = client_id.trim();
        let client_secret = client_secret.trim();
        validate_client(platform, client_id, client_secret)?;
        self.secrets.set(
            "publishing",
            &client_key(platform)?,
            &serde_json::to_string(&StoredOAuthClient {
                client_id: client_id.into(),
                client_secret: client_secret.into(),
            })?,
            "ok",
        )
    }
    pub fn load_client(&self, platform: &str) -> AppResult<Option<(String, String)>> {
        let Some(secret) = self.secrets.get("publishing", &client_key(platform)?)? else {
            return Ok(None);
        };
        let stored: StoredOAuthClient = serde_json::from_str(secret.as_str()?)
            .map_err(|_| "OAuth client đã lưu không đúng định dạng.")?;
        Ok(Some((stored.client_id, stored.client_secret)))
    }

    pub fn client_status(&self, platform: &str) -> AppResult<Option<String>> {
        Ok(self.load_client(platform)?.map(|(client_id, _)| {
            let characters: Vec<_> = client_id.chars().collect();
            if characters.len() <= 12 {
                "***".into()
            } else {
                format!(
                    "{}…{}",
                    characters[..6].iter().collect::<String>(),
                    characters[characters.len() - 12..]
                        .iter()
                        .collect::<String>()
                )
            }
        }))
    }
    pub fn save_token(&self, connection_id: &str, token: &StoredOAuthToken) -> AppResult<()> {
        self.secrets.set(
            "publishing",
            &format!("oauth-token:{connection_id}"),
            &serde_json::to_string(token)?,
            "ok",
        )
    }
    pub fn load_token(&self, connection_id: &str) -> AppResult<Option<StoredOAuthToken>> {
        let Some(secret) = self
            .secrets
            .get("publishing", &format!("oauth-token:{connection_id}"))?
        else {
            return Ok(None);
        };
        Ok(Some(
            serde_json::from_str(secret.as_str()?)
                .map_err(|_| "OAuth token đã lưu không đúng định dạng.")?,
        ))
    }

    pub fn save_merged_token(
        &self,
        connection_id: &str,
        fresh: StoredOAuthToken,
    ) -> AppResult<StoredOAuthToken> {
        let fresh = self.merge_token(connection_id, fresh)?;
        self.save_token(connection_id, &fresh)?;
        Ok(fresh)
    }

    pub fn merge_token(
        &self,
        connection_id: &str,
        mut fresh: StoredOAuthToken,
    ) -> AppResult<StoredOAuthToken> {
        if fresh.access_token.trim().is_empty() {
            return Err("Nền tảng không trả access token.".into());
        }
        if let Some(old) = self.load_token(connection_id)? {
            if fresh.refresh_token.is_none() {
                fresh.refresh_token = old.refresh_token;
                fresh.refresh_expires_utc = old.refresh_expires_utc;
            }
            if fresh.scope.is_none() {
                fresh.scope = old.scope;
            }
        }
        Ok(fresh)
    }

    pub fn save_destination_token(
        &self,
        connection_id: &str,
        token_ref: &str,
        token: &str,
    ) -> AppResult<()> {
        self.secrets.set(
            "publishing",
            &format!("oauth-dest-token:{connection_id}:{token_ref}"),
            token,
            "ok",
        )
    }

    pub fn load_destination_token(
        &self,
        connection_id: &str,
        token_ref: &str,
    ) -> AppResult<Option<supermooo_data::secrets::Secret>> {
        self.secrets.get(
            "publishing",
            &format!("oauth-dest-token:{connection_id}:{token_ref}"),
        )
    }
}

fn client_key(platform: &str) -> AppResult<String> {
    let platform = match platform {
        "YouTube" => "YouTube",
        "Facebook" | "Instagram" => "Facebook",
        "TikTok" => "TikTok",
        _ => return Err("Nền tảng chưa hỗ trợ OAuth.".into()),
    };
    Ok(format!("oauth-client:{platform}"))
}

fn validate_client(platform: &str, id: &str, secret: &str) -> AppResult<()> {
    let id_len = id.chars().count();
    let secret_len = secret.chars().count();
    match platform {
        "YouTube" => {
            if !(20..=300).contains(&id_len)
                || id.chars().any(char::is_whitespace)
                || !id.ends_with(".apps.googleusercontent.com")
            {
                return Err(
                    "Client ID của Google phải có dạng ...apps.googleusercontent.com.".into(),
                );
            }
            if !(8..=300).contains(&secret_len) || secret.chars().any(char::is_whitespace) {
                return Err("Client Secret không hợp lệ.".into());
            }
        }
        "Facebook" | "Instagram" => {
            if !(5..=20).contains(&id_len) || !id.chars().all(|c| c.is_ascii_digit()) {
                return Err(
                    "App ID của Meta là dãy số (xem App Dashboard → App settings → Basic).".into(),
                );
            }
            if !(16..=128).contains(&secret_len)
                || !secret.chars().all(|c| c.is_ascii_alphanumeric())
            {
                return Err("App Secret của Meta không hợp lệ.".into());
            }
        }
        "TikTok" => {
            if !(8..=64).contains(&id_len) || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Err("Client key của TikTok không hợp lệ.".into());
            }
            if !(8..=128).contains(&secret_len) || secret.chars().any(char::is_whitespace) {
                return Err("Client secret của TikTok không hợp lệ.".into());
            }
        }
        _ => return Err("Nền tảng chưa hỗ trợ OAuth.".into()),
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
pub struct OAuthTokenResponse {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Option<i64>,
    pub scope: Option<String>,
    pub refresh_expires_in: Option<i64>,
}
impl OAuthTokenResponse {
    pub fn into_stored(self, now: DateTime<Utc>) -> AppResult<StoredOAuthToken> {
        if self.access_token.trim().is_empty() {
            return Err("Nền tảng không trả access token.".into());
        }
        Ok(StoredOAuthToken {
            access_token: self.access_token,
            refresh_token: self.refresh_token,
            expires_utc: self
                .expires_in
                .map(|seconds| expiry(now, seconds))
                .transpose()?,
            scope: self.scope,
            refresh_expires_utc: self
                .refresh_expires_in
                .map(|seconds| expiry(now, seconds))
                .transpose()?,
        })
    }
}

fn expiry(now: DateTime<Utc>, seconds: i64) -> AppResult<DateTime<Utc>> {
    Duration::try_seconds(seconds)
        .filter(|_| seconds >= 0)
        .and_then(|duration| now.checked_add_signed(duration))
        .ok_or_else(|| "Thời hạn OAuth do nền tảng trả về không hợp lệ.".into())
}

pub struct OAuthHttpClient {
    client: Client,
    context: Option<crate::traffic::RequestContext>,
}
impl OAuthHttpClient {
    pub fn for_account(client: Client, context: crate::traffic::RequestContext) -> Self {
        Self {
            client,
            context: Some(context),
        }
    }
    pub fn new() -> AppResult<Self> {
        Ok(Self {
            context: None,
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(std::time::Duration::from_secs(15))
                .timeout(std::time::Duration::from_secs(60))
                .build()?,
        })
    }
}
impl OAuthHttpClient {
    async fn request_token(
        &self,
        request: reqwest::RequestBuilder,
        provider: OAuthProvider,
    ) -> AppResult<OAuthTokenResponse> {
        let value = http::request_json(
            request,
            provider,
            262_144,
            &supermooo_infrastructure::cancellation::Cancellation::default(),
            self.context.as_ref(),
        )
        .await?;
        decode_token(value, provider)
    }
    pub async fn revoke(
        &self,
        provider: OAuthProvider,
        client: Option<(&str, &str)>,
        token: &str,
        cancel: &supermooo_infrastructure::cancellation::Cancellation,
    ) -> AppResult<()> {
        let request = match provider {
            OAuthProvider::Google => self
                .client
                .post("https://oauth2.googleapis.com/revoke")
                .form(&[("token", token)]),
            OAuthProvider::TikTok => {
                let (id, secret) = client.ok_or("Chưa có OAuth client TikTok để thu hồi quyền.")?;
                self.client
                    .post("https://open.tiktokapis.com/v2/oauth/revoke/")
                    .form(&[
                        ("client_key", id),
                        ("client_secret", secret),
                        ("token", token),
                    ])
            }
            OAuthProvider::Meta => self
                .client
                .delete("https://graph.facebook.com/v26.0/me/permissions")
                .bearer_auth(token),
        };
        match http::request_json(request, provider, 262_144, cancel, self.context.as_ref()).await {
            Ok(_) => Ok(()),
            Err(error) => {
                let revoked =
                    error
                        .downcast_ref::<PlatformError>()
                        .is_some_and(|error| match provider {
                            OAuthProvider::Google => {
                                error.status == Some(400)
                                    && error.code.as_deref() == Some("invalid_token")
                            }
                            OAuthProvider::Meta => error.kind == crate::http::ErrorKind::Auth,
                            OAuthProvider::TikTok => {
                                error
                                    .status
                                    .is_some_and(|status| (200..300).contains(&status))
                                    && error.code.as_deref() == Some("invalid_token")
                            }
                        });
                if revoked { Ok(()) } else { Err(error) }
            }
        }
    }
    pub async fn exchange_code(
        &self,
        token_url: &str,
        client_id: &str,
        client_secret: &str,
        code: &str,
        redirect_uri: &str,
        verifier: &str,
    ) -> AppResult<OAuthTokenResponse> {
        validate_token_url(token_url)?;
        if token_url.starts_with("https://graph.facebook.com/") {
            let request = self.client.get(token_query(
                token_url,
                &[
                    ("client_id", client_id),
                    ("client_secret", client_secret),
                    ("code", code),
                    ("redirect_uri", redirect_uri),
                ],
            )?);
            let short = self.request_token(request, OAuthProvider::Meta).await?;
            return self
                .meta_long_lived(token_url, client_id, client_secret, &short.access_token)
                .await;
        }
        let tiktok = token_url.starts_with("https://open.tiktokapis.com/");
        let provider = if tiktok {
            OAuthProvider::TikTok
        } else {
            OAuthProvider::Google
        };
        let request = self.client.post(token_url).form(&[
            ("grant_type", "authorization_code"),
            (if tiktok { "client_key" } else { "client_id" }, client_id),
            ("client_secret", client_secret),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("code_verifier", verifier),
        ]);
        Ok(normalize_token(
            self.request_token(request, provider).await?,
            tiktok,
        ))
    }
    pub async fn refresh(
        &self,
        token_url: &str,
        client_id: &str,
        client_secret: &str,
        refresh_token: &str,
    ) -> AppResult<OAuthTokenResponse> {
        validate_token_url(token_url)?;
        if token_url.starts_with("https://graph.facebook.com/") {
            return self
                .meta_long_lived(token_url, client_id, client_secret, refresh_token)
                .await;
        }
        let tiktok = token_url.starts_with("https://open.tiktokapis.com/");
        let provider = if tiktok {
            OAuthProvider::TikTok
        } else {
            OAuthProvider::Google
        };
        let request = self.client.post(token_url).form(&[
            ("grant_type", "refresh_token"),
            (if tiktok { "client_key" } else { "client_id" }, client_id),
            ("client_secret", client_secret),
            ("refresh_token", refresh_token),
        ]);
        Ok(normalize_token(
            self.request_token(request, provider).await?,
            tiktok,
        ))
    }
    async fn meta_long_lived(
        &self,
        token_url: &str,
        client_id: &str,
        client_secret: &str,
        token: &str,
    ) -> AppResult<OAuthTokenResponse> {
        let request = self.client.get(token_query(
            token_url,
            &[
                ("grant_type", "fb_exchange_token"),
                ("client_id", client_id),
                ("client_secret", client_secret),
                ("fb_exchange_token", token),
            ],
        )?);
        self.request_token(request, OAuthProvider::Meta).await
    }
}

fn normalize_token(mut token: OAuthTokenResponse, tiktok: bool) -> OAuthTokenResponse {
    token.refresh_token = token.refresh_token.filter(|value| !value.is_empty());
    token.expires_in = token.expires_in.filter(|value| *value > 0);
    if tiktok {
        token.scope = token.scope.and_then(|scope| {
            let scopes: std::collections::BTreeSet<_> = scope
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|value| !value.is_empty())
                .collect();
            if scopes.is_empty() {
                None
            } else {
                Some(scopes.into_iter().collect::<Vec<_>>().join(" "))
            }
        });
        token.refresh_expires_in = token.refresh_token.as_ref().map(|_| {
            token
                .refresh_expires_in
                .filter(|seconds| *seconds > 0)
                .unwrap_or(365 * 86_400)
        });
    }
    token
}

fn token_query(url: &str, pairs: &[(&str, &str)]) -> AppResult<reqwest::Url> {
    let mut url = reqwest::Url::parse(url).map_err(|_| "Địa chỉ OAuth không hợp lệ.")?;
    url.query_pairs_mut().extend_pairs(pairs.iter().copied());
    Ok(url)
}

fn validate_token_url(value: &str) -> AppResult<()> {
    let url = reqwest::Url::parse(value).map_err(|_| "Địa chỉ OAuth không hợp lệ.")?;
    let endpoint_ok = match url.host_str() {
        Some("oauth2.googleapis.com") => url.path() == "/token",
        Some("open.tiktokapis.com") => url.path() == "/v2/oauth/token/",
        Some("graph.facebook.com") => {
            let parts: Vec<_> = url.path().split('/').collect();
            parts.len() == 4
                && parts[1].starts_with('v')
                && parts[2] == "oauth"
                && parts[3] == "access_token"
        }
        _ => false,
    };
    if !endpoint_ok
        || url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Địa chỉ OAuth không thuộc endpoint nền tảng được hỗ trợ.".into());
    }
    Ok(())
}

fn decode_token(body: serde_json::Value, provider: OAuthProvider) -> AppResult<OAuthTokenResponse> {
    let token: OAuthTokenResponse =
        serde_json::from_value(body).map_err(|_| PlatformError::bad_response(provider))?;
    if token.access_token.trim().is_empty() {
        return Err(PlatformError::bad_response(provider).into());
    }
    Ok(token)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OAuthSessionState {
    Waiting,
    Exchanging,
    Connected,
    Failed,
    Cancelled,
    Expired,
}
#[derive(Clone, Debug)]
pub struct OAuthSession {
    pub id: String,
    pub connection_id: String,
    pub state: OAuthSessionState,
    pub message: String,
    pub expires_utc: DateTime<Utc>,
}
impl OAuthSessionState {
    pub const fn is_final(self) -> bool {
        !matches!(self, Self::Waiting | Self::Exchanging)
    }
}
struct SessionEntry {
    session: OAuthSession,
    cancel: supermooo_infrastructure::cancellation::Cancellation,
    finished_utc: Option<DateTime<Utc>>,
}
#[derive(Clone, Default)]
pub struct OAuthSessionStore {
    sessions: Arc<Mutex<HashMap<String, SessionEntry>>>,
}
impl OAuthSessionStore {
    pub fn start(&self, connection_id: &str) -> AppResult<OAuthSession> {
        self.expire();
        let session = OAuthSession {
            id: random_url_bytes(16)?,
            connection_id: connection_id.into(),
            state: OAuthSessionState::Waiting,
            message: "Hoàn tất đăng nhập trong trình duyệt.".into(),
            expires_utc: Utc::now() + Duration::minutes(10),
        };
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in sessions.values_mut().filter(|entry| {
            entry.session.connection_id == connection_id && !entry.session.state.is_final()
        }) {
            entry.session.state = OAuthSessionState::Cancelled;
            entry.session.message = "Đã thay bằng phiên đăng nhập mới.".into();
            entry.finished_utc = Some(Utc::now());
            entry.cancel.cancel();
        }
        sessions.insert(
            session.id.clone(),
            SessionEntry {
                session: session.clone(),
                cancel: supermooo_infrastructure::cancellation::Cancellation::default(),
                finished_utc: None,
            },
        );
        Ok(session)
    }

    pub fn get(&self, id: &str) -> Option<OAuthSession> {
        self.expire();
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .map(|entry| entry.session.clone())
    }

    pub fn cancellation(
        &self,
        id: &str,
    ) -> AppResult<supermooo_infrastructure::cancellation::Cancellation> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .map(|entry| entry.cancel.clone())
            .ok_or_else(|| "Không tìm thấy phiên OAuth.".into())
    }

    pub fn cancel(&self, id: &str) -> AppResult<OAuthSession> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = sessions.get_mut(id).ok_or("Không tìm thấy phiên OAuth.")?;
        if !entry.session.state.is_final() {
            entry.session.state = OAuthSessionState::Cancelled;
            entry.session.message = "Đã huỷ phiên đăng nhập.".into();
            entry.finished_utc = Some(Utc::now());
            entry.cancel.cancel();
        }
        Ok(entry.session.clone())
    }

    pub fn cancel_all(&self) {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in sessions
            .values_mut()
            .filter(|entry| !entry.session.state.is_final())
        {
            entry.session.state = OAuthSessionState::Cancelled;
            entry.session.message = "Đã huỷ phiên đăng nhập.".into();
            entry.finished_utc = Some(Utc::now());
            entry.cancel.cancel();
        }
    }

    pub fn cancel_connection(&self, connection_id: &str) {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in sessions.values_mut().filter(|entry| {
            entry.session.connection_id == connection_id && !entry.session.state.is_final()
        }) {
            entry.session.state = OAuthSessionState::Cancelled;
            entry.session.message = "Đã thay bằng phiên đăng nhập mới.".into();
            entry.finished_utc = Some(Utc::now());
            entry.cancel.cancel();
        }
    }

    pub fn finish(
        &self,
        id: &str,
        state: OAuthSessionState,
        message: &str,
    ) -> AppResult<OAuthSession> {
        self.expire();
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = sessions.get_mut(id).ok_or("Không tìm thấy phiên OAuth.")?;
        if entry.session.state.is_final() {
            return Err("Phiên OAuth đã kết thúc.".into());
        }
        if state == OAuthSessionState::Waiting
            || (state == OAuthSessionState::Connected
                && entry.session.state != OAuthSessionState::Exchanging)
            || (state == OAuthSessionState::Exchanging
                && entry.session.state != OAuthSessionState::Waiting)
        {
            return Err("Trạng thái phiên OAuth không hợp lệ.".into());
        }
        entry.session.state = state;
        entry.session.message = message.into();
        if state.is_final() {
            entry.finished_utc = Some(Utc::now());
            entry.cancel.cancel();
        }
        Ok(entry.session.clone())
    }

    pub fn expire(&self) {
        let now = Utc::now();
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|_, entry| {
                if entry.session.expires_utc <= now && !entry.session.state.is_final() {
                    entry.session.state = OAuthSessionState::Expired;
                    entry.session.message = "Phiên đăng nhập đã hết hạn.".into();
                    entry.finished_utc = Some(now);
                    entry.cancel.cancel();
                }
                entry
                    .finished_utc
                    .is_none_or(|finished| now - finished <= Duration::minutes(30))
            });
    }
}
