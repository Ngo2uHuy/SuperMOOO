use crate::{
    analytics::{SyncCadenceOptions, SyncItem, select_due},
    analytics_metrics::{MetricsClient, Sample, definitions, metric_error},
    connections::read_publish_settings,
    oauth_connect::{OAuthConnectService, connection_mode},
    traffic::RequestBlocked,
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest},
    now_ms, platform,
    publishing::ConnectionMode,
};
use supermooo_data::{Database, jobs::JobRepository, settings::field};
use supermooo_infrastructure::{cancellation::Cancellation, job_queue::DeferredJob};

pub const JOB: &str = "analytics.sync";
const DAY: i64 = 86_400_000;
const MAX_POSTS: usize = 50;
pub(crate) const PLATFORMS: [&str; 4] = ["YouTube", "Facebook", "Instagram", "TikTok"];

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncRequest {
    #[serde(alias = "ConnectionId")]
    pub connection_id: String,
    #[serde(alias = "Platform")]
    pub platform: String,
    #[serde(alias = "DestinationId")]
    destination_id: String,
    #[serde(alias = "PublicationIds")]
    publication_ids: Vec<String>,
    #[serde(alias = "IncludeChannel")]
    include_channel: bool,
}

pub fn adopt_pending(database: &Database) -> AppResult<()> {
    database.open()?.execute(
        "UPDATE job SET payload_json=json_set(payload_json,'$.preserveOnShutdown',json('true'),
           '$.concurrencyKey','analytics-account:'||COALESCE(json_extract(payload_json,'$.connectionId'),
           json_extract(payload_json,'$.ConnectionId')))
         WHERE type=?1 AND status IN ('Queued','Running','WaitingManualRetry')
           AND CASE WHEN json_valid(payload_json) THEN COALESCE(json_extract(payload_json,'$.preserveOnShutdown'),0)=0 ELSE 0 END",
        [JOB],
    )?;
    Ok(())
}

struct Destination {
    id: String,
    connection: String,
    platform: String,
    title: String,
    channel_due: bool,
}

pub(crate) struct Post {
    pub id: String,
    pub remote: String,
    pub at: i64,
}

fn active_for_destination(db: &Connection, id: &str) -> AppResult<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM job WHERE type=?1 AND status IN ('Queued','Running')
         AND CASE WHEN json_valid(payload_json) THEN COALESCE(json_extract(payload_json,'$.destinationId'),
         json_extract(payload_json,'$.DestinationId')) END=?2)",
        params![JOB, id],
        |row| row.get(0),
    )?)
}

pub(crate) fn daily_budget(settings: &Value, platform: &str) -> i64 {
    let key = format!("analytics_budget_{}", platform.to_ascii_lowercase());
    field(settings, "Values")
        .and_then(|values| field(values, &key))
        .and_then(|value| value.as_i64().or_else(|| value.as_str()?.parse().ok()))
        .filter(|amount| (0..=i64::from(i32::MAX)).contains(amount))
        .unwrap_or(if platform == "YouTube" { 400 } else { 200 })
}

pub(crate) fn daily_usage(db: &Connection, platform: &str, now: i64) -> AppResult<i64> {
    let start = now.div_euclid(DAY) * DAY;
    let key = format!("analytics:{}", platform.to_ascii_lowercase());
    Ok(db.query_row(
        "SELECT COALESCE(SUM(units),0) FROM quota_usage WHERE project_key=?1 AND created_at>=?2 AND created_at<?3",
        params![key, start, start + DAY],
        |row| row.get(0),
    )?)
}

pub fn plan(database: &Database, now: DateTime<Utc>) -> AppResult<Vec<(String, SyncRequest)>> {
    let db = database.open_read_only()?;
    let settings = read_publish_settings(&db)?;
    let at = now.timestamp_millis();
    let mut remaining = BTreeMap::new();
    for platform in PLATFORMS {
        remaining.insert(
            platform,
            daily_budget(&settings, platform) - daily_usage(&db, platform, at)?,
        );
    }
    let mut query = db.prepare(
        "SELECT d.id,d.connection_id,d.platform,d.title,
          COALESCE((SELECT MAX(t) FROM (
            SELECT MAX(captured_at) AS t FROM pub_metric_snapshots WHERE destination_id=d.id AND publication_id IS NULL
            UNION ALL SELECT MAX(last_captured_at) FROM pub_daily_aggregates WHERE destination_id=d.id AND publication_id='')),0)<=?1
         FROM pub_destinations d WHERE d.enabled=1 AND d.removed_at IS NULL
          AND d.platform IN ('YouTube','Facebook','Instagram','TikTok')
          ORDER BY d.title COLLATE NOCASE,d.id",
    )?;
    let mut destinations = BTreeMap::new();
    let mut order = Vec::new();
    for destination in query.query_map([at - DAY], |row| {
        Ok(Destination {
            id: row.get(0)?,
            connection: row.get(1)?,
            platform: row.get(2)?,
            title: row.get(3)?,
            channel_due: row.get(4)?,
        })
    })? {
        let destination = destination?;
        if remaining[destination.platform.as_str()] > 0
            && !active_for_destination(&db, &destination.id)?
        {
            order.push(destination.id.clone());
            destinations.insert(destination.id.clone(), destination);
        }
    }
    let mut query = db.prepare(
        "SELECT p.id,p.destination_id,COALESCE(p.published_at,p.updated_at),
          (SELECT MAX(t) FROM (
            SELECT MAX(captured_at) AS t FROM pub_metric_snapshots WHERE publication_id=p.id
            UNION ALL SELECT MAX(last_captured_at) FROM pub_daily_aggregates WHERE publication_id=p.id))
         FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id
         WHERE p.status='Published' AND p.remote_id IS NOT NULL
           AND d.enabled=1 AND d.removed_at IS NULL AND COALESCE(p.published_at,p.updated_at)<=?1",
    )?;
    let mut posts = BTreeMap::<&str, Vec<SyncItem>>::new();
    let mut destination_by_post = BTreeMap::new();
    for row in query.query_map([at], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, Option<i64>>(3)?,
        ))
    })? {
        let (id, destination, published, last) = row?;
        let Some(target) = destinations.get(&destination) else {
            continue;
        };
        let Some(published_utc) = DateTime::from_timestamp_millis(published) else {
            continue;
        };
        destination_by_post.insert(id.clone(), destination);
        posts.entry(&target.platform).or_default().push(SyncItem {
            publication_id: id,
            published_utc,
            last_synced_utc: last.and_then(DateTime::from_timestamp_millis),
        });
    }
    let mut selected = BTreeMap::<String, Vec<String>>::new();
    for (platform, items) in posts {
        let left = remaining
            .get_mut(platform)
            .ok_or("Nền tảng thống kê không hợp lệ.")?;
        for item in select_due(
            items,
            now,
            (*left).max(0) as usize,
            &SyncCadenceOptions::default(),
        ) {
            selected
                .entry(destination_by_post[&item.publication_id].clone())
                .or_default()
                .push(item.publication_id);
            *left -= 1;
        }
    }
    let mut result = Vec::new();
    for id in order {
        let target = &destinations[&id];
        let selected = selected.remove(&id).unwrap_or_default();
        let left = remaining
            .get_mut(target.platform.as_str())
            .ok_or("Nền tảng thống kê không hợp lệ.")?;
        let include = target.channel_due && *left > 0;
        if include {
            *left -= 1;
        }
        for (index, chunk) in selected.chunks(MAX_POSTS).enumerate() {
            result.push((
                target.title.clone(),
                target.request(chunk.to_vec(), index == 0 && include),
            ));
            if result.len() >= 20 {
                return Ok(result);
            }
        }
        if selected.is_empty() && include {
            result.push((target.title.clone(), target.request(Vec::new(), true)));
            if result.len() >= 20 {
                return Ok(result);
            }
        }
    }
    Ok(result)
}

impl Destination {
    fn request(&self, publication_ids: Vec<String>, include_channel: bool) -> SyncRequest {
        SyncRequest {
            connection_id: self.connection.clone(),
            platform: self.platform.clone(),
            destination_id: self.id.clone(),
            publication_ids,
            include_channel,
        }
    }
}

pub fn enqueue(
    database: &Database,
    requests: Vec<(String, SyncRequest)>,
) -> AppResult<(Vec<String>, usize)> {
    let mut db = database.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut accepted = BTreeMap::new();
    let mut jobs = Vec::new();
    let mut posts = 0;
    for (title, request) in requests {
        let active = match accepted.get(&request.destination_id) {
            Some(active) => *active,
            None => {
                let active = active_for_destination(&tx, &request.destination_id)?;
                accepted.insert(request.destination_id.clone(), active);
                active
            }
        };
        if active {
            continue;
        }
        let id = platform::new_id()?;
        let mut payload = serde_json::to_value(&request)?;
        payload["concurrencyKey"] = json!(format!("analytics-account:{}", request.connection_id));
        payload["preserveOnShutdown"] = json!(true);
        JobRepository::insert_on(
            &tx,
            &id,
            &JobRequest {
                job_type: JOB.into(),
                title: format!("Thống kê {}: {title}", request.platform),
                payload,
                lane: JobLane::Network,
                priority: 9,
                max_attempts: 3,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S14".into()),
            },
        )?;
        jobs.push(id);
        posts += request.publication_ids.len();
    }
    tx.commit()?;
    Ok((jobs, posts))
}

struct Target {
    remote: String,
    status: String,
    scopes: String,
    web: bool,
    youtube_analytics: bool,
    posts: Vec<Post>,
    channel: bool,
}

fn target(database: &Database, request: &SyncRequest, job: &str) -> AppResult<Option<Target>> {
    let db = database.open_read_only()?;
    let Some((remote, status, scopes)) = db
        .query_row(
            "SELECT d.remote_id,c.api_status,COALESCE(c.scopes,'') FROM pub_destinations d
         JOIN pub_connections c ON c.id=d.connection_id
         WHERE d.id=?1 AND c.id=?2 AND d.platform=?3 AND d.enabled=1 AND d.removed_at IS NULL",
            params![
                request.destination_id,
                request.connection_id,
                request.platform
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let settings = read_publish_settings(&db)?;
    let started: i64 = db.query_row("SELECT created_at FROM job WHERE id=?1", [job], |row| {
        row.get(0)
    })?;
    let mut query = db.prepare(
        "SELECT p.remote_id,p.remote_url,COALESCE(p.published_at,p.updated_at)
         FROM pub_publications p WHERE p.id=?1 AND p.destination_id=?2 AND p.status='Published' AND p.remote_id IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM pub_metric_snapshots s WHERE s.publication_id=p.id AND s.captured_at>=?3)",
    )?;
    let mut posts = Vec::new();
    for id in &request.publication_ids {
        if let Some((post_remote, url, at)) = query
            .query_row(params![id, request.destination_id, started], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get(2)?,
                ))
            })
            .optional()?
        {
            let remote = if request.platform == "TikTok" {
                url.as_deref().and_then(tiktok_id).unwrap_or_default()
            } else {
                post_remote
            };
            posts.push(Post {
                id: id.clone(),
                remote,
                at,
            });
        }
    }
    let channel = request.include_channel && !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pub_metric_snapshots WHERE destination_id=?1 AND publication_id IS NULL AND captured_at>=?2)",
        params![request.destination_id,started], |row| row.get::<_, bool>(0),
    )?;
    let web = remote == "web-session"
        || connection_mode(&settings, &request.connection_id)? == ConnectionMode::WebSession;
    let youtube_analytics = field(&settings, "Values")
        .and_then(|values| field(values, "youtube_analytics_enabled"))
        .is_some_and(|flag| {
            flag == true
                || flag
                    .as_str()
                    .is_some_and(|v| v.eq_ignore_ascii_case("true"))
        });
    Ok(Some(Target {
        remote,
        status,
        scopes,
        web,
        youtube_analytics,
        posts,
        channel,
    }))
}

fn tiktok_id(input: &str) -> Option<String> {
    let url = reqwest::Url::parse(input).ok()?;
    let domain = url.domain()?;
    if url.scheme() != "https" || !(domain == "tiktok.com" || domain.ends_with(".tiktok.com")) {
        return None;
    }
    let mut parts = url.path_segments()?;
    parts.find(|part| *part == "video")?;
    let id = parts.next()?;
    (!id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.into())
}

pub(crate) fn reserve(
    database: &Database,
    platform: &str,
    operation: &str,
    units: usize,
    cancel: &Cancellation,
) -> AppResult<()> {
    cancel.check()?;
    let mut db = database.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = now_ms();
    let settings = read_publish_settings(&tx)?;
    let budget = daily_budget(&settings, platform);
    let used = daily_usage(&tx, platform, now)?;
    if used + units as i64 > budget {
        return Err(DeferredJob {
            at: now.div_euclid(DAY) * DAY + DAY,
            reason: format!("Hết ngân sách đọc số liệu {platform} trong ngày ({budget} lượt)."),
        }
        .into());
    }
    tx.execute(
        "INSERT INTO quota_usage(platform,endpoint,units,caller,created_at,project_key)
         VALUES('analytics',?1,?2,'publishing',?3,?4)",
        params![
            operation,
            units as i64,
            now,
            format!("analytics:{}", platform.to_ascii_lowercase())
        ],
    )?;
    cancel.check()?;
    tx.commit()?;
    Ok(())
}

fn write(
    database: &Database,
    request: &SyncRequest,
    posts: &[(Option<&Post>, Vec<Sample>)],
    cancel: &Cancellation,
) -> AppResult<()> {
    let mut db = database.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = now_ms();
    let mut insert = tx.prepare(
        "INSERT INTO pub_metric_snapshots(id,platform,destination_id,publication_id,remote_post_id,metric_key,value,captured_at,source,status,detail)
         SELECT ?1,d.platform,d.id,?3,?4,?5,?6,?7,?8,?9,?10 FROM pub_destinations d
         WHERE d.id=?2 AND d.connection_id=?11 AND d.platform=?12 AND d.enabled=1 AND d.removed_at IS NULL
            AND (?3 IS NULL OR EXISTS(SELECT 1 FROM pub_publications p WHERE p.id=?3 AND p.destination_id=d.id AND p.status='Published'))",
    )?;
    for (post, samples) in posts {
        for sample in samples {
            cancel.check()?;
            insert.execute(params![
                platform::new_id()?,
                request.destination_id,
                post.map(|p| p.id.as_str()),
                post.map(|p| p.remote.as_str()).filter(|id| !id.is_empty()),
                sample.key,
                sample.value,
                now,
                sample.source,
                sample.status,
                sample.detail.as_deref(),
                request.connection_id,
                request.platform
            ])?;
        }
    }
    drop(insert);
    cancel.check()?;
    tx.commit()?;
    Ok(())
}

pub async fn run(
    database: &Database,
    oauth: &Arc<OAuthConnectService>,
    request: SyncRequest,
    job: &str,
    cancel: &Cancellation,
) -> AppResult<Value> {
    if !PLATFORMS.contains(&request.platform.as_str()) || request.publication_ids.len() > MAX_POSTS
    {
        return Err("Payload đồng bộ thống kê không hợp lệ.".into());
    }
    let Some(mut target) = target(database, &request, job)? else {
        return Ok(Value::Null);
    };
    if target.posts.is_empty() && !target.channel {
        return Ok(Value::Null);
    }
    let unavailable = |channel, state, detail: &str| {
        definitions(&request.platform, channel, target.youtube_analytics)
            .into_iter()
            .map(|key| Sample::missing(key, state, "worker", detail))
            .collect()
    };
    if target.web || target.status != "Connected" {
        let (state, detail) = if target.web {
            ("NotAvailable", "Chưa có adapter thống kê cho phiên web.")
        } else {
            ("TokenExpired", "Tài khoản cần kết nối lại ở S23.")
        };
        let mut rows = target
            .posts
            .iter()
            .map(|post| (Some(post), unavailable(false, state, detail)))
            .collect::<Vec<_>>();
        if target.channel {
            rows.push((None, unavailable(true, state, detail)));
        }
        write(database, &request, &rows, cancel)?;
        return Ok(json!({"posts":target.posts.len(),"channel":target.channel}));
    }
    for post in target.posts.iter().filter(|post| post.remote.is_empty()) {
        write(
            database,
            &request,
            &[(
                Some(post),
                unavailable(
                    false,
                    "NotYetAvailable",
                    "TikTok chưa trả ID video sau khi đăng.",
                ),
            )],
            cancel,
        )?;
    }
    target.posts.retain(|post| !post.remote.is_empty());
    if target.posts.is_empty() && !target.channel {
        return Ok(Value::Null);
    }
    let circuit = oauth
        .breaker()
        .peek(&request.platform, &request.connection_id);
    if !circuit.allowed {
        return Err(DeferredJob {
            at: circuit
                .retry_at
                .map(DateTime::<Utc>::from)
                .map_or_else(|| now_ms() + 300_000, |at| at.timestamp_millis()),
            reason: circuit
                .reason
                .unwrap_or_else(|| "Tài khoản đang tạm ngắt.".into()),
        }
        .into());
    }
    let (route, token) = match oauth
        .authenticated_destination_route(&request.connection_id, &request.destination_id, cancel)
        .await
    {
        Ok(auth) => auth,
        Err(error) => {
            if let Some(blocked) = error.downcast_ref::<RequestBlocked>() {
                return Err(DeferredJob {
                    at: blocked.retry_at.timestamp_millis(),
                    reason: blocked.to_string(),
                }
                .into());
            }
            if !error.is::<crate::http::PlatformError>() {
                return Err(error);
            }
            let state = metric_error(error.as_ref())?;
            let detail = error.to_string();
            let mut rows = target
                .posts
                .iter()
                .map(|post| (Some(post), unavailable(false, state, &detail)))
                .collect::<Vec<_>>();
            if target.channel {
                rows.push((None, unavailable(true, state, &detail)));
            }
            write(database, &request, &rows, cancel)?;
            return Ok(json!({"posts":target.posts.len(),"channel":target.channel}));
        }
    };
    let context = oauth
        .traffic()
        .scope(&request.platform, &request.connection_id, true);
    let client = MetricsClient {
        graph: crate::meta_graph::Graph {
            route: &route,
            token: &token,
            context: &context,
            cancel,
        },
        platform: &request.platform,
        scopes: &target.scopes,
        youtube_analytics: target.youtube_analytics,
    };
    let result = route
        .run(
            async {
                let chunk = client.chunk_size();
                let budget = daily_budget(
                    &read_publish_settings(&database.open_read_only()?)?,
                    &request.platform,
                );
                if budget == 0 {
                    reserve(database, &request.platform, "sync", 1, cancel)?;
                }
                for posts in target.posts.chunks(chunk.min(budget.max(1) as usize)) {
                    spare_youtube_quota(oauth, &request)?;
                    reserve(database, &request.platform, "sync", posts.len(), cancel)?;
                    let samples = client.posts(posts).await?;
                    let rows = posts
                        .iter()
                        .zip(samples)
                        .map(|(post, samples)| (Some(post), samples))
                        .collect::<Vec<_>>();
                    write(database, &request, &rows, cancel)?;
                    if reauth(database, oauth, &request, &rows, cancel).await? {
                        return Ok(json!({"reauthRequired":true}));
                    }
                }
                if target.channel {
                    spare_youtube_quota(oauth, &request)?;
                    reserve(database, &request.platform, "sync", 1, cancel)?;
                    let samples = client.channel(&target.remote).await?;
                    let rows = [(None, samples)];
                    write(database, &request, &rows, cancel)?;
                    reauth(database, oauth, &request, &rows, cancel).await?;
                }
                Ok(json!({"posts":target.posts.len(),"channel":target.channel}))
            },
            cancel,
        )
        .await;
    let released = route.release().await;
    match (result, released) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), released) => {
            if let Err(release) = released {
                eprintln!("Không giải phóng được tuyến thống kê: {release}");
            }
            if let Some(blocked) = error.downcast_ref::<RequestBlocked>() {
                return Err(DeferredJob {
                    at: blocked.retry_at.timestamp_millis(),
                    reason: blocked.to_string(),
                }
                .into());
            }
            Err(error)
        }
        (Ok(_), Err(error)) => Err(error),
    }
}

fn spare_youtube_quota(oauth: &OAuthConnectService, request: &SyncRequest) -> AppResult<()> {
    if request.platform == "YouTube" {
        let usage = oauth.traffic().quota.usage()?;
        if usage.limit > 0
            && usage.used >= i64::from(usage.limit.saturating_sub(crate::quota::ANALYTICS_RESERVE))
        {
            return Err(DeferredJob {
                at: usage.resets_at.timestamp_millis(),
                reason: "Chừa quota YouTube cho đăng bài.".into(),
            }
            .into());
        }
    }
    Ok(())
}

async fn reauth(
    database: &Database,
    oauth: &OAuthConnectService,
    request: &SyncRequest,
    rows: &[(Option<&Post>, Vec<Sample>)],
    cancel: &Cancellation,
) -> AppResult<bool> {
    if let Some(sample) = rows
        .iter()
        .flat_map(|(_, samples)| samples.iter())
        .find(|sample| sample.status == "TokenExpired")
    {
        let account = crate::oauth_tokens::load_account(database, &request.connection_id)?;
        oauth
            .tokens
            .mark_needs_reauth(
                &account,
                sample
                    .detail
                    .as_deref()
                    .unwrap_or("Tài khoản cần kết nối lại."),
                cancel,
            )
            .await?;
        return Ok(true);
    }
    Ok(false)
}
