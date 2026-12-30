use crate::{
    connections::read_publish_settings,
    http::{ErrorKind, PlatformError, request_json},
    meta_graph::{Graph, RESPONSE_LIMIT},
    oauth::{
        OAuthHttpClient, OAuthSession, OAuthSessionState, OAuthSessionStore, OAuthVault, Pkce,
        StoredOAuthToken,
    },
    oauth_callback::LoopbackCallback,
    oauth_discovery::{self, DiscoveredAccount},
    oauth_provider::{META_API, OAuthOptions, OAuthProvider},
    oauth_tokens::{OAuthTokenService, TokenAccount, load_account},
    traffic::{RequestContext, TrafficController},
};
use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use supermooo_core::{AppResult, now_ms, platform, publishing::ConnectionMode};
use supermooo_data::{Database, secrets::SecretStore, settings::field};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    network::account_route::{AccountHttp, AccountRoutes},
};
use tokio::{
    sync::{Mutex as AsyncMutex, OwnedMutexGuard},
    task::JoinHandle,
    time::Instant,
};

pub struct OAuthStart {
    pub session: OAuthSession,
    pub authorize_url: String,
}
#[derive(Clone, Serialize)]
pub struct DestinationRow {
    pub id: String,
    pub connection_id: String,
    pub platform: String,
    pub title: String,
    pub url: Option<String>,
    pub enabled: bool,
    #[serde(skip)]
    pub channel_edit_block: Option<&'static str>,
}
pub struct ChannelInfo {
    pub description: String,
    pub keywords: Option<Vec<String>>,
}
struct Connection {
    id: String,
    platform: String,
    name: String,
}
struct Prepared {
    connection: Connection,
    client_id: String,
    client_secret: String,
    options: OAuthOptions,
}
struct PendingLogin {
    session: OAuthSession,
    state: String,
    verifier: String,
}
struct LinkContext {
    id: String,
    platform: String,
    provider: OAuthProvider,
    default_scope: String,
}

pub struct OAuthConnectService {
    database: Database,
    routes: Arc<AccountRoutes>,
    traffic: Arc<TrafficController>,
    pub sessions: OAuthSessionStore,
    callback_gate: Arc<AsyncMutex<()>>,
    tasks: Mutex<HashMap<String, JoinHandle<()>>>,
    stopping: AtomicBool,
    pub tokens: Arc<crate::oauth_tokens::OAuthTokenService>,
    revisions: Mutex<HashMap<String, Arc<AtomicU64>>>,
}
impl OAuthConnectService {
    pub async fn authenticated_route(
        &self,
        id: &str,
        cancel: &Cancellation,
    ) -> AppResult<(AccountHttp, String)> {
        self.ensure_running()?;
        let route = self.routes.acquire(id, cancel).await?;
        match self.tokens.access_token(id, &route, cancel).await {
            Ok(token) => Ok((route, token)),
            Err(error) => {
                let _ = route.release().await;
                Err(error)
            }
        }
    }

    pub async fn authenticated_destination_route(
        &self,
        account: &str,
        destination: &str,
        cancel: &Cancellation,
    ) -> AppResult<(AccountHttp, String)> {
        self.ensure_running()?;
        let route = self.routes.acquire(account, cancel).await?;
        match self
            .tokens
            .destination_token(account, destination, &route, false, cancel)
            .await
        {
            Ok(token) => Ok((route, token)),
            Err(error) => finish_route(Err(error), route.release().await),
        }
    }

    pub async fn channel_info(
        &self,
        destination_id: &str,
        update: Option<ChannelInfo>,
        cancel: &Cancellation,
    ) -> AppResult<Option<ChannelInfo>> {
        self.ensure_running()?;
        let database = self.database.clone();
        let id = destination_id.to_owned();
        let target = tokio::task::spawn_blocking(move || channel_target(&database, &id)).await??;
        let update = update
            .map(|info| prepare_channel_update(target.provider, info))
            .transpose()?;
        let (route, token) = self
            .authenticated_destination_route(&target.account.id, destination_id, cancel)
            .await?;
        let context = self
            .traffic
            .scope(&target.account.platform, &target.account.id, true);
        let session = ChannelSession {
            route: &route,
            context,
            cancel,
            tokens: &self.tokens,
            destination_id,
            target: &target,
        };
        let result = route.run(session.call(token, update), cancel).await;
        let result = match result {
            Err(error) => {
                if is_channel_auth_error(error.as_ref())
                    && let Err(failure) = self
                        .tokens
                        .mark_needs_reauth(&target.account, &error.to_string(), cancel)
                        .await
                {
                    return finish_route(
                        Err(
                            format!("{error} Không lưu được trạng thái tài khoản: {failure}")
                                .into(),
                        ),
                        route.release().await,
                    );
                }
                Err(error)
            }
            Ok(None) => {
                let database = self.database.clone();
                let id = destination_id.to_owned();
                let audit = tokio::task::spawn_blocking(move || -> AppResult<()> {
                    database.open()?.execute(
                        "INSERT INTO audit_log(source,action,target,status,created_at) VALUES ('publishing:ipc','channel.info.update',?1,'ok',?2)",
                        params![id, now_ms()],
                    )?;
                    Ok(())
                }).await;
                match audit {
                    Ok(Ok(())) => Ok(None),
                    Ok(Err(error)) => {
                        Err(format!("Đã cập nhật kênh nhưng chưa ghi được nhật ký: {error}").into())
                    }
                    Err(error) => {
                        Err(format!("Đã cập nhật kênh nhưng chưa ghi được nhật ký: {error}").into())
                    }
                }
            }
            Ok(info) => Ok(info),
        };
        finish_route(result, route.release().await)
    }

    pub async fn refresh_connection(
        &self,
        id: &str,
        cancel: &Cancellation,
    ) -> AppResult<crate::oauth_tokens::TokenStatus> {
        self.ensure_running()?;
        let route = self.routes.acquire(id, cancel).await?;
        let result = async {
            let guard = self.tokens.lock(id, cancel).await?;
            let token = self.tokens.current(&guard, &route, true, cancel).await?;
            Ok(crate::oauth_tokens::TokenStatus::from(&token))
        }
        .await;
        finish_route(result, route.release().await)
    }

    pub async fn sync_destinations(&self, id: &str, cancel: &Cancellation) -> AppResult<()> {
        self.ensure_running()?;
        let route = self.routes.acquire(id, cancel).await?;
        let result=async {
            let guard=self.tokens.lock(id,cancel).await?;
            let (database,account_id)=(self.database.clone(),id.to_owned());
            let account=tokio::task::spawn_blocking(move||crate::oauth_tokens::load_account(&database,&account_id)).await??;
            if account.status!="Connected" {return Err("Tài khoản chưa kết nối API.".into());}
            let provider=OAuthProvider::for_platform(&account.platform)?;
            let context=self.traffic.scope(&account.platform,&account.id,true);
            let mut token=self.tokens.current(&guard,&route,false,cancel).await?;
            let mut found=route.run(oauth_discovery::discover(&route.client,&account.platform,&token.access_token,cancel,&context),cancel).await;
            if provider!=OAuthProvider::Meta&&found.as_ref().is_err_and(|error|error.downcast_ref::<crate::http::PlatformError>().is_some_and(|error|error.kind==crate::http::ErrorKind::Auth)) {
                token=self.tokens.current(&guard,&route,true,cancel).await?;
                found=route.run(oauth_discovery::discover(&route.client,&account.platform,&token.access_token,cancel,&context),cancel).await;
            }
            let found=match found {
                Ok(found)=>found,
                Err(error)=>{
                    if error.downcast_ref::<crate::http::PlatformError>().is_some_and(|error|error.kind==crate::http::ErrorKind::Auth) {self.tokens.mark_needs_reauth(&account,&error.to_string(),cancel).await?;}
                    return Err(error);
                }
            };
            let (database,cancel)=(self.database.clone(),cancel.clone());
            tokio::task::spawn_blocking(move|| {
                cancel.check()?;
                let mut connection=database.open()?;
                let tx=connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let (platform,status,external):(String,String,Option<String>)=tx.query_row("SELECT platform,api_status,external_account_id FROM pub_connections WHERE id=?1",[&account.id],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
                if platform!=account.platform||status!="Connected"||connection_mode(&read_publish_settings(&tx)?,&account.id)?!=ConnectionMode::OAuth {return Err("Trạng thái tài khoản đã đổi; chưa lưu danh sách kênh.".into());}
                if external.as_ref().is_some_and(|external|external!=&found.external_id) {return Err("Token không còn thuộc danh tính đã gắn; cần kết nối lại.".into());}
                let now=now_ms();
                store_destinations(&database,&tx,&account.id,&found.destinations,account.scopes.as_deref().unwrap_or_default(),now)?;
                tx.execute("INSERT INTO audit_log(source,action,target,status,created_at) VALUES ('publishing:ipc','oauth.sync',?1,?2,?3)",params![account.id,format!("channels={}",found.destinations.len()),now])?;
                cancel.check()?;tx.commit()?;Ok::<_,Box<dyn std::error::Error+Send+Sync>>(())
            }).await?
        }.await;
        finish_route(result, route.release().await)
    }

    pub async fn disconnect(
        &self,
        id: &str,
        revoke_at_platform: bool,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        self.ensure_running()?;
        self.sessions.cancel_connection(id);
        let _guard = self.tokens.lock(id, cancel).await?;
        self.revision(id).fetch_add(1, Ordering::AcqRel);
        self.sessions.cancel_connection(id);
        let (database, account_id) = (self.database.clone(), id.to_owned());
        let (account, token) = tokio::task::spawn_blocking(move || {
            let account = crate::oauth_tokens::load_account(&database, &account_id)?;
            let token = OAuthVault::new(database).load_token(&account_id)?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((account, token))
        })
        .await??;
        if revoke_at_platform && let Some(token) = token {
            let revoked = async {
                let provider = OAuthProvider::for_platform(&account.platform)?;
                self.traffic.breaker.reset(id);
                let route = self.routes.acquire(id, cancel).await?;
                let result = async {
                    let (database, platform) = (self.database.clone(), account.platform.clone());
                    let client = tokio::task::spawn_blocking(move || {
                        OAuthVault::new(database).load_client(&platform)
                    })
                    .await??;
                    let http = OAuthHttpClient::for_account(
                        route.client.clone(),
                        self.traffic.scope(&account.platform, id, true),
                    );
                    let access = if provider == OAuthProvider::TikTok {
                        if token.expires_utc.is_some_and(|expiry| {
                            expiry > Utc::now() + chrono::Duration::minutes(5)
                        }) || token.refresh_token.is_none()
                        {
                            token.access_token.clone()
                        } else if let Some((client_id, client_secret)) = &client {
                            route
                                .run(
                                    http.refresh(
                                        provider.token_endpoint(),
                                        client_id,
                                        client_secret,
                                        token
                                            .refresh_token
                                            .as_deref()
                                            .ok_or("Thiếu refresh token.")?,
                                    ),
                                    cancel,
                                )
                                .await?
                                .access_token
                        } else {
                            token.access_token.clone()
                        }
                    } else {
                        token
                            .refresh_token
                            .as_ref()
                            .unwrap_or(&token.access_token)
                            .clone()
                    };
                    route
                        .run(
                            http.revoke(
                                provider,
                                client
                                    .as_ref()
                                    .map(|(id, secret)| (id.as_str(), secret.as_str())),
                                &access,
                                cancel,
                            ),
                            cancel,
                        )
                        .await
                }
                .await;
                finish_route(result, route.release().await)
            }
            .await;
            if let Err(error) = revoked {
                return Err(format!("Không thu hồi được quyền tại nền tảng: {error}. Token trên máy chưa bị xoá; chọn chỉ xoá trên máy nếu muốn.").into());
            }
        }
        let (database, id, cancel) = (self.database.clone(), id.to_owned(), cancel.clone());
        tokio::task::spawn_blocking(move || {
            disconnect_local(&database, &id, revoke_at_platform, &cancel)
        })
        .await?
    }
    pub fn new(database: Database, routes: Arc<AccountRoutes>) -> Arc<Self> {
        let traffic = TrafficController::new(database.clone());
        Arc::new(Self {
            tokens: crate::oauth_tokens::OAuthTokenService::new(database.clone(), traffic.clone()),
            traffic,
            revisions: Mutex::new(HashMap::new()),
            database,
            routes,
            sessions: OAuthSessionStore::default(),
            callback_gate: Arc::new(AsyncMutex::new(())),
            tasks: Mutex::new(HashMap::new()),
            stopping: AtomicBool::new(false),
        })
    }

    pub fn breaker(&self) -> &crate::resilience::CircuitBreaker {
        &self.traffic.breaker
    }

    pub fn traffic(&self) -> &Arc<TrafficController> {
        &self.traffic
    }

    pub async fn start(
        self: &Arc<Self>,
        connection_id: &str,
        cancel: &Cancellation,
    ) -> AppResult<OAuthStart> {
        self.ensure_running()?;
        let revision = self.revision(connection_id);
        let expected = revision.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let (database, id) = (self.database.clone(), connection_id.to_owned());
        let prepared = tokio::task::spawn_blocking(move || prepare(&database, &id)).await??;
        self.sessions.cancel_connection(connection_id);
        let gate = tokio::select! {
            biased;
            _=cancel.cancelled()=>return Err("Đã huỷ bắt đầu đăng nhập.".into()),
            guard=tokio::time::timeout(Duration::from_secs(2),self.callback_gate.clone().lock_owned())=>guard.map_err(|_|"Đang có phiên đăng nhập khác hoặc phiên trước đang đóng; hoàn tất/huỷ rồi thử lại.")?,
        };
        self.ensure_running()?;
        let provider = OAuthProvider::for_platform(&prepared.connection.platform)?;
        if provider == OAuthProvider::Meta && prepared.options.meta_webview {
            return Err("Luồng Meta trong trình duyệt nhúng đang được chuyển đổi; chọn đăng nhập bằng trình duyệt hệ thống trong Cài đặt để dùng callback.".into());
        }
        let route = self.routes.acquire(connection_id, cancel).await?;
        self.ensure_running()?;
        let listener = LoopbackCallback::bind(
            provider.callback_name(),
            provider.callback_host(&prepared.options),
        )
        .await?;
        let state = Pkce::new_state()?;
        let verifier = Pkce::new_verifier()?;
        let authorize_url = provider.authorize_url(
            &prepared.client_id,
            listener.redirect_uri(),
            &state,
            &verifier,
            &prepared.options,
        )?;
        let _account_lock = self.tokens.lock(connection_id, cancel).await?;
        if revision.load(Ordering::Acquire) != expected {
            return Err("Yêu cầu đăng nhập đã bị thay thế hoặc tài khoản đã ngắt kết nối.".into());
        }
        let session = self.sessions.start(connection_id)?;
        let cancel = self.sessions.cancellation(&session.id)?;
        let (service, session_copy) = (self.clone(), session.clone());
        let task = tokio::spawn(async move {
            service
                .run(
                    PendingLogin {
                        session: session_copy,
                        state,
                        verifier,
                    },
                    prepared,
                    listener,
                    route,
                    cancel,
                    gate,
                )
                .await;
        });
        let mut tasks = self
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tasks.retain(|_, task| !task.is_finished());
        tasks.insert(session.id.clone(), task);
        Ok(OAuthStart {
            session,
            authorize_url,
        })
    }

    fn ensure_running(&self) -> AppResult<()> {
        if self.stopping.load(Ordering::Acquire) {
            return Err("Ứng dụng đang đóng; không mở phiên đăng nhập mới.".into());
        }
        Ok(())
    }

    fn revision(&self, id: &str) -> Arc<AtomicU64> {
        self.revisions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(id.into())
            .or_insert_with(|| Arc::new(AtomicU64::new(0)))
            .clone()
    }

    async fn run(
        &self,
        login: PendingLogin,
        prepared: Prepared,
        listener: LoopbackCallback,
        route: AccountHttp,
        cancel: Cancellation,
        _gate: OwnedMutexGuard<()>,
    ) {
        let PendingLogin {
            session,
            state,
            verifier,
        } = login;
        let proof = (state, verifier);
        let lifetime = (session.expires_utc - Utc::now())
            .to_std()
            .unwrap_or_default();
        let result = tokio::time::timeout(
            lifetime,
            self.complete(&session, &prepared, listener, &proof, &route, &cancel),
        )
        .await
        .unwrap_or_else(|_| {
            self.sessions.expire();
            Err("Phiên đăng nhập đã hết hạn.".into())
        });
        let cleanup = route.release().await;
        if let Err(error) = &cleanup {
            eprintln!("Không khôi phục được tuyến mạng sau OAuth: {error}");
        }
        if self
            .sessions
            .get(&session.id)
            .is_some_and(|session| !session.state.is_final())
        {
            let (state, message) = match (result, cleanup) {
                (Ok(()), Ok(())) => (
                    OAuthSessionState::Connected,
                    format!("Đã kết nối {}.", prepared.connection.name),
                ),
                (Ok(()), Err(error)) => (
                    OAuthSessionState::Failed,
                    format!("Đã lưu kết nối; cần kiểm tra lại tuyến mạng: {error}"),
                ),
                (Err(error), _) => (
                    if cancel.is_cancelled() {
                        OAuthSessionState::Cancelled
                    } else {
                        OAuthSessionState::Failed
                    },
                    error.to_string(),
                ),
            };
            if let Err(error) = self.sessions.finish(&session.id, state, &message) {
                eprintln!("Không cập nhật được trạng thái phiên OAuth: {error}");
            }
        }
    }

    async fn complete(
        &self,
        session: &OAuthSession,
        prepared: &Prepared,
        listener: LoopbackCallback,
        proof: &(String, String),
        route: &AccountHttp,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let redirect = listener.redirect_uri().to_owned();
        let code = listener
            .wait(&proof.0, Instant::now() + Duration::from_secs(600), cancel)
            .await?;
        self.sessions.finish(
            &session.id,
            OAuthSessionState::Exchanging,
            "Đang xác minh danh tính và đồng bộ kênh…",
        )?;
        route.reverify(cancel).await?;
        let provider = OAuthProvider::for_platform(&prepared.connection.platform)?;
        self.traffic.breaker.reset(&prepared.connection.id);
        let context =
            self.traffic
                .scope(&prepared.connection.platform, &prepared.connection.id, true);
        let http = OAuthHttpClient::for_account(route.client.clone(), context.clone());
        let token = route
            .run(
                http.exchange_code(
                    provider.token_endpoint(),
                    &prepared.client_id,
                    &prepared.client_secret,
                    &code,
                    &redirect,
                    &proof.1,
                ),
                cancel,
            )
            .await?
            .into_stored(Utc::now())?;
        let discovered = route
            .run(
                oauth_discovery::discover(
                    &route.client,
                    &prepared.connection.platform,
                    &token.access_token,
                    cancel,
                    &context,
                ),
                cancel,
            )
            .await?;
        let (database, id, platform, cancel) = (
            self.database.clone(),
            prepared.connection.id.clone(),
            prepared.connection.platform.clone(),
            cancel.clone(),
        );
        let _account_lock = self.tokens.lock(&id, &cancel).await?;
        let default_scope = provider.scopes(&prepared.options).join(" ");
        tokio::task::spawn_blocking(move || {
            store_linked(
                &database,
                LinkContext {
                    id,
                    platform,
                    provider,
                    default_scope,
                },
                token,
                discovered,
                &cancel,
            )
        })
        .await??;
        self.traffic.breaker.reset(&prepared.connection.id);
        Ok(())
    }

    pub fn list_destinations(&self) -> AppResult<Vec<DestinationRow>> {
        let connection = self.database.open_read_only()?;
        let settings = read_publish_settings(&connection)?;
        let mut statement=connection.prepare("SELECT d.id,d.connection_id,d.platform,d.title,d.url,d.enabled,d.remote_id,c.scopes FROM pub_destinations d JOIN pub_connections c ON c.id=d.connection_id WHERE d.removed_at IS NULL ORDER BY d.title COLLATE NOCASE,d.id")?;
        let rows = statement.query_map([], |row| {
            let platform: String = row.get(2)?;
            let scopes: Option<String> = row.get(7)?;
            Ok((
                DestinationRow {
                    id: row.get(0)?,
                    connection_id: row.get(1)?,
                    channel_edit_block: channel_edit_block(&platform, scopes.as_deref()),
                    platform,
                    title: row.get(3)?,
                    url: row.get(4)?,
                    enabled: row.get(5)?,
                },
                row.get::<_, String>(6)?,
            ))
        })?;
        let mut result = Vec::new();
        for row in rows {
            let (row, remote) = row?;
            let mode = connection_mode(&settings, &row.connection_id)?;
            if (mode == ConnectionMode::WebSession) == (remote == "web-session") {
                result.push(row);
            }
        }
        Ok(result)
    }

    pub fn cancel_all(&self) {
        self.sessions.cancel_all();
    }
    pub async fn shutdown(&self) -> AppResult<()> {
        self.stopping.store(true, Ordering::Release);
        self.sessions.cancel_all();
        let _gate = self.callback_gate.lock().await;
        let tasks: Vec<_> = self
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .map(|(_, task)| task)
            .collect();
        for task in tasks {
            task.await
                .map_err(|_| "Tác vụ OAuth kết thúc bất thường.")?;
        }
        self.routes.settle().await
    }
}

struct ChannelTarget {
    account: TokenAccount,
    provider: OAuthProvider,
    remote_id: String,
}

fn channel_target(database: &Database, destination_id: &str) -> AppResult<ChannelTarget> {
    let connection = database.open_read_only()?;
    let (account_id, platform, remote_id, removed, attributes): (String, String, String, bool, String) =
        connection.query_row(
            "SELECT connection_id,platform,remote_id,removed_at IS NOT NULL,attributes_json FROM pub_destinations WHERE id=?1",
            [destination_id],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)),
        ).optional()?.ok_or("Không tìm thấy kênh đích.")?;
    if removed {
        return Err("Kênh không còn trên nền tảng. Hãy đồng bộ kênh.".into());
    }
    let account = load_account(database, &account_id)?;
    if account.status != "Connected" {
        return Err("Tài khoản chưa kết nối API hoặc cần kết nối lại.".into());
    }
    if account.platform != platform {
        return Err("Kênh đích không thuộc nền tảng của tài khoản.".into());
    }
    if let Some(reason) = channel_edit_block(&platform, account.scopes.as_deref()) {
        return Err(reason.into());
    }
    if platform == "Facebook" {
        let attributes: Value = serde_json::from_str(&attributes)?;
        if !crate::meta_graph::id_valid(&remote_id)
            || attributes.get("tokenRef").and_then(Value::as_str) != Some(&remote_id)
        {
            return Err(
                "Kênh Facebook chưa có tham chiếu token Page hợp lệ. Hãy đồng bộ kênh.".into(),
            );
        }
    }
    Ok(ChannelTarget {
        account,
        provider: OAuthProvider::for_platform(&platform)?,
        remote_id,
    })
}

fn channel_edit_block(platform: &str, scopes: Option<&str>) -> Option<&'static str> {
    let note = match platform {
        "YouTube" => {
            "Thiếu quyền youtube.force-ssl. Hãy bật quyền tương ứng trong Cài đặt → Đăng bài, rồi kết nối lại."
        }
        "Facebook" => {
            "Thiếu quyền pages_manage_metadata hoặc quyền đọc Page. Hãy bật quyền sửa thông tin Page trong Cài đặt → Đăng bài, rồi kết nối lại."
        }
        _ => return Some("Nền tảng không hỗ trợ sửa thông tin kênh qua API."),
    };
    let caps = oauth_discovery::capabilities(platform, scopes.unwrap_or_default(), false);
    let supported = caps.as_array().is_some_and(|items| {
        items.iter().any(|item| {
            item.get("capability").and_then(Value::as_str) == Some("UpdateChannelInfo")
                && item.get("status").and_then(Value::as_str) == Some("Supported")
        })
    });
    (!supported).then_some(note)
}

struct ChannelSession<'a> {
    route: &'a AccountHttp,
    context: RequestContext,
    cancel: &'a Cancellation,
    tokens: &'a OAuthTokenService,
    destination_id: &'a str,
    target: &'a ChannelTarget,
}

impl ChannelSession<'_> {
    async fn call(
        &self,
        mut token: String,
        update: Option<ChannelInfo>,
    ) -> AppResult<Option<ChannelInfo>> {
        match self.target.provider {
            OAuthProvider::Google => {
                const API: &str =
                    "https://www.googleapis.com/youtube/v3/channels?part=brandingSettings";
                let mut read_url = reqwest::Url::parse(API)?;
                read_url
                    .query_pairs_mut()
                    .append_pair("id", &self.target.remote_id);
                let mut item = self
                    .youtube(
                        &mut token,
                        &self.context.clone().with_quota(1, "channels.list"),
                        || self.route.client.get(read_url.clone()),
                    )
                    .await?;
                let item = item
                    .pointer_mut("/items/0")
                    .and_then(Value::as_object_mut)
                    .ok_or("Không tìm thấy kênh YouTube.")?;
                let mut branding = item.remove("brandingSettings").unwrap_or_default();
                if let Some(update) = update {
                    // YouTube ghi đè cả part; giữ các trường khác của brandingSettings.
                    if !branding.is_object() {
                        branding = json!({});
                    }
                    if !branding["channel"].is_object() {
                        branding["channel"] = json!({});
                    }
                    branding["channel"]["description"] = json!(update.description);
                    if let Some(keywords) = update.keywords {
                        branding["channel"]["keywords"] = json!(join_youtube_keywords(&keywords));
                    }
                    let payload = json!({"id":self.target.remote_id,"brandingSettings":branding});
                    self.route.reverify(self.cancel).await?;
                    self.youtube(
                        &mut token,
                        &self.context.clone().with_quota(50, "channels.update"),
                        || self.route.client.put(API).json(&payload),
                    )
                    .await?;
                    Ok(None)
                } else {
                    let channel = &branding["channel"];
                    Ok(Some(ChannelInfo {
                        description: channel["description"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        keywords: Some(split_youtube_keywords(
                            channel["keywords"].as_str().unwrap_or_default(),
                        )),
                    }))
                }
            }
            OAuthProvider::Meta => {
                let graph = Graph {
                    route: self.route,
                    token: &token,
                    context: &self.context,
                    cancel: self.cancel,
                };
                let url = format!("{META_API}/{}", self.target.remote_id);
                if let Some(update) = update {
                    let response = graph.post(&url, &[("about", &update.description)]).await?;
                    if response.get("success").and_then(Value::as_bool) == Some(false) {
                        return Err("Facebook không xác nhận đã cập nhật Page.".into());
                    }
                    Ok(None)
                } else {
                    let response = graph.get(&format!("{url}?fields=about")).await?;
                    Ok(Some(ChannelInfo {
                        description: response["about"].as_str().unwrap_or_default().to_owned(),
                        keywords: None,
                    }))
                }
            }
            OAuthProvider::TikTok => {
                Err("Nền tảng không hỗ trợ sửa thông tin kênh qua API.".into())
            }
        }
    }

    async fn youtube(
        &self,
        token: &mut String,
        context: &RequestContext,
        make_request: impl Fn() -> reqwest::RequestBuilder,
    ) -> AppResult<Value> {
        let send = |token: &str, quota| {
            request_json(
                make_request().bearer_auth(token),
                OAuthProvider::Google,
                RESPONSE_LIMIT,
                self.cancel,
                Some(quota),
            )
        };
        let result = send(token, context).await;
        if !result.as_ref().is_err_and(|error| {
            error
                .downcast_ref::<PlatformError>()
                .is_some_and(|error| error.status == Some(401))
        }) {
            return result;
        }
        *token = self
            .tokens
            .destination_token(
                &self.target.account.id,
                self.destination_id,
                self.route,
                true,
                self.cancel,
            )
            .await?;
        self.route.reverify(self.cancel).await?;
        send(token, &self.context).await
    }
}

fn is_channel_auth_error(error: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
    error
        .downcast_ref::<PlatformError>()
        .is_some_and(|error| error.kind == ErrorKind::Auth)
}

fn prepare_channel_update(
    provider: OAuthProvider,
    mut info: ChannelInfo,
) -> AppResult<ChannelInfo> {
    info.description = info.description.trim().to_owned();
    if provider != OAuthProvider::Google {
        info.keywords = None;
        return Ok(info);
    }
    if info.description.encode_utf16().count() > 1000 {
        return Err("Mô tả kênh tối đa 1000 ký tự.".into());
    }
    if let Some(keywords) = &mut info.keywords {
        let mut unique = std::collections::HashSet::new();
        for keyword in keywords.iter_mut() {
            *keyword = keyword.trim().to_owned();
        }
        keywords.retain(|keyword| !keyword.is_empty() && unique.insert(keyword.to_uppercase()));
        if keywords.iter().any(|keyword| keyword.contains('"')) {
            return Err("Từ khoá kênh không được chứa dấu nháy kép.".into());
        }
        if join_youtube_keywords(keywords).encode_utf16().count() > 500 {
            return Err("Từ khoá kênh tối đa 500 ký tự, tính cả dấu cách và dấu nháy.".into());
        }
    }
    Ok(info)
}

fn join_youtube_keywords(keywords: &[String]) -> String {
    keywords
        .iter()
        .map(|keyword| {
            if keyword.chars().any(char::is_whitespace) {
                format!("\"{keyword}\"")
            } else {
                keyword.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn split_youtube_keywords(value: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for character in value.chars() {
        match character {
            '"' => quoted = !quoted,
            character if character.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    result.push(std::mem::take(&mut current));
                }
            }
            character => current.push(character),
        }
    }
    if !current.is_empty() {
        result.push(current);
    }
    result
}

fn finish_route<T>(result: AppResult<T>, cleanup: AppResult<()>) -> AppResult<T> {
    match (result, cleanup) {
        (Ok(value), Ok(())) => Ok(value),
        (Ok(_), Err(error)) => Err(format!(
            "Thao tác đã hoàn tất nhưng chưa khôi phục được tuyến mạng: {error}"
        )
        .into()),
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(cleanup)) => {
            Err(format!("{error}. Chưa khôi phục được tuyến mạng: {cleanup}").into())
        }
    }
}

fn disconnect_local(
    database: &Database,
    id: &str,
    revoke: bool,
    cancel: &Cancellation,
) -> AppResult<()> {
    cancel.check()?;
    let mut connection = database.open()?;
    let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if connection_mode(&read_publish_settings(&tx)?, id)? != ConnectionMode::OAuth {
        return Err("Phương án kết nối đã đổi; chưa xoá thông tin OAuth.".into());
    }
    let now = now_ms();
    let references = {
        let mut statement =
            tx.prepare("SELECT attributes_json FROM pub_destinations WHERE connection_id=?1")?;
        let values = statement
            .query_map([id], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        let mut references = std::collections::HashSet::new();
        for value in values {
            let attributes: serde_json::Value = serde_json::from_str(&value)?;
            if let Some(reference) = attributes
                .get("tokenRef")
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.is_empty())
            {
                references.insert(reference.to_owned());
            }
        }
        references
    };
    tx.execute(
        "DELETE FROM secret WHERE scope='publishing' AND name=?1",
        [format!("oauth-token:{id}")],
    )?;
    for reference in references {
        tx.execute(
            "DELETE FROM secret WHERE scope='publishing' AND name=?1",
            [format!("oauth-dest-token:{id}:{reference}")],
        )?;
    }
    tx.execute("UPDATE pub_connections SET api_status=?2,scopes=NULL,token_expires_at=NULL,status_detail=?3,updated_at=?4 WHERE id=?1",params![id,if revoke {"Revoked"}else{"NotConnected"},if revoke {"Đã thu hồi quyền tại nền tảng."}else{"Đã xoá token trên máy."},now])?;
    tx.execute("UPDATE pub_publications SET status='NeedsAction',last_error='Tài khoản đã ngắt kết nối API; kết nối lại để tiếp tục.',blocked_reason='Auth',updated_at=?2 WHERE status IN ('Scheduled','RetryScheduled') AND destination_id IN (SELECT id FROM pub_destinations WHERE connection_id=?1)",params![id,now])?;
    tx.execute("UPDATE action_item SET resolved_at=?2 WHERE kind IN ('ConnectionNeedsReauth','ConnectionTokenExpiring') AND ref_id=?1 AND resolved_at IS NULL",params![id,now])?;
    tx.execute("INSERT INTO audit_log(source,action,target,status,created_at) VALUES ('publishing:ipc',?1,?2,'ok',?3)",params![if revoke {"oauth.revoke"}else{"oauth.disconnect"},id,now])?;
    cancel.check()?;
    tx.commit()?;
    Ok(())
}

fn store_destinations(
    database: &Database,
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    destinations: &[oauth_discovery::LinkedDestination],
    scope: &str,
    now: i64,
) -> AppResult<()> {
    tx.execute("UPDATE pub_destinations SET removed_at=?2,updated_at=?2 WHERE connection_id=?1 AND removed_at IS NULL",params![id,now])?;
    let mut written_tokens = std::collections::HashSet::new();
    let has_media_host = oauth_discovery::has_media_host(database, &read_publish_settings(tx)?)?;
    for destination in destinations {
        if let (Some(reference), Some(token)) = (&destination.token_ref, &destination.token)
            && written_tokens.insert(reference)
        {
            SecretStore::set_in_transaction(
                tx,
                "publishing",
                &format!("oauth-dest-token:{id}:{reference}"),
                token,
                "ok",
            )?;
        }
        let caps = oauth_discovery::capabilities(&destination.platform, scope, has_media_host);
        tx.execute("INSERT INTO pub_destinations(id,connection_id,platform,remote_id,title,url,uploads_playlist_id,attributes_json,capabilities_json,enabled,synced_at,removed_at,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,1,?10,NULL,?10,?10) ON CONFLICT(connection_id,remote_id) DO UPDATE SET title=excluded.title,url=excluded.url,uploads_playlist_id=excluded.uploads_playlist_id,attributes_json=excluded.attributes_json,capabilities_json=excluded.capabilities_json,synced_at=excluded.synced_at,removed_at=NULL,updated_at=excluded.updated_at",params![platform::new_id()?,id,destination.platform,destination.remote_id,destination.title,destination.url,destination.uploads_playlist_id,serde_json::to_string(&destination.attributes)?,caps.to_string(),now])?;
    }
    Ok(())
}

pub(crate) fn connection_mode(settings: &serde_json::Value, id: &str) -> AppResult<ConnectionMode> {
    let value = field(settings, "Values")
        .and_then(|values| values.get(format!("publishing.connection_mode:{id}")));
    let saved = value
        .map(|value| {
            value
                .as_str()
                .ok_or("Phương án kết nối đã lưu không đúng định dạng.")
        })
        .transpose()?;
    Ok(ConnectionMode::from_setting(saved)?)
}
fn prepare(database: &Database, id: &str) -> AppResult<Prepared> {
    let connection = database.open_read_only()?;
    let settings = read_publish_settings(&connection)?;
    if connection_mode(&settings, id)? != ConnectionMode::OAuth {
        return Err(
            "Tài khoản đang chọn phiên web; chuyển lại API chính thức để dùng OAuth.".into(),
        );
    }
    let account = connection
        .query_row(
            "SELECT id,platform,display_name FROM pub_connections WHERE id=?1",
            [id],
            |row| {
                Ok(Connection {
                    id: row.get(0)?,
                    platform: row.get(1)?,
                    name: row.get(2)?,
                })
            },
        )
        .optional()?
        .ok_or("Không tìm thấy tài khoản.")?;
    let (client_id, client_secret) = OAuthVault::new(database.clone())
        .load_client(&account.platform)?
        .ok_or(
            "Chưa cấu hình OAuth client cho nền tảng; nhập trong Cài đặt & hệ thống → Đăng bài.",
        )?;
    Ok(Prepared {
        connection: account,
        client_id,
        client_secret,
        options: OAuthOptions::load(database)?,
    })
}

fn store_linked(
    database: &Database,
    context: LinkContext,
    mut fresh: StoredOAuthToken,
    discovered: DiscoveredAccount,
    cancel: &Cancellation,
) -> AppResult<()> {
    let LinkContext {
        id,
        platform,
        provider,
        default_scope,
    } = context;
    let (id, platform, default_scope) = (id.as_str(), platform.as_str(), default_scope.as_str());
    cancel.check()?;
    let mut connection = database.open()?;
    let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let current: Option<(String, Option<String>)> = tx
        .query_row(
            "SELECT platform,external_account_id FROM pub_connections WHERE id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (current_platform, external) = current.ok_or("Tài khoản đã bị xoá trong lúc đăng nhập.")?;
    if current_platform != platform
        || external
            .as_ref()
            .is_some_and(|external| external != &discovered.external_id)
    {
        return Err("Bạn vừa đăng nhập tài khoản khác với tài khoản đã gắn; hãy tạo tài khoản mới cho danh tính đó.".into());
    }
    if connection_mode(&read_publish_settings(&tx)?, id)? != ConnectionMode::OAuth {
        return Err("Phương án kết nối đã đổi trong lúc đăng nhập; chưa lưu token mới.".into());
    }
    let duplicate:Option<String>=tx.query_row("SELECT display_name FROM pub_connections WHERE provider=?1 AND external_account_id=?2 AND id<>?3",params![provider.name(),discovered.external_id,id],|row|row.get(0)).optional()?;
    if let Some(name) = duplicate {
        return Err(
            format!("Danh tính nền tảng này đã được kết nối ở tài khoản \"{name}\".").into(),
        );
    }
    if let Some(scope) = discovered.granted_scopes {
        fresh.scope = Some(scope);
    }
    let token = OAuthVault::new(database.clone()).merge_token(id, fresh)?;
    let scope = token.scope.as_deref().unwrap_or(default_scope);
    SecretStore::set_in_transaction(
        &tx,
        "publishing",
        &format!("oauth-token:{id}"),
        &serde_json::to_string(&token)?,
        "ok",
    )?;
    let now = now_ms();
    let detail = if token.refresh_token.is_some() {
        None
    } else if provider == OAuthProvider::Meta {
        Some("Token Meta không có refresh token; cần đăng nhập lại trước khi hết hạn.")
    } else {
        Some("Nền tảng không cấp refresh token; cần kết nối lại khi access token hết hạn.")
    };
    tx.execute("UPDATE pub_connections SET api_status='Connected',provider=?2,external_account_id=?3,scopes=?4,token_expires_at=?5,status_detail=?6,updated_at=?7 WHERE id=?1",params![id,provider.name(),discovered.external_id,scope,token.expires_utc.map(|at|at.timestamp_millis()),detail,now])?;
    store_destinations(database, &tx, id, &discovered.destinations, scope, now)?;
    tx.execute("UPDATE action_item SET resolved_at=?2 WHERE ref_id=?1 AND resolved_at IS NULL AND kind IN ('ConnectionNeedsReauth','CircuitOpen','ConnectionTokenExpiring','VpnDown')",params![id,now])?;
    tx.execute("UPDATE action_item SET resolved_at=?2 WHERE resolved_at IS NULL AND kind IN ('PublishNeedsAction','PublishFailed','PublishUnknown','PublishAwaitingUser') AND ref_id IN (SELECT p.id FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id WHERE d.connection_id=?1 AND p.status='NeedsAction' AND p.blocked_reason='Auth')",params![id,now])?;
    let requeued=tx.execute("UPDATE pub_publications SET status=CASE WHEN remote_id IS NOT NULL THEN 'Processing' WHEN upload_session_uri IS NOT NULL THEN 'RetryScheduled' ELSE 'Scheduled' END,job_id=NULL,dispatch_at=CASE WHEN use_native_schedule=1 OR scheduled_at IS NULL OR scheduled_at<?2 THEN ?2 ELSE scheduled_at END,next_check_at=CASE WHEN remote_id IS NOT NULL THEN CASE WHEN use_native_schedule=1 OR scheduled_at IS NULL OR scheduled_at<?2 THEN ?2 ELSE scheduled_at END ELSE NULL END,last_error=NULL,blocked_reason=NULL,updated_at=?2 WHERE status='NeedsAction' AND blocked_reason='Auth' AND destination_id IN (SELECT id FROM pub_destinations WHERE connection_id=?1)",params![id,now])?;
    tx.execute("INSERT INTO audit_log(source,action,target,status,created_at) VALUES ('publishing:worker','oauth.connected',?1,?2,?3)",params![id,format!("channels={}; requeued={requeued}",discovered.destinations.len()),now])?;
    cancel.check()?;
    tx.commit()?;
    Ok(())
}
