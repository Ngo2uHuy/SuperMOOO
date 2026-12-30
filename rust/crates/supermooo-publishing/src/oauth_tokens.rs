use crate::{
    connections::read_publish_settings,
    http::{ErrorKind, PlatformError},
    oauth::{OAuthHttpClient, OAuthVault, StoredOAuthToken},
    oauth_connect::connection_mode,
    oauth_provider::OAuthProvider,
    resilience::FailureKind,
    traffic::TrafficController,
};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{OptionalExtension, params};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};
use supermooo_core::{AppResult, now_ms, platform, publishing::ConnectionMode};
use supermooo_data::{Database, secrets::SecretStore};
use supermooo_infrastructure::{
    cancellation::{Cancellation, Cancelled},
    network::account_route::AccountHttp,
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

pub struct OAuthAccountLock {
    id: String,
    _guard: OwnedMutexGuard<()>,
}
#[derive(Clone)]
pub(crate) struct TokenAccount {
    pub id: String,
    pub platform: String,
    pub name: String,
    pub status: String,
    pub scopes: Option<String>,
}
#[derive(Clone, serde::Serialize)]
pub struct TokenStatus {
    pub expires_utc: Option<DateTime<Utc>>,
    pub refresh_expires_utc: Option<DateTime<Utc>>,
    pub has_refresh_token: bool,
}
impl From<&StoredOAuthToken> for TokenStatus {
    fn from(token: &StoredOAuthToken) -> Self {
        Self {
            expires_utc: token.expires_utc,
            refresh_expires_utc: token.refresh_expires_utc,
            has_refresh_token: token.refresh_token.is_some(),
        }
    }
}

pub struct OAuthTokenService {
    database: Database,
    traffic: Arc<TrafficController>,
    locks: Mutex<HashMap<String, Weak<AsyncMutex<()>>>>,
}
impl OAuthTokenService {
    pub fn new(database: Database, traffic: Arc<TrafficController>) -> Arc<Self> {
        Arc::new(Self {
            database,
            traffic,
            locks: Mutex::new(HashMap::new()),
        })
    }

    pub async fn lock(&self, id: &str, cancel: &Cancellation) -> AppResult<OAuthAccountLock> {
        cancel.check()?;
        let gate = {
            let mut locks = self
                .locks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            locks.retain(|_, lock| lock.strong_count() > 0);
            match locks.get(id).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(AsyncMutex::new(()));
                    locks.insert(id.into(), Arc::downgrade(&lock));
                    lock
                }
            }
        };
        let guard = tokio::select! {biased;_=cancel.cancelled()=>return Err(Cancelled.into()),guard=gate.lock_owned()=>guard};
        cancel.check()?;
        Ok(OAuthAccountLock {
            id: id.into(),
            _guard: guard,
        })
    }

    pub async fn access_token(
        &self,
        id: &str,
        route: &AccountHttp,
        cancel: &Cancellation,
    ) -> AppResult<String> {
        let guard = self.lock(id, cancel).await?;
        Ok(self
            .current(&guard, route, false, cancel)
            .await?
            .access_token)
    }

    pub(crate) async fn current(
        &self,
        guard: &OAuthAccountLock,
        route: &AccountHttp,
        force: bool,
        cancel: &Cancellation,
    ) -> AppResult<StoredOAuthToken> {
        route.ensure_account(&guard.id)?;
        let (database, id) = (self.database.clone(), guard.id.clone());
        let (account, token) = tokio::task::spawn_blocking(move || {
            let account = load_account(&database, &id)?;
            let token = OAuthVault::new(database).load_token(&id)?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((account, token))
        })
        .await??;
        cancel.check()?;
        if account.status != "Connected" {
            return Err("Tài khoản chưa kết nối API hoặc cần đăng nhập lại ở S23.".into());
        }
        let Some(token) = token else {
            return self
                .auth_failure(
                    &account,
                    "Tài khoản chưa có token trên máy này; cần kết nối lại.",
                    cancel,
                )
                .await;
        };
        if !force
            && token
                .expires_utc
                .is_none_or(|expires| expires > Utc::now() + Duration::minutes(5))
        {
            return Ok(token);
        }
        let Some(refresh) = token.refresh_token.as_deref() else {
            return self
                .auth_failure(
                    &account,
                    "Không có refresh token để gia hạn quyền; cần kết nối lại.",
                    cancel,
                )
                .await;
        };
        let provider = OAuthProvider::for_platform(&account.platform)?;
        let (database, platform) = (self.database.clone(), account.platform.clone());
        let (client_id, client_secret) =
            tokio::task::spawn_blocking(move || OAuthVault::new(database).load_client(&platform))
                .await??
                .ok_or("Chưa cấu hình OAuth client cho nền tảng này.")?;
        let http = OAuthHttpClient::for_account(
            route.client.clone(),
            self.traffic.scope(&account.platform, &account.id, true),
        );
        let response = route
            .run(
                http.refresh(
                    provider.token_endpoint(),
                    &client_id,
                    &client_secret,
                    refresh,
                ),
                cancel,
            )
            .await;
        let fresh = match response {
            Ok(response) => response.into_stored(Utc::now())?,
            Err(error) => {
                if error
                    .downcast_ref::<PlatformError>()
                    .is_some_and(|error| error.kind == ErrorKind::Auth)
                {
                    self.mark_needs_reauth(&account, &error.to_string(), cancel)
                        .await?;
                }
                return Err(error);
            }
        };
        let (database, id, cancel) = (self.database.clone(), guard.id.clone(), cancel.clone());
        tokio::task::spawn_blocking(move || persist_refresh(&database, &id, &token, fresh, &cancel))
            .await?
    }

    pub(crate) async fn mark_needs_reauth(
        &self,
        account: &TokenAccount,
        reason: &str,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let (database, stored_account, stored_reason, cancel) = (
            self.database.clone(),
            account.clone(),
            reason.to_owned(),
            cancel.clone(),
        );
        let changed = tokio::task::spawn_blocking(move|| {
            let (account, reason) = (stored_account, stored_reason);
            cancel.check()?;
            let mut connection=database.open()?;
            let tx=connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if connection_mode(&read_publish_settings(&tx)?,&account.id)?!=ConnectionMode::OAuth {return Ok(false);}
            let now=now_ms();
            let changed=tx.execute("UPDATE pub_connections SET api_status='NeedsReauth',status_detail=?2,updated_at=?3 WHERE id=?1 AND api_status IN ('Connected','NeedsReauth')",params![account.id,reason,now])?;
            if changed>0 {tx.execute("INSERT INTO action_item(id,kind,ref_id,title,detail,created_at,resolved_at) VALUES (?1,'ConnectionNeedsReauth',?2,?3,?4,?5,NULL) ON CONFLICT(kind,ref_id) WHERE resolved_at IS NULL DO UPDATE SET title=excluded.title,detail=excluded.detail",params![platform::new_id()?,account.id,format!("Tài khoản \"{}\" cần kết nối lại",account.name),reason,now])?;}
            cancel.check()?;tx.commit()?;Ok::<_,Box<dyn std::error::Error+Send+Sync>>(changed > 0)
        }).await??;
        if changed {
            self.traffic.breaker.record_failure(
                &account.platform,
                &account.id,
                FailureKind::Auth,
                Some(reason),
            );
        }
        Ok(())
    }

    async fn auth_failure<T>(
        &self,
        account: &TokenAccount,
        reason: &str,
        cancel: &Cancellation,
    ) -> AppResult<T> {
        self.mark_needs_reauth(account, reason, cancel).await?;
        Err(PlatformError {
            provider: OAuthProvider::for_platform(&account.platform)?,
            kind: ErrorKind::Auth,
            status: None,
            code: None,
            retry_at: None,
        }
        .into())
    }

    pub async fn destination_token(
        &self,
        connection_id: &str,
        destination_id: &str,
        route: &AccountHttp,
        force: bool,
        cancel: &Cancellation,
    ) -> AppResult<String> {
        route.ensure_account(connection_id)?;
        let guard = self.lock(connection_id, cancel).await?;
        let (database, id, destination) = (
            self.database.clone(),
            connection_id.to_owned(),
            destination_id.to_owned(),
        );
        let found=tokio::task::spawn_blocking(move|| {
            let account=load_account(&database,&id)?;
            let connection=database.open_read_only()?;
            let attributes:String=connection.query_row("SELECT attributes_json FROM pub_destinations WHERE id=?1 AND connection_id=?2 AND removed_at IS NULL",params![destination,id],|row|row.get(0))?;
            let attributes:serde_json::Value=serde_json::from_str(&attributes)?;
            let reference=attributes.get("tokenRef").and_then(serde_json::Value::as_str).filter(|reference|!reference.is_empty()).map(str::to_owned);
            let token=reference.as_ref().map(|reference|OAuthVault::new(database.clone()).load_destination_token(&id,reference)).transpose()?.flatten().map(|secret|secret.as_str().map(str::to_owned)).transpose()?;
            Ok::<_,Box<dyn std::error::Error+Send+Sync>>((account,reference,token))
        }).await??;
        let (account, reference, token) = found;
        if account.status != "Connected" {
            return Err("Tài khoản cần kết nối API trước khi dùng kênh đích.".into());
        }
        if reference.is_some() {
            if force {
                return self
                    .auth_failure(
                        &account,
                        "Nền tảng từ chối token của Page; cần đăng nhập lại tài khoản.",
                        cancel,
                    )
                    .await;
            }
            return match token.filter(|token| !token.is_empty()) {
                Some(token) => Ok(token),
                None => {
                    self.auth_failure(
                        &account,
                        "Chưa có token của Page trên máy này; đăng nhập lại tài khoản.",
                        cancel,
                    )
                    .await
                }
            };
        }
        Ok(self
            .current(&guard, route, force, cancel)
            .await?
            .access_token)
    }
}

pub(crate) fn load_account(database: &Database, id: &str) -> AppResult<TokenAccount> {
    let connection = database.open_read_only()?;
    if connection_mode(&read_publish_settings(&connection)?, id)? != ConnectionMode::OAuth {
        return Err("Tài khoản đang chọn phiên web; không dùng token OAuth cũ.".into());
    }
    connection
        .query_row(
            "SELECT id,platform,display_name,api_status,scopes FROM pub_connections WHERE id=?1",
            [id],
            |row| {
                Ok(TokenAccount {
                    id: row.get(0)?,
                    platform: row.get(1)?,
                    name: row.get(2)?,
                    status: row.get(3)?,
                    scopes: row.get(4)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| "Không tìm thấy tài khoản.".into())
}

fn persist_refresh(
    database: &Database,
    id: &str,
    old: &StoredOAuthToken,
    fresh: StoredOAuthToken,
    cancel: &Cancellation,
) -> AppResult<StoredOAuthToken> {
    cancel.check()?;
    let mut connection = database.open()?;
    let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if connection_mode(&read_publish_settings(&tx)?, id)? != ConnectionMode::OAuth {
        return Err("Phương án kết nối đã đổi; không lưu token gia hạn.".into());
    }
    let status: String = tx.query_row(
        "SELECT api_status FROM pub_connections WHERE id=?1",
        [id],
        |row| row.get(0),
    )?;
    if status != "Connected" {
        return Err("Tài khoản đã ngắt kết nối hoặc cần đăng nhập lại; không ghi đè token.".into());
    }
    let vault = OAuthVault::new(database.clone());
    let current = vault
        .load_token(id)?
        .ok_or("Token đã bị xoá trong lúc gia hạn.")?;
    if current.access_token != old.access_token || current.refresh_token != old.refresh_token {
        return Err(
            "Token đã được thay bởi thao tác khác; thử lại thao tác để dùng token mới.".into(),
        );
    }
    let merged = vault.merge_token(id, fresh)?;
    SecretStore::set_in_transaction(
        &tx,
        "publishing",
        &format!("oauth-token:{id}"),
        &serde_json::to_string(&merged)?,
        "ok",
    )?;
    tx.execute(
        "UPDATE pub_connections SET token_expires_at=?2,updated_at=?3 WHERE id=?1",
        params![
            id,
            merged.expires_utc.map(|at| at.timestamp_millis()),
            now_ms()
        ],
    )?;
    cancel.check()?;
    tx.commit()?;
    Ok(merged)
}
