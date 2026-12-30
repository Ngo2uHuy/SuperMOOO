use super::{
    Action, Backend, CatalogOptions, DownloadScanResult, MediaRequest,
    download_profiles::{self, XhsQuery},
    platform_trends::{Mode, Query},
    viral_backend::{Source, Video, sources::trend_providers},
};
use chrono::{DateTime, Local, NaiveDate, TimeZone, Utc};
use serde_json::{Value, json};
use std::{cmp::Reverse, collections::HashSet};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
    now_ms, platform,
};
use supermooo_data::{
    jobs::JobRepository,
    library::{CatalogRun, CatalogRunResult, CatalogVideo, Store},
    rusqlite::TransactionBehavior,
};
use supermooo_infrastructure::{cancellation::Cancellation, network::router::parse_web_url};
use supermooo_media::download::{KUAISHOU_FEED_URL, detect_platform};

const MAX_URLS: usize = 500;

pub const DOUYIN_TOPICS: &[(&str, &str, &str)] = &[
    ("open_class", "Lớp học", "公开课"),
    ("game", "Trò chơi", "游戏"),
    ("acg", "Hoạt hình", "二次元"),
    ("music", "Âm nhạc", "音乐"),
    ("movie", "Phim", "影视"),
    ("food", "Ẩm thực", "美食"),
    ("knowledge", "Kiến thức", "知识"),
    ("drama", "Phim ngắn", "小剧场"),
    ("vlog", "Vlog", "生活vlog"),
    ("sports", "Thể thao", "体育"),
    ("travel", "Du lịch", "旅行"),
    ("parenting", "Mẹ & bé", "亲子"),
    ("animal", "Động vật", "动物"),
    ("rural", "Nông thôn", "三农"),
    ("car", "Xe cộ", "汽车"),
    ("beauty_fashion", "Làm đẹp & thời trang", "美妆穿搭"),
];

fn date(text: &str) -> AppResult<Option<NaiveDate>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    NaiveDate::parse_from_str(text, "%d/%m/%Y")
        .or_else(|_| NaiveDate::parse_from_str(text, "%Y-%m-%d"))
        .map(Some)
        .map_err(|_| "Ngày lọc không hợp lệ. Dùng dd/mm/yyyy hoặc yyyy-mm-dd.".into())
}

fn published(row: &Value) -> Option<NaiveDate> {
    ["upload_date", "release_date"]
        .into_iter()
        .find_map(|key| NaiveDate::parse_from_str(row[key].as_str()?, "%Y%m%d").ok())
        .or_else(|| {
            DateTime::<Utc>::from_timestamp(row["timestamp"].as_i64()?, 0)
                .map(|value| value.with_timezone(&Local).date_naive())
        })
}

fn scan_kind<'a>(options: &'a CatalogOptions, source: &str) -> &'a str {
    match options.kind.as_str() {
        "auto" if parse_web_url(source).is_ok_and(|url| is_profile_platform_post(&url)) => "video",
        "auto" if parse_web_url(source).is_ok() => "channel",
        "auto" if source.starts_with('#') => "hashtag",
        "auto" => "search",
        kind => kind,
    }
}

fn is_profile_platform_post(url: &supermooo_ai::reqwest::Url) -> bool {
    let path = url.path().trim_end_matches('/');
    match detect_platform(url.as_str()).as_str() {
        "instagram" => ["/p/", "/reel/", "/tv/", "/stories/"]
            .iter()
            .any(|prefix| path.starts_with(prefix)),
        "xiaohongshu" => path.starts_with("/explore/") || path.starts_with("/discovery/item/"),
        "kuaishou" => {
            path.contains("/short-video/")
                || path.contains("/video/")
                || url.host_str().is_some_and(|host| host.starts_with("v."))
        }
        _ => false,
    }
}

fn archive_source(
    options: &CatalogOptions,
    target: &str,
) -> Option<(String, &'static str, &'static str, String)> {
    let kind = scan_kind(options, target);
    let url = parse_web_url(target).ok();
    let platform = url
        .as_ref()
        .map(|url| detect_platform(url.as_str()))
        .unwrap_or_else(|| {
            if options.platform.is_empty() {
                match kind {
                    "channel" | "search" => "youtube",
                    "hashtag" => "tiktok",
                    _ => "other",
                }
                .into()
            } else {
                options.platform.clone()
            }
        });
    let (run_type, action) = match kind {
        "channel" => {
            if let Some(url) = &url {
                let path = url.path().trim_end_matches('/');
                let channel = match platform.as_str() {
                    "youtube" => ["/@", "/channel/", "/user/", "/c/"]
                        .iter()
                        .any(|prefix| path.starts_with(prefix)),
                    "tiktok" => path.starts_with("/@") && !path[2..].contains('/'),
                    "bilibili" => url.host_str() == Some("space.bilibili.com"),
                    "instagram" => download_profiles::instagram_handle(path).is_some(),
                    "weibo" => download_profiles::weibo_profile_id(path).is_some(),
                    "xiaohongshu" => download_profiles::xhs_profile_id(path).is_some(),
                    "kuaishou" => matches!(path, "/explore" | "/foryou"),
                    _ => false,
                };
                if !channel {
                    return None;
                }
            }
            (
                "scan_channel",
                if matches!(platform.as_str(), "instagram" | "weibo" | "xiaohongshu") {
                    "Profile"
                } else {
                    "Channel"
                },
            )
        }
        "hashtag" => ("hashtag", "Hashtag"),
        "search" if !target.contains("://") => ("search", "Search"),
        "trending" => (
            "trending",
            match platform.as_str() {
                "youtube" => "Search",
                "tiktok" | "xiaohongshu" | "kuaishou" => "Explore",
                _ => "Trending",
            },
        ),
        _ => return None,
    };
    if platform == "other" {
        return None;
    }
    let query = if let Some(mut url) = url {
        url.set_query(None);
        url.set_fragment(None);
        url.into()
    } else if kind == "hashtag" {
        target.trim_start_matches('#').trim().to_owned()
    } else {
        target.to_owned()
    };
    Some((platform, run_type, action, query))
}

pub(super) fn source_url(base: &str, segments: &[&str]) -> AppResult<String> {
    let mut url = parse_web_url(base)?;
    url.path_segments_mut()
        .map_err(|_| "Đường dẫn nền tảng không hợp lệ.")?
        .pop_if_empty()
        .extend(segments.iter().copied());
    Ok(url.into())
}

fn channel_url(target: &str, platform: &str, content_type: &str) -> AppResult<String> {
    let mut url = match parse_web_url(target) {
        Ok(url) => url,
        Err(error) if target.contains("://") => return Err(error),
        Err(_) => {
            let handle = target.trim_start_matches('@');
            if handle.is_empty()
                || handle.len() > 160
                || !handle
                    .chars()
                    .all(|ch| ch.is_alphanumeric() || "._-".contains(ch))
            {
                return Err("Nhập URL kênh hoặc tên tài khoản hợp lệ.".into());
            }
            let address = match platform {
                "" | "youtube" if target.starts_with('@') => {
                    source_url("https://www.youtube.com/", &[target])?
                }
                "" | "youtube"
                    if target.starts_with("UC")
                        && target
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) =>
                {
                    source_url("https://www.youtube.com/channel/", &[target])?
                }
                "tiktok" => source_url("https://www.tiktok.com/", &[&format!("@{handle}")])?,
                "bilibili" if handle.bytes().all(|byte| byte.is_ascii_digit()) => {
                    source_url("https://space.bilibili.com/", &[handle])?
                }
                "weibo" if handle.bytes().all(|byte| byte.is_ascii_digit()) => {
                    source_url("https://weibo.com/u/", &[handle])?
                }
                _ => return Err("Nhập liên kết công khai của kênh hoặc hồ sơ.".into()),
            };
            parse_web_url(&address)?
        }
    };
    if detect_platform(url.as_str()) == "youtube" {
        let path = url.path().trim_end_matches('/');
        let segments = path.trim_start_matches('/').split('/').collect::<Vec<_>>();
        let root_parts = match segments.as_slice() {
            [handle, ..] if handle.starts_with('@') && handle.len() > 1 => 1,
            ["channel" | "c" | "user", name, ..] if !name.is_empty() => 2,
            _ => return Ok(url.into()),
        };
        let already_tab = segments
            .get(root_parts)
            .is_some_and(|part| matches!(*part, "videos" | "shorts" | "streams"));
        if !already_tab || content_type != "videos" {
            url.set_path(&format!(
                "/{}/{}",
                segments[..root_parts].join("/"),
                content_type
            ));
        }
    }
    Ok(url.into())
}

pub(super) fn catalog_videos(
    rows: Vec<Value>,
    cancel: &Cancellation,
) -> AppResult<Vec<CatalogVideo>> {
    if rows.is_empty() || rows.len() > 20_000 {
        return Err("Chọn từ 1 đến 20.000 mục video.".into());
    }
    let mut seen = HashSet::new();
    let mut videos = Vec::new();
    for row in rows {
        cancel.check()?;
        if row["directory"].as_bool() == Some(true) {
            continue;
        }
        let text = |key: &str| {
            row[key]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let number = |key| row[key].as_i64().filter(|&n| n >= 0);
        let url = parse_web_url(&text("webpage_url").ok_or("Mục quét thiếu URL.")?)?.to_string();
        let platform = detect_platform(&url);
        let kind = match platform.as_str() {
            "douyin" | "weibo" if row["topic"].as_bool() == Some(true) => "topic",
            "xiaohongshu" if row["catalog_kind"] == "note" => "note",
            "instagram" if row["catalog_kind"] == "story" => "story",
            _ => "video",
        };
        let external_id = text("id")
            .filter(|_| platform != "other")
            .unwrap_or_else(|| url.clone());
        if !seen.insert((platform.clone(), kind, external_id.clone())) {
            continue;
        }
        let published_at = row["timestamp"]
            .as_i64()
            .and_then(|timestamp| DateTime::<Utc>::from_timestamp(timestamp, 0))
            .map(|date| date.timestamp_millis())
            .or_else(|| {
                let date = published(&row)?.and_hms_opt(0, 0, 0)?;
                Local
                    .from_local_datetime(&date)
                    .earliest()
                    .map(|at| at.timestamp_millis())
            });
        videos.push(CatalogVideo {
            platform,
            kind,
            external_id,
            url,
            title: text("title"),
            author: text("uploader").or_else(|| text("channel")),
            thumbnail_url: text("thumbnail").filter(|url| parse_web_url(url).is_ok()),
            published_at,
            duration_ms: row["duration"]
                .as_f64()
                .filter(|value| value.is_finite() && *value >= 0.0)
                .map(|value| (value * 1000.0).round() as i64),
            views: number("view_count"),
            likes: number("like_count"),
            comments: number("comment_count"),
        });
    }
    if videos.is_empty() {
        return Err("Không có mục video để xử lý.".into());
    }
    Ok(videos)
}

pub(super) fn export_catalog(
    rows: Vec<Value>,
    path: &std::path::Path,
    cancel: &Cancellation,
) -> AppResult<usize> {
    let videos = catalog_videos(rows, cancel)?;
    let number = |value: Option<i64>| value.map_or_else(String::new, |n| n.to_string());
    let mut rows = vec![
        [
            "STT",
            "Tiêu đề",
            "Nền tảng",
            "Kênh / tác giả",
            "Ngày đăng",
            "Lượt xem",
            "Thích",
            "Bình luận",
            "Thời lượng",
            "Liên kết",
        ]
        .map(str::to_owned),
    ];
    for (index, video) in videos.into_iter().enumerate() {
        let duration = video.duration_ms.map_or_else(String::new, |ms| {
            let seconds = ms / 1000;
            format!(
                "{:02}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            )
        });
        let published = video
            .published_at
            .and_then(DateTime::<Utc>::from_timestamp_millis)
            .map_or_else(String::new, |at| {
                at.with_timezone(&Local).format("%d/%m/%Y").to_string()
            });
        rows.push([
            (index + 1).to_string(),
            video.title.unwrap_or_else(|| video.url.clone()),
            video.platform,
            video.author.unwrap_or_default(),
            published,
            number(video.views),
            number(video.likes),
            number(video.comments),
            duration,
            video.url,
        ]);
    }
    supermooo_workflows::tabular::write_named(path, &rows, "Video", cancel)?;
    Ok(rows.len() - 1)
}

impl Backend {
    async fn scan_source(
        &self,
        target: &str,
        options: &CatalogOptions,
        detailed: bool,
        cancel: &Cancellation,
    ) -> AppResult<Vec<Value>> {
        let platform = options.platform.as_str();
        let url = parse_web_url(target);
        let kind = scan_kind(options, target);
        let limit = options.limit.clamp(1, 200);
        let topic = options.category.trim();
        match kind {
            "video" | "channel" => {
                if kind == "channel" {
                    match &url {
                        Ok(url) => match detect_platform(url.as_str()).as_str() {
                            "instagram"
                                if download_profiles::instagram_handle(url.path()).is_some() =>
                            {
                                return download_profiles::instagram_profile(
                                    self,
                                    url.path(),
                                    limit,
                                    cancel,
                                )
                                .await;
                            }
                            "xiaohongshu" => {
                                if let Some(id) = download_profiles::xhs_profile_id(url.path()) {
                                    return download_profiles::xiaohongshu(
                                        self,
                                        XhsQuery::Profile {
                                            id,
                                            videos_only: false,
                                        },
                                        limit,
                                        cancel,
                                    )
                                    .await;
                                }
                            }
                            _ => {}
                        },
                        Err(_) if !target.contains("://") => match platform {
                            "instagram" => {
                                return download_profiles::instagram_profile(
                                    self, target, limit, cancel,
                                )
                                .await;
                            }
                            "xiaohongshu" => {
                                return download_profiles::xiaohongshu(
                                    self,
                                    XhsQuery::Profile {
                                        id: target,
                                        videos_only: false,
                                    },
                                    limit,
                                    cancel,
                                )
                                .await;
                            }
                            _ => {}
                        },
                        Err(_) => {}
                    }
                }
                let address = if kind == "video" {
                    url?.to_string()
                } else {
                    channel_url(target, platform, &options.content_type)?
                };
                let result = self
                    .downloader
                    .list_catalog(&address, limit, detailed, cancel)
                    .await;
                if result.is_err()
                    && !detailed
                    && kind == "video"
                    && parse_web_url(&address).is_ok_and(|url| is_profile_platform_post(&url))
                {
                    // Giữ link bài đơn trong bảng khi nguồn không trả được metadata.
                    cancel.check()?;
                    return Ok(vec![json!({"title":address, "webpage_url":address})]);
                }
                result
            }
            "hashtag" if url.is_ok() => {
                self.downloader
                    .list_catalog(url?.as_str(), limit, detailed, cancel)
                    .await
            }
            "hashtag" => {
                if target.contains("://") {
                    return Err("Liên kết hashtag không hợp lệ.".into());
                }
                let tag = target.trim_start_matches('#').trim();
                if tag.is_empty() || tag.len() > 300 || tag.chars().any(char::is_control) {
                    return Err("Nhập hashtag hợp lệ.".into());
                }
                if platform == "bilibili" {
                    return self
                        .search_download_catalog(platform, tag, detailed, options, cancel)
                        .await;
                }
                let tag = tag.replace(char::is_whitespace, "");
                let base = match platform {
                    "" | "tiktok" => {
                        if let Ok(videos) =
                            trend_providers::tiktok_keyword(self, &tag, limit, cancel).await
                            && !videos.is_empty()
                        {
                            return Ok(videos
                                .into_iter()
                                .take(limit)
                                .map(Video::into_catalog_row)
                                .collect());
                        }
                        cancel.check()?;
                        "https://www.tiktok.com/tag/"
                    }
                    "youtube" => "https://www.youtube.com/hashtag/",
                    "instagram" => "https://www.instagram.com/explore/tags/",
                    _ => return Err("Nền tảng này chưa hỗ trợ quét hashtag.".into()),
                };
                let address = source_url(base, &[&tag])?;
                self.downloader
                    .list_catalog(&address, limit, detailed, cancel)
                    .await
            }
            "search" => {
                if url.is_ok() || target.contains("://") {
                    return Err("Nhập từ khoá, hoặc chọn Tự động để quét URL.".into());
                }
                self.search_download_catalog(platform, target, detailed, options, cancel)
                    .await
            }
            "trending" => {
                let inferred;
                let platform = if platform.is_empty() {
                    if let Ok(url) = url {
                        inferred = detect_platform(url.as_str());
                        inferred.as_str()
                    } else {
                        ""
                    }
                } else {
                    platform
                };
                match platform {
                    "weibo" => download_profiles::weibo_trending(self, limit, cancel).await,
                    "kuaishou" => {
                        if !matches!(topic, "" | "all") {
                            return Err("Kuaishou chỉ hỗ trợ quét trang khám phá chung.".into());
                        }
                        self.downloader.list_catalog(KUAISHOU_FEED_URL, limit, detailed, cancel).await
                    }
                    "xiaohongshu" => {
                        download_profiles::xiaohongshu(
                            self,
                            XhsQuery::Trending(topic),
                            limit,
                            cancel,
                        )
                        .await
                    }
                    "youtube" if !target.is_empty() && !target.contains("://") => {
                        self.search_download_catalog(platform, target, detailed, options, cancel)
                            .await
                    }
                    "youtube" => Err("Nhập từ khoá để khám phá YouTube.".into()),
                    "tiktok" => {
                        self.discover_catalog(Source::TikTok, topic, "", limit, cancel)
                            .await
                    }
                    "bilibili" => {
                        self.discover_catalog(Source::Bilibili, topic, "", limit, cancel)
                            .await
                    }
                    "douyin" => {
                        let keyword = match topic {
                            "" | "all" => "",
                            key => DOUYIN_TOPICS
                                .iter()
                                .find_map(|(id, _, word)| (*id == key).then_some(*word))
                                .ok_or("Chuyên mục Douyin không hợp lệ.")?,
                        };
                        self.discover_catalog(Source::Douyin, "", keyword, limit, cancel)
                            .await
                    }
                    _ => Err("Chọn TikTok, Bilibili, Douyin, YouTube, Xiaohongshu, Weibo hoặc Kuaishou để khám phá.".into()),
                }
            }
            _ => Err("Kiểu quét không hợp lệ.".into()),
        }
    }

    async fn search_download_catalog(
        &self,
        platform: &str,
        target: &str,
        detailed: bool,
        options: &CatalogOptions,
        cancel: &Cancellation,
    ) -> AppResult<Vec<Value>> {
        let target = target.trim();
        let limit = options.limit.clamp(1, 200);
        let sort = options.sort.as_str();
        if target.is_empty() || target.len() > 1024 || target.chars().any(char::is_control) {
            return Err("Nhập từ khoá hợp lệ.".into());
        }
        match platform {
            "xiaohongshu" => {
                download_profiles::xiaohongshu(self, XhsQuery::Search(target), limit, cancel).await
            }
            "tiktok" => {
                let videos = trend_providers::tiktok_search(self, target, limit, cancel).await?;
                Ok(videos
                    .into_iter()
                    .take(limit)
                    .map(Video::into_catalog_row)
                    .collect())
            }
            "douyin" => {
                self.discover_catalog(Source::Douyin, "", target, limit, cancel)
                    .await
            }
            "bilibili" => {
                let order = match sort {
                    "latest" => "pubdate",
                    "popular" => "click",
                    _ => "totalrank",
                };
                if let Ok(videos) =
                    trend_providers::bilibili_search(self, target, order, limit, cancel).await
                    && !videos.is_empty()
                {
                    return Ok(videos
                        .into_iter()
                        .take(limit)
                        .map(Video::into_catalog_row)
                        .collect());
                }
                cancel.check()?;
                self.downloader
                    .search_catalog(platform, target, limit, detailed, cancel)
                    .await
            }
            "" | "youtube" => {
                if let Ok(rows) = super::viral_backend::sources::youtube_catalog_search(
                    self, target, sort, limit, cancel,
                )
                .await
                    && !rows.is_empty()
                {
                    return Ok(rows);
                }
                cancel.check()?;
                // Các bộ lọc sắp xếp của trang tìm kiếm YouTube giữ loại kết quả là video.
                if let Some(filter) = match sort {
                    "latest" => Some("CAISAhAB"),
                    "popular" => Some("CAMSAhAB"),
                    _ => None,
                } {
                    let mut url = parse_web_url("https://www.youtube.com/results")?;
                    url.query_pairs_mut()
                        .extend_pairs([("search_query", target), ("sp", filter)]);
                    return self
                        .downloader
                        .list_catalog(url.as_str(), limit, detailed, cancel)
                        .await;
                }
                self.downloader
                    .search_catalog("youtube", target, limit, detailed, cancel)
                    .await
            }
            _ => Err("Nền tảng này chưa hỗ trợ tìm kiếm theo từ khoá.".into()),
        }
    }

    async fn discover_catalog(
        &self,
        source: Source,
        topic: &str,
        keyword: &str,
        limit: usize,
        cancel: &Cancellation,
    ) -> AppResult<Vec<Value>> {
        let mut query = Query {
            source,
            mode: if source == Source::Douyin {
                Mode::Hashtags
            } else {
                Mode::Videos
            },
            topic: topic.into(),
            keyword: keyword.into(),
            limit,
            ..Default::default()
        };
        query.validate()?;
        let report = trend_providers::fetch(self, &query, cancel).await?;
        if source == Source::Douyin {
            return Ok(report
                .hashtags
                .into_iter()
                .map(|tag| {
                    json!({"id": tag.name, "title":format!("#{} {}", tag.rank, tag.name),
                    "webpage_url":tag.url,"view_count":tag.views,"topic":true})
                })
                .collect());
        }
        Ok(report
            .videos
            .into_iter()
            .map(Video::into_catalog_row)
            .collect())
    }

    pub(super) async fn download_scan(
        &self,
        input: &str,
        options: &CatalogOptions,
        cancel: &Cancellation,
    ) -> AppResult<DownloadScanResult> {
        let from = date(&options.date_from)?;
        let to = date(&options.date_to)?;
        if from.zip(to).is_some_and(|(from, to)| from > to) {
            return Err("Ngày bắt đầu phải trước hoặc bằng ngày kết thúc.".into());
        }
        let sort = options.sort.as_str();
        if !matches!(sort, "default" | "latest" | "oldest" | "popular") {
            return Err("Kiểu sắp xếp không hợp lệ.".into());
        }
        if !matches!(
            options.kind.as_str(),
            "auto" | "video" | "channel" | "search" | "hashtag" | "trending"
        ) {
            return Err("Kiểu quét không hợp lệ.".into());
        }
        if !matches!(
            options.content_type.as_str(),
            "videos" | "shorts" | "streams"
        ) {
            return Err("Loại nội dung YouTube không hợp lệ.".into());
        }
        let detailed = from.is_some() || to.is_some() || sort != "default";
        let mut inputs = HashSet::new();
        let mut sources: Vec<_> = input
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && inputs.insert(*line))
            .take(MAX_URLS + 1)
            .collect();
        if options.kind == "trending" {
            sources = vec![sources.first().copied().unwrap_or_default()];
        } else if sources.is_empty() || sources.len() > MAX_URLS {
            return Err(format!("Nhập từ 1 đến {MAX_URLS} dòng URL hoặc từ khóa.").into());
        }
        let within_dates = |row: &Value| {
            if row["directory"].as_bool() == Some(true)
                || row["topic"].as_bool() == Some(true)
                || (from.is_none() && to.is_none())
            {
                return true;
            }
            published(row).is_some_and(|day| {
                from.is_none_or(|from| day >= from) && to.is_none_or(|to| day <= to)
            })
        };
        let mut rows = Vec::new();
        let mut errors = Vec::new();
        let filters_json = serde_json::to_string(&json!({
            "date_from": from.map(|day| day.to_string()).unwrap_or_default(),
            "date_to": to.map(|day| day.to_string()).unwrap_or_default(),
            "sort_by": sort, "category": options.category, "content_type":options.content_type,
        }))?;
        for (index, source) in sources.into_iter().enumerate() {
            if cancel.is_cancelled() {
                break;
            }
            let started_at = now_ms();
            let result = self
                .scan_source(source, options, detailed, cancel)
                .await
                .map(|mut items| {
                    items.retain(within_dates);
                    sort_scan_rows(&mut items, sort);
                    items
                });
            if let Some((platform, run_type, action, target)) = archive_source(options, source) {
                let store = Store(self.database.clone());
                let filters_json = filters_json.clone();
                let result_for_archive = match &result {
                    Ok(rows) => {
                        let rows: Vec<_> = rows
                            .iter()
                            .filter(|row| row["directory"].as_bool() != Some(true))
                            .cloned()
                            .collect();
                        if rows.is_empty() {
                            Ok(Vec::new())
                        } else {
                            catalog_videos(rows, &Cancellation::default())
                        }
                    }
                    Err(_) => Ok(Vec::new()),
                };
                let error = result.as_ref().err().map(ToString::to_string);
                let cancelled = error.is_some() && cancel.is_cancelled();
                let archived = tokio::task::spawn_blocking(move || {
                    let items = result_for_archive?;
                    let outcome = if cancelled {
                        CatalogRunResult::Cancelled
                    } else if let Some(error) = &error {
                        CatalogRunResult::Failed(error)
                    } else {
                        CatalogRunResult::Finished(&items)
                    };
                    store.record_catalog_run(
                        CatalogRun {
                            platform: &platform,
                            run_type,
                            action,
                            target: &target,
                            filters_json: &filters_json,
                            started_at,
                        },
                        outcome,
                    )
                })
                .await?;
                if let Err(error) = archived
                    && errors.len() < 5
                {
                    errors.push(format!(
                        "Nguồn {} – Không lưu được lượt quét: {error}",
                        index + 1
                    ));
                }
            }
            match result {
                Ok(items) => rows.extend(items),
                Err(_) if cancel.is_cancelled() => break,
                Err(error) if errors.len() < 5 => {
                    errors.push(format!("Nguồn {} – {error}", index + 1))
                }
                Err(_) => {}
            }
        }
        let mut seen = HashSet::new();
        rows.retain(|row| {
            row["webpage_url"]
                .as_str()
                .is_some_and(|url| seen.insert(url.to_owned()))
        });
        sort_scan_rows(&mut rows, sort);
        Ok(DownloadScanResult {
            rows,
            errors,
            cancelled: cancel.is_cancelled(),
        })
    }

    pub(super) fn enqueue_downloads(
        &self,
        urls: Vec<String>,
        request: MediaRequest,
    ) -> AppResult<Vec<String>> {
        let mut seen = HashSet::new();
        let mut jobs = Vec::new();
        for url in urls
            .iter()
            .map(|url| url.trim())
            .filter(|url| !url.is_empty())
        {
            let url = parse_web_url(url)?.to_string();
            if !seen.insert(url.clone()) {
                continue;
            }
            if jobs.len() == MAX_URLS {
                return Err(format!("Tối đa {MAX_URLS} liên kết mỗi lần.").into());
            }
            let request = MediaRequest {
                action: Action::Download,
                url,
                ..request.clone()
            };
            jobs.push((
                platform::new_id()?,
                JobRequest {
                    job_type: Self::media_job_type().into(),
                    title: Action::Download.label().into(),
                    payload: serde_json::to_value(request)?,
                    lane: JobLane::Network,
                    priority: priority::NORMAL,
                    max_attempts: 1,
                    not_before: None,
                    parent_id: None,
                    owner: Some("screen:S09".into()),
                },
            ));
        }
        if jobs.is_empty() {
            return Err("Danh sách liên kết đang trống.".into());
        }
        self.queue.enqueue_group_transactional(|| {
            let mut database = self.database.open()?;
            let tx = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for (id, request) in &jobs {
                JobRepository::insert_on(&tx, id, request)?;
            }
            tx.commit()?;
            let ids: Vec<_> = jobs.into_iter().map(|(id, _)| id).collect();
            Ok((ids.clone(), ids))
        })
    }
}

fn sort_scan_rows(rows: &mut [Value], sort: &str) {
    match sort {
        "latest" => rows.sort_by_cached_key(|row| Reverse(published(row))),
        "oldest" => rows.sort_by_cached_key(|row| {
            let date = published(row);
            (date.is_none(), date)
        }),
        "popular" => rows.sort_by_cached_key(|row| Reverse(row["view_count"].as_u64())),
        _ => {}
    }
}
