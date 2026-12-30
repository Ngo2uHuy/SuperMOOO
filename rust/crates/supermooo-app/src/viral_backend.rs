use super::{
    Backend, Events,
    keyword_backend::{CACHE_TTL, REGIONS},
    music_charts_backend, trending_backend,
};
use chrono::{DateTime, Days, Duration, Local, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
};
use supermooo_infrastructure::cancellation::Cancellation;

#[path = "viral_sources.rs"]
pub(super) mod sources;

pub(super) const JOB: &str = "rust.viralReport";
pub const FILTER_KEY: &str = trending_backend::FILTER_KEY;
pub const PLATFORMS: [(Source, &str); 4] = [
    (Source::YouTube, "YouTube"),
    (Source::TikTok, "TikTok"),
    (Source::Douyin, "Douyin"),
    (Source::Bilibili, "Bilibili"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    YouTube,
    TikTok,
    Douyin,
    Bilibili,
    Instagram,
    Facebook,
}

impl Source {
    pub fn id(self) -> &'static str {
        match self {
            Self::YouTube => "youtube",
            Self::TikTok => "tiktok",
            Self::Douyin => "douyin",
            Self::Bilibili => "bilibili",
            Self::Instagram => "instagram",
            Self::Facebook => "facebook",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Instagram => return "Instagram",
            Self::Facebook => return "Facebook",
            _ => {}
        }
        PLATFORMS
            .iter()
            .find(|(source, _)| *source == self)
            .map_or(self.id(), |(_, title)| title)
    }

    pub fn supports(self, period: Period) -> bool {
        match self {
            Self::YouTube => true,
            Self::TikTok => matches!(period, Period::Week | Period::Month),
            Self::Douyin | Self::Bilibili => period == Period::Today,
            Self::Instagram | Self::Facebook => false,
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::YouTube => {
                "YouTube Data API lọc video xem được tại khu vực. Mỗi lượt mới dùng tối đa 101 đơn vị."
            }
            Self::TikTok => "Creative Center có video theo tuần và hashtag theo tuần/tháng.",
            Self::Douyin => "Bảng chủ đề nổi bật hiện tại của Douyin, dữ liệu Trung Quốc.",
            Self::Bilibili => {
                "Bảng video và từ khóa hot hiện tại của Bilibili, dữ liệu Trung Quốc."
            }
            Self::Instagram => "Instagram Graph API lấy bài nổi bật theo hashtag.",
            Self::Facebook => {
                "Facebook không cung cấp bảng xu hướng công khai. Dùng Theo dõi cho từng trang."
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Period {
    #[default]
    Today,
    Week,
    Month,
    Custom,
}

impl Period {
    pub const OPTIONS: [(Self, &str); 4] = [
        (Self::Today, "Hôm nay"),
        (Self::Week, "Tuần"),
        (Self::Month, "Tháng"),
        (Self::Custom, "Tùy chọn"),
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Week => "Week",
            Self::Month => "Month",
            Self::Custom => "Custom",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Query {
    pub period: Period,
    pub region: String,
    pub platforms: Vec<Source>,
    pub limit: usize,
    pub include_music: bool,
    pub include_searches: bool,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    #[serde(default)]
    pub refresh: bool,
}

impl Query {
    pub fn window(&self, now: DateTime<Utc>) -> AppResult<(DateTime<Utc>, Option<DateTime<Utc>>)> {
        let days = match self.period {
            Period::Today => 1,
            Period::Week => 7,
            Period::Month => 30,
            Period::Custom => {
                let (Some(from), Some(to)) = (self.from, self.to) else {
                    return Err("Chọn đủ Từ ngày và Đến ngày.".into());
                };
                if from > to || to > now.with_timezone(&Local).date_naive() {
                    return Err(
                        "Khoảng ngày không hợp lệ. Đến ngày phải từ Từ ngày đến hôm nay.".into(),
                    );
                }
                let midnight = |date: NaiveDate| {
                    let start = date.and_hms_opt(0, 0, 0).ok_or("Ngày không hợp lệ.")?;
                    Local
                        .from_local_datetime(&start)
                        .earliest()
                        .map(|date| date.with_timezone(&Utc))
                        .ok_or("Ngày không có mốc nửa đêm trong múi giờ máy.")
                };
                return Ok((
                    midnight(from)?,
                    Some(midnight(
                        to.checked_add_days(Days::new(1))
                            .ok_or("Ngày kết thúc không hợp lệ.")?,
                    )?),
                ));
            }
        };
        Ok((now - Duration::days(days), None))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Video {
    pub platform: Source,
    pub id: String,
    pub title: String,
    pub description: String,
    pub author: String,
    #[serde(default)]
    pub author_id: Option<String>,
    #[serde(default)]
    pub author_followers: Option<i64>,
    pub url: String,
    pub published_at: Option<DateTime<Utc>>,
    pub views: Option<i64>,
    pub likes: Option<i64>,
    pub comments: Option<i64>,
    pub engagement: Option<f64>,
    #[serde(skip)]
    pub tags: Vec<String>,
}

impl Video {
    pub(super) fn into_catalog_row(self) -> Value {
        serde_json::json!({"id":self.id,"title":self.title,"uploader":self.author,
            "webpage_url":self.url,"timestamp":self.published_at.map(|time| time.timestamp()),
            "view_count":self.views,"like_count":self.likes,"comment_count":self.comments})
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hashtag {
    pub platform: Source,
    pub name: String,
    pub rank: usize,
    pub posts: Option<i64>,
    pub views: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trend: Option<String>,
    pub url: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Topic {
    pub keyword: String,
    pub is_hashtag: bool,
    pub videos: usize,
    pub views: i64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub platform: String,
    pub message: String,
    pub is_error: bool,
}

#[derive(Clone, Default)]
pub(super) struct SourceData {
    pub videos: Vec<Video>,
    pub hashtags: Vec<Hashtag>,
    pub notes: Vec<Note>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct CacheKey {
    source: Source,
    period: Period,
    region: String,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
}

#[derive(Clone)]
pub(super) struct Cached {
    at: DateTime<Utc>,
    data: SourceData,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub query: Query,
    pub fetched_at: DateTime<Utc>,
    pub videos: Vec<Video>,
    pub hashtags: Vec<Hashtag>,
    pub topics: Vec<Topic>,
    pub music: Vec<music_charts_backend::Row>,
    pub music_source: Option<String>,
    pub searches: Vec<trending_backend::Search>,
    pub notes: Vec<Note>,
}

impl Backend {
    pub fn submit_viral_report(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        query: Query,
        events: Events,
    ) -> AppResult<String> {
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: "Tổng quan viral".into(),
                payload: serde_json::to_value(query)?,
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

    pub(super) async fn execute_viral_report(
        &self,
        mut query: Query,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        query.region = query.region.trim().to_ascii_uppercase();
        if !REGIONS.iter().any(|(region, _)| *region == query.region) {
            return Err("Khu vực phân tích không hợp lệ.".into());
        }
        query.limit = query.limit.clamp(1, 50);
        if query.period != Period::Custom {
            query.from = None;
            query.to = None;
        }
        let mut seen = HashSet::new();
        query.platforms.retain(|source| seen.insert(*source));
        let now = Utc::now();
        let window = query.window(now)?;
        let mut report = Report {
            query,
            fetched_at: now,
            videos: Vec::new(),
            hashtags: Vec::new(),
            topics: Vec::new(),
            music: Vec::new(),
            music_source: None,
            searches: Vec::new(),
            notes: Vec::new(),
        };
        let query = &report.query;
        let mut sample = Vec::new();
        for &source in &query.platforms {
            cancel.check()?;
            if !source.supports(query.period) {
                report
                    .notes
                    .push(note(source.title(), source.hint(), false));
                continue;
            }
            match self.viral_sample(source, query, window, cancel).await {
                Ok(data) => {
                    report
                        .videos
                        .extend(data.videos.iter().take(query.limit).cloned());
                    report
                        .hashtags
                        .extend(data.hashtags.into_iter().take(query.limit));
                    report.notes.extend(data.notes);
                    sample.extend(data.videos);
                }
                Err(error) => {
                    cancel.check()?;
                    report
                        .notes
                        .push(note(source.title(), &error.to_string(), true));
                }
            }
        }
        if query.include_music {
            if query.period == Period::Custom {
                report.notes.push(note(
                    "Apple Music",
                    "Bảng Most Played chỉ có kỳ hiện tại.",
                    false,
                ));
            } else {
                let result = self
                    .execute_music_charts(
                        music_charts_backend::Command::Load {
                            filter: music_charts_backend::Filter {
                                country: query.region.clone(),
                                ..Default::default()
                            },
                            refresh: query.refresh,
                        },
                        cancel,
                    )
                    .await
                    .and_then(|value| {
                        Ok(serde_json::from_value::<music_charts_backend::Outcome>(
                            value,
                        )?)
                    });
                match result {
                    Ok(data) => {
                        if let Some(snapshot) = data.snapshot {
                            report.music_source = Some(match snapshot.chart_date {
                                Some(date) => format!(
                                    "{} ({})",
                                    snapshot.source_title,
                                    date.format("%d/%m/%Y")
                                ),
                                None => snapshot.source_title,
                            });
                            report
                                .music
                                .extend(snapshot.rows.into_iter().take(query.limit));
                        }
                    }
                    Err(error) => {
                        cancel.check()?;
                        report
                            .notes
                            .push(note("Apple Music", &error.to_string(), true));
                    }
                }
            }
        }
        if query.include_searches {
            if query.period == Period::Today {
                let result = self
                    .execute_trending_search(
                        trending_backend::Request {
                            region: query.region.clone(),
                            limit: query.limit,
                            refresh: query.refresh,
                        },
                        cancel,
                    )
                    .await
                    .and_then(|value| {
                        Ok(serde_json::from_value::<trending_backend::Report>(value)?)
                    });
                match result {
                    Ok(data) => report.searches = data.rows,
                    Err(error) => {
                        cancel.check()?;
                        report
                            .notes
                            .push(note("Google Trends", &error.to_string(), true));
                    }
                }
            } else {
                report.notes.push(note(
                    "Google Trends",
                    "RSS chỉ có tìm kiếm thịnh hành 24 giờ qua.",
                    false,
                ));
            }
        }
        cancel.check()?;
        report
            .videos
            .sort_by_key(|video| std::cmp::Reverse(video.views.unwrap_or(0)));
        report.topics = count_topics(&sample, query.limit);
        report.fetched_at = Utc::now();
        Ok(serde_json::to_value(report)?)
    }

    async fn viral_sample(
        &self,
        source: Source,
        query: &Query,
        window: (DateTime<Utc>, Option<DateTime<Utc>>),
        cancel: &Cancellation,
    ) -> AppResult<SourceData> {
        let key = CacheKey {
            source,
            period: query.period,
            region: query.region.clone(),
            from: query.from,
            to: query.to,
        };
        let mut cache = tokio::select! {
            biased;
            _ = cancel.cancelled() => { return Err(supermooo_infrastructure::cancellation::Cancelled.into()); }
            cache = self.viral_cache.lock() => cache,
        };
        let now = Utc::now();
        cache.retain(|_, item| now - item.at < CACHE_TTL);
        if !query.refresh
            && let Some(cached) = cache.get(&key)
        {
            return Ok(cached.data.clone());
        }
        let result = sources::fetch(self, source, query, window, cancel).await;
        cancel.check()?;
        let (status, records) = match &result {
            Ok(data) => (
                if data.notes.iter().any(|note| note.is_error) {
                    "partial"
                } else {
                    "success"
                },
                data.videos.len() + data.hashtags.len(),
            ),
            Err(_) => ("failed", 0),
        };
        self.database.open()?.execute(
            "INSERT INTO audit_log(source,action,target,status,records_count,created_at) VALUES(?1,'viral_report',?2,?3,?4,?5)",
            (source.id(), &query.region, status, records as i64, supermooo_core::now_ms()),
        )?;
        let data = result?;
        if !data.notes.iter().any(|note| note.is_error) {
            if cache.len() >= 64 {
                cache.clear();
            }
            cache.insert(
                key,
                Cached {
                    at: Utc::now(),
                    data: data.clone(),
                },
            );
        }
        Ok(data)
    }
}

fn note(platform: &str, message: &str, is_error: bool) -> Note {
    Note {
        platform: platform.into(),
        message: message.into(),
        is_error,
    }
}

fn word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ('\u{0300}'..='\u{036f}').contains(&ch)
}

fn tags(video: &Video) -> Vec<&str> {
    let mut tags: Vec<_> = video
        .tags
        .iter()
        .map(|tag| tag.trim().trim_start_matches('#'))
        .collect();
    for text in [&video.title, &video.description] {
        for (offset, _) in text.match_indices('#') {
            let text = &text[offset + 1..];
            let end = text
                .find(|ch| !word_char(ch) && ch != '_')
                .unwrap_or(text.len());
            tags.push(&text[..end]);
        }
    }
    tags
}

#[derive(Default)]
pub(super) struct Count {
    pub count: usize,
    pub views: i64,
    tag: bool,
}

pub(super) fn tally(sample: &[Video], topics: bool) -> Vec<(String, Count)> {
    let mut counts = HashMap::<String, Count>::new();
    for video in sample {
        let tagged: HashSet<_> = tags(video)
            .into_iter()
            .map(str::to_lowercase)
            .filter(|word| {
                if topics {
                    keep(word)
                } else {
                    word.encode_utf16().count() > 1
                }
            })
            .collect();
        let mut words = tagged.clone();
        if topics {
            words.extend(
                video
                    .title
                    .split(|ch| !word_char(ch))
                    .map(str::to_lowercase)
                    .filter(|word| keep(word)),
            );
        }
        for word in words {
            let tag = tagged.contains(&word);
            let count = counts.entry(word).or_default();
            count.count += 1;
            count.views = count.views.saturating_add(video.views.unwrap_or(0));
            count.tag |= tag;
        }
    }
    let mut counts: Vec<_> = counts
        .into_iter()
        .filter(|(_, count)| count.count > 1)
        .collect();
    counts.sort_by(|(a, x), (b, y)| {
        (y.count, y.views)
            .cmp(&(x.count, x.views))
            .then_with(|| a.cmp(b))
    });
    counts
}

fn count_topics(sample: &[Video], limit: usize) -> Vec<Topic> {
    tally(sample, true)
        .into_iter()
        .take(limit)
        .map(|(keyword, count)| Topic {
            keyword,
            is_hashtag: count.tag,
            videos: count.count,
            views: count.views,
        })
        .collect()
}

fn keep(word: &str) -> bool {
    let length = word.encode_utf16().count();
    (2..=40).contains(&length)
        && !word.chars().all(char::is_numeric)
        && (length > 2 || word.chars().any(|ch| ch > '⺀'))
        && !STOP_WORDS.split_ascii_whitespace().any(|stop| stop == word)
}

const STOP_WORDS: &str = "the and for with you your this that are was but not all from have has had what when how
who why out our can will just get got new one his her she him they them its into about more most than then
there here over after before day vs feat ft official video music full part ep episode mv lyrics lyric audio
live shorts short fyp foryou foryoupage viral trending tiktok youtube xuhuong xh của và các những một cho
với không này khi thì là có được người trong đã sẽ đang rất cũng như để mà nhưng nào gì lại ra vào lên xuống
đi đến từ về bị bởi nên vì hay hoặc thế nhất nhiều ai anh em chị tôi bạn mình ơi nha nhé luôn phần tập hd 4k";
