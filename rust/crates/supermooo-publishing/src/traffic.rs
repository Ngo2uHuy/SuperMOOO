use crate::{
    http::retry_after,
    quota::QuotaGuard,
    resilience::{CircuitBreaker, FailureKind, RateLimitConfig, RateLimiter},
};
use chrono::{DateTime, Utc};
use std::{
    fmt,
    sync::Arc,
    time::{Duration, SystemTime},
};
use supermooo_core::AppResult;
use supermooo_data::Database;
use supermooo_infrastructure::cancellation::Cancellation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReason {
    RateLimited,
    CircuitOpen,
}
#[derive(Clone, Debug)]
pub struct RequestBlocked {
    pub reason: BlockReason,
    pub retry_at: DateTime<Utc>,
    pub connection_id: String,
    pub message: String,
}
impl fmt::Display for RequestBlocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} Thử lại sau {}Z.",
            self.message,
            self.retry_at.format("%d/%m %H:%M:%S")
        )
    }
}
impl std::error::Error for RequestBlocked {}

pub struct TrafficController {
    pub quota: QuotaGuard,
    pub limiter: RateLimiter,
    pub breaker: CircuitBreaker,
}
impl TrafficController {
    pub fn new(database: Database) -> Arc<Self> {
        Arc::new(Self {
            quota: QuotaGuard::new(database),
            limiter: RateLimiter::new(RateLimitConfig::default()),
            breaker: CircuitBreaker::default(),
        })
    }
    pub fn scope(
        self: &Arc<Self>,
        platform: &str,
        connection: &str,
        caller_handles_auth: bool,
    ) -> RequestContext {
        RequestContext {
            traffic: self.clone(),
            platform: platform.into(),
            connection: connection.into(),
            caller_handles_auth,
            quota: None,
        }
    }
}

#[derive(Clone)]
pub struct RequestContext {
    traffic: Arc<TrafficController>,
    platform: String,
    connection: String,
    caller_handles_auth: bool,
    quota: Option<(i32, &'static str)>,
}
impl RequestContext {
    pub fn with_quota(mut self, units: i32, endpoint: &'static str) -> Self {
        self.quota = Some((units, endpoint));
        self
    }
    pub async fn consume_quota(&self, cancel: &Cancellation) -> AppResult<()> {
        let Some((units, endpoint)) = self.quota else {
            return Ok(());
        };
        let (quota, platform, connection, cancel) = (
            self.traffic.quota.clone(),
            self.platform.clone(),
            self.connection.clone(),
            cancel.clone(),
        );
        tokio::task::spawn_blocking(move || {
            quota.consume(&platform, &connection, units, endpoint, &cancel)
        })
        .await?
    }
    pub async fn mark_quota_exhausted(&self, cancel: &Cancellation) -> AppResult<()> {
        let (quota, platform, cancel) = (
            self.traffic.quota.clone(),
            self.platform.clone(),
            cancel.clone(),
        );
        tokio::task::spawn_blocking(move || quota.mark_exhausted(&platform, &cancel)).await?
    }
    pub fn begin(&self) -> AppResult<RequestPermit> {
        let rate = self
            .traffic
            .limiter
            .try_acquire(&self.platform, &self.connection, 1);
        if !rate.allowed {
            return Err(RequestBlocked {
                reason: BlockReason::RateLimited,
                retry_at: rate
                    .retry_at
                    .unwrap_or(SystemTime::now() + Duration::from_secs(1))
                    .into(),
                connection_id: self.connection.clone(),
                message: rate
                    .reason
                    .unwrap_or_else(|| "Vượt giới hạn gọi mạng.".into()),
            }
            .into());
        }
        let circuit = self
            .traffic
            .breaker
            .try_pass(&self.platform, &self.connection);
        if !circuit.allowed {
            return Err(RequestBlocked {
                reason: BlockReason::CircuitOpen,
                retry_at: circuit
                    .retry_at
                    .unwrap_or(SystemTime::now() + Duration::from_secs(5))
                    .into(),
                connection_id: self.connection.clone(),
                message: circuit.reason.unwrap_or_else(|| "Kết nối tạm ngắt.".into()),
            }
            .into());
        }
        Ok(RequestPermit {
            context: self.clone(),
            probe_id: circuit.probe_id,
            finished: false,
        })
    }
}

pub struct RequestPermit {
    context: RequestContext,
    probe_id: Option<u64>,
    finished: bool,
}
impl RequestPermit {
    pub fn response(&mut self, response: &reqwest::Response) {
        let context = &self.context;
        if let Some(until) = retry_after(response.headers()) {
            context.traffic.limiter.block_until(
                &context.platform,
                &context.connection,
                until.into(),
            );
        }
        let status = response.status().as_u16();
        if matches!(status, 401 | 403) && !context.caller_handles_auth {
            context.traffic.breaker.record_failure(
                &context.platform,
                &context.connection,
                FailureKind::Auth,
                Some("Máy chủ từ chối xác thực/quyền."),
            );
        } else if status >= 500 {
            context.traffic.breaker.record_failure(
                &context.platform,
                &context.connection,
                FailureKind::Transient,
                Some("Lỗi máy chủ nền tảng."),
            );
        } else {
            context
                .traffic
                .breaker
                .record_success(&context.platform, &context.connection);
        }
        self.finished = true;
    }
    pub fn network_failure(&mut self) {
        let context = &self.context;
        context.traffic.breaker.record_failure(
            &context.platform,
            &context.connection,
            FailureKind::Transient,
            Some("Lỗi kết nối hoặc hết thời gian chờ."),
        );
        self.finished = true;
    }
}
impl Drop for RequestPermit {
    fn drop(&mut self) {
        if !self.finished {
            self.context.traffic.breaker.cancel_probe(
                &self.context.platform,
                &self.context.connection,
                self.probe_id,
            );
        }
    }
}
