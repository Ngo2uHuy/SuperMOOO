use super::{
    geo_ip::GeoIpLookup,
    machine_lock::{MachineRouteHold, MachineRouteLock, RouteBusy},
    profiles::{self, ProxyProfile, display_uri, proxy_builder},
    router::{IpCheck, NetworkRouter},
};
use crate::{
    cancellation::{Cancellation, Cancelled},
    process::{self, ProcessSpec},
};
use reqwest::Client;
use rusqlite::{OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    ffi::OsString,
    future::Future,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use supermooo_core::{AppResult, platform};
use supermooo_data::{
    Database,
    settings::{SettingsStore, field},
};

fn enabled() -> bool {
    true
}
fn stable_country() -> String {
    "stable_country".into()
}
fn strict() -> String {
    "strict".into()
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub struct NetworkRoute {
    #[serde(alias = "id")]
    pub id: String,
    #[serde(alias = "name")]
    pub name: String,
    #[serde(alias = "kind")]
    pub kind: String,
    #[serde(rename = "Ref", alias = "ref")]
    pub reference: Option<String>,
    #[serde(alias = "expectedCountry")]
    pub expected_country: Option<String>,
    #[serde(default = "enabled", alias = "enabled")]
    pub enabled: bool,
}

impl NetworkRoute {
    pub fn is_machine_wide(&self) -> bool {
        matches!(self.kind.as_str(), "windows_vpn" | "wireguard")
    }

    fn supported(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "direct" | "proxy" | "windows_vpn" | "wireguard" | "manual_vpn"
        )
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IpPolicy {
    pub route_id: String,
    pub fallback_route_ids: Option<Vec<String>>,
    pub country_code: Option<String>,
    #[serde(default = "stable_country")]
    pub ip_mode: String,
    pub pinned_ip: Option<String>,
    #[serde(default = "strict")]
    pub failover: String,
    pub approved_fallback_route_id: Option<String>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl Default for IpPolicy {
    fn default() -> Self {
        Self {
            route_id: String::new(),
            fallback_route_ids: None,
            country_code: None,
            ip_mode: stable_country(),
            pinned_ip: None,
            failover: strict(),
            approved_fallback_route_id: None,
            extra: Map::new(),
        }
    }
}
struct RouteConfig {
    route_profile_id: Option<String>,
    policy: Option<IpPolicy>,
    routes: Vec<NetworkRoute>,
    profiles: Vec<ProxyProfile>,
    market_country: Option<String>,
}

pub struct AccountRoutes {
    database: Database,
    router: Arc<NetworkRouter>,
    lock: Arc<MachineRouteLock>,
    geo: Arc<GeoIpLookup>,
}
pub struct AccountHttp {
    account_id: Option<String>,
    pub client: Client,
    pub route_kind: String,
    pub route_id: Option<String>,
    pub egress_ip: Option<String>,
    pub egress_country: Option<String>,
    tools_proxy: Option<reqwest::Url>,
    _hold: MachineRouteHold,
    route: NetworkRoute,
    policy: Option<IpPolicy>,
    market_country: Option<String>,
    geo: Arc<GeoIpLookup>,
}

pub struct BrowserRoute {
    pub id: String,
    pub proxy: Option<String>,
    _hold: MachineRouteHold,
}

impl AccountRoutes {
    pub fn new(database: Database, router: Arc<NetworkRouter>) -> Arc<Self> {
        Arc::new(Self {
            database,
            lock: router.machine_lock(),
            router,
            geo: Arc::new(GeoIpLookup::default()),
        })
    }

    pub async fn settle(&self) -> AppResult<()> {
        self.lock.settle().await
    }

    pub async fn acquire_source(
        self: &Arc<Self>,
        id: &str,
        cancel: &Cancellation,
    ) -> AppResult<AccountHttp> {
        let database = self.database.clone();
        let id = id.to_owned();
        let (route, profiles) = tokio::task::spawn_blocking(move || -> AppResult<_> {
            let (routes, profiles) = load_network(&database)?;
            let route = select_route(&routes, &id)?;
            Ok((route, profiles))
        })
        .await??;
        let config = RouteConfig {
            route_profile_id: None,
            policy: None,
            routes: Vec::new(),
            profiles,
            market_country: None,
        };
        self.acquire_route(None, route, None, &config, cancel).await
    }

    pub fn source_routes(&self) -> AppResult<Vec<(String, String)>> {
        Ok(self
            .network_routes()?
            .into_iter()
            .filter(|route| route.enabled && route.supported())
            .map(|route| (route.id, route.name))
            .collect())
    }

    pub fn network_routes(&self) -> AppResult<Vec<NetworkRoute>> {
        Ok(load_network(&self.database)?.0)
    }

    pub fn save_network_route(&self, mut route: NetworkRoute) -> AppResult<NetworkRoute> {
        let existing = !route.id.trim().is_empty();
        route.id = if !existing {
            platform::new_id()?
        } else {
            route.id.trim().to_owned()
        };
        route.name = route.name.trim().to_owned();
        route.kind = route.kind.trim().to_ascii_lowercase();
        route.reference = route
            .reference
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        route.expected_country = country_code(route.expected_country)?;
        if route.name.is_empty() {
            return Err("Nhập tên tuyến mạng.".into());
        }
        if !route.supported() {
            return Err("Loại tuyến mạng không hợp lệ.".into());
        }
        if route.kind == "direct" {
            route.reference = None;
        } else if route.reference.is_none() {
            return Err("Tuyến mạng này cần tham chiếu.".into());
        }
        let saved = serde_json::to_value(&route)?;
        SettingsStore::new(self.database.clone()).update_object("network", |settings| {
            if route.kind == "proxy" {
                let proxy = require_ref(&route)?;
                let profiles = setting_array(settings, "Profiles")?;
                if !profiles
                    .iter()
                    .any(|row| field(row, "Id").and_then(Value::as_str) == Some(proxy))
                {
                    return Err("Không tìm thấy hồ sơ proxy đã chọn.".into());
                }
            }
            let routes = setting_array(settings, "Routes")?;
            if let Some(current) = routes
                .iter_mut()
                .find(|row| field(row, "Id").and_then(Value::as_str) == Some(route.id.as_str()))
            {
                let current = current
                    .as_object_mut()
                    .ok_or("Tuyến mạng không đúng định dạng.")?;
                if let Some(saved) = saved.as_object() {
                    current
                        .retain(|key, _| !saved.keys().any(|name| name.eq_ignore_ascii_case(key)));
                    current.extend(saved.clone());
                }
            } else if existing {
                return Err("Tuyến mạng đã bị xoá. Hãy tải lại danh sách.".into());
            } else {
                routes.push(saved);
            }
            Ok(())
        })?;
        Ok(route)
    }

    pub fn delete_network_route(&self, id: &str) -> AppResult<()> {
        let mut connection = self.database.open()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut query = tx.prepare(
                "SELECT display_name,route_profile_id,ip_policy_json FROM pub_connections
                 WHERE route_profile_id=?1 OR NULLIF(trim(ip_policy_json),'') IS NOT NULL",
            )?;
            let mut rows = query.query([id])?;
            while let Some(row) = rows.next()? {
                let implicit: Option<String> = row.get(1)?;
                let raw: Option<String> = row.get(2)?;
                let policy = parse_policy(raw.as_deref())?;
                if implicit.as_deref() == Some(id)
                    || policy.as_ref().is_some_and(|policy| {
                        policy.route_id == id
                            || policy
                                .fallback_route_ids
                                .as_ref()
                                .is_some_and(|ids| ids.iter().any(|value| value == id))
                            || policy.approved_fallback_route_id.as_deref() == Some(id)
                    })
                {
                    let name: String = row.get(0)?;
                    return Err(format!("Tuyến đang được tài khoản «{name}» sử dụng.").into());
                }
            }
        }
        let rule: Option<String> = tx
            .query_row(
                "SELECT name FROM reup_rule WHERE CASE WHEN json_valid(config_json)
             THEN json_extract(config_json,'$.sourceRouteId')=?1 ELSE 0 END LIMIT 1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(name) = rule {
            return Err(format!("Tuyến đang được luồng Auto Reup «{name}» sử dụng.").into());
        }
        SettingsStore::update_object_in_transaction(&tx, "network", |settings| {
            let routes = setting_array(settings, "Routes")?;
            let original = routes.len();
            routes.retain(|row| field(row, "Id").and_then(Value::as_str) != Some(id));
            if routes.len() == original {
                return Err("Không tìm thấy tuyến mạng đã chọn.".into());
            }
            Ok(())
        })?;
        tx.commit()?;
        Ok(())
    }

    pub fn ip_policy(&self, id: &str) -> AppResult<Option<IpPolicy>> {
        let cx = self.database.open_read_only()?;
        let raw: Option<String> = cx.query_row(
            "SELECT ip_policy_json FROM pub_connections WHERE id=?1",
            [id],
            |row| row.get(0),
        )?;
        parse_policy(raw.as_deref())
    }

    pub fn fallback_pending(&self, id: &str) -> AppResult<bool> {
        Ok(self.database.open_read_only()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM action_item WHERE kind='RouteFailoverAsk' AND ref_id=?1 AND resolved_at IS NULL)",
            [id], |row| row.get(0),
        )?)
    }

    pub fn save_ip_policy(&self, id: &str, mut policy: Option<IpPolicy>) -> AppResult<()> {
        let mut connection = self.database.open()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let old: Option<String> = tx.query_row(
            "SELECT ip_policy_json FROM pub_connections WHERE id=?1",
            [id],
            |row| row.get(0),
        )?;
        if let Some(policy) = &mut policy {
            policy.country_code = country_code(policy.country_code.take())?;
            match policy.ip_mode.as_str() {
                "stable_country" => policy.pinned_ip = None,
                "pinned" => {
                    let ip = policy
                        .pinned_ip
                        .as_deref()
                        .unwrap_or_default()
                        .trim()
                        .parse::<IpAddr>()
                        .map_err(|_| "Nhập địa chỉ IP hợp lệ cho chế độ IP cố định.")?;
                    policy.pinned_ip = Some(ip.to_string());
                }
                _ => return Err("Chế độ IP không hợp lệ.".into()),
            }
            let fallback = policy.fallback_route_ids.as_deref().unwrap_or_default();
            if !matches!(
                policy.failover.as_str(),
                "strict" | "ask" | "auto_same_country"
            ) || policy.failover != "strict" && fallback.is_empty()
            {
                return Err("Chọn tuyến dự phòng cho chế độ chuyển tuyến này.".into());
            }
            let (routes, _) = load_network(&self.database)?;
            let exists = |id: &str| {
                routes
                    .iter()
                    .any(|route| route.id == id && route.supported())
            };
            if !exists(&policy.route_id)
                || fallback
                    .iter()
                    .any(|id| id == &policy.route_id || !exists(id))
            {
                return Err("Tuyến chính và dự phòng phải tồn tại và khác nhau.".into());
            }
            let previous = parse_policy(old.as_deref())?;
            if let Some(previous) = &previous {
                policy.extra = previous.extra.clone();
            }
            policy.approved_fallback_route_id = previous
                .filter(|prev| {
                    prev.route_id == policy.route_id
                        && prev.fallback_route_ids == policy.fallback_route_ids
                        && prev.failover == policy.failover
                        && prev.ip_mode == policy.ip_mode
                        && prev.pinned_ip == policy.pinned_ip
                        && prev.country_code == policy.country_code
                })
                .and_then(|prev| prev.approved_fallback_route_id);
        }
        let raw = policy.as_ref().map(serde_json::to_string).transpose()?;
        let now = supermooo_core::now_ms();
        if parse_policy(old.as_deref())? != policy {
            resolve_fallback(&tx, id, now)?;
        }
        tx.execute(
            "UPDATE pub_connections SET ip_policy_json=?2,updated_at=?3 WHERE id=?1",
            rusqlite::params![id, raw, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn approve_fallback(&self, id: &str, route_id: &str) -> AppResult<IpPolicy> {
        let mut connection = self.database.open()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw: Option<String> = tx.query_row(
            "SELECT ip_policy_json FROM pub_connections WHERE id=?1",
            [id],
            |row| row.get(0),
        )?;
        let mut policy = parse_policy(raw.as_deref())?.ok_or("Tài khoản chưa có chính sách IP.")?;
        if policy.failover != "ask"
            || policy.route_id == route_id
            || !policy
                .fallback_route_ids
                .as_ref()
                .is_some_and(|routes| routes.iter().any(|route| route == route_id))
        {
            return Err("Chọn một tuyến dự phòng đã lưu của tài khoản.".into());
        }
        let (routes, _) = load_network(&self.database)?;
        select_route(&routes, route_id)?;
        policy.approved_fallback_route_id = Some(route_id.to_owned());
        let now = supermooo_core::now_ms();
        if resolve_fallback(&tx, id, now)? == 0 {
            return Err("Tài khoản không có yêu cầu duyệt tuyến đang chờ.".into());
        }
        tx.execute(
            "UPDATE pub_connections SET ip_policy_json=?2,updated_at=?3 WHERE id=?1",
            rusqlite::params![id, serde_json::to_string(&policy)?, now],
        )?;
        tx.commit()?;
        Ok(policy)
    }

    pub async fn check_network_route(
        &self,
        id: &str,
        account: Option<&str>,
        allow_machine_wide: bool,
        cancel: &Cancellation,
    ) -> AppResult<IpCheck> {
        let database = self.database.clone();
        let route_id = id.to_owned();
        let account = account.map(str::to_owned);
        let (route, config) = tokio::task::spawn_blocking(move || -> AppResult<_> {
            let config = if let Some(account) = account {
                load_config(&database, &account)?
            } else {
                let (routes, profiles) = load_network(&database)?;
                RouteConfig {
                    route_profile_id: None,
                    policy: None,
                    routes,
                    profiles,
                    market_country: None,
                }
            };
            let route = select_route(&config.routes, &route_id)?;
            Ok((route, config))
        })
        .await??;
        if route.is_machine_wide() && !allow_machine_wide {
            return Err("Cần xác nhận kiểm tra tuyến VPN cả máy.".into());
        }
        let policy = IpPolicy {
            route_id: route.id.clone(),
            country_code: config
                .policy
                .as_ref()
                .filter(|policy| policy.route_id == route.id)
                .and_then(|policy| policy.country_code.clone()),
            ..IpPolicy::default()
        };
        let lease = self
            .acquire_route(None, route, Some(policy), &config, cancel)
            .await?;
        let ip = lease.egress_ip.clone();
        let country = lease.egress_country.clone();
        lease.release().await?;
        Ok(IpCheck {
            ip: ip.ok_or("Tuyến không trả địa chỉ IP.")?,
            country,
        })
    }

    pub async fn browser_route(&self, id: &str, cancel: &Cancellation) -> AppResult<BrowserRoute> {
        let database = self.database.clone();
        let account = id.to_owned();
        let config =
            tokio::task::spawn_blocking(move || load_config(&database, &account)).await??;
        let hold = self.lock.read(None, Duration::from_secs(1), cancel).await?;
        let (route_id, proxy_id) = if let Some(policy) = &config.policy {
            let route = config
                .routes
                .iter()
                .find(|route| route.id == policy.route_id && route.enabled)
                .ok_or("Tuyến mạng của tài khoản đã bị xoá hoặc đang tắt.")?;
            let proxy_id = match route.kind.as_str() {
                "proxy" => Some(require_ref(route)?),
                "windows_vpn" | "wireguard" => {
                    if !route_running(route, cancel).await? {
                        return Err(format!(
                            "Hãy bật VPN '{}' trước khi mở trình duyệt.",
                            route.name
                        )
                        .into());
                    }
                    None
                }
                "direct" | "manual_vpn" => None,
                _ => return Err("Loại tuyến mạng không hợp lệ.".into()),
            };
            (
                format!(
                    "{}:{}:{}",
                    route.kind,
                    route.id,
                    route.reference.as_deref().unwrap_or_default()
                ),
                proxy_id,
            )
        } else if let Some(profile) = config.route_profile_id.as_deref() {
            (format!("proxy:{profile}"), Some(profile))
        } else {
            ("direct".into(), None)
        };
        let proxy = proxy_id.map(|id| {
            let profile = config.profiles.iter().find(|profile| profile.id == id && profile.enabled)
                .ok_or("Hồ sơ proxy của tài khoản đã bị xoá hoặc đang tắt.")?;
            if profile.scheme.to_ascii_lowercase().starts_with("socks")
                && profile.username.as_deref().is_some_and(|name| !name.is_empty())
            {
                return Err("Chromium yêu cầu proxy SOCKS không có mật khẩu. Hãy dùng proxy HTTP/HTTPS nếu cần đăng nhập.".into());
            }
            display_uri(profile)
        }).transpose()?;
        Ok(BrowserRoute {
            id: route_id,
            proxy,
            _hold: hold,
        })
    }

    pub async fn acquire(
        self: &Arc<Self>,
        id: &str,
        cancel: &Cancellation,
    ) -> AppResult<AccountHttp> {
        let (database, connection_id) = (self.database.clone(), id.to_owned());
        let config =
            tokio::task::spawn_blocking(move || load_config(&database, &connection_id)).await??;
        cancel.check()?;
        let implicit = config
            .route_profile_id
            .as_ref()
            .and_then(|id| config.routes.iter().find(|route| &route.id == id))
            .map(|route| IpPolicy {
                route_id: route.id.clone(),
                ..IpPolicy::default()
            });
        if let Some(policy) = config.policy.as_ref().or(implicit.as_ref()) {
            if !matches!(policy.ip_mode.as_str(), "pinned" | "stable_country")
                || !matches!(
                    policy.failover.as_str(),
                    "strict" | "ask" | "auto_same_country"
                )
            {
                return Err("Chính sách tuyến/IP của tài khoản không hợp lệ.".into());
            }
            let mut chain = vec![policy.route_id.as_str()];
            if policy.failover == "auto_same_country" {
                chain.extend(
                    policy
                        .fallback_route_ids
                        .iter()
                        .flatten()
                        .map(String::as_str),
                );
            } else if policy.failover == "ask"
                && let Some(approved) = &policy.approved_fallback_route_id
                && policy
                    .fallback_route_ids
                    .as_ref()
                    .is_some_and(|fallback| fallback.contains(approved))
            {
                chain.push(approved);
            }
            let mut first = None;
            for route_id in chain {
                cancel.check()?;
                let result = match config.routes.iter().find(|route| route.id == route_id) {
                    Some(route) if route.enabled => {
                        self.acquire_route(
                            Some(id),
                            route.clone(),
                            Some(policy.clone()),
                            &config,
                            cancel,
                        )
                        .await
                    }
                    _ => Err("Tuyến mạng của tài khoản không tồn tại hoặc đang tắt.".into()),
                };
                match result {
                    Ok(lease) => {
                        if route_id == policy.route_id
                            && policy.failover == "ask"
                            && config.policy.is_some()
                        {
                            let (database, id, policy) =
                                (self.database.clone(), id.to_owned(), policy.clone());
                            let updated = tokio::task::spawn_blocking(move || {
                                finish_primary_route(&database, &id, &policy)
                            })
                            .await;
                            if let Err(error) = updated
                                .map_err(Box::<dyn std::error::Error + Send + Sync>::from)
                                .and_then(|value| value)
                            {
                                lease.release().await?;
                                return Err(error);
                            }
                        }
                        return Ok(lease);
                    }
                    Err(error) => {
                        cancel.check()?;
                        if error.is::<RouteBusy>() {
                            return Err(error);
                        }
                        if first.is_none() {
                            first = Some(error);
                        }
                    }
                }
            }
            let error = first.unwrap_or_else(|| "Không có tuyến mạng nào dùng được.".into());
            if policy.failover == "ask"
                && policy.approved_fallback_route_id.is_none()
                && policy
                    .fallback_route_ids
                    .as_ref()
                    .is_some_and(|routes| !routes.is_empty())
            {
                let (database, id, policy) = (self.database.clone(), id.to_owned(), policy.clone());
                tokio::task::spawn_blocking(move || request_fallback(&database, &id, &policy))
                    .await??;
                return Err(format!("{error} Chờ duyệt tuyến dự phòng tại S23.").into());
            }
            return Err(error);
        }
        let route = NetworkRoute {
            id: "app".into(),
            name: "Tuyến chung của ứng dụng".into(),
            kind: if config.route_profile_id.is_some() {
                "proxy"
            } else {
                "app"
            }
            .into(),
            reference: config.route_profile_id.clone(),
            expected_country: None,
            enabled: true,
        };
        self.acquire_route(Some(id), route, None, &config, cancel)
            .await
    }

    async fn acquire_route(
        &self,
        account_id: Option<&str>,
        mut route: NetworkRoute,
        policy: Option<IpPolicy>,
        config: &RouteConfig,
        cancel: &Cancellation,
    ) -> AppResult<AccountHttp> {
        let wait = Duration::from_secs(if account_id.is_none() { 5 } else { 1 });
        let hold = if route.is_machine_wide() {
            self.lock.write(account_id, &route.id, wait, cancel).await?
        } else {
            self.lock.read(account_id, wait, cancel).await?
        };
        let legacy = account_id.is_some() && route.id == "app" && policy.is_none();
        let tools_proxy = if route.kind == "proxy" && account_id.is_none() {
            let id = require_ref(&route)?;
            let profile = config
                .profiles
                .iter()
                .find(|profile| profile.id == id && profile.enabled)
                .ok_or("Hồ sơ proxy của tuyến quét nguồn không tồn tại hoặc đang tắt.")?;
            Some(profiles::authenticated_proxy_url(&self.database, profile)?)
        } else {
            None
        };
        let client = if route.kind == "app" {
            let (client, snapshot, _) = match self.router.current_client(cancel).await {
                Ok(client) => client,
                Err(error) => {
                    hold.release().await?;
                    return Err(error);
                }
            };
            route.kind = if snapshot.mode == "vpn" {
                "windows_vpn".into()
            } else {
                snapshot.mode
            };
            route.reference = snapshot.vpn_name.or(snapshot.proxy_uri);
            client
        } else {
            let builder = Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(15))
                .timeout(Duration::from_secs(60))
                .pool_idle_timeout(Duration::from_secs(120));
            let builder = match route.kind.as_str() {
                "direct" | "manual_vpn" => builder,
                "proxy" => match &tools_proxy {
                    Some(url) => builder.proxy(
                        reqwest::Proxy::all(url.as_str())
                            .map_err(|_| "Không tạo được proxy cho tuyến quét nguồn.")?,
                    ),
                    None => proxy_builder(
                        builder,
                        &self.database,
                        &config.profiles,
                        require_ref(&route)?,
                    )?,
                },
                "windows_vpn" | "wireguard" => {
                    if !route_running(&route, cancel).await? {
                        let _ = route_command(&route, true)?;
                        let owned_route = route.clone();
                        hold.on_last_release(move || {
                            Box::pin(async move {
                                change_route(&owned_route, false, &Cancellation::default()).await
                            })
                        });
                        if let Err(error) = change_route(&route, true, cancel).await {
                            hold.release().await?;
                            return Err(error);
                        }
                    }
                    builder
                }
                _ => return Err("Loại tuyến mạng không được hỗ trợ.".into()),
            };
            match builder.build() {
                Ok(client) => client,
                Err(_) => {
                    hold.release().await?;
                    return Err("Không tạo được HTTP client cho tuyến tài khoản.".into());
                }
            }
        };
        let verified = if legacy && config.market_country.is_none() {
            Ok((None, None))
        } else {
            verify(
                &self.geo,
                &client,
                &route,
                policy.as_ref(),
                config.market_country.as_deref(),
                cancel,
            )
            .await
        };
        let (ip, country) = match verified {
            Ok(verified) => verified,
            Err(error) => {
                hold.release().await?;
                return Err(error);
            }
        };
        Ok(AccountHttp {
            account_id: account_id.map(str::to_owned),
            client,
            route_kind: if matches!(
                route.kind.as_str(),
                "windows_vpn" | "wireguard" | "manual_vpn"
            ) {
                "vpn".into()
            } else {
                route.kind.clone()
            },
            route_id: if legacy {
                route.reference.clone()
            } else {
                Some(route.id.clone())
            },
            egress_ip: ip,
            egress_country: country,
            tools_proxy,
            _hold: hold,
            route,
            policy,
            market_country: config.market_country.clone(),
            geo: self.geo.clone(),
        })
    }
}

impl AccountHttp {
    pub fn tools_proxy(&self) -> Option<&str> {
        self.tools_proxy.as_ref().map(reqwest::Url::as_str)
    }

    pub fn ensure_account(&self, id: &str) -> AppResult<()> {
        if self.account_id.as_deref() != Some(id) {
            return Err("Tuyến HTTP không thuộc tài khoản đang thao tác.".into());
        }
        Ok(())
    }
    pub async fn release(self) -> AppResult<()> {
        self._hold.release().await
    }
    pub async fn reverify(&self, cancel: &Cancellation) -> AppResult<()> {
        if self.route.id == "app" && self.policy.is_none() && self.market_country.is_none() {
            if self.route.kind == "windows_vpn" && !route_running(&self.route, cancel).await? {
                return Err("VPN chung không hoạt động; chưa tiếp tục thao tác.".into());
            }
            cancel.check()?;
            return Ok(());
        }
        verify(
            &self.geo,
            &self.client,
            &self.route,
            self.policy.as_ref(),
            self.market_country.as_deref(),
            cancel,
        )
        .await?;
        Ok(())
    }
    pub async fn run<T>(
        &self,
        call: impl Future<Output = AppResult<T>>,
        cancel: &Cancellation,
    ) -> AppResult<T> {
        let watch = async {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if matches!(self.route.kind.as_str(), "windows_vpn" | "wireguard")
                    && !route_running(&self.route, cancel).await?
                {
                    return Err(
                        "VPN của tài khoản rớt giữa tác vụ; đã dừng request để tránh dùng nhầm IP."
                            .into(),
                    );
                }
            }
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Cancelled.into()),
            result = watch => result,
            result = call => result,
        }
    }
}

fn load_config(database: &Database, id: &str) -> AppResult<RouteConfig> {
    let connection = database.open_read_only()?;
    let row: Option<(Option<String>, Option<String>)> = connection
        .query_row(
            "SELECT route_profile_id,ip_policy_json FROM pub_connections WHERE id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (route_profile_id, raw_policy) = row.ok_or("Không tìm thấy tài khoản.")?;
    let (routes, profiles) = load_network(database)?;
    let settings = SettingsStore::new(database.clone());
    let policy = parse_policy(raw_policy.as_deref())?;
    let markets = settings.get("publish.markets")?;
    let market_id = field(&markets, "Accounts")
        .and_then(|accounts| accounts.get(id))
        .and_then(Value::as_str);
    let market_country = market_id.and_then(|market_id| {
        field(&markets, "Profiles")
            .and_then(Value::as_array)
            .and_then(|profiles| {
                profiles
                    .iter()
                    .find(|profile| field(profile, "Id").and_then(Value::as_str) == Some(market_id))
            })
            .and_then(|profile| field(profile, "Country"))
            .and_then(Value::as_str)
            .filter(|country| country.len() == 2)
            .map(str::to_owned)
    });
    Ok(RouteConfig {
        route_profile_id,
        policy,
        routes,
        profiles,
        market_country,
    })
}

fn load_network(database: &Database) -> AppResult<(Vec<NetworkRoute>, Vec<ProxyProfile>)> {
    let settings = SettingsStore::new(database.clone()).get("network")?;
    let routes = field(&settings, "Routes")
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()?
        .unwrap_or_default();
    let profiles = field(&settings, "Profiles")
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()?
        .unwrap_or_default();
    Ok((routes, profiles))
}

fn select_route(routes: &[NetworkRoute], id: &str) -> AppResult<NetworkRoute> {
    routes
        .iter()
        .find(|route| route.id == id && route.enabled && route.supported())
        .cloned()
        .ok_or_else(|| "Tuyến mạng không tồn tại, đang tắt hoặc không được hỗ trợ.".into())
}

fn setting_array<'a>(
    settings: &'a mut Map<String, Value>,
    name: &str,
) -> AppResult<&'a mut Vec<Value>> {
    let key = settings
        .keys()
        .find(|key| key.eq_ignore_ascii_case(name))
        .cloned()
        .unwrap_or_else(|| name.to_owned());
    settings
        .entry(key)
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| format!("Mục cài đặt {name} không đúng định dạng.").into())
}

fn parse_policy(raw: Option<&str>) -> AppResult<Option<IpPolicy>> {
    Ok(raw
        .filter(|text| !text.trim().is_empty())
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| "Chính sách IP của tài khoản không đúng định dạng.")?)
}

fn finish_primary_route(database: &Database, id: &str, expected: &IpPolicy) -> AppResult<()> {
    let mut connection = database.open()?;
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let raw: Option<String> = tx.query_row(
        "SELECT ip_policy_json FROM pub_connections WHERE id=?1",
        [id],
        |row| row.get(0),
    )?;
    if let Some(mut current) = parse_policy(raw.as_deref())?
        && current == *expected
    {
        let now = supermooo_core::now_ms();
        if current.approved_fallback_route_id.take().is_some() {
            tx.execute(
                "UPDATE pub_connections SET ip_policy_json=?2,updated_at=?3 WHERE id=?1",
                rusqlite::params![id, serde_json::to_string(&current)?, now],
            )?;
        }
        resolve_fallback(&tx, id, now)?;
    }
    tx.commit()?;
    Ok(())
}

fn request_fallback(database: &Database, id: &str, expected: &IpPolicy) -> AppResult<()> {
    let mut connection = database.open()?;
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (raw, name): (Option<String>, String) = tx.query_row(
        "SELECT ip_policy_json,display_name FROM pub_connections WHERE id=?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if parse_policy(raw.as_deref())?.as_ref() == Some(expected) {
        tx.execute("INSERT INTO action_item(id,kind,ref_id,title,detail,created_at)
            VALUES (?1,'RouteFailoverAsk',?2,?3,'Tuyến chính chưa sẵn sàng. Mở S23 để duyệt tuyến dự phòng.',?4)
            ON CONFLICT(kind,ref_id) WHERE resolved_at IS NULL DO NOTHING",
            rusqlite::params![platform::new_id()?, id, format!("Duyệt tuyến dự phòng cho «{name}»"), supermooo_core::now_ms()])?;
    }
    tx.commit()?;
    Ok(())
}

fn resolve_fallback(connection: &rusqlite::Connection, id: &str, now: i64) -> AppResult<usize> {
    Ok(connection.execute(
        "UPDATE action_item SET resolved_at=?2 WHERE kind='RouteFailoverAsk' AND ref_id=?1 AND resolved_at IS NULL",
        rusqlite::params![id, now],
    )?)
}

fn country_code(value: Option<String>) -> AppResult<Option<String>> {
    let country = value
        .map(|text| text.trim().to_ascii_uppercase())
        .filter(|text| !text.is_empty());
    if country
        .as_deref()
        .is_some_and(|text| text.len() != 2 || !text.bytes().all(|byte| byte.is_ascii_alphabetic()))
    {
        return Err("Quốc gia phải là mã hai chữ cái, ví dụ VN hoặc US.".into());
    }
    Ok(country)
}

async fn verify(
    geo: &GeoIpLookup,
    client: &Client,
    route: &NetworkRoute,
    policy: Option<&IpPolicy>,
    market: Option<&str>,
    cancel: &Cancellation,
) -> AppResult<(Option<String>, Option<String>)> {
    if route.kind == "direct" && policy.is_none() && market.is_none() {
        return Ok((None, None));
    }
    let mut found = None;
    for endpoint in ["https://ipwho.is/", "https://ipapi.co/json/"] {
        cancel.check()?;
        let response = read_json(
            client.get(endpoint).timeout(Duration::from_secs(15)),
            65_536,
            cancel,
        )
        .await;
        if let Ok(json) = response
            && let Some(ip) = json
                .get("ip")
                .and_then(Value::as_str)
                .and_then(|ip| ip.parse::<IpAddr>().ok())
        {
            found = Some(ip);
            break;
        }
    }
    cancel.check()?;
    let ip = found.ok_or("Không kiểm được IP qua tuyến của tài khoản; kiểm tra proxy/VPN.")?;
    let country = geo.country(ip, cancel).await;
    cancel.check()?;
    let ip = ip.to_string();
    if let Some(policy) = policy
        && policy.ip_mode == "pinned"
    {
        let expected = policy
            .pinned_ip
            .as_deref()
            .ok_or("Chưa ghim IP cho chế độ IP cố định.")?
            .parse::<IpAddr>()
            .map_err(|_| "IP cố định không hợp lệ.")?;
        if expected.to_string() != ip {
            return Err("IP hiện tại khác IP cố định của tài khoản.".into());
        }
    }
    let expected = policy
        .and_then(|policy| policy.country_code.as_deref())
        .or(route.expected_country.as_deref())
        .or(market);
    if let Some(expected) = expected.filter(|country| !country.is_empty())
        && (route.kind == "manual_vpn"
            || policy.is_none_or(|policy| policy.ip_mode == "stable_country"))
        && !country
            .as_ref()
            .is_some_and(|country| country.eq_ignore_ascii_case(expected))
    {
        return Err(
            "Quốc gia IP hiện tại không khớp yêu cầu của tài khoản; kiểm tra proxy/VPN.".into(),
        );
    }
    Ok((Some(ip), country))
}

pub async fn read_json(
    request: reqwest::RequestBuilder,
    maximum: usize,
    cancel: &Cancellation,
) -> AppResult<Value> {
    let body = read_body(request, maximum, cancel).await?;
    serde_json::from_slice(&body).map_err(|_| "Phản hồi dịch vụ không đúng định dạng JSON.".into())
}

pub async fn read_body(
    request: reqwest::RequestBuilder,
    maximum: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<u8>> {
    let call = async {
        let mut response = request
            .send()
            .await
            .map_err(|_| "Không kết nối được dịch vụ qua tuyến đã chọn.")?;
        if !response.status().is_success() {
            return Err(HttpStatus(response.status()).into());
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Không đọc được phản hồi dịch vụ.")?
        {
            if body.len().saturating_add(chunk.len()) > maximum {
                return Err("Phản hồi dịch vụ vượt giới hạn kích thước.".into());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    };
    tokio::select! { biased; _ = cancel.cancelled() => Err(Cancelled.into()), result = call => result }
}

#[derive(Debug)]
pub struct HttpStatus(pub reqwest::StatusCode);

impl std::fmt::Display for HttpStatus {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(output, "Dịch vụ trả HTTP {}.", self.0)
    }
}

impl std::error::Error for HttpStatus {}

fn require_ref(route: &NetworkRoute) -> AppResult<&str> {
    route
        .reference
        .as_deref()
        .filter(|reference| !reference.trim().is_empty())
        .ok_or_else(|| "Tuyến mạng chưa khai báo tham chiếu.".into())
}
fn system_tool(name: &str) -> AppResult<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("SystemRoot").ok_or("Không tìm thấy thư mục Windows.")?)
            .join("System32")
            .join(name),
    )
}
async fn command_result(
    tool: PathBuf,
    arguments: Vec<OsString>,
    cancel: &Cancellation,
) -> AppResult<process::ProcessResult> {
    let mut spec = ProcessSpec::new(tool, arguments);
    spec.capture_stdout = true;
    tokio::time::timeout(
        Duration::from_secs(45),
        process::run(spec, None, cancel, None),
    )
    .await
    .map_err(|_| "Lệnh điều khiển tuyến mạng quá thời gian chờ.")?
}
pub(super) async fn route_running(route: &NetworkRoute, cancel: &Cancellation) -> AppResult<bool> {
    Ok(matches!(
        route_status(route, cancel).await?,
        RouteStatus::Running
    ))
}

pub(super) enum RouteStatus {
    Running,
    Stopped,
    Absent,
}

async fn route_status(route: &NetworkRoute, cancel: &Cancellation) -> AppResult<RouteStatus> {
    cancel.check()?;
    let reference = require_ref(route)?;
    #[cfg(windows)]
    {
        if route.kind == "wireguard" {
            super::native::wireguard_status(tunnel_name(reference)?)
        } else {
            super::native::windows_vpn_status(reference)
        }
    }
    #[cfg(not(windows))]
    {
        let _ = reference;
        Err("Điều khiển VPN hiện yêu cầu Windows.".into())
    }
}
fn tunnel_name(reference: &str) -> AppResult<&str> {
    Path::new(reference)
        .file_stem()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "Tên tunnel WireGuard không hợp lệ.".into())
}
pub(super) async fn change_route(
    route: &NetworkRoute,
    connect: bool,
    cancel: &Cancellation,
) -> AppResult<()> {
    if !connect {
        let status = route_status(route, cancel).await?;
        if matches!(status, RouteStatus::Absent)
            || route.kind == "windows_vpn" && matches!(status, RouteStatus::Stopped)
        {
            return Ok(());
        }
    }
    let (tool, args) = route_command(route, connect)?;
    let result = command_result(tool, args, cancel).await?;
    if result.exit_code != 0 {
        return Err(format!(
            "Không {} được tuyến mạng (mã {}). WireGuard cần quyền quản trị.",
            if connect { "bật" } else { "tắt" },
            result.exit_code
        )
        .into());
    }
    Ok(())
}

fn route_command(route: &NetworkRoute, connect: bool) -> AppResult<(PathBuf, Vec<OsString>)> {
    let reference = require_ref(route)?;
    let (tool, args) = if route.kind == "windows_vpn" {
        if reference.starts_with(['/', '-']) {
            return Err("Tên VPN không hợp lệ.".into());
        }
        let mut args = vec![reference.into()];
        if !connect {
            args.push("/disconnect".into());
        }
        (system_tool("rasdial.exe")?, args)
    } else {
        let tool = ["ProgramFiles", "ProgramFiles(x86)"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|root| PathBuf::from(root).join("WireGuard/wireguard.exe"))
            .find(|path| path.is_file())
            .ok_or("Chưa cài WireGuard chính thức trên máy.")?;
        if connect && !Path::new(reference).is_file() {
            return Err("Không thấy file cấu hình WireGuard.".into());
        }
        (
            tool,
            if connect {
                vec!["/installtunnelservice".into(), reference.into()]
            } else {
                vec![
                    "/uninstalltunnelservice".into(),
                    tunnel_name(reference)?.into(),
                ]
            },
        )
    };
    Ok((tool, args))
}
