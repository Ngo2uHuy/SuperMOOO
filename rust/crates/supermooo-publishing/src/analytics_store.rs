use crate::analytics::{BestTimeOptions, PerformanceSample, TimeBucketScore, rank_best_time};
use crate::analytics_report::{self, Breakdown, ReportRequest};
use chrono::{DateTime, Duration, FixedOffset, Utc};
use rusqlite::{Statement, params};
use serde::{Deserialize, Serialize};
use supermooo_core::AppResult;
use supermooo_data::Database;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopPost {
    pub publication_id: String,
    pub title: String,
    pub destination_title: String,
    pub platform: String,
    pub published_at: i64,
    pub views: Option<f64>,
    pub likes: Option<f64>,
    pub comments: Option<f64>,
    pub shares: Option<f64>,
    pub captured_at: Option<i64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthEvent {
    pub id: String,
    pub connection_id: String,
    pub destination_id: Option<String>,
    pub destination_title: Option<String>,
    pub kind: String,
    pub detail: String,
    pub created_at: i64,
    pub z_score: Option<f64>,
    pub campaigns_paused: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetUsage {
    pub platform: String,
    pub used: i32,
    pub budget: i32,
}

#[derive(Clone)]
pub struct AnalyticsReport {
    pub breakdown: Breakdown,
    pub top_posts: Vec<TopPost>,
    pub health: Vec<HealthEvent>,
    pub budget: Vec<BudgetUsage>,
    pub best_times: Vec<BestTimeChannel>,
}

#[derive(Clone)]
pub struct BestTimeChannel {
    pub platform: String,
    pub title: String,
    pub usable: usize,
    pub minimum: usize,
    pub hours: Vec<TimeBucketScore>,
}

pub const PLATFORMS: [&str; 4] = crate::analytics_sync::PLATFORMS;
const RETENTION_KEY: &str = "analytics_snapshot_retention_days";
const HEALTH_AUTO_PAUSE: &str = "analytics_health_auto_pause";
pub(crate) const MATURE_AGE: Duration = Duration::days(3);

pub(crate) const POST_VIEW_SAMPLES: &str = "SELECT COALESCE(p.published_at,p.updated_at), (
        SELECT value FROM (
            SELECT value,captured_at,1 AS raw,id AS tie FROM pub_metric_snapshots
            WHERE publication_id=p.id AND metric_key=?2 AND status='Ok' AND captured_at<=?4
            UNION ALL
            SELECT value_last,last_captured_at,0,day FROM pub_daily_aggregates
            WHERE publication_id=p.id AND metric_key=?2 AND last_captured_at<=?4
        ) ORDER BY captured_at DESC,raw DESC,tie DESC LIMIT 1
     ) AS views FROM pub_publications p
     WHERE p.destination_id=?1 AND p.status='Published' AND p.remote_id IS NOT NULL
      AND COALESCE(p.published_at,p.updated_at)<=?3 ORDER BY 1,p.id";

pub(crate) fn view_samples(
    query: &mut Statement<'_>,
    destination: &str,
    platform: &str,
    now: DateTime<Utc>,
) -> AppResult<Vec<(i64, f64)>> {
    let key = if platform == "Facebook" {
        "plays"
    } else {
        "views"
    };
    let rows = query.query_map(
        params![
            destination,
            key,
            (now - MATURE_AGE).timestamp_millis(),
            now.timestamp_millis()
        ],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<f64>>(1)?)),
    )?;
    let mut samples = Vec::new();
    for row in rows {
        let (at, value) = row?;
        if let Some(value) = value.filter(|value| value.is_finite() && *value >= 0.0) {
            samples.push((at, value));
        }
    }
    Ok(samples)
}

pub(crate) fn health_auto_pause(settings: &serde_json::Value) -> bool {
    use supermooo_data::settings::field;
    field(settings, "Values")
        .and_then(|values| values.get(HEALTH_AUTO_PAUSE))
        .is_some_and(|value| {
            value.as_bool().unwrap_or_else(|| {
                value
                    .as_str()
                    .is_some_and(|text| text.eq_ignore_ascii_case("true"))
            })
        })
}

#[derive(Clone)]
pub struct AnalyticsSettings {
    pub budgets: [i32; 4],
    pub retention_days: i32,
    pub health_auto_pause: bool,
}

fn retention_days(settings: &serde_json::Value) -> i32 {
    use supermooo_data::settings::field;
    field(settings, "Values")
        .and_then(|values| field(values, RETENTION_KEY))
        .and_then(|value| value.as_i64().or_else(|| value.as_str()?.parse().ok()))
        .filter(|days| (1..=i64::from(i32::MAX)).contains(days))
        .map_or(30, |days| days as i32)
}

#[derive(Clone)]
pub struct AnalyticsStore {
    database: Database,
}
impl AnalyticsStore {
    pub fn new(database: Database) -> Self {
        Self { database }
    }

    pub fn settings(&self) -> AppResult<AnalyticsSettings> {
        let settings = crate::connections::read_publish_settings(&self.database.open_read_only()?)?;
        Ok(AnalyticsSettings {
            budgets: PLATFORMS
                .map(|platform| crate::analytics_sync::daily_budget(&settings, platform) as i32),
            retention_days: retention_days(&settings),
            health_auto_pause: health_auto_pause(&settings),
        })
    }

    pub fn save_settings(&self, settings: &AnalyticsSettings) -> AppResult<()> {
        if settings.retention_days <= 0 || settings.budgets.iter().any(|amount| *amount < 0) {
            return Err("Ngân sách phải từ 0 lượt và số ngày giữ snapshot phải lớn hơn 0.".into());
        }
        supermooo_data::settings::SettingsStore::new(self.database.clone()).update_object(
            "publishing",
            |root| {
                let key = root
                    .keys()
                    .find(|key| key.eq_ignore_ascii_case("Values"))
                    .cloned()
                    .unwrap_or_else(|| "Values".into());
                let values = root
                    .entry(key)
                    .or_insert_with(|| serde_json::json!({}))
                    .as_object_mut()
                    .ok_or("Cài đặt publishing.Values không đúng định dạng.")?;
                for (platform, budget) in PLATFORMS.into_iter().zip(settings.budgets) {
                    values.insert(
                        format!("analytics_budget_{}", platform.to_ascii_lowercase()),
                        budget.to_string().into(),
                    );
                }
                values.insert(
                    RETENTION_KEY.into(),
                    settings.retention_days.to_string().into(),
                );
                values.insert(
                    HEALTH_AUTO_PAUSE.into(),
                    settings.health_auto_pause.to_string().into(),
                );
                Ok(())
            },
        )
    }
    pub fn top_posts(&self, request: &ReportRequest, limit: usize) -> AppResult<Vec<TopPost>> {
        let connection = self.database.open_read_only()?;
        let mut statement = connection.prepare(
            "WITH points AS (
                SELECT publication_id,metric_key,value,captured_at,status,1 AS raw,id AS tie
                FROM pub_metric_snapshots
                WHERE publication_id IS NOT NULL AND captured_at BETWEEN ?1 AND ?2 AND status='Ok'
                UNION ALL
                SELECT publication_id,metric_key,value_last,last_captured_at,'Ok',0,day
                FROM pub_daily_aggregates
                WHERE publication_id<>'' AND last_captured_at BETWEEN ?1 AND ?2
            ), normalized AS (
                SELECT *,CASE WHEN metric_key IN ('views','view_count','plays') THEN 'views'
                    WHEN metric_key IN ('likes','like_count','reactions') THEN 'likes'
                    WHEN metric_key IN ('comments','comment_count') THEN 'comments'
                    WHEN metric_key IN ('shares','share_count') THEN 'shares' END AS metric
                FROM points
            ), ranked AS (
                SELECT *,ROW_NUMBER() OVER (PARTITION BY publication_id,metric ORDER BY captured_at DESC,raw DESC,tie DESC) AS n
                FROM normalized WHERE metric IS NOT NULL
            )
            SELECT p.id,p.title,d.title,d.platform,COALESCE(p.published_at,p.updated_at),
                MAX(CASE WHEN s.metric='views' AND s.status='Ok' THEN s.value END) AS views,
                MAX(CASE WHEN s.metric='likes' AND s.status='Ok' THEN s.value END),
                MAX(CASE WHEN s.metric='comments' AND s.status='Ok' THEN s.value END),
                MAX(CASE WHEN s.metric='shares' AND s.status='Ok' THEN s.value END),
                MAX(CASE WHEN s.metric='views' AND s.status='Ok' THEN s.captured_at END)
            FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id
            JOIN pub_content_items i ON i.id=p.content_item_id
            LEFT JOIN ranked s ON s.publication_id=p.id AND s.n=1
            WHERE p.status='Published' AND p.remote_id IS NOT NULL AND COALESCE(p.published_at,p.updated_at) BETWEEN ?1 AND ?2
                AND (?3 IS NULL OR d.platform=?3)
                AND (?5 IS NULL OR p.campaign_id=?5) AND (?6 IS NULL OR i.source_id=?6)
            GROUP BY p.id,p.title,d.title,d.platform
            ORDER BY views DESC NULLS LAST,COALESCE(p.published_at,p.updated_at) DESC,p.id LIMIT ?4",
        )?;
        let rows = statement.query_map(
            params![
                request.from.timestamp_millis(),
                request.to.timestamp_millis(),
                request.platform,
                limit.min(500) as i64,
                request.campaign,
                request.source,
            ],
            |row| {
                Ok(TopPost {
                    publication_id: row.get(0)?,
                    title: row.get(1)?,
                    destination_title: row.get(2)?,
                    platform: row.get(3)?,
                    published_at: row.get(4)?,
                    views: row.get(5)?,
                    likes: row.get(6)?,
                    comments: row.get(7)?,
                    shares: row.get(8)?,
                    captured_at: row.get(9)?,
                })
            },
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn breakdown(&self, request: ReportRequest) -> AppResult<Breakdown> {
        let mut db = self.database.open_read_only()?;
        let transaction = db.transaction()?;
        let report = analytics_report::build(&transaction, request)?;
        transaction.commit()?;
        Ok(report)
    }
    pub fn best_times(
        &self,
        platform: Option<&str>,
        now: DateTime<Utc>,
    ) -> AppResult<Vec<BestTimeChannel>> {
        let db = self.database.open_read_only()?;
        let mut channels = db.prepare(
            "SELECT id,platform,title FROM pub_destinations
             WHERE removed_at IS NULL AND (?1 IS NULL OR platform=?1) ORDER BY title COLLATE NOCASE,id",
        )?;
        let mut views = db.prepare(POST_VIEW_SAMPLES)?;
        let mut followers = db.prepare(
            "SELECT captured_at,value FROM pub_metric_snapshots
             WHERE destination_id=?1 AND publication_id IS NULL AND metric_key=?4
              AND status='Ok' AND value IS NOT NULL AND captured_at BETWEEN ?2 AND ?3
             UNION ALL
             SELECT last_captured_at,value_last FROM pub_daily_aggregates
             WHERE destination_id=?1 AND publication_id='' AND metric_key=?4
              AND last_captured_at BETWEEN ?2 AND ?3 ORDER BY 1",
        )?;
        let now_ms = now.timestamp_millis();
        let week = Duration::days(7).num_milliseconds();
        let offset = FixedOffset::east_opt(7 * 3600).unwrap();
        let options = BestTimeOptions::default();
        let mut results = Vec::new();
        let mut channels = channels.query([platform])?;
        while let Some(row) = channels.next()? {
            let id: String = row.get(0)?;
            let platform: String = row.get(1)?;
            let title = row.get(2)?;
            let audience_key = if platform == "YouTube" {
                "subscribers"
            } else {
                "followers"
            };
            let view_rows = view_samples(&mut views, &id, &platform, now)?;
            let follower_rows = if let Some((first, _)) = view_rows.first() {
                followers
                    .query_map(
                        params![id, first.saturating_sub(week), now_ms, audience_key],
                        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, f64>(1)?)),
                    )?
                    .collect::<Result<Vec<_>, _>>()?
            } else {
                Vec::new()
            };
            let samples: Vec<_> = view_rows
                .into_iter()
                .filter_map(|(at, metric)| {
                    let cut = follower_rows.partition_point(|(captured, _)| *captured < at);
                    let (_, count) = follower_rows
                        [cut.saturating_sub(1)..(cut + 1).min(follower_rows.len())]
                        .iter()
                        .filter(|(captured, _)| captured.abs_diff(at) <= week as u64)
                        .min_by_key(|(captured, _)| captured.abs_diff(at))?;
                    let count = *count as i64;
                    (count > 0).then_some(PerformanceSample {
                        published_utc: DateTime::from_timestamp_millis(at)?,
                        metric: Some(metric),
                        followers: Some(count),
                    })
                })
                .collect();
            let usable = samples.len();
            let mut hours = rank_best_time(samples, offset, options);
            hours.truncate(3);
            results.push(BestTimeChannel {
                platform,
                title,
                usable,
                minimum: options.min_samples_per_bucket,
                hours,
            });
        }
        Ok(results)
    }

    pub fn health_events(&self, take: usize) -> AppResult<Vec<HealthEvent>> {
        let connection = self.database.open_read_only()?;
        let mut statement = connection.prepare(
            "SELECT h.id,h.connection_id,h.destination_id,h.kind,h.detail,h.created_at,h.z_score,
                    d.title,h.campaigns_paused
             FROM pub_account_health_events h LEFT JOIN pub_destinations d ON d.id=h.destination_id
             ORDER BY h.created_at DESC,h.id DESC LIMIT ?1",
        )?;
        let rows = statement.query_map([take.clamp(1, 200) as i64], |row| {
            Ok(HealthEvent {
                id: row.get(0)?,
                connection_id: row.get(1)?,
                destination_id: row.get(2)?,
                kind: row.get(3)?,
                detail: row.get(4)?,
                created_at: row.get(5)?,
                z_score: row.get(6)?,
                destination_title: row.get(7)?,
                campaigns_paused: row.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
    pub fn budget_usage(&self, now: DateTime<Utc>) -> AppResult<Vec<BudgetUsage>> {
        let connection = self.database.open_read_only()?;
        let settings = crate::connections::read_publish_settings(&connection)?;
        let mut rows = Vec::new();
        for platform in crate::analytics_sync::PLATFORMS {
            let used =
                crate::analytics_sync::daily_usage(&connection, platform, now.timestamp_millis())?;
            let budget = crate::analytics_sync::daily_budget(&settings, platform);
            rows.push(BudgetUsage {
                platform: platform.into(),
                used: used.clamp(0, i64::from(i32::MAX)) as i32,
                budget: budget as i32,
            });
        }
        Ok(rows)
    }

    pub fn compact(&self, now: i64) -> AppResult<()> {
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let settings = crate::connections::read_publish_settings(&tx)?;
        let days = i64::from(retention_days(&settings));
        let cutoff = now.saturating_sub(days * 86_400_000);
        tx.execute(
            "WITH src AS (
              SELECT date(captured_at/1000,'unixepoch') AS day,destination_id,COALESCE(publication_id,'') AS pub,
                 metric_key,platform,value,captured_at,source,
                 ROW_NUMBER() OVER (PARTITION BY date(captured_at/1000,'unixepoch'),destination_id,COALESCE(publication_id,''),metric_key
                                    ORDER BY captured_at DESC,id DESC) AS rn
              FROM pub_metric_snapshots WHERE captured_at<?1 AND status='Ok')
             INSERT INTO pub_daily_aggregates(day,destination_id,publication_id,metric_key,platform,value_last,value_min,value_max,samples,last_captured_at,source)
             SELECT day,destination_id,pub,metric_key,platform,MAX(CASE WHEN rn=1 THEN value END),MIN(value),MAX(value),COUNT(*),
                MAX(CASE WHEN rn=1 THEN captured_at END),MAX(CASE WHEN rn=1 THEN source END)
             FROM src WHERE day IS NOT NULL GROUP BY day,destination_id,pub,metric_key,platform
             ON CONFLICT(day,destination_id,publication_id,metric_key) DO UPDATE SET
                value_last=CASE WHEN excluded.last_captured_at>=last_captured_at THEN excluded.value_last ELSE value_last END,
                source=CASE WHEN excluded.last_captured_at>=last_captured_at THEN excluded.source ELSE source END,
                value_min=MIN(value_min,excluded.value_min),value_max=MAX(value_max,excluded.value_max),
                samples=samples+excluded.samples,last_captured_at=MAX(last_captured_at,excluded.last_captured_at)",
            [cutoff],
        )?;
        tx.execute(
            "DELETE FROM pub_metric_snapshots WHERE captured_at<?1",
            [cutoff],
        )?;
        tx.commit()?;
        Ok(())
    }
}
