use crate::error::{ProviderError, ProviderErrorKind};
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use supermooo_core::AppResult;
use supermooo_data::{
    Database,
    secrets::{Secret, SecretInfo, SecretStore},
};
use supermooo_infrastructure::cancellation::Cancellation;

#[derive(Default)]
struct PoolState {
    cooldown: HashMap<String, Instant>,
    current: HashMap<String, usize>,
}
pub struct ApiKeyPool {
    secrets: SecretStore,
    state: Mutex<PoolState>,
}
impl ApiKeyPool {
    pub fn new(database: Database) -> Arc<Self> {
        Arc::new(Self {
            secrets: SecretStore::new(database),
            state: Mutex::new(PoolState::default()),
        })
    }
    async fn list(&self, provider: &str, cancel: &Cancellation) -> AppResult<Vec<SecretInfo>> {
        cancel.check()?;
        let secrets = self.secrets.clone();
        let mut list = tokio::task::spawn_blocking(move || secrets.list("ai")).await??;
        let prefix = format!("{provider}#");
        list.retain(|info| info.name == provider || info.name.starts_with(&prefix));
        list.sort_by(|left, right| left.name.cmp(&right.name));
        cancel.check()?;
        Ok(list)
    }
    pub async fn has_key(&self, provider: &str, cancel: &Cancellation) -> AppResult<bool> {
        Ok(self
            .list(provider, cancel)
            .await?
            .iter()
            .any(|info| info.status == "ok"))
    }
    pub async fn execute<T, F, Fut>(
        &self,
        provider: &str,
        optional: bool,
        cancel: &Cancellation,
        mut call: F,
    ) -> AppResult<T>
    where
        F: FnMut(Option<Arc<Secret>>) -> Fut,
        Fut: Future<Output = AppResult<T>>,
    {
        let mine = self.list(provider, cancel).await?;
        let usable: Vec<_> = mine.iter().filter(|info| info.status == "ok").collect();
        if usable.is_empty() {
            if optional {
                cancel.check()?;
                return call(None).await;
            }
            return Err(ProviderError::new(provider,if mine.is_empty() {ProviderErrorKind::KeyMissing}else{ProviderErrorKind::KeyInvalid},if mine.is_empty() {format!("Nhập API key {provider} tại Cài đặt → API key.")}else{format!("Mọi key {provider} đều sai định dạng hoặc bị từ chối; nhập key mới tại Cài đặt → API key.")}).into());
        }
        let start = *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current
            .get(provider)
            .unwrap_or(&0)
            % usable.len();
        let mut last = None;
        for offset in 0..usable.len() {
            cancel.check()?;
            let index = (start + offset) % usable.len();
            let info = usable[index];
            if self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cooldown
                .get(&info.name)
                .is_some_and(|until| *until > Instant::now())
            {
                continue;
            }
            let (secrets, name) = (self.secrets.clone(), info.name.clone());
            let secret = tokio::task::spawn_blocking(move || secrets.get("ai", &name)).await??;
            let Some(secret) = secret else {
                continue;
            };
            if secret.as_str()?.is_empty() {
                continue;
            }
            cancel.check()?;
            let secret = Arc::new(secret);
            match call(Some(secret.clone())).await {
                Ok(value) => {
                    self.state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .current
                        .insert(provider.into(), index);
                    return Ok(value);
                }
                Err(error) => {
                    let kind = error
                        .downcast_ref::<ProviderError>()
                        .map(|error| error.kind);
                    if !matches!(
                        kind,
                        Some(
                            ProviderErrorKind::RateLimited
                                | ProviderErrorKind::QuotaExceeded
                                | ProviderErrorKind::KeyInvalid
                        )
                    ) {
                        return Err(error);
                    }
                    cancel.check()?;
                    if kind == Some(ProviderErrorKind::KeyInvalid) {
                        let (secrets, name) = (self.secrets.clone(), info.name.clone());
                        tokio::task::spawn_blocking(move || {
                            secrets.set_status_if_unchanged("ai", &name, &secret, "rejected")
                        })
                        .await??;
                    } else {
                        let timeout = if kind == Some(ProviderErrorKind::QuotaExceeded) {
                            600
                        } else {
                            60
                        };
                        self.state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .cooldown
                            .insert(
                                info.name.clone(),
                                Instant::now() + Duration::from_secs(timeout),
                            );
                    }
                    self.state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .current
                        .insert(provider.into(), index + 1);
                    last = Some(error);
                }
            }
        }
        Err(last.unwrap_or_else(|| {
            ProviderError::new(
                provider,
                ProviderErrorKind::RateLimited,
                format!("Mọi key {provider} đang bị giới hạn tốc độ; thử lại sau."),
            )
            .into()
        }))
    }
}
