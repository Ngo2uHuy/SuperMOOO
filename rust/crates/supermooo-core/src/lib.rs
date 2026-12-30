pub mod api_keys;
pub mod jobs;
pub mod languages;
pub mod pacific_time;
pub mod paths;
pub mod performance;
pub mod pipelines;
pub mod platform;
pub mod publishing;
pub mod text;

pub type AppResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or_default()
}
