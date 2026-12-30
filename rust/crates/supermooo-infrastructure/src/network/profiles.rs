use reqwest::ClientBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use supermooo_core::{AppResult, platform};
use supermooo_data::{
    Database,
    secrets::SecretStore,
    settings::{SettingsStore, field},
};

fn enabled() -> bool {
    true
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ProxyProfile {
    #[serde(alias = "id")]
    pub id: String,
    #[serde(default, alias = "name")]
    pub name: String,
    #[serde(alias = "scheme")]
    pub scheme: String,
    #[serde(alias = "host")]
    pub host: String,
    #[serde(alias = "port")]
    pub port: u16,
    #[serde(alias = "username")]
    pub username: Option<String>,
    #[serde(default = "enabled", alias = "enabled")]
    pub enabled: bool,
}
#[derive(Clone, Serialize)]
pub struct ProxyEntry {
    pub profile: ProxyProfile,
    pub favorite: bool,
}
#[derive(Clone)]
pub struct ProxyProfileStore {
    database: Database,
}
impl ProxyProfileStore {
    pub fn new(database: Database) -> Self {
        Self { database }
    }
    pub fn profiles(&self) -> AppResult<Vec<ProxyProfile>> {
        let settings = SettingsStore::new(self.database.clone()).get("network")?;
        Ok(field(&settings, "Profiles")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()?
            .unwrap_or_default())
    }
    pub fn list(&self) -> AppResult<Vec<ProxyEntry>> {
        let settings = SettingsStore::new(self.database.clone()).get("network")?;
        let favorites = field(&settings, "Favorites").and_then(Value::as_array);
        let mut result: Vec<_> = self
            .profiles()?
            .into_iter()
            .map(|profile| ProxyEntry {
                favorite: favorites.is_some_and(|list| {
                    list.iter()
                        .any(|id| id.as_str() == Some(profile.id.as_str()))
                }),
                profile,
            })
            .collect();
        result.sort_by(|left, right| {
            right.favorite.cmp(&left.favorite).then_with(|| {
                left.profile
                    .name
                    .to_lowercase()
                    .cmp(&right.profile.name.to_lowercase())
            })
        });
        Ok(result)
    }
    pub fn save(
        &self,
        mut profile: ProxyProfile,
        password: Option<&str>,
    ) -> AppResult<ProxyProfile> {
        profile.scheme = profile.scheme.to_ascii_lowercase();
        profile.host = profile.host.trim().into();
        validate(&profile)?;
        if profile.id.trim().is_empty() {
            profile.id = platform::new_id()?;
        }
        let value = serde_json::to_value(&profile)?;
        SettingsStore::new(self.database.clone()).update_object("network", |settings| {
            let list = array(settings, "Profiles")?;
            list.retain(|entry| {
                field(entry, "Id").and_then(Value::as_str) != Some(profile.id.as_str())
            });
            list.push(value);
            Ok(())
        })?;
        if let Some(password) = password.filter(|password| !password.is_empty()) {
            SecretStore::new(self.database.clone()).set(
                &format!("network:{}", profile.id),
                "password",
                password,
                "ok",
            )?;
        }
        Ok(profile)
    }
    pub fn delete(&self, id: &str) -> AppResult<()> {
        SettingsStore::new(self.database.clone()).update_object("network", |settings| {
            array(settings, "Profiles")?
                .retain(|entry| field(entry, "Id").and_then(Value::as_str) != Some(id));
            array(settings, "Favorites")?.retain(|entry| entry.as_str() != Some(id));
            Ok(())
        })?;
        SecretStore::new(self.database.clone()).delete(&format!("network:{id}"), "password")
    }
    pub fn favorite(&self, id: &str, favorite: bool) -> AppResult<()> {
        SettingsStore::new(self.database.clone()).update_object("network", |settings| {
            if !array(settings, "Profiles")?
                .iter()
                .any(|profile| field(profile, "Id").and_then(Value::as_str) == Some(id))
            {
                return Err("Không có hồ sơ proxy này.".into());
            }
            let list = array(settings, "Favorites")?;
            list.retain(|entry| entry.as_str() != Some(id));
            if favorite {
                list.push(id.into());
            }
            Ok(())
        })
    }
}
fn array<'a>(settings: &'a mut Map<String, Value>, name: &str) -> AppResult<&'a mut Vec<Value>> {
    let key = settings
        .keys()
        .find(|key| key.eq_ignore_ascii_case(name))
        .cloned()
        .unwrap_or_else(|| name.into());
    settings
        .entry(key)
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| "Cài đặt danh sách proxy không hợp lệ.".into())
}
pub fn validate(profile: &ProxyProfile) -> AppResult<()> {
    if profile.host.trim().is_empty()
        || profile.port == 0
        || !matches!(
            profile.scheme.to_ascii_lowercase().as_str(),
            "http" | "https" | "socks4" | "socks4a" | "socks5"
        )
    {
        return Err("Cấu hình proxy không hợp lệ; dùng http/https/socks4/socks4a/socks5, host và cổng 1–65535.".into());
    }
    let _ = proxy_url(profile)?;
    Ok(())
}
fn proxy_url(profile: &ProxyProfile) -> AppResult<reqwest::Url> {
    let scheme = if profile.scheme.eq_ignore_ascii_case("socks5") {
        "socks5h".into()
    } else {
        profile.scheme.to_ascii_lowercase()
    };
    let host = if profile.host.contains(':') && !profile.host.starts_with('[') {
        format!("[{}]", profile.host)
    } else {
        profile.host.clone()
    };
    let url = reqwest::Url::parse(&format!("{scheme}://{host}:{}", profile.port))
        .map_err(|_| "Địa chỉ proxy không hợp lệ.")?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none()
        || !matches!(url.path(), "" | "/")
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Địa chỉ proxy không hợp lệ.".into());
    }
    Ok(url)
}

pub(super) fn authenticated_proxy_url(
    database: &Database,
    profile: &ProxyProfile,
) -> AppResult<reqwest::Url> {
    validate(profile)?;
    let mut url = proxy_url(profile)?;
    if let Some(username) = profile
        .username
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        let password = SecretStore::new(database.clone())
            .get(&format!("network:{}", profile.id), "password")?;
        let password = password.as_ref().map(|value| value.as_str()).transpose()?;
        // Thông tin trong DPAPI là nguyên văn, kể cả chuỗi trông giống escape URL.
        url.set_username(&username.replace('%', "%25"))
            .map_err(|_| "Tên proxy không hợp lệ.")?;
        url.set_password(Some(&password.unwrap_or_default().replace('%', "%25")))
            .map_err(|_| "Mật khẩu proxy không hợp lệ.")?;
    }
    Ok(url)
}
pub(super) fn make_proxy(database: &Database, profile: &ProxyProfile) -> AppResult<reqwest::Proxy> {
    validate(profile)?;
    let url = proxy_url(profile)?;
    let mut proxy = reqwest::Proxy::all(url.as_str()).map_err(|_| "Không tạo được tuyến proxy.")?;
    if let Some(user) = profile.username.as_ref().filter(|user| !user.is_empty()) {
        let password = SecretStore::new(database.clone())
            .get(&format!("network:{}", profile.id), "password")?;
        proxy = proxy.basic_auth(
            user,
            password
                .as_ref()
                .map(|value| value.as_str())
                .transpose()?
                .unwrap_or_default(),
        );
    }
    Ok(proxy)
}
pub(super) fn proxy_builder(
    builder: ClientBuilder,
    database: &Database,
    profiles: &[ProxyProfile],
    id: &str,
) -> AppResult<ClientBuilder> {
    let profile = profiles
        .iter()
        .find(|profile| profile.id == id)
        .ok_or("Không tìm thấy hồ sơ proxy của tài khoản.")?;
    Ok(builder.proxy(make_proxy(database, profile)?))
}
pub(super) fn display_uri(profile: &ProxyProfile) -> AppResult<String> {
    let mut url = proxy_url(profile)?;
    if url.scheme() == "socks5h" {
        let _ = url.set_scheme("socks5");
    }
    Ok(url.as_str().trim_end_matches('/').into())
}
