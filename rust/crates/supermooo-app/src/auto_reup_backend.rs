use super::{
    Backend, Event, Events,
    download_profiles::{self, XhsQuery},
};
use chrono::{DateTime, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
    now_ms, platform,
};
use supermooo_data::auto_reup::{Item, Rule, Store};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    network::{account_route::read_body, router::parse_web_url},
};
use supermooo_media::{download::DownloadRequest, export::ExportSettings, reup};
use supermooo_publishing::{
    drafts::LibraryMetadata,
    reup_delivery::{self, Delivery, Post, Target},
};
use supermooo_workflows::{reup::ReupRequest, youtube::safe_name, youtube_feed};

pub(super) const DOWNLOAD: &str = "rust.autoReup.download";
pub(super) const TRANSFORM: &str = "rust.autoReup.transform";
pub(super) const LOCALIZE: &str = "rust.autoReup.localize";
pub(super) const REVIEW: &str = "rust.autoReup.review";
pub const PLATFORMS: [(&str, &str); 7] = [
    ("youtube", "YouTube"),
    ("tiktok", "TikTok"),
    ("instagram", "Instagram"),
    ("facebook", "Facebook"),
    ("bilibili", "Bilibili"),
    ("weibo", "Weibo"),
    ("xiaohongshu", "Xiaohongshu"),
];

#[derive(Debug)]
struct SourceRouteUnavailable(String);

impl std::fmt::Display for SourceRouteUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Tuyến mạng quét nguồn chưa sẵn sàng: {}", self.0)
    }
}

impl std::error::Error for SourceRouteUnavailable {}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub name: String,
    pub source_platform: String,
    pub source_url: String,
    pub history: String,
    pub history_limit: usize,
    pub interval_minutes: i64,
    pub newest_first: bool,
    pub content_type: String,
    pub include: String,
    pub exclude: String,
    pub min_seconds: f64,
    pub max_seconds: f64,
    pub min_views: i64,
    pub max_views: i64,
    pub published_from: Option<NaiveDate>,
    pub published_to: Option<NaiveDate>,
    pub publish_mode: String,
    #[serde(flatten)]
    pub delivery: reup_delivery::Settings,
    pub source_route_id: Option<String>,
    pub transform: bool,
    pub processing: Option<Box<supermooo_workflows::auto::AutoRequest>>,
    pub reup_preset: String,
    pub export: Option<ExportSettings>,
    pub output_folder: Option<PathBuf>,
    pub file_name_template: String,
    pub retries: i32,
    pub telegram_notify: bool,
    pub telegram_send_media: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: String::new(),
            source_platform: "youtube".into(),
            source_url: String::new(),
            history: "all".into(),
            history_limit: 50,
            interval_minutes: 10,
            newest_first: true,
            content_type: "all".into(),
            include: String::new(),
            exclude: String::new(),
            min_seconds: 0.0,
            max_seconds: 0.0,
            min_views: 0,
            max_views: 0,
            published_from: None,
            published_to: None,
            publish_mode: "download".into(),
            delivery: reup_delivery::Settings::default(),
            source_route_id: None,
            transform: false,
            processing: None,
            reup_preset: "evasion_medium".into(),
            export: None,
            output_folder: None,
            file_name_template: "{date}_{author}_{title}_{id}".into(),
            retries: 2,
            telegram_notify: false,
            telegram_send_media: true,
            extra: Map::new(),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Video {
    key: String,
    url: String,
    title: String,
    author: String,
    duration: Option<f64>,
    published_at_ms: Option<i64>,
    thumbnail: Option<String>,
    view_count: Option<i64>,
    is_story: bool,
    is_photo: bool,
}

fn host_matches(platform: &str, host: &str) -> bool {
    let domains: &[&str] = match platform {
        "youtube" => &["youtube.com"],
        "tiktok" => &["tiktok.com"],
        "instagram" => &["instagram.com"],
        "facebook" => &["facebook.com"],
        "bilibili" => &["bilibili.com"],
        "weibo" => &["weibo.com", "weibo.cn"],
        "xiaohongshu" => &["xiaohongshu.com"],
        _ => &[],
    };
    domains.iter().any(|domain| {
        host == *domain || host.strip_suffix(domain).is_some_and(|s| s.ends_with('.'))
    })
}

fn youtube_channel_id(source: &str) -> Option<String> {
    let url = parse_web_url(source).ok()?;
    let id = url.path().trim_end_matches('/').strip_prefix("/channel/")?;
    valid_channel_id(id).then(|| id.to_owned())
}

fn extract_youtube_channel_id(body: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(body);
    for marker in [
        r#"<link rel="canonical" href="https://www.youtube.com/channel/"#,
        r#""rssUrl":"https://www.youtube.com/feeds/videos.xml?channel_id="#,
    ] {
        for (offset, _) in text.match_indices(marker) {
            let start = offset + marker.len();
            if let Some((id, _)) = text[start..].split_once('"')
                && valid_channel_id(id)
            {
                return Some(id.to_owned());
            }
        }
    }
    None
}

fn valid_channel_id(value: &str) -> bool {
    value.len() == 24
        && value.starts_with("UC")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

impl Config {
    fn stored(rule: &Rule) -> AppResult<Self> {
        let mut config: Self = serde_json::from_value(rule.config.clone())?;
        // Dùng mặc định WPF khi luồng cũ thiếu trường.
        if rule.config.get("sourcePlatform").is_none() {
            config.source_platform = "tiktok".into();
        }
        if rule.config.get("publishMode").is_none() {
            config.publish_mode = "review".into();
        }
        if rule.config.get("telegramNotify").is_none() {
            config.telegram_notify = true;
        }
        Ok(config)
    }

    fn validate(&mut self) -> AppResult<()> {
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() || self.name.chars().count() > 100 {
            return Err("Nhập tên luồng, tối đa 100 ký tự.".into());
        }
        if !(1..=10080).contains(&self.interval_minutes)
            || !(1..=10000).contains(&self.history_limit)
            || !(0..=5).contains(&self.retries)
            || !matches!(self.history.as_str(), "all" | "new" | "limit")
            || !matches!(
                self.content_type.as_str(),
                "all" | "videos" | "shorts" | "streams" | "stories"
            )
            || !(0.0..=14400.0).contains(&self.min_seconds)
            || !(0.0..=14400.0).contains(&self.max_seconds)
            || self.min_views < 0
            || self.max_views < 0
            || self.max_seconds > 0.0 && self.max_seconds < self.min_seconds
            || self.max_views > 0 && self.max_views < self.min_views
            || self
                .published_from
                .zip(self.published_to)
                .is_some_and(|(from, to)| to < from)
        {
            return Err("Kiểm tra chu kỳ, lịch sử, số lần thử và giới hạn lọc.".into());
        }
        if self.include.chars().count() > 500
            || self.exclude.chars().count() > 500
            || self.file_name_template.chars().count() > 200
            || self.source_url.chars().count() > 10000
        {
            return Err("Nguồn, từ khoá hoặc mẫu tên tệp vượt quá giới hạn độ dài.".into());
        }
        if self.source_platform != "youtube"
            && matches!(self.content_type.as_str(), "shorts" | "streams")
            || self.source_platform != "instagram" && self.content_type == "stories"
        {
            return Err("Loại nội dung này chưa có bộ quét tương thích trong Rust.".into());
        }
        self.source_url = self.sources()?.join("\n");
        self.source_route_id = self
            .source_route_id
            .take()
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
        if let Some(processing) = &self.processing {
            if processing.mode == "highlights" {
                return Err("Chế độ Điểm nổi bật dùng ở S07.".into());
            }
            processing.validate_video()?;
        } else if self.transform {
            reup::preset(&self.reup_preset)?.validate()?;
        }
        if !matches!(
            self.publish_mode.as_str(),
            "download" | "review" | "automatic"
        ) {
            return Err("Chọn chế độ đăng hợp lệ.".into());
        }
        self.delivery.validate(self.publish_mode != "download")?;
        Ok(())
    }

    fn ready_to_run(&self) -> AppResult<()> {
        if !PLATFORMS.iter().any(|(id, _)| *id == self.source_platform) {
            return Err("Rust chưa có bộ quét cho nền tảng nguồn đã lưu.".into());
        }
        Ok(())
    }

    fn sources(&self) -> AppResult<Vec<String>> {
        let mut seen = HashSet::new();
        let mut sources = Vec::new();
        for source in self
            .source_url
            .split(['\r', '\n', ';', ','])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let tiktok;
            let source = if self.source_platform == "tiktok" && !source.contains("://") {
                tiktok = format!("https://www.tiktok.com/@{}", source.trim_start_matches('@'));
                &tiktok
            } else {
                source
            };
            let mut url = parse_web_url(source)?;
            let host = url.host_str().unwrap_or_default();
            let path = url.path().trim_end_matches('/');
            let valid = match self.source_platform.as_str() {
                "youtube" => path.split('/').nth(1).is_some_and(|p| {
                    p.starts_with('@') && p.len() > 1
                        || matches!(p, "channel" | "user" | "c")
                            && path.split('/').nth(2).is_some_and(|s| !s.is_empty())
                }),
                "tiktok" => path.strip_prefix("/@").is_some_and(|s| {
                    !s.is_empty()
                        && s.chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-'))
                }),
                "instagram" => download_profiles::instagram_handle(path).is_some(),
                "weibo" => download_profiles::weibo_profile_id(path).is_some(),
                "xiaohongshu" => download_profiles::xhs_profile_id(path).is_some(),
                "facebook" => {
                    !path.is_empty()
                        && !["/watch", "/reel", "/videos", "/share"]
                            .iter()
                            .any(|p| path.starts_with(p))
                }
                "bilibili" => {
                    host == "space.bilibili.com"
                        && path
                            .split('/')
                            .nth(1)
                            .is_some_and(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()))
                }
                _ => false,
            };
            if !valid || !host_matches(&self.source_platform, host) || url.port().is_some() {
                return Err("Dùng URL kênh hoặc trang cá nhân đúng nền tảng nguồn.".into());
            }
            let path = path.to_owned();
            url.set_path(&path);
            url.set_scheme("https")
                .map_err(|_| "URL nguồn không hợp lệ.")?;
            url.set_fragment(None);
            if self.source_platform != "facebook" {
                url.set_query(None);
            }
            let url = url.to_string();
            if seen.insert(url.clone()) {
                sources.push(url);
            }
        }
        if sources.is_empty() || sources.len() > 50 {
            return Err("Nhập từ 1 đến 50 liên kết kênh nguồn.".into());
        }
        Ok(sources)
    }

    fn matches(&self, video: &Video) -> bool {
        fn has_word(text: &str, csv: &str) -> bool {
            csv.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .any(|word| text.contains(&word.to_lowercase()))
        }
        let title = video.title.to_lowercase();
        if self.include.split(',').any(|s| !s.trim().is_empty()) && !has_word(&title, &self.include)
            || has_word(&title, &self.exclude)
            || self.content_type == "videos" && (video.is_story || video.is_photo)
            || self.content_type == "stories" && !video.is_story
            || video.duration.is_some_and(|v| {
                v < self.min_seconds || self.max_seconds > 0.0 && v > self.max_seconds
            })
            || (self.min_views > 0 || self.max_views > 0)
                && video
                    .view_count
                    .is_none_or(|v| v < self.min_views || self.max_views > 0 && v > self.max_views)
        {
            return false;
        }
        let date = video
            .published_at_ms
            .and_then(DateTime::from_timestamp_millis)
            .map(|d| d.with_timezone(&Local).date_naive());
        self.published_from
            .is_none_or(|from| date.is_some_and(|d| d >= from))
            && self
                .published_to
                .is_none_or(|to| date.is_some_and(|d| d <= to))
    }

    fn file_name(&self, video: &Video) -> String {
        let date = Local::now().format("%Y%m%d").to_string();
        let author = if video.author.trim().is_empty() {
            "author"
        } else {
            &video.author
        };
        let mut rendered = String::new();
        let mut rest = self.file_name_template.as_str();
        while let Some((prefix, field)) = rest.split_once('{') {
            rendered.push_str(prefix);
            let Some((name, tail)) = field.split_once('}') else {
                rendered.push('{');
                rendered.push_str(field);
                rest = "";
                break;
            };
            match name.to_ascii_lowercase().as_str() {
                "date" => rendered.push_str(&date),
                "author" => rendered.push_str(author),
                "title" | "name" => rendered.push_str(&video.title),
                "id" | "key" => rendered.push_str(&video.key),
                "preset" => rendered.push_str(&self.reup_preset),
                _ => {
                    rendered.push('{');
                    rendered.push_str(name);
                    rendered.push('}');
                }
            }
            rest = tail;
        }
        rendered.push_str(rest);
        let name = if rendered.trim().is_empty() {
            &video.title
        } else {
            &rendered
        };
        safe_name(&name.chars().take(120).collect::<String>(), 0)
    }
}

fn row_video(platform: &str, row: Value) -> Option<Video> {
    let key = row["id"].as_str().filter(|s| !s.is_empty())?;
    let url = row["webpage_url"]
        .as_str()
        .or_else(|| row["url"].as_str())
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
        .map(str::to_owned)
        .or_else(|| {
            (platform == "youtube").then(|| format!("https://www.youtube.com/watch?v={key}"))
        })?;
    let parsed = parse_web_url(&url).ok()?;
    if !host_matches(platform, parsed.host_str()?) || parsed.port().is_some() {
        return None;
    }
    let path = parsed.path();
    let published_at_ms = row["timestamp"]
        .as_f64()
        .map(|t| (t * 1000.0).round() as i64)
        .or_else(|| {
            let date = NaiveDate::parse_from_str(row["upload_date"].as_str()?, "%Y%m%d").ok()?;
            Some(date.and_hms_opt(12, 0, 0)?.and_utc().timestamp_millis())
        });
    Some(Video {
        key: key.into(),
        title: row["title"].as_str().unwrap_or(key).into(),
        author: row["uploader"]
            .as_str()
            .or_else(|| row["channel"].as_str())
            .unwrap_or_default()
            .into(),
        duration: row["duration"].as_f64(),
        published_at_ms,
        thumbnail: row["thumbnail"]
            .as_str()
            .or_else(|| row["thumbnails"].as_array()?.last()?["url"].as_str())
            .map(str::to_owned),
        view_count: row["view_count"].as_i64(),
        is_story: path.contains("/story/") || path.contains("/stories/"),
        is_photo: path.contains("/photo/"),
        url,
    })
}

fn fill_post(
    template: &str,
    video: &Video,
    platform: &str,
    title: &str,
    target: &Target,
) -> String {
    let mut output = String::new();
    let mut rest = template;
    while let Some((prefix, field)) = rest.split_once('{') {
        output.push_str(prefix);
        let Some((name, tail)) = field.split_once('}') else {
            output.push('{');
            output.push_str(field);
            rest = "";
            break;
        };
        output.push_str(match name {
            "title" => title,
            "url" => &video.url,
            "author" => &video.author,
            "id" => &video.key,
            "platform" => platform,
            "hashtags" => &target.hashtags,
            _ => "",
        });
        rest = tail;
    }
    output.push_str(rest);
    output.trim().to_owned()
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Download {
    request: DownloadRequest,
    name: String,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum Command {
    List,
    Save {
        id: Option<String>,
        config: Box<Config>,
    },
    Enable {
        id: String,
        enabled: bool,
    },
    Check {
        id: String,
    },
    Retry {
        id: String,
    },
    Approve {
        id: String,
        acknowledged: bool,
    },
    Items {
        id: String,
        status: Option<String>,
        query: String,
        offset: usize,
    },
    Preview {
        config: Box<Config>,
    },
}

impl Backend {
    pub fn submit_auto_reup(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        revision: u64,
        command: Command,
        events: Events,
    ) {
        let backend = self.clone();
        runtime.spawn(async move {
            let result = backend
                .execute_auto_reup(command, &backend.auto_reup_stop)
                .await;
            events.send(Event::AutoReup(
                revision,
                result.map_err(|error| error.to_string()),
            ));
        });
    }

    pub async fn execute_auto_reup(
        &self,
        command: Command,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        if let Command::Preview { mut config } = command {
            config.validate()?;
            let videos = self.scan_auto_reup(&config, 15, cancel).await?;
            let videos = videos
                .into_iter()
                .filter(|v| config.matches(v))
                .collect::<Vec<_>>();
            let (posts, notes) = if config.publish_mode != "download"
                && let Some(video) = videos.first()
            {
                let (posts, notes) = self
                    .prepare_reup_posts(&config, video, None, cancel)
                    .await?;
                (
                    reup_delivery::preview(
                        &self.database,
                        &posts,
                        config.publish_mode == "automatic",
                    )?,
                    notes,
                )
            } else {
                (Value::Array(Vec::new()), Vec::new())
            };
            return Ok(json!({"preview":videos,"previewPosts":posts,"previewNotes":notes}));
        }
        if let Command::Approve { id, acknowledged } = command {
            let backend_db = self.database.clone();
            let oauth = self.oauth.clone();
            let count = tokio::task::spawn_blocking(move || {
                reup_delivery::approve(&backend_db, &id, true, acknowledged, oauth.breaker())
            })
            .await??;
            return Ok(
                json!({"message":format!("Đã duyệt {count} bài."),"refreshItems":true,"publishingChanged":true}),
            );
        }
        let store = Store(self.database.clone());
        let drafts = self.drafts.clone();
        let routes = self.routes.clone();
        tokio::task::spawn_blocking(move || match command {
            Command::List => {
                let markets=supermooo_data::settings::SettingsStore::new(store.0.clone()).get("publish.markets")?;
                let profiles=supermooo_data::settings::field(&markets,"profiles")
                    .and_then(Value::as_array).into_iter().flatten().filter_map(|p|{
                        let id=supermooo_data::settings::field(p,"id")?.as_str()?;
                        let name=supermooo_data::settings::field(p,"name")?.as_str()?;
                        Some(json!({"id":id,"name":name}))
                    }).collect::<Vec<_>>();
                Ok(json!({"rules":store.rules()?,"destinations":drafts.destinations()?,"markets":profiles,"sourceRoutes":routes.source_routes()?}))
            }
            Command::Items { id, status, query, offset } => {
                let items=store.items(&id,status.as_deref(),&query,200,offset)?;
                let ids=items.iter().map(|item|item.id.as_str()).collect::<Vec<_>>();
                let mut publications=reup_delivery::list(&store.0,&ids)?;
                let rows=items.into_iter().map(|item|->AppResult<Value>{
                    let mut row=serde_json::to_value(&item)?;
                    row["publications"]=serde_json::to_value(publications.remove(&item.id).unwrap_or_default())?;
                    Ok(row)
                }).collect::<AppResult<Vec<_>>>()?;
                Ok(json!({"items":rows,"offset":offset}))
            }
            Command::Save { id, mut config } => {
                config.validate()?;
                let old = id.as_deref().map(|id| store.rule(id)).transpose()?;
                if let Some(old) = &old {
                    let previous = Config::stored(old)?;
                    if config.sources()? != previous.sources()? || config.source_platform != previous.source_platform
                        || config.history != previous.history || config.history_limit != previous.history_limit
                    {
                        return Err("Nguồn và phạm vi lịch sử của luồng đã lưu. Tạo luồng mới để thay đổi.".into());
                    }
                    for (key, value) in previous.extra {
                        if key != "sourceUrlList" && key != "effectiveIntervalMinutes" && key != "enabled" {
                            config.extra.insert(key, value);
                        }
                    }
                }
                config.extra.insert("enabled".into(), json!(old.as_ref().is_some_and(|rule| rule.enabled)));
                let saved = store.save(old.as_ref(), &config.name, &serde_json::to_value(&config)?)?;
                Ok(json!({"saved":saved,"rules":store.rules()?}))
            }
            Command::Enable { id, enabled } => {
                if enabled {
                    let mut config = Config::stored(&store.rule(&id)?)?;
                    config.validate()?;
                    config.ready_to_run()?;
                    if config.publish_mode!="download" {reup_delivery::resolve_targets(&store.0,&config.delivery,None)?;}
                }
                store.set_enabled(&id,enabled)?;
                Ok(json!({"rules":store.rules()?,"message":if enabled {"Đã bật luồng."} else {"Đã tắt luồng."}}))
            }
            Command::Check { id } => {
                store.check_now(&id)?;
                Ok(json!({"rules":store.rules()?,"message":"Đã đặt lịch quét ngay."}))
            }
            Command::Retry { id } => {
                store.retry(&id)?;
                Ok(json!({"message":"Đã xếp video để thử lại.","refreshItems":true}))
            }
            Command::Preview { .. } | Command::Approve { .. } => unreachable!(),
        }).await?
    }

    pub fn start_auto_reup_scheduler(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
    ) -> (Cancellation, tokio::task::JoinHandle<()>) {
        let backend = self.clone();
        let cancel = self.auto_reup_stop.clone();
        let stop = cancel.clone();
        let task = runtime.spawn(async move {
            let mut timer = tokio::time::interval(Duration::from_secs(10));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! { biased; _=stop.cancelled()=>break, _=timer.tick()=>{} }
                match backend.tick_auto_reup(&stop).await {
                    Ok(true) => events.send(Event::AutoReupChanged),
                    Ok(false) => {}
                    Err(error) if !stop.is_cancelled() => eprintln!("Auto Reup: {error}"),
                    Err(_) => break,
                }
            }
        });
        (cancel, task)
    }

    pub async fn stop_auto_reup(&self) -> AppResult<()> {
        self.auto_reup_stop.cancel();
        let _scan = self.auto_reup_scan.lock().await;
        self.routes.settle().await
    }

    pub async fn tick_auto_reup(self: &Arc<Self>, cancel: &Cancellation) -> AppResult<bool> {
        let (finished, active) = self.poll_auto_reup(cancel).await?;
        let backend = self.clone();
        let stop = cancel.clone();
        let (mut changed, due) = tokio::task::spawn_blocking(move || {
            let store = Store(backend.database.clone());
            let changed = backend.start_pending_reup(&store, &stop, active)?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((changed, store.due()?))
        })
        .await??;
        changed |= finished;
        if let Some(rule) = due {
            let mut interval = 10;
            let mut source_platform = String::new();
            let result = async {
                let mut config = Config::stored(&rule)?;
                config.validate()?;
                source_platform.clone_from(&config.source_platform);
                interval = config
                    .interval_minutes
                    .max(if config.source_platform == "instagram" {
                        15
                    } else {
                        1
                    });
                config.ready_to_run()?;
                let count = if rule.initialized { 60 } else { 1000 };
                let rows = self.scan_auto_reup(&config, count, cancel).await?;
                rows.into_iter()
                    .enumerate()
                    .map(|(index, video)| {
                        let skip = !config.matches(&video)
                            || !rule.initialized
                                && match config.history.as_str() {
                                    "new" => video
                                        .published_at_ms
                                        .is_none_or(|date| date < rule.created_at),
                                    "limit" => index >= config.history_limit,
                                    _ => false,
                                };
                        Ok((video.key.clone(), serde_json::to_value(video)?, skip))
                    })
                    .collect::<AppResult<Vec<_>>>()
            }
            .await;
            cancel.check()?;
            if result
                .as_ref()
                .is_err_and(|error| error.is::<SourceRouteUnavailable>())
            {
                interval = interval.min(5);
            }
            let result = result.map_err(|error| error.to_string());
            let store = Store(self.database.clone());
            let next = now_ms() + interval * 60_000;
            changed |= tokio::task::spawn_blocking(move || {
                store.finish_scan(&rule, &source_platform, next, result)
            })
            .await??;
        }
        Ok(changed)
    }

    async fn scan_auto_reup(
        &self,
        config: &Config,
        limit: usize,
        cancel: &Cancellation,
    ) -> AppResult<Vec<Video>> {
        let _scan = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(supermooo_infrastructure::cancellation::Cancelled.into()),
            scan = self.auto_reup_scan.lock() => scan,
        };
        if let Some(id) = &config.source_route_id {
            let lease = match self.routes.acquire_source(id, cancel).await {
                Ok(lease) => lease,
                Err(error) => {
                    cancel.check()?;
                    return Err(SourceRouteUnavailable(error.to_string()).into());
                }
            };
            let result = lease
                .run(
                    self.scan_channels(config, limit, &lease.client, lease.tools_proxy(), cancel),
                    cancel,
                )
                .await;
            return match (result, lease.release().await) {
                (Ok(videos), Ok(())) => Ok(videos),
                (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
                (Err(error), Err(cleanup)) => {
                    Err(format!("{error}. Chưa khôi phục được tuyến mạng: {cleanup}").into())
                }
            };
        }
        let lease = self.network.acquire(cancel).await?;
        lease
            .run(
                self.scan_channels(config, limit, &lease.client, lease.tools_proxy(), cancel),
                cancel,
            )
            .await
    }

    async fn scan_channels(
        &self,
        config: &Config,
        limit: usize,
        client: &supermooo_ai::reqwest::Client,
        proxy: Option<&str>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<Video>> {
        let mut seen = HashSet::new();
        let mut videos = Vec::new();
        let filters_need_metadata = config.min_seconds > 0.0
            || config.max_seconds > 0.0
            || config.min_views > 0
            || config.max_views > 0
            || config.published_from.is_some()
            || config.published_to.is_some();
        let use_feed = config.source_platform == "youtube"
            && config.content_type == "all"
            && !filters_need_metadata
            && limit <= youtube_feed::FEED_SIZE;
        let needs_metadata = filters_need_metadata || config.history == "new";
        let sources = config.sources()?;
        let mut last_error = None;
        for source in sources {
            cancel.check()?;
            if matches!(config.source_platform.as_str(), "instagram" | "xiaohongshu") {
                let url = parse_web_url(&source)?;
                let result = if config.source_platform == "instagram" {
                    let content = if config.content_type == "stories" {
                        "stories"
                    } else {
                        "videos"
                    };
                    download_profiles::instagram_channel(
                        self,
                        client,
                        url.path(),
                        content,
                        limit,
                        cancel,
                    )
                    .await
                } else {
                    let id = download_profiles::xhs_profile_id(url.path())
                        .ok_or("Thiếu mã hồ sơ Xiaohongshu.")?;
                    download_profiles::xiaohongshu_scan(
                        self,
                        client,
                        XhsQuery::Profile {
                            id,
                            videos_only: true,
                        },
                        limit,
                        cancel,
                    )
                    .await
                };
                match result {
                    Ok(rows) => videos.extend(
                        rows.into_iter()
                            .filter_map(|row| row_video(&config.source_platform, row))
                            .filter(|video| seen.insert(video.key.clone())),
                    ),
                    Err(error) => {
                        cancel.check()?;
                        last_error = Some(error);
                    }
                }
                continue;
            }
            let base = source.trim_end_matches('/');
            let base = ["/videos", "/shorts", "/streams"]
                .into_iter()
                .find_map(|tab| base.strip_suffix(tab))
                .unwrap_or(base);
            if use_feed {
                match Self::list_youtube_feed(client, base, cancel).await {
                    Ok(rows) if !rows.is_empty() => {
                        videos.extend(
                            rows.into_iter()
                                .filter(|video| seen.insert(video.key.clone())),
                        );
                        continue;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        cancel.check()?;
                        eprintln!("RSS YouTube không đọc được, dùng yt-dlp: {error}");
                    }
                }
            }
            let content_type = config.content_type.as_str();
            let tabs: &[&str] = if config.source_platform != "youtube" {
                &[""]
            } else if config.content_type == "all" {
                &["videos", "shorts", "streams"]
            } else {
                std::slice::from_ref(&content_type)
            };
            for tab in tabs {
                let url = if tab.is_empty() {
                    source.clone()
                } else {
                    format!("{base}/{tab}")
                };
                match self
                    .downloader
                    .list_channel(
                        &url,
                        limit,
                        needs_metadata,
                        &config.source_platform,
                        proxy,
                        cancel,
                    )
                    .await
                {
                    Ok(rows) => videos.extend(
                        rows.into_iter()
                            .filter_map(|row| row_video(&config.source_platform, row))
                            .filter(|video| seen.insert(video.key.clone())),
                    ),
                    Err(error) => {
                        cancel.check()?;
                        last_error = Some(error);
                    }
                }
            }
        }
        videos.sort_by_key(|video| std::cmp::Reverse(video.published_at_ms.unwrap_or_default()));
        if videos.is_empty() {
            return Err(
                last_error.unwrap_or_else(|| "Nguồn chưa trả video có liên kết hợp lệ.".into())
            );
        }
        Ok(videos)
    }

    async fn list_youtube_feed(
        client: &supermooo_ai::reqwest::Client,
        source: &str,
        cancel: &Cancellation,
    ) -> AppResult<Vec<Video>> {
        let channel_id = if let Some(channel_id) = youtube_channel_id(source) {
            channel_id
        } else {
            let mut url = parse_web_url(source)?;
            url.set_host(Some("www.youtube.com"))?;
            let body = read_body(
                client
                    .get(url)
                    .header("User-Agent", "Mozilla/5.0 SuperMOOO")
                    .timeout(Duration::from_secs(20)),
                4 * 1024 * 1024,
                cancel,
            )
            .await?;
            extract_youtube_channel_id(&body)
                .ok_or("Không tìm thấy mã kênh YouTube trong trang nguồn.")?
        };
        let mut feed = parse_web_url("https://www.youtube.com/feeds/videos.xml")?;
        feed.query_pairs_mut()
            .append_pair("channel_id", &channel_id);
        let body = read_body(
            client
                .get(feed)
                .header("User-Agent", "Mozilla/5.0 SuperMOOO")
                .header("Accept", "application/atom+xml, application/xml")
                .timeout(Duration::from_secs(20)),
            2 * 1024 * 1024,
            cancel,
        )
        .await?;
        let rows = youtube_feed::read(&body, cancel)?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let url = row
                    .url
                    .filter(|url| {
                        parse_web_url(url).is_ok_and(|url| {
                            url.scheme() == "https"
                                && url.port().is_none()
                                && url
                                    .host_str()
                                    .is_some_and(|host| host_matches("youtube", host))
                        })
                    })
                    .unwrap_or_else(|| format!("https://www.youtube.com/watch?v={}", row.id));
                let published_at_ms = DateTime::parse_from_rfc3339(row.published.trim())
                    .ok()
                    .map(|time| time.timestamp_millis());
                let title = if row.title.trim().is_empty() {
                    row.id.clone()
                } else {
                    row.title
                };
                Video {
                    key: row.id,
                    url,
                    title,
                    author: row.author,
                    published_at_ms,
                    thumbnail: row.thumbnail,
                    ..Video::default()
                }
            })
            .collect())
    }

    async fn poll_auto_reup(&self, cancel: &Cancellation) -> AppResult<(bool, usize)> {
        let store = Store(self.database.clone());
        let jobs = self.jobs.clone();
        let stop = cancel.clone();
        let (mut changed, active, finished) =
            tokio::task::spawn_blocking(move || -> AppResult<_> {
                let mut changed = false;
                let mut active = 0;
                let mut finished = Vec::new();
                for item in store.processing()? {
                    stop.check()?;
                    let rule = store.rule(&item.rule_id)?;
                    let config = Config::stored(&rule)?;
                    let job = item.video["jobId"]
                        .as_str()
                        .map(|id| jobs.snapshot(id))
                        .transpose()?
                        .flatten();
                    let Some(job) = job else {
                        if config.ready_to_run().is_ok() {
                            let mut video = item.video.clone();
                            if let Some(obj) = video.as_object_mut() {
                                obj.remove("jobId");
                            }
                            changed |= store.update(
                                &item,
                                "pending",
                                item.attempts,
                                None,
                                None,
                                &video,
                            )?;
                        }
                        continue;
                    };
                    match job.status.as_str() {
                        "Queued" | "Running" if job.job_type.starts_with("rust.") => active += 1,
                        "Succeeded" => finished.push((item, rule, config, job.result_json)),
                        "Failed" | "Cancelled" | "WaitingManualRetry" => {
                            let attempts = item.attempts.saturating_add(1);
                            let error = job
                                .error
                                .as_deref()
                                .unwrap_or("Tác vụ chưa hoàn tất.")
                                .chars()
                                .take(1000)
                                .collect::<String>();
                            let next = (job.status != "WaitingManualRetry"
                                && attempts <= config.retries)
                                .then(|| {
                                    now_ms() + 60_000 * 2_i64.pow(attempts.clamp(0, 5) as u32)
                                });
                            let mut video = item.video.clone();
                            if next.is_some()
                                && let Some(obj) = video.as_object_mut()
                            {
                                obj.remove("jobId");
                            }
                            let status = if next.is_some() { "pending" } else { "failed" };
                            changed |= store.update(
                                &item,
                                status,
                                attempts,
                                next,
                                Some(&error),
                                &video,
                            )?;
                        }
                        _ => {}
                    }
                }
                Ok((changed, active, finished))
            })
            .await??;
        for (item, rule, config, result) in finished {
            cancel.check()?;
            match self
                .finish_auto_reup(&item, &rule, &config, result.as_deref(), cancel)
                .await
            {
                Ok(done) => changed |= done,
                Err(error) => {
                    cancel.check()?;
                    let store = Store(self.database.clone());
                    let message = error.to_string().chars().take(1000).collect::<String>();
                    changed |= tokio::task::spawn_blocking(move || {
                        store.update(
                            &item,
                            "failed",
                            item.attempts.saturating_add(1),
                            None,
                            Some(&message),
                            &item.video,
                        )
                    })
                    .await??;
                }
            }
        }
        Ok((changed, active))
    }

    async fn finish_auto_reup(
        &self,
        item: &Item,
        rule: &Rule,
        config: &Config,
        result: Option<&str>,
        cancel: &Cancellation,
    ) -> AppResult<bool> {
        let result: Value = serde_json::from_str(result.unwrap_or("null"))?;
        let path = ["filePath", "path", "video", "source"]
            .iter()
            .find_map(|key| {
                result[key]
                    .as_str()
                    .or_else(|| result["state"][key].as_str())
                    .or_else(|| result["values"][key].as_str())
                    .filter(|p| Path::new(p).is_file())
            })
            .ok_or("Video đã xử lý không còn trên máy.")?;
        let video: Video = serde_json::from_value(item.video.clone())?;
        let mut saved_video = item.video.clone();
        saved_video["outputPath"] = json!(path);
        let changed = if config.publish_mode == "download" {
            Store(self.database.clone()).update(
                item,
                "ready",
                item.attempts,
                None,
                None,
                &saved_video,
            )?
        } else {
            if !matches!(config.publish_mode.as_str(), "review" | "automatic")
                || config.delivery.destination_ids.is_empty()
            {
                return Err("Luồng đăng chưa có cấu hình kênh đích hợp lệ.".into());
            }
            let key = format!("reup:{}:{}", config.source_platform, video.key);
            let (posts, notes) = self
                .prepare_reup_posts(config, &video, Some(&key), cancel)
                .await?;
            cancel.check()?;
            let metadata = LibraryMetadata {
                title: video.title.clone(),
                duration_ms: result["durationSeconds"]
                    .as_f64()
                    .or_else(|| result["info"]["durationSeconds"].as_f64())
                    .or(video.duration)
                    .filter(|n| n.is_finite() && *n > 0.0)
                    .map(|n| (n * 1000.0).round() as i64),
                width: result["width"].as_i64().and_then(|w| i32::try_from(w).ok()),
                height: result["height"]
                    .as_i64()
                    .and_then(|h| i32::try_from(h).ok()),
                pipeline: true,
                reupload: true,
                ..Default::default()
            };
            let (database, oauth, cancel) =
                (self.database.clone(), self.oauth.clone(), cancel.clone());
            let (rule, item, output) = (rule.clone(), item.clone(), PathBuf::from(path));
            let automatic = config.publish_mode == "automatic";
            tokio::task::spawn_blocking(move || {
                reup_delivery::finish(
                    &database,
                    Delivery {
                        rule: &rule,
                        item: &item,
                        video: &saved_video,
                        path: &output,
                        plan_key: &key,
                        posts: &posts,
                        automatic,
                        notes: &notes,
                        metadata,
                    },
                    oauth.breaker(),
                    &cancel,
                )
            })
            .await??
        };
        if changed && config.telegram_notify {
            let item_status = Store(self.database.clone()).item(&item.id)?.status;
            if item_status == "ready" {
                let preset = if config.transform {
                    &config.reup_preset
                } else {
                    "Tải gốc"
                };
                let message = format!(
                    "S08 hoàn tất xử lý\nNền tảng: {}\nKênh/Tác giả: {}\nTiêu đề: {}\nCấu hình: {}\nNguồn: {}\nTệp: {path}",
                    config.source_platform, video.author, video.title, preset, video.url
                );
                let media = config.telegram_send_media.then_some(Path::new(path));
                if let Err(error) =
                    super::telegram_backend::notify_reup(self, &message, media, cancel).await
                    && !cancel.is_cancelled()
                {
                    eprintln!("Không gửi được thông báo Telegram S08: {error}");
                }
            }
        }
        Ok(changed)
    }

    async fn prepare_reup_posts(
        &self,
        config: &Config,
        video: &Video,
        key: Option<&str>,
        cancel: &Cancellation,
    ) -> AppResult<(Vec<Post>, Vec<String>)> {
        let database = self.database.clone();
        let delivery = config.delivery.clone();
        let key = key.map(str::to_owned);
        let targets = tokio::task::spawn_blocking(move || {
            reup_delivery::resolve_targets(&database, &delivery, key.as_deref())
        })
        .await??;
        let mut translated = HashMap::new();
        let mut notes = Vec::new();
        let mut posts = Vec::new();
        for target in targets {
            if let Some(warning) = &target.warning
                && !notes.contains(warning)
            {
                notes.push(warning.clone());
            }
            if let Some(language) = &target.translate_to
                && !translated.contains_key(language)
            {
                let title: AppResult<String> = async {
                    let backend = self.translator.resolve(None, cancel).await?;
                    let options = supermooo_ai::translation::TranslateOptions {
                        target_language: language.clone(),
                        ..Default::default()
                    };
                    let result = self
                        .translator
                        .translate(
                            backend,
                            std::slice::from_ref(&video.title),
                            &options,
                            None,
                            cancel,
                        )
                        .await?;
                    result
                        .into_iter()
                        .next()
                        .map(|text| text.trim().to_owned())
                        .filter(|text| !text.is_empty())
                        .ok_or_else(|| "Bản dịch rỗng.".into())
                }
                .await;
                let value = match title {
                    Ok(title) => title,
                    Err(_) => {
                        cancel.check()?;
                        notes.push(format!("Dịch tiêu đề sang {language} lỗi, dùng bản gốc."));
                        video.title.clone()
                    }
                };
                translated.insert(language.clone(), value);
            }
            let title = target
                .translate_to
                .as_ref()
                .and_then(|lang| translated.get(lang))
                .unwrap_or(&video.title);
            let subject = fill_post(
                &target.title_template,
                video,
                &config.source_platform,
                title,
                &target,
            );
            let mut caption = fill_post(
                &target.caption_template,
                video,
                &config.source_platform,
                title,
                &target,
            );
            if !target.hashtags.is_empty() && !target.caption_template.contains("{hashtags}") {
                if !caption.is_empty() {
                    caption.push('\n');
                }
                caption.push_str(&target.hashtags);
            }
            posts.push(Post {
                target,
                title: subject,
                caption,
            });
        }
        Ok((posts, notes))
    }

    fn start_pending_reup(
        &self,
        store: &Store,
        cancel: &Cancellation,
        mut active: usize,
    ) -> AppResult<bool> {
        let mut changed = false;
        let mut excluded = Vec::new();
        while active < 2 {
            cancel.check()?;
            let Some(item) = store.pending(&excluded)? else {
                break;
            };
            let rule = store.rule(&item.rule_id)?;
            let config = Config::stored(&rule)?;
            if config.ready_to_run().is_err() {
                excluded.push(rule.id);
                continue;
            }
            match self.auto_reup_job(&item, &config) {
                Ok(Some(request)) => {
                    let id = platform::new_id()?;
                    let queued = self.queue.enqueue_group_transactional(|| {
                        let written = store.enqueue(&rule, &item, &id, &request)?;
                        Ok((if written { vec![id] } else { Vec::new() }, written))
                    })?;
                    changed |= queued;
                    if !queued {
                        break;
                    }
                    active += 1;
                }
                Ok(None) => {
                    changed |= store.update(
                        &item,
                        "ignored",
                        item.attempts,
                        None,
                        Some("Bài dạng ảnh hoặc slideshow không có video để xử lý."),
                        &item.video,
                    )?
                }
                Err(error) => {
                    changed |= store.update(
                        &item,
                        "failed",
                        item.attempts + 1,
                        None,
                        Some(&error.to_string()),
                        &item.video,
                    )?
                }
            }
        }
        Ok(changed)
    }

    fn auto_reup_job(&self, item: &Item, config: &Config) -> AppResult<Option<JobRequest>> {
        let video: Video = serde_json::from_value(item.video.clone())?;
        if video.is_photo {
            return Ok(None);
        }
        let parsed = parse_web_url(&video.url)?;
        if !host_matches(
            &config.source_platform,
            parsed.host_str().unwrap_or_default(),
        ) || parsed.port().is_some()
        {
            return Err("Liên kết video không thuộc nền tảng nguồn.".into());
        }
        let configured = self.settings.get("paths")?;
        let root =
            supermooo_data::settings::field(&configured, "OutputRoot").and_then(Value::as_str);
        let folder = match &config.output_folder {
            Some(path) if !path.as_os_str().is_empty() && std::fs::create_dir_all(path).is_ok() => {
                path.clone()
            }
            _ => {
                let rule = safe_name(&item.rule_id, 0);
                let id = safe_name(&item.id, 0);
                self.paths
                    .output_root(root)?
                    .join("AutoReup")
                    .join(rule)
                    .join(id)
            }
        };
        let name = config.file_name(&video);
        let (job_type, lane, payload) = if let Some(processing) = &config.processing {
            processing.validate_video()?;
            match processing.mode.as_str() {
                "localize" => {
                    let command = super::auto_localize_backend::Command {
                        source: video.url,
                        name,
                        output_folder: Some(folder),
                        request: processing.as_ref().clone(),
                    };
                    (LOCALIZE, JobLane::Media, serde_json::to_value(command)?)
                }
                "review" | "summary" => {
                    let mut request =
                        processing.review(video.url, video.title.clone(), Some(folder));
                    self.prepare_review_request(&mut request)?;
                    (REVIEW, JobLane::Media, serde_json::to_value(request)?)
                }
                "reup" => {
                    let request = processing.reup(
                        video.url,
                        video.title.clone(),
                        Some(folder),
                        format!("{name}.mp4"),
                    )?;
                    supermooo_workflows::reup::validate(&request)?;
                    (TRANSFORM, JobLane::Media, serde_json::to_value(request)?)
                }
                _ => return Err("Chế độ xử lý AI không hợp lệ.".into()),
            }
        } else if config.transform {
            let mut profile = reup::preset(&config.reup_preset)?;
            profile.apply_export(config.export.as_ref());
            let request = ReupRequest {
                source: video.url,
                profile,
                output_folder: Some(folder),
                output_name: format!("{name}.mp4"),
                name: video.title.clone(),
                ..Default::default()
            };
            supermooo_workflows::reup::validate(&request)?;
            (TRANSFORM, JobLane::Media, serde_json::to_value(request)?)
        } else {
            let request = Download {
                request: DownloadRequest {
                    url: video.url,
                    output_folder: folder,
                    cookie_platform: Some(config.source_platform.clone()),
                    ..Default::default()
                },
                name,
            };
            (DOWNLOAD, JobLane::Network, serde_json::to_value(request)?)
        };
        Ok(Some(JobRequest {
            job_type: job_type.into(),
            title: format!("Auto Reup: {}", video.title),
            payload,
            lane,
            priority: priority::BACKGROUND,
            max_attempts: 1,
            not_before: None,
            parent_id: None,
            owner: Some("screen:S08".into()),
        }))
    }

    pub(super) async fn execute_auto_reup_download(
        &self,
        download: Download,
        progress: supermooo_media::ffmpeg::Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let result = self
            .downloader
            .download_named(
                download.request,
                Some(&download.name),
                Some(progress),
                cancel,
            )
            .await?;
        self.register_outputs(vec![result.file_path.clone()], "autoReup", cancel)
            .await?;
        Ok(serde_json::to_value(result)?)
    }
}
