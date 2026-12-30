use super::{
    account_route::{NetworkRoute, change_route, route_running},
    machine_lock::{MachineRouteHold, MachineRouteLock},
    profiles::{self, ProxyProfileStore},
};
use crate::cancellation::{Cancellation, Cancelled};
use reqwest::Client;
use serde::Serialize;
use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use supermooo_core::{AppResult, now_ms};
use supermooo_data::Database;

#[derive(Clone, Serialize)]
pub struct RouteSnapshot {
    pub mode: String,
    pub proxy_uri: Option<String>,
    pub vpn_name: Option<String>,
    pub changed_at: i64,
}
#[derive(Clone, Serialize)]
pub struct IpCheck {
    pub ip: String,
    pub country: Option<String>,
}
struct State {
    snapshot: RouteSnapshot,
    proxy: Option<Arc<reqwest::Url>>,
    client: Client,
    created: Instant,
}
pub struct NetworkRouter {
    database: Database,
    lock: Arc<MachineRouteLock>,
    state: Mutex<State>,
    switch: tokio::sync::Mutex<()>,
}
pub struct GlobalHttp {
    pub client: Client,
    pub route: RouteSnapshot,
    tools_proxy: Option<Arc<reqwest::Url>>,
    _hold: MachineRouteHold,
}

pub fn parse_web_url(input: &str) -> AppResult<reqwest::Url> {
    let url = reqwest::Url::parse(input.trim()).map_err(|_| "URL HTTP/HTTPS không hợp lệ.")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("URL phải dùng HTTP hoặc HTTPS và không chứa thông tin đăng nhập.".into());
    }
    Ok(url)
}

impl NetworkRouter {
    pub fn vpn_names(&self) -> AppResult<Vec<String>> {
        super::native::windows_vpn_names()
    }
    pub async fn verify(&self, cancel: &Cancellation) -> AppResult<IpCheck> {
        let lease = self.acquire(cancel).await?;
        lease
            .run(
                async {
                    for endpoint in ["https://ipwho.is/", "https://ipapi.co/json/"] {
                        cancel.check()?;
                        let response = super::account_route::read_json(
                            lease.client.get(endpoint).timeout(Duration::from_secs(15)),
                            65_536,
                            cancel,
                        )
                        .await;
                        if let Ok(json) = response
                            && let Some(ip) = json
                                .get("ip")
                                .and_then(serde_json::Value::as_str)
                                .and_then(|ip| ip.parse::<std::net::IpAddr>().ok())
                        {
                            let country = json
                                .get("country_code")
                                .and_then(serde_json::Value::as_str)
                                .filter(|code| {
                                    code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic())
                                })
                                .map(str::to_ascii_uppercase);
                            return Ok(IpCheck {
                                ip: ip.to_string(),
                                country,
                            });
                        }
                    }
                    cancel.check()?;
                    Err("Không kiểm tra được IP; kiểm tra kết nối proxy/VPN.".into())
                },
                cancel,
            )
            .await
    }
    pub fn new(database: Database) -> AppResult<Arc<Self>> {
        Ok(Arc::new(Self {
            database,
            lock: Arc::new(MachineRouteLock::default()),
            state: Mutex::new(State {
                snapshot: RouteSnapshot {
                    mode: "direct".into(),
                    proxy_uri: None,
                    vpn_name: None,
                    changed_at: now_ms(),
                },
                proxy: None,
                client: client(None)?,
                created: Instant::now(),
            }),
            switch: tokio::sync::Mutex::new(()),
        }))
    }
    pub(super) fn machine_lock(&self) -> Arc<MachineRouteLock> {
        self.lock.clone()
    }
    pub fn current(&self) -> RouteSnapshot {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot
            .clone()
    }
    fn apply(&self, snapshot: RouteSnapshot, proxy: Option<Arc<reqwest::Url>>, client: Client) {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = State {
            snapshot,
            proxy,
            client,
            created: Instant::now(),
        };
    }
    pub async fn connect_proxy(&self, id: &str, cancel: &Cancellation) -> AppResult<()> {
        let _switch = tokio::select! {biased;_=cancel.cancelled()=>return Err(Cancelled.into()),guard=self.switch.lock()=>guard};
        let (database, id) = (self.database.clone(), id.to_owned());
        let (proxy, uri) = tokio::task::spawn_blocking(move || -> AppResult<_> {
            let profile = ProxyProfileStore::new(database.clone())
                .profiles()?
                .into_iter()
                .find(|profile| profile.id == id && profile.enabled)
                .ok_or("Hồ sơ proxy đã chọn không tồn tại hoặc đang tắt.")?;
            let url = profiles::authenticated_proxy_url(&database, &profile)?;
            Ok((Arc::new(url), profiles::display_uri(&profile)?))
        })
        .await??;
        let client = client(Some(&proxy))?;
        cancel.check()?;
        self.apply(
            RouteSnapshot {
                mode: "proxy".into(),
                proxy_uri: Some(uri),
                vpn_name: None,
                changed_at: now_ms(),
            },
            Some(proxy),
            client,
        );
        Ok(())
    }
    pub async fn connect_vpn(&self, name: &str, cancel: &Cancellation) -> AppResult<()> {
        let _switch = tokio::select! {biased;_=cancel.cancelled()=>return Err(Cancelled.into()),guard=self.switch.lock()=>guard};
        let route = vpn_route(name)?;
        let client = client(None)?;
        let hold = self
            .lock
            .write(None, "app-global", Duration::from_secs(60), cancel)
            .await?;
        if !route_running(&route, cancel).await?
            && let Err(error) = change_route(&route, true, cancel).await
        {
            hold.on_last_release(move || {
                Box::pin(async move { change_route(&route, false, &Cancellation::default()).await })
            });
            return match hold.release().await {
                Ok(()) => Err(error),
                Err(cleanup) => Err(format!("{error}; khôi phục VPN: {cleanup}").into()),
            };
        }
        self.apply(
            RouteSnapshot {
                mode: "vpn".into(),
                proxy_uri: None,
                vpn_name: Some(name.into()),
                changed_at: now_ms(),
            },
            None,
            client,
        );
        hold.release().await
    }
    pub async fn disconnect(&self, cancel: &Cancellation) -> AppResult<()> {
        let _switch = tokio::select! {biased;_=cancel.cancelled()=>return Err(Cancelled.into()),guard=self.switch.lock()=>guard};
        let client = client(None)?;
        if let Some(name) = self.current().vpn_name {
            let hold = self
                .lock
                .write(None, "app-global", Duration::from_secs(60), cancel)
                .await?;
            if let Err(error) = change_route(&vpn_route(&name)?, false, cancel).await {
                hold.release().await?;
                return Err(error);
            }
            self.apply(
                RouteSnapshot {
                    mode: "direct".into(),
                    proxy_uri: None,
                    vpn_name: None,
                    changed_at: now_ms(),
                },
                None,
                client,
            );
            hold.release().await?;
        } else {
            cancel.check()?;
            self.apply(
                RouteSnapshot {
                    mode: "direct".into(),
                    proxy_uri: None,
                    vpn_name: None,
                    changed_at: now_ms(),
                },
                None,
                client,
            );
        }
        Ok(())
    }
    pub(super) async fn current_client(
        &self,
        cancel: &Cancellation,
    ) -> AppResult<(Client, RouteSnapshot, Option<Arc<reqwest::Url>>)> {
        cancel.check()?;
        let (client, snapshot, tools_proxy) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.created.elapsed() >= Duration::from_secs(120) {
                state.client = client(state.proxy.as_deref())?;
                state.created = Instant::now();
            }
            (
                state.client.clone(),
                state.snapshot.clone(),
                state.proxy.clone(),
            )
        };
        if let Some(name) = &snapshot.vpn_name
            && !route_running(&vpn_route(name)?, cancel).await?
        {
            return Err(
                "VPN chung không hoạt động; chưa gửi request để tránh dùng nhầm IP.".into(),
            );
        }
        Ok((client, snapshot, tools_proxy))
    }
    pub async fn acquire(&self, cancel: &Cancellation) -> AppResult<GlobalHttp> {
        let hold = self
            .lock
            .read(None, Duration::from_secs(60), cancel)
            .await?;
        match self.current_client(cancel).await {
            Ok((client, route, tools_proxy)) => Ok(GlobalHttp {
                client,
                route,
                tools_proxy,
                _hold: hold,
            }),
            Err(error) => {
                hold.release().await?;
                Err(error)
            }
        }
    }
}
impl GlobalHttp {
    pub fn tools_proxy(&self) -> Option<&str> {
        self.tools_proxy.as_deref().map(reqwest::Url::as_str)
    }

    pub async fn run<T>(
        &self,
        call: impl Future<Output = AppResult<T>>,
        cancel: &Cancellation,
    ) -> AppResult<T> {
        let watch = async {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if let Some(name) = &self.route.vpn_name
                    && !route_running(&vpn_route(name)?, cancel).await?
                {
                    return Err("VPN chung rớt giữa request; đã dừng để tránh dùng nhầm IP.".into());
                }
            }
        };
        tokio::select! {biased;_=cancel.cancelled()=>Err(Cancelled.into()),result=watch=>result,result=call=>result}
    }
}
fn client(proxy: Option<&reqwest::Url>) -> AppResult<Client> {
    let mut builder = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .pool_idle_timeout(Duration::from_secs(120));
    if let Some(proxy) = proxy {
        builder = builder
            .proxy(reqwest::Proxy::all(proxy.as_str()).map_err(|_| "Không tạo được tuyến proxy.")?);
    }
    builder
        .build()
        .map_err(|_| "Không tạo được HTTP client cho tuyến chung.".into())
}
fn vpn_route(name: &str) -> AppResult<NetworkRoute> {
    if name.trim().is_empty() || name.starts_with(['/', '-']) || name.contains('\0') {
        return Err("Tên VPN không hợp lệ.".into());
    }
    Ok(NetworkRoute {
        id: "app-global".into(),
        name: name.into(),
        kind: "windows_vpn".into(),
        reference: Some(name.into()),
        expected_country: None,
        enabled: true,
    })
}
