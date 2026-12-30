use super::account_route::read_json;
use crate::cancellation::Cancellation;
use reqwest::Client;
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct GeoIpLookup {
    client: OnceLock<Result<Client, String>>,
    cache: Mutex<HashMap<IpAddr, (String, Instant)>>,
}
impl GeoIpLookup {
    pub async fn country(&self, ip: IpAddr, cancel: &Cancellation) -> Option<String> {
        let ttl = Duration::from_secs(3600);
        if let Some((country, _)) = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&ip)
            .filter(|(_, at)| at.elapsed() < ttl)
        {
            return Some(country.clone());
        }
        let client = self
            .client
            .get_or_init(|| {
                Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(Duration::from_secs(6))
                    .build()
                    .map_err(|_| "Không tạo được client tra quốc gia IP.".into())
            })
            .as_ref()
            .ok()?;
        let mut url = reqwest::Url::parse("http://ip-api.com/json/").ok()?;
        url.path_segments_mut().ok()?.push(&ip.to_string());
        url.set_query(Some("fields=status,countryCode"));
        let json = read_json(client.get(url), 65_536, cancel).await.ok()?;
        if json.get("status").and_then(serde_json::Value::as_str) != Some("success") {
            return None;
        }
        let country = json
            .get("countryCode")
            .and_then(serde_json::Value::as_str)
            .filter(|country| {
                country.len() == 2 && country.bytes().all(|byte| byte.is_ascii_alphabetic())
            })?
            .to_ascii_uppercase();
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.retain(|_, (_, at)| at.elapsed() < ttl);
        cache.insert(ip, (country.clone(), Instant::now()));
        Some(country)
    }
}
