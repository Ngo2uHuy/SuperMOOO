use super::{
    Backend, CHINA_VIDEO, CHINA_WORDS, Client, Credentials, Hashtag, Period, Query as ViralQuery,
    Source, SourceData, Video, bilibili_result, bilibili_video, douyin, note, number,
    parse_web_url, path_link, record_quota, records, secret, tally, text, tiktok_hashtags,
    tiktok_videos, timestamp, youtube, youtube_id, youtube_video,
};
use crate::backend::platform_trends::{Creator, Mode, Query, Report, tiktok_video_region};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    time::Duration,
};
use supermooo_core::AppResult;
use supermooo_data::secrets::SecretStore;
use supermooo_infrastructure::{
    cancellation::Cancellation,
    network::{account_route::read_json, router::GlobalHttp},
};
use supermooo_publishing::{
    http::{PlatformError, request_json},
    oauth_provider::{META_API, OAuthProvider},
};

pub(in crate::backend) async fn fetch(
    backend: &Backend,
    query: &Query,
    cancel: &Cancellation,
) -> AppResult<Report> {
    let mut report = Report {
        query: query.clone(),
        fetched_at: Utc::now(),
        source_label: String::new(),
        videos: Vec::new(),
        hashtags: Vec::new(),
        creators: Vec::new(),
        notes: Vec::new(),
        from_cache: false,
    };
    if query.mode == Mode::HashtagVideos {
        report.source_label = hashtag_videos(backend, query, cancel, &mut report).await?;
        return Ok(report);
    }
    let credentials = Credentials::load(backend, query.source)?;
    let route = backend.network.acquire(cancel).await?;
    let client = credentials.client(&route, cancel);
    let mut data = match query.source {
        Source::YouTube => {
            let category = (!query.topic.is_empty()).then_some(query.topic.as_str());
            if let Some(period) = query.period {
                let input = ViralQuery {
                    period,
                    region: query.region.clone(),
                    platforms: vec![Source::YouTube],
                    limit: 50,
                    include_music: false,
                    include_searches: false,
                    from: query.from,
                    to: query.to,
                    refresh: query.refresh,
                };
                report.source_label = format!("YouTube Data API · search.list · {}", period.key());
                youtube(
                    backend,
                    &client,
                    &input,
                    input.window(Utc::now())?,
                    category,
                )
                .await?
            } else {
                report.source_label = "YouTube Data API · Bảng thịnh hành".into();
                let limit = if query.mode == Mode::Videos && query.keyword.is_empty() {
                    query.limit
                } else {
                    200
                };
                SourceData {
                    videos: youtube_popular(backend, &client, query, limit).await?,
                    ..Default::default()
                }
            }
        }
        Source::TikTok => {
            report.source_label = "TikTok Creative Center".into();
            let days = if query.period == Some(Period::Month) {
                30
            } else {
                7
            };
            let mut data = SourceData::default();
            let allow_feed = query.period.is_none() && query.topic.is_empty();
            let limit = if query.mode == Mode::Creators {
                (query.limit * 2).clamp(40, 100)
            } else {
                query.limit
            };
            if query.mode == Mode::Hashtags {
                data.hashtags = tiktok_hashtags(
                    &client,
                    &query.region,
                    days,
                    query.topic.parse().ok(),
                    limit,
                )
                .await?;
            } else if tiktok_video_region(&query.region) {
                let label = (!query.topic.is_empty()).then_some(query.topic.as_str());
                match tiktok_videos(&client, &query.region, label, limit).await {
                    Ok(videos) => data.videos = videos,
                    Err(error) if allow_feed => {
                        cancel.check()?;
                        data.notes
                            .push(note("TikTok Creative Center", &error.to_string(), true));
                    }
                    Err(error) => return Err(error),
                }
            }
            if data.videos.len() + data.hashtags.len() < limit && allow_feed {
                let from_creative_center = !data.videos.is_empty() || !data.hashtags.is_empty();
                match tiktok_feed(&client, &query.region, limit).await {
                    Ok(feed) => {
                        data.videos.extend(feed);
                        if from_creative_center {
                            report.source_label.push_str(" · feed đề xuất TikWM");
                        } else {
                            report.source_label = "Feed đề xuất TikWM".into();
                        }
                    }
                    Err(error) if !data.videos.is_empty() || !data.hashtags.is_empty() => {
                        cancel.check()?;
                        data.notes.push(note("TikWM", &error.to_string(), true));
                    }
                    Err(error) => return Err(error),
                }
            }
            if data.videos.is_empty() && data.hashtags.is_empty() {
                return Err("TikTok không trả mục nào cho bộ lọc này.".into());
            }
            if data.videos.len() + data.hashtags.len() < limit && client.cookie.is_none() {
                data.notes.push(note("TikTok", "Creative Center giới hạn số mục cho khách. Có thể dùng cookie đã lưu ở Cài đặt → Nền tảng.", false));
            }
            data
        }
        Source::Bilibili => {
            let mut data = SourceData::default();
            if query.mode == Mode::Hashtags {
                report.source_label = "Từ khóa hot Bilibili".into();
                bilibili_result(
                    client
                        .read(
                            CHINA_WORDS,
                            Source::Bilibili,
                            "https://www.bilibili.com/",
                            None,
                        )
                        .await?,
                    false,
                    &mut data,
                )?;
            } else {
                report.source_label = "Bảng xếp hạng Bilibili".into();
                let mut url = parse_web_url(CHINA_VIDEO)?;
                url.query_pairs_mut()
                    .clear()
                    .append_pair(
                        "rid",
                        if query.topic.is_empty() {
                            "0"
                        } else {
                            &query.topic
                        },
                    )
                    .append_pair("type", "all");
                let body = client
                    .read(
                        url.as_str(),
                        Source::Bilibili,
                        "https://www.bilibili.com/",
                        None,
                    )
                    .await?;
                bilibili_ok(&body)?;
                data.videos = records(&body["data"]["list"], "Bảng xếp hạng Bilibili")?
                    .iter()
                    .filter_map(bilibili_video)
                    .collect();
                if data.videos.is_empty() {
                    return Err("Bảng xếp hạng Bilibili rỗng.".into());
                }
            }
            data
        }
        Source::Douyin => {
            report.source_label = "Bảng nổi bật Douyin".into();
            douyin(&client).await?
        }
        _ => return Err("Nền tảng không cung cấp bảng xu hướng này.".into()),
    };
    dedup(&mut data.videos);
    let needle = query.keyword.to_lowercase();
    if query.mode == Mode::Hashtags {
        if query.source == Source::YouTube {
            data.hashtags.clear();
        }
        if matches!(query.source, Source::YouTube | Source::TikTok) {
            let mut known: HashSet<_> = data
                .hashtags
                .iter()
                .map(|row| row.name.to_lowercase())
                .collect();
            let base = if query.source == Source::YouTube {
                "https://www.youtube.com/hashtag/"
            } else {
                "https://www.tiktok.com/tag/"
            };
            for (name, count) in tally(&data.videos, false) {
                if known.insert(name.to_lowercase()) {
                    let rank = data.hashtags.len() + 1;
                    data.hashtags.push(Hashtag {
                        platform: query.source,
                        url: path_link(base, &name.replace(' ', ""))?,
                        name,
                        rank,
                        posts: Some(count.count as i64),
                        views: Some(count.views),
                        trend: None,
                    });
                }
            }
        }
        report.hashtags = data
            .hashtags
            .into_iter()
            .filter(|tag| tag.name.to_lowercase().contains(&needle))
            .take(query.limit)
            .collect();
    } else {
        data.videos
            .retain(|video| video.title.to_lowercase().contains(&needle));
        if query.mode == Mode::Creators {
            report.creators = aggregate(&data.videos, query.limit);
            followers(backend, &client, query.source, &mut report.creators).await?;
        } else {
            data.videos.truncate(query.limit);
            report.videos = data.videos;
        }
    }
    report.notes = data.notes;
    report.fetched_at = Utc::now();
    Ok(report)
}

fn dedup(videos: &mut Vec<Video>) {
    let mut seen = HashSet::new();
    videos.retain(|video| seen.insert(video.id.clone()));
}

async fn youtube_popular(
    backend: &Backend,
    client: &Client<'_>,
    query: &Query,
    limit: usize,
) -> AppResult<Vec<Video>> {
    let mut videos = Vec::new();
    let mut token = None;
    let mut seen = HashSet::new();
    for _ in 0..limit.div_ceil(50) {
        let mut url = parse_web_url("https://www.googleapis.com/youtube/v3/videos")?;
        {
            let mut params = url.query_pairs_mut();
            params
                .append_pair("part", "snippet,statistics,contentDetails")
                .append_pair("chart", "mostPopular")
                .append_pair("regionCode", &query.region)
                .append_pair("maxResults", &(limit - videos.len()).min(50).to_string());
            if !query.topic.is_empty() {
                params.append_pair("videoCategoryId", &query.topic);
            }
            if let Some(token) = token.as_deref() {
                params.append_pair("pageToken", token);
            }
        }
        let data = client.read(url.as_str(), Source::YouTube, "", None).await?;
        record_quota(backend, "videos", 1)?;
        videos.extend(
            records(&data["items"], "YouTube videos.list")?
                .iter()
                .filter_map(youtube_video),
        );
        token = text(&data["nextPageToken"]).filter(|token| seen.insert(token.clone()));
        if token.is_none() || videos.len() >= limit {
            break;
        }
    }
    if videos.is_empty() {
        return Err("YouTube không có bảng thịnh hành cho khu vực hoặc chủ đề này.".into());
    }
    Ok(videos)
}

fn aggregate(videos: &[Video], limit: usize) -> Vec<Creator> {
    let mut groups = HashMap::<&str, Creator>::new();
    for video in videos {
        let id = video.author_id.as_deref().unwrap_or(&video.author);
        if id.is_empty() {
            continue;
        }
        let item = groups.entry(id).or_insert_with(|| Creator {
            id: id.into(),
            name: if video.author.is_empty() {
                id.into()
            } else {
                video.author.clone()
            },
            url: video
                .author_id
                .as_deref()
                .and_then(|id| channel_link(video.platform, id)),
            followers: video.author_followers,
            videos: 0,
            total_views: 0,
        });
        item.videos += 1;
        item.total_views = item.total_views.saturating_add(video.views.unwrap_or(0));
        item.followers = item.followers.max(video.author_followers);
    }
    let mut creators: Vec<_> = groups.into_values().collect();
    creators.sort_by(|a, b| {
        (Reverse(a.videos), Reverse(a.total_views), &a.id).cmp(&(
            Reverse(b.videos),
            Reverse(b.total_views),
            &b.id,
        ))
    });
    creators.truncate(limit);
    creators
}

fn channel_link(source: Source, id: &str) -> Option<String> {
    let safe = |ch: u8| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'.');
    if id.is_empty() || !id.bytes().all(safe) {
        return None;
    }
    match source {
        Source::YouTube if id.starts_with("UC") => {
            Some(format!("https://www.youtube.com/channel/{id}"))
        }
        Source::TikTok => Some(format!("https://www.tiktok.com/@{id}")),
        Source::Bilibili if id.bytes().all(|byte| byte.is_ascii_digit()) => {
            Some(format!("https://space.bilibili.com/{id}"))
        }
        _ => None,
    }
}

async fn followers(
    backend: &Backend,
    client: &Client<'_>,
    source: Source,
    creators: &mut [Creator],
) -> AppResult<()> {
    match source {
        Source::YouTube => {
            for group in creators.chunks_mut(50) {
                let ids = group
                    .iter()
                    .filter(|creator| creator.url.is_some())
                    .map(|creator| creator.id.as_str())
                    .collect::<Vec<_>>()
                    .join(",");
                if ids.is_empty() {
                    continue;
                }
                let mut url = parse_web_url("https://www.googleapis.com/youtube/v3/channels")?;
                url.query_pairs_mut()
                    .append_pair("part", "statistics")
                    .append_pair("id", &ids);
                let reply = client.read(url.as_str(), source, "", None).await?;
                record_quota(backend, "channels", 1)?;
                for item in records(&reply["items"], "YouTube channels.list")? {
                    if let Some(id) = item["id"].as_str()
                        && item["statistics"]["hiddenSubscriberCount"].as_bool() != Some(true)
                        && let Some(creator) = group.iter_mut().find(|row| row.id == id)
                    {
                        creator.followers = number(&item["statistics"]["subscriberCount"]);
                    }
                }
            }
        }
        Source::Bilibili => {
            for creator in creators
                .iter_mut()
                .take(30)
                .filter(|creator| creator.url.is_some())
            {
                let mut url = parse_web_url("https://api.bilibili.com/x/relation/stat")?;
                url.query_pairs_mut().append_pair("vmid", &creator.id);
                match client
                    .read(url.as_str(), source, "https://www.bilibili.com/", None)
                    .await
                {
                    Ok(value) => creator.followers = number(&value["data"]["follower"]),
                    Err(_) => client.cancel.check()?,
                }
            }
        }
        _ => {}
    }
    Ok(())
}

async fn hashtag_videos(
    backend: &Backend,
    query: &Query,
    cancel: &Cancellation,
    report: &mut Report,
) -> AppResult<String> {
    let tag: String = query
        .keyword
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    let (mut videos, source) = match query.source {
        Source::Instagram => {
            report.notes.push(note(
                "Instagram",
                "Graph API không trả tên người đăng và lượt xem.",
                false,
            ));
            (
                instagram(backend, &tag, query.limit, cancel).await?,
                "Instagram Graph API · top_media",
            )
        }
        Source::YouTube => {
            let url = path_link("https://www.youtube.com/hashtag/", &tag)?;
            let mut videos = tool_videos(backend, query, &url, false, cancel).await?;
            match youtube_hashtag_details(backend, &mut videos, cancel).await {
                Ok(()) => {}
                Err(error) => {
                    cancel.check()?;
                    report.notes.push(note(
                        "YouTube",
                        &format!("Chưa bổ sung thích, bình luận và ngày đăng từ Data API: {error}"),
                        false,
                    ));
                }
            }
            (videos, "YouTube · Trang hashtag qua yt-dlp")
        }
        Source::Bilibili => {
            match bilibili_search(backend, &query.keyword, "click", query.limit, cancel).await {
                Ok(videos) if !videos.is_empty() => (videos, "Bilibili · Tìm kiếm theo lượt xem"),
                Ok(_) | Err(_) => {
                    cancel.check()?;
                    let mut videos =
                        tool_videos(backend, query, &query.keyword, true, cancel).await?;
                    videos.sort_by_key(|video| Reverse(video.views));
                    (videos, "Bilibili · Tìm kiếm qua yt-dlp")
                }
            }
        }
        Source::TikTok => match tiktok_keyword(backend, &tag, query.limit, cancel).await {
            Ok(videos) if !videos.is_empty() => (videos, "TikTok · TikWM"),
            Ok(_) | Err(_) => {
                cancel.check()?;
                let url = path_link("https://www.tiktok.com/tag/", &tag)?;
                (
                    tool_videos(backend, query, &url, false, cancel).await?,
                    "TikTok · Trang hashtag qua yt-dlp",
                )
            }
        },
        _ => return Err("Nền tảng không cung cấp video theo hashtag.".into()),
    };
    dedup(&mut videos);
    videos.truncate(query.limit);
    if videos.is_empty() {
        return Err("Nguồn không trả video hoặc bài viết cho từ khóa này.".into());
    }
    report.videos = videos;
    report.fetched_at = Utc::now();
    Ok(source.into())
}

async fn tool_videos(
    backend: &Backend,
    query: &Query,
    target: &str,
    search: bool,
    cancel: &Cancellation,
) -> AppResult<Vec<Video>> {
    let rows = if search {
        backend
            .downloader
            .search_catalog(query.source.id(), target, query.limit, true, cancel)
            .await?
    } else {
        backend
            .downloader
            .list_catalog(target, query.limit, false, cancel)
            .await?
    };
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let id = text(&row["id"])?;
            let url = parse_web_url(row["webpage_url"].as_str()?).ok()?;
            let domain = match query.source {
                Source::YouTube => "youtube.com",
                Source::TikTok => "tiktok.com",
                Source::Bilibili => "bilibili.com",
                _ => return None,
            };
            let host = url.host_str()?;
            if host != domain
                && !host
                    .strip_suffix(domain)
                    .is_some_and(|prefix| prefix.ends_with('.'))
                && !(query.source == Source::YouTube && host == "youtu.be")
            {
                return None;
            }
            Some(Video {
                platform: query.source,
                title: text(&row["title"]).unwrap_or_else(|| id.clone()),
                id,
                description: String::new(),
                author: text(&row["uploader"])
                    .or_else(|| text(&row["channel"]))
                    .unwrap_or_default(),
                author_id: text(&row["channel_id"]),
                author_followers: None,
                url: url.into(),
                published_at: timestamp(&row["timestamp"]),
                views: number(&row["view_count"]),
                likes: number(&row["like_count"]),
                comments: number(&row["comment_count"]),
                engagement: None,
                tags: Vec::new(),
            })
        })
        .collect())
}

async fn youtube_hashtag_details(
    backend: &Backend,
    videos: &mut [Video],
    cancel: &Cancellation,
) -> AppResult<()> {
    let credentials = Credentials::load(backend, Source::YouTube)?;
    let route = backend.network.acquire(cancel).await?;
    let client = credentials.client(&route, cancel);
    for chunk in videos.chunks_mut(50) {
        let ids = chunk
            .iter()
            .map(|video| video.id.as_str())
            .filter(|id| youtube_id(id))
            .collect::<Vec<_>>()
            .join(",");
        if ids.is_empty() {
            continue;
        }
        let mut url = parse_web_url("https://www.googleapis.com/youtube/v3/videos")?;
        url.query_pairs_mut()
            .append_pair("part", "snippet,statistics,contentDetails")
            .append_pair("id", &ids);
        let result = client.read(url.as_str(), Source::YouTube, "", None).await?;
        record_quota(backend, "videos", 1)?;
        for video in records(&result["items"], "YouTube videos.list")?
            .iter()
            .filter_map(youtube_video)
        {
            if let Some(row) = chunk.iter_mut().find(|item| item.id == video.id) {
                *row = video;
            }
        }
    }
    Ok(())
}

fn bilibili_ok(body: &Value) -> AppResult<()> {
    match number(&body["code"]) {
        Some(code) if code != 0 => Err(format!("Bilibili từ chối yêu cầu (mã {code}).").into()),
        _ => Ok(()),
    }
}

pub(in crate::backend) async fn bilibili_search(
    backend: &Backend,
    keyword: &str,
    order: &str,
    limit: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<Video>> {
    let creds = Credentials::load(backend, Source::Bilibili)?;
    let route = backend.network.acquire(cancel).await?;
    let client = creds.client(&route, cancel);
    let mut videos = Vec::new();
    for page in 1..=4 {
        let mut url = parse_web_url("https://api.bilibili.com/x/web-interface/search/type")?;
        url.query_pairs_mut()
            .append_pair("search_type", "video")
            .append_pair("keyword", keyword)
            .append_pair("order", order)
            .append_pair("page", &page.to_string())
            .append_pair("page_size", "50");
        let data = match client
            .read(
                url.as_str(),
                Source::Bilibili,
                "https://www.bilibili.com/",
                None,
            )
            .await
            .and_then(|data| {
                bilibili_ok(&data)?;
                Ok(data)
            }) {
            Ok(data) => data,
            Err(_) if !videos.is_empty() => {
                cancel.check()?;
                break;
            }
            Err(error) => return Err(error),
        };
        let Some(results) = data["data"]["result"].as_array() else {
            break;
        };
        if results.is_empty() {
            break;
        }
        videos.extend(results.iter().filter_map(bilibili_video).map(|mut video| {
            video.title = video
                .title
                .replace("<em class=\"keyword\">", "")
                .replace("</em>", "");
            video
        }));
        dedup(&mut videos);
        if videos.len() >= limit {
            break;
        }
    }
    Ok(videos)
}

pub(super) async fn tikwm(
    route: &GlobalHttp,
    cancel: &Cancellation,
    path: &str,
    parameters: &[(&str, &str)],
) -> AppResult<Value> {
    let mut url = parse_web_url(&format!("https://www.tikwm.com/api/{path}"))?;
    url.query_pairs_mut().extend_pairs(parameters);
    let request = route.client.get(url).timeout(Duration::from_secs(15));
    let data = route
        .run(read_json(request, super::MAX_BODY, cancel), cancel)
        .await?;
    if number(&data["code"]) != Some(0) {
        return Err("TikWM không trả dữ liệu TikTok.".into());
    }
    Ok(data["data"].clone())
}

fn tiktok_rows(data: &Value) -> Vec<Video> {
    data.as_array()
        .or_else(|| {
            ["videos", "items", "list"]
                .into_iter()
                .find_map(|key| data[key].as_array())
        })
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let id = ["video_id", "id", "aweme_id"]
                .into_iter()
                .find_map(|key| text(&item[key]))
                .filter(|id| id.bytes().all(|byte| byte.is_ascii_digit()))?;
            let handle = text(&item["author"]["unique_id"])
                .or_else(|| text(&item["author"]["uniqueId"]))
                .filter(|id| channel_link(Source::TikTok, id).is_some());
            let caption = text(&item["title"]).or_else(|| text(&item["desc"]));
            let url = handle.as_ref().map_or_else(
                || format!("https://www.tiktok.com/video/{id}"),
                |handle| format!("https://www.tiktok.com/@{handle}/video/{id}"),
            );
            Some(Video {
                platform: Source::TikTok,
                title: caption
                    .clone()
                    .unwrap_or_else(|| format!("TikTok video {id}")),
                description: caption.unwrap_or_default(),
                author: text(&item["author"]["nickname"])
                    .or_else(|| handle.clone())
                    .unwrap_or_default(),
                author_id: handle,
                author_followers: number(&item["author"]["follower_count"]),
                url,
                id,
                published_at: timestamp(&item["create_time"]),
                views: number(&item["play_count"]),
                likes: number(&item["digg_count"]),
                comments: number(&item["comment_count"]),
                engagement: None,
                tags: Vec::new(),
            })
        })
        .collect()
}

async fn tiktok_feed(client: &Client<'_>, region: &str, limit: usize) -> AppResult<Vec<Video>> {
    let mut videos = Vec::new();
    let mut misses = 0;
    for attempt in 0..(limit / 8 + 3).min(8) {
        if attempt > 0 {
            tikwm_pause(client.cancel, 1500).await?;
        }
        let count = (limit - videos.len()).min(30).to_string();
        let result = tikwm(
            client.route,
            client.cancel,
            "feed/list",
            &[("region", region), ("count", &count), ("cursor", "0")],
        )
        .await;
        let before = videos.len();
        if let Ok(data) = result {
            videos.extend(tiktok_rows(&data));
            dedup(&mut videos);
        } else {
            client.cancel.check()?;
        }
        if videos.len() == before {
            misses += 1;
        }
        if videos.len() >= limit || misses >= 3 {
            break;
        }
    }
    if videos.is_empty() {
        return Err("Feed TikWM không phản hồi hoặc không có video cho khu vực này.".into());
    }
    Ok(videos)
}

async fn tikwm_pause(cancel: &Cancellation, milliseconds: u64) -> AppResult<()> {
    tokio::select! {biased; _=cancel.cancelled()=>Err(supermooo_infrastructure::cancellation::Cancelled.into()), _=tokio::time::sleep(Duration::from_millis(milliseconds))=>Ok(())}
}

pub(in crate::backend) async fn tiktok_keyword(
    backend: &Backend,
    tag: &str,
    limit: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<Video>> {
    let route = backend.network.acquire(cancel).await?;
    if let Ok(challenge) = tikwm(&route, cancel, "challenge/info", &[("challenge_name", tag)]).await
        && let Some(id) = text(&challenge["id"])
    {
        let mut cursor = "0".to_owned();
        let mut rows = Vec::new();
        for _ in 0..10 {
            tikwm_pause(cancel, 1200).await?;
            let count = (limit - rows.len()).min(30).to_string();
            let Ok(data) = tikwm(
                &route,
                cancel,
                "challenge/posts",
                &[
                    ("challenge_id", &id),
                    ("count", &count),
                    ("cursor", &cursor),
                ],
            )
            .await
            else {
                cancel.check()?;
                break;
            };
            let before = rows.len();
            rows.extend(tiktok_rows(&data));
            dedup(&mut rows);
            if rows.len() >= limit || rows.len() == before || !super::flag(&data["hasMore"]) {
                break;
            }
            let Some(next) = text(&data["cursor"]).filter(|next| *next != cursor) else {
                break;
            };
            cursor = next;
        }
        if !rows.is_empty() {
            return Ok(rows);
        }
    }
    cancel.check()?;
    tiktok_search_with_route(&route, tag, limit, cancel).await
}

pub(in crate::backend) async fn tiktok_search(
    backend: &Backend,
    keyword: &str,
    limit: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<Video>> {
    let route = backend.network.acquire(cancel).await?;
    tiktok_search_with_route(&route, keyword, limit, cancel).await
}

async fn tiktok_search_with_route(
    route: &GlobalHttp,
    keyword: &str,
    limit: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<Video>> {
    tikwm_pause(cancel, 1200).await?;
    Ok(tiktok_rows(
        &tikwm(
            route,
            cancel,
            "feed/search",
            &[
                ("keywords", keyword),
                ("count", &limit.min(50).to_string()),
                ("cursor", "0"),
            ],
        )
        .await?,
    ))
}

async fn graph(
    route: &GlobalHttp,
    cancel: &Cancellation,
    token: &str,
    path: &str,
    parameters: &[(&str, &str)],
) -> AppResult<Value> {
    let mut url = parse_web_url(&format!("{META_API}/{path}"))?;
    url.query_pairs_mut().extend_pairs(parameters);
    let request = route
        .client
        .get(url)
        .bearer_auth(token)
        .timeout(Duration::from_secs(15));
    route
        .run(
            request_json(request, OAuthProvider::Meta, 2 * 1024 * 1024, cancel, None),
            cancel,
        )
        .await
}

fn graph_id(node: &Value) -> Option<&str> {
    node.as_str()
        .filter(|id| (5..=25).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit()))
}

async fn instagram(
    backend: &Backend,
    tag: &str,
    limit: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<Video>> {
    let store = SecretStore::new(backend.database.clone());
    let token = match secret(&store, "platform:instagram", "token")? {
        Some(token) => Some(token),
        None => secret(&store, "platform:meta", "token")?,
    }
    .ok_or("Chưa lưu Meta access token hoặc Instagram access token ở Cài đặt → Nền tảng.")?;
    let token = token.as_str()?.trim();
    let route = backend.network.acquire(cancel).await?;
    let me = match graph(
        &route,
        cancel,
        token,
        "me",
        &[("fields", "id,instagram_business_account")],
    )
    .await
    {
        Ok(value) => value,
        Err(error)
            if error
                .downcast_ref::<PlatformError>()
                .is_some_and(|error| error.status == Some(400)) =>
        {
            Value::Null
        }
        Err(error) => return Err(error),
    };
    let pages;
    let user = if let Some(id) = graph_id(&me["instagram_business_account"]["id"]) {
        id
    } else {
        pages = graph(
            &route,
            cancel,
            token,
            "me/accounts",
            &[("fields", "instagram_business_account"), ("limit", "100")],
        )
        .await?;
        records(&pages["data"], "Danh sách Trang Meta")?
            .iter()
            .find_map(|page| graph_id(&page["instagram_business_account"]["id"]))
            .ok_or(
                "Token Meta chưa liên kết với tài khoản Instagram doanh nghiệp hoặc nhà sáng tạo.",
            )?
    };
    let tags = graph(
        &route,
        cancel,
        token,
        "ig_hashtag_search",
        &[("user_id", user), ("q", tag)],
    )
    .await?;
    let id = records(&tags["data"], "Instagram hashtag search")?
        .iter()
        .find_map(|item| graph_id(&item["id"]))
        .ok_or("Instagram không tìm thấy hashtag này.")?;
    let media = graph(
        &route,
        cancel,
        token,
        &format!("{id}/top_media"),
        &[
            ("user_id", user),
            (
                "fields",
                "id,caption,media_type,permalink,like_count,comments_count,timestamp",
            ),
            ("limit", &limit.min(50).to_string()),
        ],
    )
    .await?;
    Ok(records(&media["data"], "Instagram top_media")?
        .iter()
        .filter_map(|item| {
            let id = graph_id(&item["id"])?;
            let url = parse_web_url(item["permalink"].as_str()?).ok()?;
            if url.scheme() != "https"
                || !matches!(url.host_str(), Some("www.instagram.com" | "instagram.com"))
            {
                return None;
            }
            let caption = text(&item["caption"]);
            let published_at = item["timestamp"]
                .as_str()
                .and_then(|date| {
                    DateTime::parse_from_rfc3339(date)
                        .or_else(|_| DateTime::parse_from_str(date, "%Y-%m-%dT%H:%M:%S%z"))
                        .ok()
                })
                .map(|time| time.with_timezone(&Utc));
            Some(Video {
                platform: Source::Instagram,
                id: id.into(),
                title: caption.as_ref().map_or_else(
                    || format!("#{tag}"),
                    |caption| caption.chars().take(120).collect(),
                ),
                description: caption.unwrap_or_default(),
                author: String::new(),
                author_id: None,
                author_followers: None,
                url: url.into(),
                published_at,
                views: None,
                likes: number(&item["like_count"]),
                comments: number(&item["comments_count"]),
                engagement: None,
                tags: Vec::new(),
            })
        })
        .collect())
}
