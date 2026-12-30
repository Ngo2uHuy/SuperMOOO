use super::{
    Backend, Events,
    keyword_backend::{CACHE_TTL, REGIONS},
    viral_backend::{Hashtag, Note, Period, Source, Video, sources::trend_providers},
};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
    now_ms,
};
use supermooo_infrastructure::cancellation::Cancellation;

pub(super) const JOB: &str = "rust.platformTrends";
pub const SOURCES: [(Source, &str); 6] = [
    (Source::YouTube, "YouTube"),
    (Source::TikTok, "TikTok"),
    (Source::Douyin, "Douyin"),
    (Source::Bilibili, "Bilibili"),
    (Source::Instagram, "Instagram"),
    (Source::Facebook, "Facebook"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    #[default]
    Videos,
    Hashtags,
    HashtagVideos,
    Creators,
}

impl Mode {
    pub const OPTIONS: [(Self, &str); 4] = [
        (Self::Videos, "Video thịnh hành"),
        (Self::Hashtags, "Top hashtag"),
        (Self::HashtagVideos, "Video theo hashtag"),
        (Self::Creators, "Kênh nổi bật"),
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Videos => "Videos",
            Self::Hashtags => "Hashtags",
            Self::HashtagVideos => "HashtagVideos",
            Self::Creators => "Creators",
        }
    }
}

pub fn supported(source: Source, mode: Mode, period: Option<Period>) -> bool {
    matches!(
        (source, mode, period),
        (Source::YouTube, Mode::HashtagVideos, None)
            | (
                Source::YouTube,
                Mode::Videos | Mode::Hashtags | Mode::Creators,
                _
            )
            | (Source::TikTok | Source::Bilibili, _, None)
            | (Source::TikTok, Mode::Videos, Some(Period::Week))
            | (
                Source::TikTok,
                Mode::Hashtags,
                Some(Period::Week | Period::Month)
            )
            | (Source::Douyin, Mode::Hashtags, None)
            | (Source::Instagram, Mode::HashtagVideos, None)
    )
}

pub fn topics(source: Source, mode: Mode) -> &'static [(&'static str, &'static str)] {
    match (source, mode) {
        (Source::YouTube, Mode::Videos | Mode::Hashtags | Mode::Creators) => &[
            ("1", "Phim & hoạt hình"),
            ("2", "Ô tô & xe cộ"),
            ("10", "Âm nhạc"),
            ("15", "Thú cưng"),
            ("17", "Thể thao"),
            ("19", "Du lịch & sự kiện"),
            ("20", "Trò chơi"),
            ("22", "Mọi người & blog"),
            ("23", "Hài"),
            ("24", "Giải trí"),
            ("25", "Tin tức & chính trị"),
            ("26", "Hướng dẫn & phong cách"),
            ("27", "Giáo dục"),
            ("28", "Khoa học & công nghệ"),
        ],
        (Source::TikTok, Mode::Videos | Mode::Creators) => &[
            ("11001", "Thiên nhiên & động vật"),
            ("11002", "Làm đẹp"),
            ("11003", "Thời trang"),
            ("11004", "Âm nhạc & giải trí"),
            ("11005", "Game"),
            ("11006", "Giáo dục & công việc"),
            ("11007", "Thể thao"),
            ("11008", "Sáng tạo & tài năng"),
            ("11009", "Gia đình & tình cảm"),
            ("11010", "Ẩm thực"),
            ("11011", "Vlog & selfie"),
            ("11012", "Xã hội"),
            ("11013", "Đời sống"),
            ("11014", "Xe cộ"),
            ("11015", "Công nghệ & tài chính"),
            ("11016", "Review sản phẩm"),
        ],
        (Source::TikTok, Mode::Hashtags) => &[
            ("10000000000", "Giáo dục"),
            ("11000000000", "Xe cộ"),
            ("12000000000", "Mẹ & bé"),
            ("13000000000", "Tài chính"),
            ("14000000000", "Làm đẹp"),
            ("15000000000", "Công nghệ"),
            ("17000000000", "Du lịch"),
            ("18000000000", "Đồ gia dụng"),
            ("19000000000", "Thú cưng"),
            ("21000000000", "Nhà cửa"),
            ("22000000000", "Thời trang"),
            ("23000000000", "Tin tức & giải trí"),
            ("25000000000", "Game"),
            ("27000000000", "Ẩm thực"),
            ("28000000000", "Thể thao"),
            ("29000000000", "Sức khoẻ"),
        ],
        (Source::Bilibili, Mode::Videos | Mode::Creators) => &[
            ("1", "Hoạt hình"),
            ("168", "Hoạt hình Trung Quốc"),
            ("119", "Kichiku"),
            ("3", "Âm nhạc"),
            ("4", "Game"),
            ("5", "Giải trí"),
            ("181", "Phim & TV"),
            ("188", "Công nghệ"),
            ("36", "Kiến thức"),
            ("129", "Nhảy"),
            ("160", "Đời sống"),
            ("234", "Thể thao"),
            ("223", "Xe cộ"),
            ("211", "Ẩm thực"),
            ("217", "Động vật"),
            ("155", "Thời trang"),
        ],
        _ => &[],
    }
}

pub fn region_supported(source: Source, mode: Mode, region: &str) -> bool {
    match (source, mode) {
        (Source::YouTube, Mode::Videos | Mode::Hashtags | Mode::Creators)
        | (Source::TikTok, Mode::Videos | Mode::Hashtags | Mode::Creators) => {
            REGIONS.iter().any(|(key, _)| *key == region)
        }
        _ => false,
    }
}

pub fn tiktok_video_region(region: &str) -> bool {
    ["US", "JP", "VN", "TH", "ID"].contains(&region)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Query {
    pub source: Source,
    pub mode: Mode,
    pub period: Option<Period>,
    pub region: String,
    pub topic: String,
    pub keyword: String,
    pub limit: usize,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub refresh: bool,
}

impl Default for Query {
    fn default() -> Self {
        Self {
            source: Source::YouTube,
            mode: Mode::Videos,
            period: None,
            region: "VN".into(),
            topic: String::new(),
            keyword: String::new(),
            limit: 50,
            from: None,
            to: None,
            refresh: false,
        }
    }
}

impl Query {
    pub fn period_label(&self) -> String {
        match (self.period, self.from, self.to) {
            (Some(Period::Custom), Some(from), Some(to)) => {
                format!("{}–{}", from.format("%d/%m/%Y"), to.format("%d/%m/%Y"))
            }
            (Some(period), _, _) => Period::OPTIONS
                .iter()
                .find_map(|(value, label)| (*value == period).then_some(*label))
                .unwrap_or_default()
                .into(),
            (None, _, _) => "Đang thịnh hành".into(),
        }
    }

    pub(super) fn validate(&mut self) -> AppResult<()> {
        if !supported(self.source, self.mode, self.period) {
            return Err(if self.source == Source::Facebook {
                self.source.hint()
            } else {
                "Nền tảng không có dữ liệu cho chế độ hoặc kỳ này."
            }
            .into());
        }
        self.keyword = self
            .keyword
            .trim()
            .trim_start_matches('#')
            .trim()
            .to_owned();
        if self.keyword.len() > 300
            || self.keyword.chars().any(char::is_control)
            || self.mode == Mode::HashtagVideos && self.keyword.is_empty()
        {
            return Err("Nhập hashtag hoặc từ khóa hợp lệ.".into());
        }
        if !matches!(self.source, Source::Bilibili)
            && self.mode == Mode::HashtagVideos
            && !self.keyword.chars().all(|ch| {
                ch.is_alphanumeric()
                    || ch == '_'
                    || ch.is_whitespace()
                    || ('\u{0300}'..='\u{036f}').contains(&ch)
            })
        {
            return Err("Hashtag chỉ nhận chữ, số và dấu gạch dưới.".into());
        }
        self.region.make_ascii_uppercase();
        if region_supported(self.source, self.mode, "VN")
            && !region_supported(self.source, self.mode, &self.region)
        {
            return Err("Khu vực xu hướng không hợp lệ.".into());
        }
        if self.topic == "all" {
            self.topic.clear();
        }
        if self.source == Source::TikTok
            && matches!(self.mode, Mode::Videos | Mode::Creators)
            && (self.period == Some(Period::Week) || !self.topic.is_empty())
            && !tiktok_video_region(&self.region)
        {
            return Err(
                "Bảng video TikTok 7 ngày và bộ lọc chủ đề chỉ có ở US, JP, VN, TH và ID.".into(),
            );
        }
        if !self.topic.is_empty()
            && !topics(self.source, self.mode)
                .iter()
                .any(|(key, _)| *key == self.topic)
        {
            return Err("Chủ đề không có trong nguồn xu hướng đã chọn.".into());
        }
        if self.period != Some(Period::Custom) {
            self.from = None;
            self.to = None;
        }
        self.limit = self.limit.clamp(1, 200);
        Ok(())
    }
}

pub fn views_per_hour(video: &Video, now: DateTime<Utc>) -> Option<f64> {
    let age = now.signed_duration_since(video.published_at?).num_seconds() as f64 / 3600.0;
    Some(video.views? as f64 / age.max(1.0))
}

pub fn engagement_percent(video: &Video) -> Option<f64> {
    video.engagement.map(|value| value * 100.0).or_else(|| {
        let views = video.views.filter(|views| *views > 0)?;
        if video.likes.is_none() && video.comments.is_none() {
            return None;
        }
        let interactions =
            video.likes.unwrap_or_default() as f64 + video.comments.unwrap_or_default() as f64;
        Some(interactions * 100.0 / views as f64)
    })
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Creator {
    pub id: String,
    pub name: String,
    pub url: Option<String>,
    pub followers: Option<i64>,
    pub videos: usize,
    pub total_views: i64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub query: Query,
    pub fetched_at: DateTime<Utc>,
    pub source_label: String,
    pub videos: Vec<Video>,
    pub hashtags: Vec<Hashtag>,
    pub creators: Vec<Creator>,
    pub notes: Vec<Note>,
    pub from_cache: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum Job {
    Fetch { query: Query },
    Export { report: Box<Report>, path: PathBuf },
}

impl Backend {
    pub fn submit_platform_trends(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        job: Job,
        events: Events,
    ) -> AppResult<String> {
        let fetch = matches!(job, Job::Fetch { .. });
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: if fetch {
                    "Lấy xu hướng nền tảng"
                } else {
                    "Xuất bảng xu hướng"
                }
                .into(),
                payload: serde_json::to_value(job)?,
                lane: if fetch {
                    JobLane::Network
                } else {
                    JobLane::Media
                },
                priority: if fetch {
                    priority::NORMAL
                } else {
                    priority::INTERACTIVE
                },
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S26".into()),
            },
            false,
            events,
        )
    }

    pub(super) async fn execute_platform_trends(
        &self,
        job: Job,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let mut query = match job {
            Job::Fetch { query } => query,
            Job::Export { report, path } => {
                let token = cancel.clone();
                let path = tokio::task::spawn_blocking(move || {
                    export(&report, &path, &token)?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(path)
                })
                .await??;
                return Ok(serde_json::json!({"filePath": path}));
            }
        };
        query.validate()?;
        let refresh = std::mem::take(&mut query.refresh);
        let now = Utc::now();
        {
            let mut cache = self.platform_trend_cache.lock().await;
            cache.retain(|_, report| now - report.fetched_at < CACHE_TTL);
            if !refresh && let Some(report) = cache.get(&query) {
                let mut report = report.clone();
                report.from_cache = true;
                return Ok(serde_json::to_value(report)?);
            }
        }
        let report = trend_providers::fetch(self, &query, cancel).await;
        cancel.check()?;
        let rows = report.as_ref().map_or(0, |report| {
            report.videos.len() + report.hashtags.len() + report.creators.len()
        });
        self.database.open()?.execute("INSERT INTO audit_log(source,action,target,status,records_count,created_at) VALUES(?1,'platform_trends',?2,?3,?4,?5)", (query.source.id(), &query.keyword, if report.is_ok() {"success"} else {"failed"},rows as i64, now_ms()))?;
        let report = report?;
        let mut cache = self.platform_trend_cache.lock().await;
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(query, report.clone());
        Ok(serde_json::to_value(report)?)
    }
}

fn export(report: &Report, path: &std::path::Path, cancel: &Cancellation) -> AppResult<()> {
    use supermooo_workflows::tabular::write_named;
    let num = |value: Option<i64>| value.map_or_else(String::new, |v| v.to_string());
    let period = report.query.period_label();
    match report.query.mode {
        Mode::Hashtags => {
            let mut rows = vec![
                [
                    "Hạng",
                    "Hashtag / chủ đề",
                    "Số bài",
                    "Lượt xem",
                    "Xu hướng",
                    "Liên kết",
                    "Kỳ",
                ]
                .map(str::to_owned),
            ];
            rows.extend(report.hashtags.iter().map(|tag| {
                [
                    tag.rank.to_string(),
                    tag.name.clone(),
                    num(tag.posts),
                    num(tag.views),
                    tag.trend.clone().unwrap_or_default(),
                    tag.url.clone(),
                    period.clone(),
                ]
            }));
            write_named(path, &rows, "Xu hướng", cancel)
        }
        Mode::Creators => {
            let mut rows = vec![
                [
                    "Kênh",
                    "Liên kết",
                    "Người theo dõi",
                    "Số video trong danh sách",
                    "Tổng lượt xem",
                    "Kỳ",
                ]
                .map(str::to_owned),
            ];
            rows.extend(report.creators.iter().map(|creator| {
                [
                    creator.name.clone(),
                    creator.url.clone().unwrap_or_default(),
                    num(creator.followers),
                    creator.videos.to_string(),
                    creator.total_views.to_string(),
                    period.clone(),
                ]
            }));
            write_named(path, &rows, "Xu hướng", cancel)
        }
        Mode::Videos | Mode::HashtagVideos => {
            let now = Utc::now();
            let mut rows = vec![
                [
                    "Tiêu đề",
                    "Kênh",
                    "Lượt xem",
                    "Thích",
                    "Bình luận",
                    "Ngày đăng",
                    "Lượt xem/giờ",
                    "Tỉ lệ tương tác (%)",
                    "Liên kết",
                    "Kỳ",
                ]
                .map(str::to_owned),
            ];
            rows.extend(report.videos.iter().map(|video| {
                [
                    video.title.clone(),
                    video.author.clone(),
                    num(video.views),
                    num(video.likes),
                    num(video.comments),
                    video.published_at.map_or_else(String::new, |date| {
                        date.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                            .to_string()
                    }),
                    views_per_hour(video, now)
                        .map_or_else(String::new, |value| format!("{value:.0}")),
                    engagement_percent(video)
                        .map_or_else(String::new, |value| format!("{value:.2}")),
                    video.url.clone(),
                    period.clone(),
                ]
            }));
            write_named(path, &rows, "Xu hướng", cancel)
        }
    }
}
