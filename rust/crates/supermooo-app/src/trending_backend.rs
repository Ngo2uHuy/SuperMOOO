use super::keyword_backend::{CACHE_TTL, REGIONS, USER_AGENT};
use super::{Backend, Events};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    network::{account_route::read_body, router::parse_web_url},
};

pub(super) const JOB: &str = "rust.trendingSearch";
pub const FILTER_KEY: &str = "viral.filter.overview";

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub region: String,
    pub limit: usize,
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Search {
    pub query: String,
    pub traffic: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub url: String,
    pub news_title: Option<String>,
    pub news_url: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub region: String,
    pub fetched_at: DateTime<Utc>,
    pub from_cache: bool,
    pub rows: Vec<Search>,
}

pub fn source_url(region: &str) -> AppResult<String> {
    if !REGIONS.iter().any(|(id, _)| *id == region) {
        return Err("Khu vực Google Trends không hợp lệ.".into());
    }
    Ok(format!(
        "https://trends.google.com/trending/rss?geo={region}"
    ))
}

impl Backend {
    pub fn submit_trending_search(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        request: Request,
        events: Events,
    ) -> AppResult<String> {
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: "Tìm kiếm thịnh hành Google Trends".into(),
                payload: serde_json::to_value(request)?,
                lane: JobLane::Network,
                priority: priority::NORMAL,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S26".into()),
            },
            false,
            events,
        )
    }

    pub(super) async fn execute_trending_search(
        &self,
        request: Request,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let region = request.region.trim().to_ascii_uppercase();
        let source = source_url(&region)?;
        let limit = request.limit.clamp(1, 100);
        let now = Utc::now();
        let cache = self.trending_cache.lock().await;
        if !request.refresh
            && let Some(cached) = cache.get(&region)
            && now.signed_duration_since(cached.fetched_at) < CACHE_TTL
        {
            let mut cached = cached.clone();
            cached.from_cache = true;
            cached.rows.truncate(limit);
            return Ok(serde_json::to_value(cached)?);
        }
        drop(cache);
        let route = self.network.acquire(cancel).await?;
        let body = route
            .run(
                read_body(
                    route
                        .client
                        .get(source)
                        .header("User-Agent", USER_AGENT)
                        .header("Accept", "application/rss+xml, application/xml")
                        .timeout(Duration::from_secs(15)),
                    2 * 1024 * 1024,
                    cancel,
                ),
                cancel,
            )
            .await?;
        drop(route);
        let mut rows = Vec::new();
        for item in supermooo_workflows::trending_search::read(&body, cancel)? {
            let query = item.query.trim().to_owned();
            let mut url = parse_web_url("https://trends.google.com/trends/explore")?;
            url.query_pairs_mut()
                .append_pair("q", &query)
                .append_pair("geo", &region)
                .append_pair("date", "now 1-d");
            let news_url = parse_web_url(&item.news_url)
                .ok()
                .map(|url| url.to_string());
            rows.push(Search {
                query,
                traffic: nonempty(item.traffic),
                started_at: DateTime::parse_from_rfc2822(item.started.trim())
                    .ok()
                    .map(|time| time.with_timezone(&Utc)),
                url: url.to_string(),
                news_title: nonempty(item.news_title),
                news_url,
            });
        }
        let mut report = Report {
            region,
            fetched_at: Utc::now(),
            from_cache: false,
            rows,
        };
        let mut cache = self.trending_cache.lock().await;
        cache.insert(report.region.clone(), report.clone());
        report.rows.truncate(limit);
        Ok(serde_json::to_value(report)?)
    }
}

fn nonempty(text: String) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}
