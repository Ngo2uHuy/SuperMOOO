use super::{Backend, Hashtag, Period, Query, Source, SourceData, Video, note, tally};
#[path = "comment_sources.rs"]
pub(in crate::backend) mod comment_sources;
#[path = "trend_providers.rs"]
pub(in crate::backend) mod trend_providers;
use crate::backend::keyword_backend::USER_AGENT;
use chrono::{DateTime, Days, SecondsFormat, Utc};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
use supermooo_core::{AppResult, now_ms};
use supermooo_data::secrets::{Secret, SecretStore};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    network::{
        account_route::read_json,
        router::{GlobalHttp, parse_web_url},
    },
};

const SAMPLE: usize = 50;
const MAX_BODY: usize = 4 * 1024 * 1024;
const TIKTOK_REF: &str = "https://ads.tiktok.com/creative/creativeCenter/trends";
const CHINA_VIDEO: &str = "https://api.bilibili.com/x/web-interface/ranking/v2?rid=0&type=all";
const CHINA_WORDS: &str = "https://s.search.bilibili.com/main/hotword?limit=50";

pub(super) async fn fetch(
    backend: &Backend,
    source: Source,
    query: &Query,
    window: (DateTime<Utc>, Option<DateTime<Utc>>),
    cancel: &Cancellation,
) -> AppResult<SourceData> {
    let credentials = Credentials::load(backend, source)?;
    let route = backend.network.acquire(cancel).await?;
    let client = credentials.client(&route, cancel);
    match source {
        Source::YouTube => youtube(backend, &client, query, window, None).await,
        Source::TikTok => tiktok(&client, query).await,
        Source::Douyin => douyin(&client).await,
        Source::Bilibili => bilibili(&client).await,
        Source::Instagram | Source::Facebook => {
            Err("Nền tảng này không cung cấp bảng tổng quan theo kỳ.".into())
        }
    }
}

struct Credentials {
    token: Option<Secret>,
    key: Option<Secret>,
    cookie: Option<Secret>,
    session: Option<Secret>,
}

impl Credentials {
    fn load(backend: &Backend, source: Source) -> AppResult<Self> {
        let store = SecretStore::new(backend.database.clone());
        let scope = format!("platform:{}", source.id());
        let token = secret(&store, &scope, "token")?;
        let key = if source == Source::YouTube && token.is_none() {
            secret(&store, &scope, "api_key")?
        } else {
            None
        };
        if source == Source::YouTube && token.is_none() && key.is_none() {
            return Err(
                "Chưa cấu hình YouTube Data API key hoặc access token ở Cài đặt → Nền tảng.".into(),
            );
        }
        let cookie = if source == Source::YouTube {
            None
        } else {
            secret(&store, &scope, "cookie")?
        };
        let session = if source == Source::Bilibili && cookie.is_none() {
            secret(&store, &scope, "sessdata")?
        } else {
            None
        };
        Ok(Self {
            token,
            key,
            cookie,
            session,
        })
    }

    fn client<'a>(&'a self, route: &'a GlobalHttp, cancel: &'a Cancellation) -> Client<'a> {
        Client {
            route,
            cancel,
            token: self.token.as_ref(),
            key: self.key.as_ref(),
            cookie: self.cookie.as_ref(),
            session: self.session.as_ref(),
        }
    }
}

fn secret(store: &SecretStore, scope: &str, name: &str) -> AppResult<Option<Secret>> {
    let secret = store.get(scope, name)?;
    match secret {
        Some(value) if !value.as_str()?.trim().is_empty() => Ok(Some(value)),
        _ => Ok(None),
    }
}

struct Client<'a> {
    route: &'a GlobalHttp,
    cancel: &'a Cancellation,
    token: Option<&'a Secret>,
    key: Option<&'a Secret>,
    cookie: Option<&'a Secret>,
    session: Option<&'a Secret>,
}

impl Client<'_> {
    async fn read(
        &self,
        url: &str,
        source: Source,
        referer: &str,
        body: Option<Value>,
    ) -> AppResult<Value> {
        let mut request = if let Some(body) = body {
            self.route.client.post(url).json(&body)
        } else {
            self.route.client.get(url)
        };
        let agent = if source == Source::Douyin {
            "Mozilla/5.0 (iPhone; CPU iPhone OS 16_6 like Mac OS X) AppleWebKit/605.1.15"
        } else {
            USER_AGENT
        };
        request = request
            .header("User-Agent", agent)
            .header("Accept", "application/json, text/plain, */*")
            .timeout(Duration::from_secs(15));
        if !referer.is_empty() {
            request = request.header("Referer", referer);
        }
        if source != Source::TikTok
            && let Some(token) = self.token
        {
            request = request.bearer_auth(token.as_str()?.trim());
        }
        if let Some(key) = self.key {
            request = request.header("X-Goog-Api-Key", key.as_str()?.trim());
        }
        if let Some(cookie) = self.cookie {
            request = request.header("Cookie", cookie.as_str()?.trim());
        } else if let Some(session) = self.session {
            request = request.header("Cookie", format!("SESSDATA={}", session.as_str()?.trim()));
        }
        self.route
            .run(read_json(request, MAX_BODY, self.cancel), self.cancel)
            .await
    }
}

async fn youtube(
    backend: &Backend,
    client: &Client<'_>,
    query: &Query,
    (after, before): (DateTime<Utc>, Option<DateTime<Utc>>),
    category: Option<&str>,
) -> AppResult<SourceData> {
    let mut search = parse_web_url("https://www.googleapis.com/youtube/v3/search")?;
    {
        let mut params = search.query_pairs_mut();
        params
            .append_pair("part", "snippet")
            .append_pair("type", "video")
            .append_pair("order", "viewCount")
            .append_pair("regionCode", &query.region)
            .append_pair(
                "publishedAfter",
                &after.to_rfc3339_opts(SecondsFormat::Secs, true),
            )
            .append_pair("maxResults", "50");
        if let Some(before) = before {
            params.append_pair(
                "publishedBefore",
                &before.to_rfc3339_opts(SecondsFormat::Secs, true),
            );
        }
        if let Some(category) = category {
            params.append_pair("videoCategoryId", category);
        }
    }
    let items = client
        .read(search.as_str(), Source::YouTube, "", None)
        .await?;
    record_quota(backend, "search", 100)?;
    let mut visited = HashSet::new();
    let ids: Vec<_> = records(&items["items"], "YouTube search.list")?
        .iter()
        .filter_map(|item| item["id"]["videoId"].as_str())
        .filter(|id| youtube_id(id) && visited.insert(*id))
        .take(SAMPLE)
        .collect();
    if ids.is_empty() {
        return Ok(SourceData::default());
    }
    let mut details = parse_web_url("https://www.googleapis.com/youtube/v3/videos")?;
    details
        .query_pairs_mut()
        .append_pair("part", "snippet,statistics,contentDetails")
        .append_pair("id", &ids.join(","));
    let data = client
        .read(details.as_str(), Source::YouTube, "", None)
        .await?;
    record_quota(backend, "videos", 1)?;
    let mut videos: Vec<_> = records(&data["items"], "YouTube videos.list")?
        .iter()
        .filter_map(youtube_video)
        .filter(|video| visited.contains(video.id.as_str()))
        .take(SAMPLE)
        .collect();
    videos.sort_by_key(|video| std::cmp::Reverse(video.views.unwrap_or(0)));
    let hashtags = tally(&videos, false)
        .into_iter()
        .take(SAMPLE)
        .enumerate()
        .map(|(index, (name, count))| {
            let tag = name.replace(' ', "");
            Ok(Hashtag {
                platform: Source::YouTube,
                name,
                rank: index + 1,
                posts: Some(count.count as i64),
                views: Some(count.views),
                trend: None,
                url: path_link("https://www.youtube.com/hashtag/", &tag)?,
            })
        })
        .collect::<AppResult<Vec<_>>>()?;
    Ok(SourceData {
        videos,
        hashtags,
        ..Default::default()
    })
}

fn record_quota(backend: &Backend, endpoint: &str, units: i64) -> AppResult<()> {
    backend.database.open()?.execute(
        "INSERT INTO quota_usage(platform,endpoint,units,caller,created_at) VALUES('youtube',?1,?2,'youtube_data_api',?3)",
        (endpoint, units, now_ms()),
    )?;
    Ok(())
}

pub(in crate::backend) async fn youtube_catalog_search(
    backend: &Backend,
    keyword: &str,
    sort: &str,
    limit: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<Value>> {
    let credentials = Credentials::load(backend, Source::YouTube)?;
    let route = backend.network.acquire(cancel).await?;
    let client = credentials.client(&route, cancel);
    let order = match sort {
        "latest" => "date",
        "popular" => "viewCount",
        _ => "relevance",
    };
    let mut page_token = None::<String>;
    let mut seen_ids = HashSet::new();
    let mut seen_tokens = HashSet::new();
    let mut result = Vec::new();
    for _ in 0..limit.div_ceil(50) {
        cancel.check()?;
        let units_today: i64 = backend.database.open_read_only()?.query_row(
            "SELECT COALESCE(SUM(units),0) FROM quota_usage WHERE platform='youtube' AND created_at>=?1",
            [supermooo_core::pacific_time::day_window_utc(now_ms())?.0], |row| row.get(0),
        )?;
        if units_today.saturating_add(101) > 10_000 {
            return Err("Đã hết hạn mức YouTube Data API trong ngày.".into());
        }
        let mut search = parse_web_url("https://www.googleapis.com/youtube/v3/search")?;
        {
            let take = (limit - result.len()).min(50).to_string();
            let mut params = search.query_pairs_mut();
            params.extend_pairs([
                ("part", "snippet"),
                ("type", "video"),
                ("q", keyword),
                ("order", order),
                ("maxResults", &take),
            ]);
            if let Some(token) = &page_token {
                params.append_pair("pageToken", token);
            }
        }
        let response = client
            .read(search.as_str(), Source::YouTube, "", None)
            .await?;
        record_quota(backend, "search", 100)?;
        let ids: Vec<_> = records(&response["items"], "YouTube search.list")?
            .iter()
            .filter_map(|item| item["id"]["videoId"].as_str())
            .filter(|id| youtube_id(id) && seen_ids.insert((*id).to_owned()))
            .take(50)
            .collect();
        if ids.is_empty() {
            break;
        }
        let mut details = parse_web_url("https://www.googleapis.com/youtube/v3/videos")?;
        details
            .query_pairs_mut()
            .append_pair("part", "snippet,statistics,contentDetails")
            .append_pair("id", &ids.join(","));
        let videos = client
            .read(details.as_str(), Source::YouTube, "", None)
            .await?;
        record_quota(backend, "videos", 1)?;
        let details: std::collections::HashMap<_, _> =
            records(&videos["items"], "YouTube videos.list")?
                .iter()
                .filter_map(|item| {
                    let video = youtube_video(item)?;
                    let id = video.id.clone();
                    let mut row = video.into_catalog_row();
                    let thumbnails = &item["snippet"]["thumbnails"];
                    row["thumbnail"] = json!(
                        text(&thumbnails["high"]["url"])
                            .or_else(|| text(&thumbnails["default"]["url"]))
                    );
                    row["duration"] = json!(youtube_duration(&item["contentDetails"]["duration"]));
                    Some((id, row))
                })
                .collect();
        result.extend(ids.into_iter().filter_map(|id| details.get(id).cloned()));
        if result.len() >= limit {
            break;
        }
        page_token =
            text(&response["nextPageToken"]).filter(|token| seen_tokens.insert(token.clone()));
        if page_token.is_none() {
            break;
        }
    }
    result.truncate(limit);
    Ok(result)
}

fn youtube_duration(value: &Value) -> Option<f64> {
    let input = value.as_str()?.strip_prefix("PT")?;
    let mut start = 0;
    let mut seconds = 0.0;
    for (end, symbol) in input
        .char_indices()
        .filter(|(_, ch)| ch.is_ascii_alphabetic())
    {
        let unit = match symbol {
            'H' => 3600.0,
            'M' => 60.0,
            'S' => 1.0,
            _ => return None,
        };
        seconds += input.get(start..end)?.parse::<f64>().ok()? * unit;
        start = end + 1;
    }
    (start > 0 && start == input.len() && seconds.is_finite() && seconds >= 0.0).then_some(seconds)
}

fn youtube_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn youtube_video(item: &Value) -> Option<Video> {
    let id = item["id"].as_str().filter(|id| youtube_id(id))?;
    let snippet = &item["snippet"];
    let stats = &item["statistics"];
    Some(Video {
        platform: Source::YouTube,
        id: id.into(),
        title: display(&snippet["title"], id),
        description: text(&snippet["description"]).unwrap_or_default(),
        author: text(&snippet["channelTitle"]).unwrap_or_default(),
        author_id: text(&snippet["channelId"]),
        author_followers: None,
        url: format!("https://www.youtube.com/watch?v={id}"),
        published_at: snippet["publishedAt"]
            .as_str()
            .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
            .map(|at| at.with_timezone(&Utc)),
        views: number(&stats["viewCount"]),
        likes: number(&stats["likeCount"]),
        comments: number(&stats["commentCount"]),
        engagement: None,
        tags: snippet["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(text)
            .collect(),
    })
}

async fn tiktok(client: &Client<'_>, query: &Query) -> AppResult<SourceData> {
    let mut data = SourceData::default();
    if query.period == Period::Week {
        if ["US", "JP", "VN", "TH", "ID"].contains(&query.region.as_str()) {
            match tiktok_videos(client, &query.region, None, SAMPLE).await {
                Ok(videos) => data.videos = videos,
                Err(error) => {
                    client.cancel.check()?;
                    data.notes
                        .push(note("TikTok · Video", &error.to_string(), true));
                }
            }
        } else {
            data.notes.push(note(
                "TikTok",
                "Creative Center cung cấp bảng video cho US, JP, VN, TH và ID.",
                false,
            ));
        }
    }
    let days = if query.period == Period::Month { 30 } else { 7 };
    match tiktok_hashtags(client, &query.region, days, None, SAMPLE).await {
        Ok(tags) => data.hashtags = tags,
        Err(error) => {
            client.cancel.check()?;
            data.notes
                .push(note("TikTok · Hashtag", &error.to_string(), true));
        }
    }
    if client.cookie.is_none()
        && data.videos.len() + data.hashtags.len() < 5
        && !data.notes.iter().any(|note| note.is_error)
    {
        data.notes.push(note("TikTok", "Creative Center giới hạn số kết quả cho khách. Cookie đã lưu ở Cài đặt → Nền tảng được dùng khi lấy bảng.", false));
    }
    Ok(data)
}

async fn tiktok_videos(
    client: &Client<'_>,
    region: &str,
    label: Option<&str>,
    limit: usize,
) -> AppResult<Vec<Video>> {
    let host = if region == "US" {
        "https://ads.us.tiktok.com"
    } else {
        "https://ads.tiktok.com"
    };
    let mut overview = parse_web_url(&format!("{host}/CreativeOne/Report/GetTopContentsOverview"))?;
    overview
        .query_pairs_mut()
        .append_pair("countryCode", region);
    let data = client
        .read(overview.as_str(), Source::TikTok, TIKTOK_REF, None)
        .await?;
    check_tiktok(&data)?;
    let end = number(&data["lastDailyEndTimestamp"])
        .unwrap_or_else(|| {
            Utc::now()
                .date_naive()
                .checked_sub_days(Days::new(1))
                .and_then(|date| date.and_hms_opt(0, 0, 0))
                .map_or(0, |time| time.and_utc().timestamp())
        })
        .to_string();
    let mut videos = Vec::new();
    let mut ids = HashSet::new();
    for page in 1..=10 {
        let mut url = parse_web_url(&format!(
            "{host}/CreativeOne/Report/CreativeCenterGetTopContentsList"
        ))?;
        url.query_pairs_mut()
            .append_pair("periodDimension", "3")
            .append_pair("periodEndTimestamp", &end)
            .append_pair("orderByMetric", "1")
            .append_pair("countryCode", region)
            .append_pair("limit", &limit.min(20).to_string())
            .append_pair("page", &page.to_string());
        if let Some(label) = label {
            url.query_pairs_mut().append_pair("contentLabelIDs", label);
        }
        let data = client
            .read(url.as_str(), Source::TikTok, TIKTOK_REF, None)
            .await?;
        check_tiktok(&data)?;
        let before = videos.len();
        for video in records(&data["entityInfos"], "Video TikTok Creative Center")?
            .iter()
            .filter_map(tiktok_video)
        {
            if ids.insert(video.id.clone()) {
                videos.push(video);
            }
        }
        if videos.len() >= limit
            || videos.len() == before
            || number(&data["pagination"]["page"]) != Some(page)
            || !flag(&data["pagination"]["hasMore"])
        {
            break;
        }
    }
    videos.truncate(limit);
    Ok(videos)
}

fn tiktok_video(entry: &Value) -> Option<Video> {
    let item = &entry["itemInfo"];
    let id = text(&item["itemID"]).filter(|id| id.bytes().all(|byte| byte.is_ascii_digit()))?;
    let author = &entry["itemAuthorInfo"];
    let handle = text(&author["handlerName"]).filter(|handle| {
        handle
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_'))
    });
    let url = handle.as_ref().map_or_else(
        || format!("https://www.tiktok.com/video/{id}"),
        |handle| format!("https://www.tiktok.com/@{handle}/video/{id}"),
    );
    let metric = &entry["itemMetrics"];
    Some(Video {
        platform: Source::TikTok,
        title: display(&item["title"], &format!("TikTok video {id}")),
        id,
        description: String::new(),
        author: text(&author["nickName"])
            .or_else(|| handle.clone())
            .unwrap_or_default(),
        author_id: handle,
        author_followers: number(&entry["itemAuthorMetrics"]["followers"])
            .or_else(|| number(&author["followerCount"])),
        url,
        published_at: timestamp(&item["createTime"]),
        views: number(&metric["videoViewsLifeTime"]).or_else(|| number(&metric["videoViews"])),
        likes: None,
        comments: None,
        engagement: decimal(&metric["engagementRateLifeTime"])
            .or_else(|| decimal(&metric["engagementRate"])),
        tags: Vec::new(),
    })
}

async fn tiktok_hashtags(
    client: &Client<'_>,
    region: &str,
    days: i32,
    industry: Option<i64>,
    limit: usize,
) -> AppResult<Vec<Hashtag>> {
    let mut tags = Vec::new();
    let mut names = HashSet::new();
    for page in 1..=10 {
        let mut body =
            json!({"timeRange":days,"countryCode":region,"page":page,"limit":limit.min(50)});
        if let Some(industry) = industry {
            body["industryID"] = industry.into();
        }
        let data = client
            .read(
                "https://ads.tiktok.com/CreativeOne/KnowledgeAPI/GetHashtagList",
                Source::TikTok,
                TIKTOK_REF,
                Some(body),
            )
            .await?;
        check_tiktok(&data)?;
        let before = tags.len();
        for item in records(&data["items"], "Hashtag TikTok Creative Center")? {
            let Some(name) = text(&item["hashtagName"]) else {
                continue;
            };
            if !names.insert(name.to_lowercase()) {
                continue;
            }
            let url = path_link("https://www.tiktok.com/tag/", &name)?;
            let trend = item["popularityCurve"].as_array().and_then(|curve| {
                let [.., previous, current] = curve.as_slice() else {
                    return None;
                };
                let delta = decimal(&current["value"])? - decimal(&previous["value"])?;
                Some(
                    if delta > 5.0 {
                        "Tăng"
                    } else if delta < -5.0 {
                        "Giảm"
                    } else {
                        "Ổn định"
                    }
                    .into(),
                )
            });
            tags.push(Hashtag {
                platform: Source::TikTok,
                name,
                url,
                rank: rank(&item["rankIndex"], tags.len()),
                posts: number(&item["publishCnt"]),
                views: number(&item["vv"]),
                trend,
            });
        }
        if tags.len() >= limit || tags.len() == before || !flag(&data["pagination"]["hasMore"]) {
            break;
        }
    }
    tags.truncate(limit);
    Ok(tags)
}

fn check_tiktok(data: &Value) -> AppResult<()> {
    let code = number(&data["BaseResp"]["StatusCode"]);
    if code == Some(0) {
        return Ok(());
    }
    Err(format!(
        "TikTok Creative Center từ chối yêu cầu hoặc đã đổi cấu trúc (mã {}).",
        code.map_or_else(|| "không rõ".into(), |value| value.to_string())
    )
    .into())
}

async fn douyin(client: &Client<'_>) -> AppResult<SourceData> {
    let primary = "https://aweme.snssdk.com/aweme/v1/hot/search/list/";
    let fallback =
        "https://www.douyin.com/aweme/v1/web/hot/search/list/?device_platform=webapp&aid=6383";
    // Cookie phiên Douyin chỉ gửi đến cùng miền của phiên.
    let first = if client.token.is_none() && client.cookie.is_none() {
        client
            .read(primary, Source::Douyin, "https://www.douyin.com/", None)
            .await
            .and_then(|data| douyin_board(&data))
    } else {
        Err("Sử dụng miền Douyin cho phiên đã lưu.".into())
    };
    let hashtags = match first {
        Ok(tags) => tags,
        Err(_) => {
            client.cancel.check()?;
            douyin_board(
                &client
                    .read(fallback, Source::Douyin, "https://www.douyin.com/", None)
                    .await?,
            )?
        }
    };
    Ok(SourceData {
        hashtags,
        ..Default::default()
    })
}

fn douyin_board(data: &Value) -> AppResult<Vec<Hashtag>> {
    let mut tags = Vec::new();
    for (index, item) in records(&data["data"]["word_list"], "Bảng nổi bật Douyin")?
        .iter()
        .take(SAMPLE)
        .enumerate()
    {
        let Some(name) = text(&item["word"]) else {
            continue;
        };
        tags.push(Hashtag {
            platform: Source::Douyin,
            url: path_link("https://www.douyin.com/search/", &name)?,
            name,
            rank: index + 1,
            posts: None,
            views: number(&item["hot_value"]),
            trend: None,
        });
    }
    if tags.is_empty() {
        return Err("Bảng nổi bật Douyin rỗng.".into());
    }
    Ok(tags)
}

async fn bilibili(client: &Client<'_>) -> AppResult<SourceData> {
    let mut output = SourceData::default();
    for (url, ranking) in [(CHINA_VIDEO, true), (CHINA_WORDS, false)] {
        let result = client
            .read(url, Source::Bilibili, "https://www.bilibili.com/", None)
            .await;
        let kind = if ranking {
            "Bilibili · Video"
        } else {
            "Bilibili · Từ khóa"
        };
        match result.and_then(|data| bilibili_result(data, ranking, &mut output)) {
            Ok(()) => {}
            Err(error) => {
                client.cancel.check()?;
                output.notes.push(note(kind, &error.to_string(), true));
            }
        }
    }
    Ok(output)
}

fn bilibili_result(data: Value, ranking: bool, output: &mut SourceData) -> AppResult<()> {
    let code = number(&data["code"]);
    if code.is_some_and(|value| value != 0) {
        return Err(format!(
            "Bilibili từ chối yêu cầu (mã {}). Thử lại sau.",
            code.unwrap_or_default()
        )
        .into());
    }
    if ranking {
        output.videos = records(&data["data"]["list"], "Bảng xếp hạng Bilibili")?
            .iter()
            .filter_map(bilibili_video)
            .take(SAMPLE)
            .collect();
        if output.videos.is_empty() {
            return Err("Bảng xếp hạng Bilibili rỗng.".into());
        }
    } else {
        for item in records(&data["list"], "Từ khóa hot Bilibili")?
            .iter()
            .take(SAMPLE)
        {
            let Some(name) = text(&item["show_name"]).or_else(|| text(&item["keyword"])) else {
                continue;
            };
            let mut url = parse_web_url("https://search.bilibili.com/all")?;
            url.query_pairs_mut().append_pair(
                "keyword",
                &text(&item["keyword"]).unwrap_or_else(|| name.clone()),
            );
            output.hashtags.push(Hashtag {
                platform: Source::Bilibili,
                name,
                rank: rank(&item["pos"], output.hashtags.len()),
                posts: None,
                views: number(&item["heat_score"]),
                trend: None,
                url: url.to_string(),
            });
        }
    }
    Ok(())
}

fn bilibili_video(item: &Value) -> Option<Video> {
    let id = item["bvid"].as_str().filter(|id| {
        id.starts_with("BV")
            && id.len() == 12
            && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })?;
    Some(Video {
        platform: Source::Bilibili,
        id: id.into(),
        title: display(&item["title"], id),
        description: text(&item["desc"])
            .or_else(|| text(&item["description"]))
            .unwrap_or_default(),
        author: text(&item["owner"]["name"])
            .or_else(|| text(&item["author"]))
            .unwrap_or_default(),
        author_id: text(&item["owner"]["mid"]).or_else(|| text(&item["mid"])),
        author_followers: None,
        url: format!("https://www.bilibili.com/video/{id}"),
        published_at: timestamp(&item["pubdate"]),
        views: number(&item["stat"]["view"]).or_else(|| number(&item["play"])),
        likes: number(&item["stat"]["like"]).or_else(|| number(&item["like"])),
        comments: number(&item["stat"]["reply"]).or_else(|| number(&item["review"])),
        engagement: None,
        tags: Vec::new(),
    })
}

fn path_link(base: &str, name: &str) -> AppResult<String> {
    let mut url = parse_web_url(base)?;
    url.path_segments_mut()
        .map_err(|_| "Đường dẫn nền tảng không hợp lệ.")?
        .pop_if_empty()
        .push(name);
    Ok(url.to_string())
}

fn records<'a>(value: &'a Value, source: &str) -> AppResult<&'a [Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("{source} trả cấu trúc không hợp lệ.").into())
}

fn text(value: &Value) -> Option<String> {
    if let Some(value) = value.as_str() {
        let clean = value.trim();
        (!clean.is_empty()).then(|| clean.to_owned())
    } else {
        value
            .as_i64()
            .map(|value| value.to_string())
            .or_else(|| value.as_u64().map(|value| value.to_string()))
    }
}

fn display(value: &Value, fallback: &str) -> String {
    text(value).unwrap_or_else(|| fallback.to_owned())
}

fn number(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str()?.trim().parse().ok())
}

fn decimal(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|value| value.is_finite())
}

fn timestamp(value: &Value) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(number(value).filter(|value| *value > 0)?, 0)
}

fn rank(value: &Value, count: usize) -> usize {
    number(value)
        .and_then(|value| usize::try_from(value).ok())
        .filter(|value| *value > 0)
        .unwrap_or(count + 1)
}

fn flag(value: &Value) -> bool {
    value.as_bool().unwrap_or_else(|| {
        value
            .as_str()
            .is_some_and(|value| value.eq_ignore_ascii_case("true"))
    })
}
