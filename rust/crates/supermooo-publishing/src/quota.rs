use crate::{
    connections::read_publish_settings,
    oauth::OAuthVault,
    traffic::{BlockReason, RequestBlocked},
};
use chrono::{DateTime, Utc};
use rusqlite::params;
use sha2::{Digest, Sha256};
use supermooo_core::{AppResult, now_ms, pacific_time};
use supermooo_data::{Database, settings::field};
use supermooo_infrastructure::cancellation::Cancellation;

const USED_SQL: &str = "SELECT COALESCE(SUM(units),0) FROM quota_usage WHERE project_key=?1 AND created_at>=?2 AND created_at<?3";
pub const DEFAULT_INSERT_COST: i32 = 1600;
pub const DEFAULT_DAILY_QUOTA: i32 = 10_000;
pub(crate) const ANALYTICS_RESERVE: i32 = 3200;

#[derive(Clone)]
pub struct QuotaGuard {
    database: Database,
}
#[derive(serde::Serialize)]
pub struct QuotaUsage {
    pub used: i64,
    pub limit: i32,
    pub resets_at: DateTime<Utc>,
}
impl QuotaGuard {
    pub fn new(database: Database) -> Self {
        Self { database }
    }

    fn project(&self, connection: &rusqlite::Connection) -> AppResult<Option<(String, i32)>> {
        let Some((client_id, _)) = OAuthVault::new(self.database.clone()).load_client("YouTube")?
        else {
            return Ok(None);
        };
        let hash: String = Sha256::digest(client_id.as_bytes())[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Some((
            hash,
            positive_setting(connection, "youtube_daily_quota", DEFAULT_DAILY_QUOTA)?,
        )))
    }

    pub fn insert_cost(&self) -> AppResult<i32> {
        positive_setting(
            &self.database.open_read_only()?,
            "youtube_insert_cost",
            DEFAULT_INSERT_COST,
        )
    }

    pub fn consume(
        &self,
        platform: &str,
        connection_id: &str,
        units: i32,
        endpoint: &str,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        cancel.check()?;
        if !platform.eq_ignore_ascii_case("YouTube") {
            return Ok(());
        }
        if units <= 0 {
            return Err("Chi phí quota phải lớn hơn 0.".into());
        }
        let mut connection = self.database.open()?;
        let Some((key, limit)) = self.project(&connection)? else {
            return Ok(());
        };
        let now = now_ms();
        let (start, end) = pacific_time::day_window_utc(now)?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let used: i64 = tx.query_row(USED_SQL, params![key, start, end], |row| row.get(0))?;
        let analytics_reserve = if endpoint == "analytics" {
            ANALYTICS_RESERVE
        } else {
            0
        };
        if used.saturating_add(i64::from(units))
            > i64::from(limit.saturating_sub(analytics_reserve))
        {
            let message = if analytics_reserve > 0 {
                "Chừa quota YouTube cho đăng bài; dời đồng bộ tới nửa đêm giờ Pacific.".into()
            } else {
                format!(
                    "Hết quota ngày của YouTube API (ước tính {limit} units); chờ nửa đêm giờ Pacific."
                )
            };
            return Err(RequestBlocked {
                reason: BlockReason::RateLimited,
                retry_at: DateTime::from_timestamp_millis(end)
                    .ok_or("Ngày reset quota không hợp lệ.")?,
                connection_id: connection_id.into(),
                message,
            }
            .into());
        }
        tx.execute("INSERT INTO quota_usage(platform,endpoint,units,caller,created_at,project_key) VALUES ('youtube',?1,?2,'publishing',?3,?4)",params![endpoint,units,now.clamp(start,end-1),key])?;
        cancel.check()?;
        tx.commit()?;
        Ok(())
    }

    pub fn mark_exhausted(&self, platform: &str, cancel: &Cancellation) -> AppResult<()> {
        cancel.check()?;
        if !platform.eq_ignore_ascii_case("YouTube") {
            return Ok(());
        }
        let mut connection = self.database.open()?;
        let Some((key, limit)) = self.project(&connection)? else {
            return Ok(());
        };
        let now = now_ms();
        let (start, end) = pacific_time::day_window_utc(now)?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let used: i64 = tx.query_row(USED_SQL, params![key, start, end], |row| row.get(0))?;
        if used < i64::from(limit) {
            tx.execute("INSERT INTO quota_usage(platform,endpoint,units,caller,created_at,project_key) VALUES ('youtube','quota_exhausted',?1,'publishing',?2,?3)",params![i64::from(limit)-used,now.clamp(start,end-1),key])?;
        }
        cancel.check()?;
        tx.commit()?;
        Ok(())
    }

    pub fn usage(&self) -> AppResult<QuotaUsage> {
        let connection = self.database.open_read_only()?;
        let (start, end) = pacific_time::day_window_utc(now_ms())?;
        let (used, limit) = match self.project(&connection)? {
            Some((key, limit)) => (
                connection.query_row(USED_SQL, params![key, start, end], |row| row.get(0))?,
                limit,
            ),
            None => (0, 0),
        };
        Ok(QuotaUsage {
            used,
            limit,
            resets_at: DateTime::from_timestamp_millis(end)
                .ok_or("Ngày reset quota không hợp lệ.")?,
        })
    }
}

fn positive_setting(connection: &rusqlite::Connection, key: &str, fallback: i32) -> AppResult<i32> {
    let settings = read_publish_settings(connection)?;
    Ok(field(&settings, "Values")
        .and_then(|values| field(values, key))
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|value| value.parse::<i32>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(fallback))
}
