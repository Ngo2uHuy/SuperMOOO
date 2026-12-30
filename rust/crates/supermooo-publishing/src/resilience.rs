use chrono::{NaiveDate, Utc};
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RateLimitConfig {
    pub capacity: i32,
    pub refill_per_second: f64,
    pub daily_quota: i32,
}
impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            capacity: 10,
            refill_per_second: 1.0,
            daily_quota: 0,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RateLimitDecision {
    pub allowed: bool,
    pub retry_at: Option<SystemTime>,
    pub reason: Option<String>,
}
struct Bucket {
    tokens: f64,
    at: Instant,
    blocked_until: Option<SystemTime>,
    day: NaiveDate,
    used_today: i64,
}
pub struct RateLimiter {
    default: RateLimitConfig,
    platforms: HashMap<String, RateLimitConfig>,
    buckets: Mutex<HashMap<(String, String), Bucket>>,
}
impl RateLimiter {
    pub fn new(default: RateLimitConfig) -> Self {
        Self {
            default,
            platforms: HashMap::new(),
            buckets: Mutex::new(HashMap::new()),
        }
    }
    pub fn set_platform(&mut self, platform: impl Into<String>, config: RateLimitConfig) {
        self.platforms
            .insert(platform.into().to_lowercase(), config);
    }
    pub fn try_acquire(&self, platform: &str, connection: &str, cost: i32) -> RateLimitDecision {
        let config = *self
            .platforms
            .get(&platform.to_lowercase())
            .unwrap_or(&self.default);
        let capacity = config.capacity.max(1);
        let rate = if config.refill_per_second.is_finite() {
            config.refill_per_second.max(0.0001)
        } else {
            0.0001
        };
        let cost = cost.clamp(1, capacity);
        let (now, clock, day) = (Instant::now(), SystemTime::now(), Utc::now().date_naive());
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bucket = buckets
            .entry((platform.to_lowercase(), connection.into()))
            .or_insert(Bucket {
                tokens: f64::from(capacity),
                at: now,
                blocked_until: None,
                day,
                used_today: 0,
            });
        bucket.tokens = (bucket.tokens + now.duration_since(bucket.at).as_secs_f64() * rate)
            .min(f64::from(capacity));
        bucket.at = now;
        if let Some(until) = bucket.blocked_until
            && until > clock
        {
            return RateLimitDecision {
                allowed: false,
                retry_at: Some(until),
                reason: Some("Máy chủ yêu cầu chờ (Retry-After).".into()),
            };
        }
        if bucket.day != day {
            bucket.day = day;
            bucket.used_today = 0;
        }
        if config.daily_quota > 0
            && bucket.used_today + i64::from(cost) > i64::from(config.daily_quota)
        {
            let tomorrow = day
                .succ_opt()
                .and_then(|day| day.and_hms_opt(0, 0, 0))
                .map(|day| SystemTime::from(day.and_utc()))
                .unwrap_or(clock + Duration::from_secs(86_400));
            return RateLimitDecision {
                allowed: false,
                retry_at: Some(tomorrow),
                reason: Some("Hết quota trong ngày.".into()),
            };
        }
        if bucket.tokens + 1e-9 >= f64::from(cost) {
            bucket.tokens -= f64::from(cost);
            bucket.used_today = bucket.used_today.saturating_add(i64::from(cost));
            return RateLimitDecision {
                allowed: true,
                retry_at: None,
                reason: None,
            };
        }
        let wait = Duration::from_secs_f64((f64::from(cost) - bucket.tokens) / rate);
        RateLimitDecision {
            allowed: false,
            retry_at: Some(
                clock
                    .checked_add(wait)
                    .unwrap_or(clock + Duration::from_secs(86_400)),
            ),
            reason: Some("Vượt giới hạn tốc độ gọi.".into()),
        }
    }
    pub fn block_until(&self, platform: &str, connection: &str, until: SystemTime) {
        let capacity = self
            .platforms
            .get(&platform.to_lowercase())
            .unwrap_or(&self.default)
            .capacity
            .max(1);
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bucket = buckets
            .entry((platform.to_lowercase(), connection.into()))
            .or_insert(Bucket {
                tokens: f64::from(capacity),
                at: Instant::now(),
                blocked_until: None,
                day: Utc::now().date_naive(),
                used_today: 0,
            });
        if bucket.blocked_until.is_none_or(|current| until > current) {
            bucket.blocked_until = Some(until);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CircuitState {
    Closed,
    Open,
    HalfOpen,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    Transient,
    Auth,
}
#[derive(Clone, Debug)]
pub struct CircuitDecision {
    pub allowed: bool,
    pub state: CircuitState,
    pub retry_at: Option<SystemTime>,
    pub reason: Option<String>,
    pub scope: Option<&'static str>,
    pub probe_id: Option<u64>,
}
#[derive(Clone, Copy)]
pub struct CircuitOptions {
    pub connection_failure_threshold: u32,
    pub platform_failure_threshold: u32,
    pub open_duration: Duration,
    pub auth_open_duration: Duration,
    pub half_open_retry: Duration,
}
impl Default for CircuitOptions {
    fn default() -> Self {
        Self {
            connection_failure_threshold: 5,
            platform_failure_threshold: 10,
            open_duration: Duration::from_secs(60),
            auth_open_duration: Duration::from_secs(900),
            half_open_retry: Duration::from_secs(5),
        }
    }
}
struct Circuit {
    scope: &'static str,
    state: CircuitState,
    failures: u32,
    open_until: SystemTime,
    probe_in_flight: bool,
    reason: Option<String>,
    probe_id: Option<u64>,
}
impl Circuit {
    fn new(scope: &'static str) -> Self {
        Self {
            scope,
            state: CircuitState::Closed,
            failures: 0,
            open_until: SystemTime::UNIX_EPOCH,
            probe_in_flight: false,
            reason: None,
            probe_id: None,
        }
    }
}
pub struct CircuitBreaker {
    options: CircuitOptions,
    circuits: Mutex<HashMap<String, Circuit>>,
    next_probe: AtomicU64,
}
impl Default for CircuitBreaker {
    fn default() -> Self {
        Self::new(CircuitOptions::default())
    }
}
impl CircuitBreaker {
    pub fn new(options: CircuitOptions) -> Self {
        Self {
            options,
            circuits: Mutex::new(HashMap::new()),
            next_probe: AtomicU64::new(1),
        }
    }
    pub fn peek(&self, platform: &str, connection: &str) -> CircuitDecision {
        self.decide(platform, connection, false)
    }
    pub fn try_pass(&self, platform: &str, connection: &str) -> CircuitDecision {
        self.decide(platform, connection, true)
    }
    pub fn reset(&self, connection: &str) {
        self.circuits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&format!("c:{connection}"));
    }
    pub fn record_success(&self, platform: &str, connection: &str) {
        let mut circuits = self
            .circuits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (key, scope) in [
            (format!("c:{connection}"), "connection"),
            (format!("p:{platform}"), "platform"),
        ] {
            let circuit = circuits.entry(key).or_insert_with(|| Circuit::new(scope));
            circuit.state = CircuitState::Closed;
            circuit.failures = 0;
            circuit.probe_in_flight = false;
            circuit.reason = None;
            circuit.probe_id = None;
        }
    }
    pub fn record_failure(
        &self,
        platform: &str,
        connection: &str,
        kind: FailureKind,
        reason: Option<&str>,
    ) {
        let mut circuits = self
            .circuits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let keys = if kind == FailureKind::Auth {
            vec![(
                format!("c:{connection}"),
                "connection",
                self.options.connection_failure_threshold,
            )]
        } else {
            vec![
                (
                    format!("c:{connection}"),
                    "connection",
                    self.options.connection_failure_threshold,
                ),
                (
                    format!("p:{platform}"),
                    "platform",
                    self.options.platform_failure_threshold,
                ),
            ]
        };
        for (key, scope, threshold) in keys {
            let circuit = circuits.entry(key).or_insert_with(|| Circuit::new(scope));
            if circuit.state == CircuitState::Open {
                continue;
            }
            circuit.probe_in_flight = false;
            circuit.probe_id = None;
            circuit.failures = circuit.failures.saturating_add(1);
            if circuit.state == CircuitState::HalfOpen
                || kind == FailureKind::Auth
                || circuit.failures >= threshold
            {
                circuit.state = CircuitState::Open;
                circuit.open_until = SystemTime::now()
                    + if kind == FailureKind::Auth {
                        self.options.auth_open_duration
                    } else {
                        self.options.open_duration
                    };
                circuit.reason = Some(
                    reason
                        .unwrap_or(if kind == FailureKind::Auth {
                            "Lỗi xác thực/quyền."
                        } else {
                            "Quá nhiều lỗi liên tiếp."
                        })
                        .into(),
                );
            }
        }
    }
    pub fn cancel_probe(&self, platform: &str, connection: &str, probe_id: Option<u64>) {
        let Some(probe_id) = probe_id else {
            return;
        };
        let mut circuits = self
            .circuits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for key in [format!("c:{connection}"), format!("p:{platform}")] {
            if let Some(circuit) = circuits.get_mut(&key)
                && circuit.state == CircuitState::HalfOpen
                && circuit.probe_id == Some(probe_id)
            {
                circuit.probe_in_flight = false;
                circuit.probe_id = None;
            }
        }
    }
    fn decide(&self, platform: &str, connection: &str, consume: bool) -> CircuitDecision {
        let now = SystemTime::now();
        let mut circuits = self
            .circuits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let keys = [
            (format!("c:{connection}"), "connection"),
            (format!("p:{platform}"), "platform"),
        ];
        let mut denied: Option<CircuitDecision> = None;
        for (key, scope) in &keys {
            let circuit = circuits
                .entry(key.clone())
                .or_insert_with(|| Circuit::new(scope));
            let retry = match circuit.state {
                CircuitState::Open if now < circuit.open_until => {
                    Some((circuit.open_until, circuit.reason.clone()))
                }
                CircuitState::HalfOpen if circuit.probe_in_flight => Some((
                    now + self.options.half_open_retry,
                    Some("Đang thử lại kết nối.".into()),
                )),
                _ => None,
            };
            if let Some((retry, reason)) = retry
                && denied
                    .as_ref()
                    .is_none_or(|denied| denied.retry_at.is_none_or(|current| retry > current))
            {
                denied = Some(CircuitDecision {
                    allowed: false,
                    state: circuit.state,
                    retry_at: Some(retry),
                    reason,
                    scope: Some(circuit.scope),
                    probe_id: None,
                });
            }
        }
        if let Some(denied) = denied {
            return denied;
        }
        let mut state = CircuitState::Closed;
        let probe_id = if consume
            && keys.iter().any(|(key, _)| {
                circuits
                    .get(key)
                    .is_some_and(|circuit| circuit.state != CircuitState::Closed)
            }) {
            Some(self.next_probe.fetch_add(1, Ordering::Relaxed))
        } else {
            None
        };
        for (key, _) in keys {
            if let Some(circuit) = circuits.get_mut(&key)
                && circuit.state != CircuitState::Closed
            {
                state = CircuitState::HalfOpen;
                if consume {
                    circuit.state = CircuitState::HalfOpen;
                    circuit.probe_in_flight = true;
                    circuit.probe_id = probe_id;
                }
            }
        }
        CircuitDecision {
            allowed: true,
            state,
            retry_at: None,
            reason: None,
            scope: None,
            probe_id,
        }
    }
}
