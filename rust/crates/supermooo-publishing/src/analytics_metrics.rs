use crate::{
    analytics_sync::Post,
    http::{ErrorKind, PlatformError, request_json},
    meta_graph::{Graph, RESPONSE_LIMIT, id_valid},
    oauth_provider::{META_API, OAuthProvider},
};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use supermooo_core::{AppResult, now_ms};
use supermooo_infrastructure::job_queue::DeferredJob;

const YOUTUBE: &str = "https://www.googleapis.com/youtube/v3";
const YOUTUBE_REPORTS: &str = "https://youtubeanalytics.googleapis.com/v2/reports";
const TIKTOK: &str = "https://open.tiktokapis.com/v2";
const YOUTUBE_STATS: &[(&str, &str)] = &[
    ("viewCount", "views"),
    ("likeCount", "likes"),
    ("commentCount", "comments"),
];
const YOUTUBE_CHANNEL: &[(&str, &str)] = &[
    ("subscriberCount", "subscribers"),
    ("viewCount", "channel_views"),
    ("videoCount", "video_count"),
];
const YOUTUBE_ANALYTICS: &[(&str, &str)] = &[
    ("estimatedMinutesWatched", "watch_time_minutes"),
    ("averageViewDuration", "avg_view_duration_sec"),
    ("shares", "shares"),
    ("averageViewPercentage", "avg_view_percentage"),
    ("subscribersGained", "subscribers_gained"),
];
const TIKTOK_STATS: &[(&str, &str)] = &[
    ("view_count", "views"),
    ("like_count", "likes"),
    ("comment_count", "comments"),
    ("share_count", "shares"),
];
const TIKTOK_CHANNEL: &[(&str, &str)] = &[
    ("follower_count", "followers"),
    ("likes_count", "channel_likes"),
    ("video_count", "video_count"),
];
const FACEBOOK_INSIGHTS: &[(&str, &str)] = &[
    ("blue_reels_play_count", "plays"),
    ("fb_reels_total_plays", "plays_with_replays"),
    ("post_impressions_unique", "reach"),
    ("post_video_view_time", "watch_time_ms"),
    ("post_video_avg_time_watched", "avg_watch_time_ms"),
];
const FACEBOOK_REACTIONS: &[(&str, &str)] = &[
    ("/reactions/summary/total_count", "reactions"),
    ("/comments/summary/total_count", "comments"),
];
const INSTAGRAM_INSIGHTS: &[(&str, &str)] = &[
    ("views", "views"),
    ("reach", "reach"),
    ("likes", "likes"),
    ("comments", "comments"),
    ("shares", "shares"),
    ("saved", "saved"),
    ("total_interactions", "total_interactions"),
    ("ig_reels_avg_watch_time", "avg_watch_time_ms"),
];
const META_CHANNEL: &[(&str, &str)] = &[("followers_count", "followers")];
const MAX_META_INSIGHTS_AGE: i64 = 48 * 3_600_000;

pub(crate) struct Sample {
    pub key: &'static str,
    pub value: Option<f64>,
    pub status: &'static str,
    pub source: &'static str,
    pub detail: Option<String>,
}

impl Sample {
    pub fn missing(
        key: &'static str,
        status: &'static str,
        source: &'static str,
        detail: &str,
    ) -> Self {
        Self {
            key,
            value: None,
            status,
            source,
            detail: Some(detail.chars().take(300).collect()),
        }
    }
}

pub(crate) fn definitions(
    platform: &str,
    channel: bool,
    youtube_analytics: bool,
) -> Vec<&'static str> {
    let groups: &[&[(&str, &str)]] = match (platform, channel) {
        ("Facebook" | "Instagram", true) => &[META_CHANNEL],
        ("Facebook", false) => &[FACEBOOK_INSIGHTS, FACEBOOK_REACTIONS],
        ("Instagram", false) => &[INSTAGRAM_INSIGHTS],
        ("TikTok", true) => &[TIKTOK_CHANNEL],
        ("TikTok", false) => &[TIKTOK_STATS],
        ("YouTube", true) => &[YOUTUBE_CHANNEL],
        ("YouTube", false) if youtube_analytics => &[YOUTUBE_STATS, YOUTUBE_ANALYTICS],
        ("YouTube", false) => &[YOUTUBE_STATS],
        _ => &[],
    };
    groups
        .iter()
        .flat_map(|group| group.iter().map(|&(_, key)| key))
        .collect()
}

pub(crate) fn metric_error(
    error: &(dyn std::error::Error + Send + Sync + 'static),
) -> AppResult<&'static str> {
    let Some(platform) = error.downcast_ref::<PlatformError>() else {
        return Err(error.to_string().into());
    };
    if matches!(
        platform.kind,
        ErrorKind::QuotaExceeded | ErrorKind::RateLimited
    ) && (platform.kind == ErrorKind::QuotaExceeded || platform.retry_at.is_some())
    {
        let at = if platform.kind == ErrorKind::QuotaExceeded
            && platform.provider == OAuthProvider::Google
        {
            supermooo_core::pacific_time::day_window_utc(now_ms())?.1
        } else {
            platform
                .retry_at
                .map_or_else(|| now_ms() + 3_600_000, |at| at.timestamp_millis())
        };
        return Err(DeferredJob {
            at,
            reason: platform.to_string(),
        }
        .into());
    }
    Ok(match platform.kind {
        ErrorKind::Auth => "TokenExpired",
        ErrorKind::Permission | ErrorKind::Policy => "MissingPermission",
        _ => "NotAvailable",
    })
}

fn unavailable(
    fields: &[(&str, &'static str)],
    source: &'static str,
    state: &'static str,
    detail: &str,
) -> Vec<Sample> {
    fields
        .iter()
        .map(|&(_, key)| Sample::missing(key, state, source, detail))
        .collect()
}

fn from_values<'a>(
    fields: &[(&str, &'static str)],
    source: &'static str,
    missing: &'static str,
    lookup: impl Fn(&str) -> Option<&'a Value>,
) -> Vec<Sample> {
    fields
        .iter()
        .map(|&(field, key)| {
            if let Some(value) = lookup(field)
                .and_then(|value| value.as_f64().or_else(|| value.as_str()?.parse().ok()))
                .filter(|value| value.is_finite() && *value >= 0.0)
            {
                Sample {
                    key,
                    value: Some(value),
                    status: "Ok",
                    source,
                    detail: None,
                }
            } else {
                Sample::missing(key, missing, source, "Nền tảng chưa trả số liệu này.")
            }
        })
        .collect()
}

fn metrics_or_error(
    result: AppResult<Value>,
    fields: &[(&str, &'static str)],
    source: &'static str,
    parse: impl FnOnce(&Value) -> Vec<Sample>,
) -> AppResult<Vec<Sample>> {
    match result {
        Ok(value) => Ok(parse(&value)),
        Err(error) if error.is::<PlatformError>() => Ok(unavailable(
            fields,
            source,
            metric_error(error.as_ref())?,
            &error.to_string(),
        )),
        Err(error) => Err(error),
    }
}

fn grace(post: &Post, duration: i64) -> &'static str {
    if now_ms().saturating_sub(post.at) < duration {
        "NotYetAvailable"
    } else {
        "NotAvailable"
    }
}

pub(crate) struct MetricsClient<'a> {
    pub graph: Graph<'a>,
    pub platform: &'a str,
    pub scopes: &'a str,
    pub youtube_analytics: bool,
}

pub struct CountryReport {
    pub rows: Vec<CountryRow>,
    pub note: Option<String>,
}

pub struct CountryRow {
    pub country: String,
    pub views: Option<f64>,
    pub minutes: Option<f64>,
    pub revenue: Option<f64>,
}

pub(crate) fn youtube_scope(scopes: &str, name: &str) -> bool {
    let wanted = format!("https://www.googleapis.com/auth/{name}");
    scopes
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .any(|value| value == wanted)
}

impl MetricsClient<'_> {
    pub async fn country_report(
        &self,
        start: NaiveDate,
        end: NaiveDate,
    ) -> AppResult<CountryReport> {
        let mut note = Some("Chưa có quyền doanh thu. Bật \"Doanh thu YouTube\" trong Cài đặt và kết nối lại tài khoản để xem doanh thu và RPM.".into());
        let mut data = None;
        if youtube_scope(self.scopes, "yt-analytics-monetary.readonly") {
            match self.country_data(start, end, true).await {
                Ok(rows) => {
                    data = Some(rows);
                    note = None;
                }
                Err(error)
                    if error
                        .downcast_ref::<PlatformError>()
                        .is_some_and(|error| error.kind == ErrorKind::Permission) =>
                {
                    note = Some(format!(
                        "Không đọc được doanh thu (kênh chưa bật kiếm tiền hoặc thiếu quyền). {error}"
                    ));
                }
                Err(error) => return Err(error),
            }
        }
        let data = match data {
            Some(data) => data,
            None => self.country_data(start, end, false).await?,
        };
        Ok(CountryReport {
            rows: country_rows(&data),
            note,
        })
    }

    async fn country_data(
        &self,
        start: NaiveDate,
        end: NaiveDate,
        with_revenue: bool,
    ) -> AppResult<Value> {
        let metrics = if with_revenue {
            "views,estimatedMinutesWatched,estimatedRevenue"
        } else {
            "views,estimatedMinutesWatched"
        };
        let url = query_url(
            YOUTUBE_REPORTS,
            &[
                ("ids", "channel==MINE"),
                ("dimensions", "country"),
                ("metrics", metrics),
                ("startDate", &start.to_string()),
                ("endDate", &end.to_string()),
                ("sort", "-views"),
                ("maxResults", "50"),
            ],
        )?;
        self.call(
            OAuthProvider::Google,
            self.graph.route.client.get(url),
            false,
        )
        .await
    }

    fn can(&self, wanted: &str) -> bool {
        self.scopes
            .split(|ch: char| ch == ',' || ch.is_whitespace())
            .any(|scope| scope == wanted)
    }

    pub fn chunk_size(&self) -> usize {
        match self.platform {
            "YouTube" => 50,
            "TikTok" => 20,
            _ => 1,
        }
    }

    pub async fn posts(&self, posts: &[Post]) -> AppResult<Vec<Vec<Sample>>> {
        if matches!(self.platform, "YouTube" | "TikTok") {
            return self.batch_posts(posts).await;
        }
        let mut result = Vec::with_capacity(posts.len());
        for post in posts {
            result.push(self.meta_post(post).await?);
        }
        Ok(result)
    }

    async fn call(
        &self,
        provider: OAuthProvider,
        request: reqwest::RequestBuilder,
        quota: bool,
    ) -> AppResult<Value> {
        let context = self.graph.context.clone();
        let reserve = if quota {
            context.with_quota(1, "analytics")
        } else {
            context
        };
        request_json(
            request
                .bearer_auth(self.graph.token)
                .timeout(Duration::from_secs(60)),
            provider,
            RESPONSE_LIMIT,
            self.graph.cancel,
            Some(&reserve),
        )
        .await
    }

    async fn batch_posts(&self, posts: &[Post]) -> AppResult<Vec<Vec<Sample>>> {
        let youtube = self.platform == "YouTube";
        let (fields, source, scope) = if youtube {
            (YOUTUBE_STATS, "youtube/v3/videos?part=statistics", None)
        } else {
            (TIKTOK_STATS, "tiktok/v2/video/query", Some("video.list"))
        };
        if let Some(scope) = scope
            && !self.can(scope)
        {
            return Ok(posts
                .iter()
                .map(|_| {
                    unavailable(
                        fields,
                        source,
                        "MissingPermission",
                        &format!("Thiếu quyền {scope}."),
                    )
                })
                .collect());
        }
        let ids = posts
            .iter()
            .map(|post| post.remote.as_str())
            .collect::<Vec<_>>();
        let http = &self.graph.route.client;
        let response = if youtube {
            self.call(
                OAuthProvider::Google,
                http.get(query_url(
                    &format!("{YOUTUBE}/videos"),
                    &[("part", "statistics"), ("id", &ids.join(","))],
                )?),
                true,
            )
            .await
        } else {
            self.call(OAuthProvider::TikTok,http.post(format!("{TIKTOK}/video/query/?fields=id,view_count,like_count,comment_count,share_count")).json(&json!({"filters":{"video_ids":ids}})),false).await
        };
        let mut result = Vec::with_capacity(posts.len());
        for post in posts {
            let mut samples = match &response {
                Ok(data) => {
                    let (rows, path) = if youtube {
                        (&data["items"], "/statistics")
                    } else {
                        (&data["data"]["videos"], "")
                    };
                    let found = rows
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|row| row["id"].as_str() == Some(&post.remote))
                        .and_then(|row| row.pointer(path));
                    let status = if found.is_none() && !youtube {
                        grace(post, 86_400_000)
                    } else {
                        "NotAvailable"
                    };
                    from_values(fields, source, status, |field| found?.get(field))
                }
                Err(error) if error.is::<PlatformError>() => unavailable(
                    fields,
                    source,
                    metric_error(error.as_ref())?,
                    &error.to_string(),
                ),
                Err(_) => return response.map(|_| Vec::new()),
            };
            if youtube && self.youtube_analytics {
                samples.extend(self.youtube_insights(post).await?);
            }
            result.push(samples);
        }
        Ok(result)
    }

    async fn youtube_insights(&self, post: &Post) -> AppResult<Vec<Sample>> {
        let source = "youtubeanalytics/v2/reports";
        let fields = YOUTUBE_ANALYTICS;
        if !self.can("https://www.googleapis.com/auth/yt-analytics.readonly") {
            return Ok(unavailable(
                fields,
                source,
                "MissingPermission",
                "Thiếu quyền yt-analytics.readonly.",
            ));
        }
        let from = DateTime::from_timestamp_millis(post.at)
            .ok_or("Ngày đăng video không hợp lệ.")?
            .date_naive();
        let until = Utc::now().date_naive().max(from);
        let metrics = fields
            .iter()
            .map(|&(field, _)| field)
            .collect::<Vec<_>>()
            .join(",");
        let result = self
            .call(
                OAuthProvider::Google,
                self.graph.route.client.get(query_url(
                    YOUTUBE_REPORTS,
                    &[
                        ("ids", "channel==MINE"),
                        ("metrics", &metrics),
                        ("startDate", &from.to_string()),
                        ("endDate", &until.to_string()),
                        ("filters", &format!("video=={}", post.remote)),
                    ],
                )?),
                false,
            )
            .await;
        metrics_or_error(result, fields, source, |data| {
            let row = data.pointer("/rows/0").and_then(Value::as_array);
            let headers = data["columnHeaders"].as_array();
            from_values(fields, source, grace(post, 3 * 86_400_000), |field| {
                let index = headers?
                    .iter()
                    .position(|header| header["name"].as_str() == Some(field))?;
                row?.get(index)
            })
        })
    }

    async fn meta_post(&self, post: &Post) -> AppResult<Vec<Sample>> {
        let facebook = self.platform == "Facebook";
        let (fields, source, scope, endpoint) = if facebook {
            (
                FACEBOOK_INSIGHTS,
                "graph/{video-id}/video_insights",
                "read_insights",
                "video_insights",
            )
        } else {
            (
                INSTAGRAM_INSIGHTS,
                "graph/{ig-media-id}/insights",
                "instagram_manage_insights",
                "insights",
            )
        };
        let composite = facebook
            && post
                .remote
                .split_once('_')
                .is_some_and(|(page, id)| id_valid(page) && id_valid(id));
        if !(id_valid(&post.remote) || composite) {
            return Ok(definitions(self.platform, false, false)
                .into_iter()
                .map(|key| {
                    Sample::missing(key, "NotAvailable", "worker", "Mã bài Meta không hợp lệ.")
                })
                .collect());
        }
        let mut values = if composite {
            unavailable(
                fields,
                source,
                "NotAvailable",
                "Bài ảnh Facebook không có số liệu phát Reels.",
            )
        } else if !self.can(scope) {
            unavailable(
                fields,
                source,
                "MissingPermission",
                &format!("Thiếu quyền {scope}."),
            )
        } else {
            let base = format!("{META_API}/{}/{endpoint}", post.remote);
            let keys = fields
                .iter()
                .map(|&(key, _)| key)
                .collect::<Vec<_>>()
                .join(",");
            let period = if facebook { "&period=lifetime" } else { "" };
            let all = self
                .graph
                .get(&format!("{base}?metric={keys}{period}"))
                .await;
            if !facebook
                && all
                    .as_ref()
                    .err()
                    .and_then(|error| error.downcast_ref::<PlatformError>())
                    .is_some_and(|error| error.kind == ErrorKind::Validation)
            {
                let mut combined = Vec::new();
                for &entry in fields {
                    let result = self.graph.get(&format!("{base}?metric={}", entry.0)).await;
                    combined.extend(insights(result, &[entry], source, post)?);
                }
                combined
            } else {
                insights(all, fields, source, post)?
            }
        };
        if facebook {
            let source = "graph/{video-id}?fields=reactions,comments";
            if self.can("pages_read_engagement") {
                let result = self.graph.get(&format!(
                    "{META_API}/{}?fields=reactions.summary(total_count).limit(0),comments.summary(total_count).limit(0)",post.remote
                )).await;
                values.extend(metrics_or_error(
                    result,
                    FACEBOOK_REACTIONS,
                    source,
                    |value| {
                        from_values(FACEBOOK_REACTIONS, source, "NotAvailable", |field| {
                            value.pointer(field)
                        })
                    },
                )?);
            } else {
                values.extend(unavailable(
                    FACEBOOK_REACTIONS,
                    source,
                    "MissingPermission",
                    "Thiếu quyền pages_read_engagement.",
                ));
            }
        }
        Ok(values)
    }

    pub async fn channel(&self, remote: &str) -> AppResult<Vec<Sample>> {
        let http = &self.graph.route.client;
        match self.platform {
            "YouTube" => {
                let source = "youtube/v3/channels?part=statistics";
                let result = self
                    .call(
                        OAuthProvider::Google,
                        http.get(query_url(
                            &format!("{YOUTUBE}/channels"),
                            &[("part", "statistics"), ("id", remote)],
                        )?),
                        true,
                    )
                    .await;
                metrics_or_error(result, YOUTUBE_CHANNEL, source, |value| {
                    from_values(YOUTUBE_CHANNEL, source, "NotAvailable", |field| {
                        let stats = value.pointer("/items/0/statistics")?;
                        if field == "subscriberCount" && stats["hiddenSubscriberCount"] == true {
                            return None;
                        }
                        stats.get(field)
                    })
                })
            }
            "TikTok" => {
                let source = "tiktok/v2/user/info";
                if !self.can("user.info.stats") {
                    return Ok(unavailable(
                        TIKTOK_CHANNEL,
                        source,
                        "MissingPermission",
                        "Thiếu quyền user.info.stats.",
                    ));
                }
                let result = self
                    .call(
                        OAuthProvider::TikTok,
                        http.get(format!(
                            "{TIKTOK}/user/info/?fields=follower_count,likes_count,video_count"
                        )),
                        false,
                    )
                    .await;
                metrics_or_error(result, TIKTOK_CHANNEL, source, |value| {
                    from_values(TIKTOK_CHANNEL, source, "NotAvailable", |field| {
                        value["data"]["user"].get(field)
                    })
                })
            }
            _ => {
                let (source, scope) = if self.platform == "Facebook" {
                    (
                        "graph/{page-id}?fields=followers_count",
                        "pages_read_engagement",
                    )
                } else {
                    (
                        "graph/{ig-user-id}?fields=followers_count",
                        "instagram_basic",
                    )
                };
                if !id_valid(remote) {
                    return Ok(unavailable(
                        META_CHANNEL,
                        source,
                        "NotAvailable",
                        "Mã kênh Meta không hợp lệ.",
                    ));
                }
                if !self.can(scope) {
                    return Ok(unavailable(
                        META_CHANNEL,
                        source,
                        "MissingPermission",
                        &format!("Thiếu quyền {scope}."),
                    ));
                }
                let result = self
                    .graph
                    .get(&format!("{META_API}/{remote}?fields=followers_count"))
                    .await;
                metrics_or_error(result, META_CHANNEL, source, |value| {
                    from_values(META_CHANNEL, source, "NotAvailable", |field| {
                        value.get(field)
                    })
                })
            }
        }
    }
}

fn country_rows(data: &Value) -> Vec<CountryRow> {
    let Some(headers) = data["columnHeaders"].as_array() else {
        return Vec::new();
    };
    let col = |name| {
        headers
            .iter()
            .position(|header| header["name"].as_str() == Some(name))
    };
    let Some(country) = col("country") else {
        return Vec::new();
    };
    let views = col("views");
    let minutes = col("estimatedMinutesWatched");
    let revenue = col("estimatedRevenue");
    data["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .take(50)
        .filter_map(|row| {
            let row = row.as_array()?;
            let code = row.get(country)?.as_str()?;
            let number = |index: Option<usize>| {
                let value = row.get(index?)?;
                value
                    .as_f64()
                    .or_else(|| value.as_str()?.parse::<f64>().ok())
                    .filter(|value| value.is_finite())
            };
            Some(CountryRow {
                country: code.into(),
                views: number(views),
                minutes: number(minutes),
                revenue: number(revenue),
            })
        })
        .collect()
}

fn query_url(base: &str, query: &[(&str, &str)]) -> AppResult<reqwest::Url> {
    let mut url = reqwest::Url::parse(base)?;
    url.query_pairs_mut().extend_pairs(query.iter().copied());
    Ok(url)
}

fn insights(
    result: AppResult<Value>,
    fields: &[(&str, &'static str)],
    source: &'static str,
    post: &Post,
) -> AppResult<Vec<Sample>> {
    metrics_or_error(result, fields, source, |value| {
        let data = value["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                Some((
                    entry["name"].as_str()?,
                    entry
                        .pointer("/values/0/value")
                        .or_else(|| entry.pointer("/total_value/value"))?,
                ))
            })
            .collect::<BTreeMap<_, _>>();
        from_values(
            fields,
            source,
            grace(post, MAX_META_INSIGHTS_AGE),
            |field| data.get(field).copied(),
        )
    })
}
