use super::{Backend, Event, Events};
use std::sync::Arc;
use supermooo_core::{AppResult, platform};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    network::{
        account_route::{IpPolicy, NetworkRoute},
        profiles::{ProxyProfile, ProxyProfileStore},
        router::IpCheck,
    },
};

pub(crate) enum Command {
    List,
    Save(NetworkRoute),
    Delete(String),
    LoadPolicy(String),
    SavePolicy(String, Option<IpPolicy>),
    ApproveFallback(String, String),
}

pub(crate) struct Snapshot {
    pub routes: Vec<NetworkRoute>,
    pub profiles: Vec<ProxyProfile>,
    pub vpns: Result<Vec<String>, String>,
}

pub(crate) enum Outcome {
    List(Snapshot),
    Saved(NetworkRoute),
    Deleted(String),
    Policy(String, Option<IpPolicy>, bool, bool),
    Checked(String, IpCheck),
}

impl Backend {
    pub(crate) fn submit_account_network(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
        command: Command,
    ) {
        let backend = self.clone();
        runtime.spawn_blocking(move || {
            let result = match command {
                Command::List => (|| -> AppResult<_> {
                    Ok(Outcome::List(Snapshot {
                        routes: backend.routes.network_routes()?,
                        profiles: ProxyProfileStore::new(backend.database.clone()).profiles()?,
                        vpns: backend
                            .network
                            .vpn_names()
                            .map_err(|error| error.to_string()),
                    }))
                })(),
                Command::Save(route) => {
                    backend.routes.save_network_route(route).map(Outcome::Saved)
                }
                Command::Delete(id) => backend
                    .routes
                    .delete_network_route(&id)
                    .map(|()| Outcome::Deleted(id)),
                Command::LoadPolicy(account) => {
                    backend.routes.ip_policy(&account).and_then(|policy| {
                        let pending = backend.routes.fallback_pending(&account)?;
                        Ok(Outcome::Policy(account, policy, pending, false))
                    })
                }
                Command::SavePolicy(account, policy) => backend
                    .routes
                    .save_ip_policy(&account, policy)
                    .and_then(|()| backend.routes.ip_policy(&account))
                    .and_then(|policy| {
                        let pending = backend.routes.fallback_pending(&account)?;
                        Ok(Outcome::Policy(account, policy, pending, true))
                    }),
                Command::ApproveFallback(account, route) => backend
                    .routes
                    .approve_fallback(&account, &route)
                    .map(|policy| Outcome::Policy(account, Some(policy), false, true)),
            };
            events.send(Event::AccountNetwork(
                result.map_err(|error| error.to_string()),
            ));
        });
    }

    pub(crate) fn check_account_network(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
        route: String,
        account: Option<String>,
        allow_machine_wide: bool,
    ) -> AppResult<String> {
        let id = platform::new_id()?;
        let cancel = Cancellation::default();
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), cancel.clone());
        let operation = id.clone();
        let backend = self.clone();
        runtime.spawn(async move {
            let routes = backend.routes.clone();
            let result = tokio::spawn(async move {
                routes
                    .check_network_route(&route, account.as_deref(), allow_machine_wide, &cancel)
                    .await
                    .map(|check| Outcome::Checked(route, check))
            })
            .await;
            backend
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&operation);
            let result = match result {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(_) => Err("Tác vụ kiểm tra tuyến kết thúc bất thường.".into()),
            };
            events.send(Event::AccountNetwork(result));
        });
        Ok(id)
    }
}
