use super::{Backend, download_scan::source_url, keyword_backend::USER_AGENT};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};
use supermooo_ai::reqwest::Client;
use supermooo_core::AppResult;
use supermooo_data::secrets::{Secret, SecretStore};
use supermooo_infrastructure::{
    cancellation::{Cancellation, Cancelled},
    network::{
        account_route::{HttpStatus, read_body, read_json},
        router::parse_web_url,
    },
};

const MAX_BODY: usize = 8 * 1024 * 1024;
const IG_ROOT: &str = "https://www.instagram.com/";
const IG_LOGIN: &str =
    "Lưu cookie Instagram ở Cài đặt → Nền tảng. Nếu đã lưu, kiểm tra phiên đăng nhập Instagram.";
const XHS_ROOT: &str = "https://www.xiaohongshu.com/";
const XHS_LOGIN: &str =
    "Xiaohongshu yêu cầu cookie đăng nhập còn hiệu lực. Lưu cookie ở Cài đặt → Nền tảng.";

static IG_GATE: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);

pub(crate) const XHS_TOPICS: &[(&str, &str, &str, &str)] = &[
    ("lifestyle", "Đời sống", "生活记录", ""),
    ("beauty", "Làm đẹp", "美女", ""),
    ("fashion", "Thời trang", "穿搭", "homefeed.fashion_v3"),
    ("travel", "Du lịch", "旅游攻略", "homefeed.travel_v3"),
    ("review", "Đánh giá", "好物测评", ""),
    ("food", "Ẩm thực", "美食探店", "homefeed.food_v3"),
    ("photography", "Nhiếp ảnh", "摄影", ""),
    ("fitness", "Thể hình", "健身", "homefeed.fitness_v3"),
    ("makeup", "Trang điểm", "彩妆", "homefeed.cosmetics_v3"),
    ("movie", "Phim", "影视", "homefeed.movie_and_tv_v3"),
    ("career", "Công việc", "职场", "homefeed.career_v3"),
    ("emotion", "Tình cảm", "情感", "homefeed.love_v3"),
    ("home", "Nhà cửa", "家居", "homefeed.household_product_v3"),
    ("game", "Trò chơi", "游戏", "homefeed.gaming_v3"),
];

fn cookie(backend: &Backend, platform: &str) -> AppResult<Option<Secret>> {
    let store = SecretStore::new(backend.database.clone());
    match store.get(&format!("platform:{platform}"), "cookie")? {
        Some(value) if !value.as_str()?.trim().is_empty() => Ok(Some(value)),
        _ => Ok(None),
    }
}

fn string(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn identifier(value: &Value) -> Option<String> {
    string(value)
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|value| value.to_string()))
}

fn integer(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| string(value)?.parse().ok())
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn valid_code(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"_-".contains(&ch))
}

fn status(error: &(dyn std::error::Error + 'static)) -> Option<u16> {
    error
        .downcast_ref::<HttpStatus>()
        .map(|error| error.0.as_u16())
}

pub(super) fn instagram_handle(path: &str) -> Option<&str> {
    let name = path.trim_matches('/').trim_start_matches('@');
    (!name.is_empty()
        && name.len() <= 30
        && !matches!(name, "." | "..")
        && ![
            "accounts", "direct", "explore", "p", "reel", "reels", "stories", "tv",
        ]
        .iter()
        .any(|part| name.eq_ignore_ascii_case(part))
        && name
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"._".contains(&ch)))
    .then_some(name)
}

async fn ig_get(
    client: &Client,
    path: &str,
    query: &[(&str, &str)],
    handle: &str,
    cookie: &str,
    cancel: &Cancellation,
) -> AppResult<Value> {
    let mut last = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(Cancelled.into()),
        acquired = IG_GATE.lock() => acquired,
    };
    if let Some(at) = *last {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Cancelled.into()),
            _ = tokio::time::sleep(Duration::from_secs(4).saturating_sub(at.elapsed())) => (),
        }
    }
    let mut url = parse_web_url(&format!("{IG_ROOT}{path}"))?;
    url.query_pairs_mut().extend_pairs(query);
    let mut request = client
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Cookie", cookie)
        .header("Referer", format!("{IG_ROOT}{handle}/"))
        .header("Accept", "*/*")
        .header("x-ig-app-id", "936619743392459")
        .header("x-requested-with", "XMLHttpRequest")
        .timeout(Duration::from_secs(15));
    if let Some(csrf) = cookie
        .split(';')
        .find_map(|part| part.trim().strip_prefix("csrftoken="))
    {
        request = request.header("x-csrftoken", csrf);
    }
    *last = Some(Instant::now());
    let result = read_body(request, MAX_BODY, cancel).await;
    *last = Some(Instant::now());
    let body = result.map_err(|error| match status(error.as_ref()) {
        Some(429) => "Instagram đang giới hạn lượt quét. Hãy thử lại sau.".into(),
        Some(301 | 302 | 303 | 307 | 308 | 401 | 403) => IG_LOGIN.into(),
        _ => error,
    })?;
    let data: Value = serde_json::from_slice(&body).map_err(|_| IG_LOGIN)?;
    if data["status"] == "fail" {
        let message = string(&data["message"])
            .unwrap_or_default()
            .to_ascii_lowercase();
        if message.contains("please wait") || message.contains("rate limit") {
            return Err("Instagram đang giới hạn lượt quét. Hãy thử lại sau.".into());
        }
        if ["login", "checkpoint", "consent"]
            .iter()
            .any(|name| message.contains(name))
        {
            return Err(IG_LOGIN.into());
        }
        return Err("Instagram không trả được dữ liệu hồ sơ.".into());
    }
    Ok(data)
}

fn instagram_video(node: &Value, owner: &str, from_feed: bool) -> Option<Value> {
    let code = if from_feed {
        (integer(&node["media_type"]) == Some(2)).then_some(())?;
        string(&node["code"])?
    } else {
        (node["is_video"].as_bool() == Some(true)).then_some(())?;
        string(&node["shortcode"])?
    };
    if !valid_code(code) {
        return None;
    }
    let link = if node["product_type"] == "clips" {
        "reel"
    } else {
        "p"
    };
    let (caption, thumb, time, views, likes, comments) = if from_feed {
        (
            string(&node["caption"]["text"]),
            string(&node["image_versions2"]["candidates"][0]["url"]),
            integer(&node["taken_at"]),
            integer(&node["play_count"]).or_else(|| integer(&node["view_count"])),
            integer(&node["like_count"]),
            integer(&node["comment_count"]),
        )
    } else {
        (
            items(&node["edge_media_to_caption"]["edges"])
                .iter()
                .find_map(|edge| string(&edge["node"]["text"])),
            string(&node["thumbnail_src"]).or_else(|| string(&node["display_url"])),
            integer(&node["taken_at_timestamp"]),
            integer(&node["video_view_count"]),
            integer(&node["edge_liked_by"]["count"]),
            integer(&node["edge_media_to_comment"]["count"]),
        )
    };
    Some(json!({
        "id": code, "title": caption.unwrap_or(code), "uploader": owner,
        "webpage_url": format!("{IG_ROOT}{link}/{code}/"), "thumbnail": thumb,
        "timestamp": time, "duration": node["video_duration"].as_f64(),
        "view_count": views, "like_count": likes, "comment_count": comments,
    }))
}

pub(super) async fn instagram_profile(
    backend: &Backend,
    target: &str,
    limit: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<Value>> {
    let route = backend.network.acquire(cancel).await?;
    route
        .run(
            instagram_channel(backend, &route.client, target, "all", limit, cancel),
            cancel,
        )
        .await
}

pub(super) async fn instagram_channel(
    backend: &Backend,
    client: &Client,
    target: &str,
    content_type: &str,
    limit: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<Value>> {
    let name = instagram_handle(target).ok_or("Nhập tên hoặc liên kết hồ sơ Instagram hợp lệ.")?;
    let cookie = cookie(backend, "instagram")?.ok_or(IG_LOGIN)?;
    let cookie = cookie.as_str()?.trim();
    let profile = ig_get(
        client,
        "api/v1/users/web_profile_info/",
        &[("username", name)],
        name,
        cookie,
        cancel,
    )
    .await?;
    let user = &profile["data"]["user"];
    if !user.is_object() {
        return Err("Không tìm thấy hồ sơ Instagram hoặc hồ sơ riêng tư.".into());
    }
    let owner = string(&user["full_name"])
        .or_else(|| string(&user["username"]))
        .unwrap_or(name);
    let id = identifier(&user["id"])
        .filter(|id| id.len() <= 25 && id.bytes().all(|b| b.is_ascii_digit()));
    let timeline = &user["edge_owner_to_timeline_media"];
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    let mut add_video = |rows: &mut Vec<Value>, row: Value| {
        if let Some(code) = string(&row["id"])
            && seen.insert(code.to_owned())
        {
            rows.push(row);
        }
    };
    if content_type != "stories" {
        for row in items(&timeline["edges"])
            .iter()
            .filter_map(|edge| instagram_video(&edge["node"], owner, false))
        {
            add_video(&mut rows, row);
        }
    }
    if let Some(id) = id.as_deref() {
        let mut more = timeline["page_info"]["has_next_page"].as_bool() == Some(true);
        let mut cursor: Option<String> = None;
        for _ in 0..10 {
            if content_type == "stories" || !more || rows.len() >= limit {
                break;
            }
            let mut query = vec![("count", "12")];
            if let Some(cursor) = &cursor {
                query.push(("max_id", cursor));
            }
            let feed = ig_get(
                client,
                &format!("api/v1/feed/user/{id}/"),
                &query,
                name,
                cookie,
                cancel,
            )
            .await?;
            for row in items(&feed["items"])
                .iter()
                .filter_map(|item| instagram_video(item, owner, true))
            {
                add_video(&mut rows, row);
            }
            let next = identifier(&feed["next_max_id"]);
            more =
                feed["more_available"].as_bool() == Some(true) && next.is_some() && next != cursor;
            cursor = next;
        }
        if content_type != "videos" && rows.len() < limit {
            let stories = ig_get(
                client,
                "api/v1/feed/reels_media/",
                &[("user_ids", id)],
                name,
                cookie,
                cancel,
            )
            .await;
            cancel.check()?;
            let stories = if content_type == "stories" {
                Some(stories?)
            } else {
                stories.ok()
            };
            if let Some(stories) = stories {
                for item in items(&stories["reels"][id]["items"]) {
                    if let Some(code) =
                        identifier(&item["code"]).or_else(|| identifier(&item["id"]))
                        && valid_code(&code)
                    {
                        add_video(
                            &mut rows,
                            json!({
                                "id":code, "title": format!("Story - {name}"), "uploader":owner,
                                "webpage_url":format!("{IG_ROOT}stories/{name}/{code}/"), "catalog_kind":"story",
                                "thumbnail":string(&item["image_versions2"]["candidates"][0]["url"]),
                                "timestamp":integer(&item["taken_at"]), "duration":item["video_duration"].as_f64(),
                            }),
                        );
                    }
                }
            }
        }
    }
    rows.truncate(limit);
    if rows.is_empty() {
        return Err("Hồ sơ Instagram không có video, reel hoặc Story đang hoạt động.".into());
    }
    Ok(rows)
}

pub(super) fn xhs_profile_id(path: &str) -> Option<&str> {
    let id = path.trim_end_matches('/').strip_prefix("/user/profile/")?;
    xhs_id(id).then_some(id)
}

pub(super) fn weibo_profile_id(path: &str) -> Option<&str> {
    let path = path.trim_end_matches('/');
    let id = path
        .strip_prefix("/u/")
        .or_else(|| path.strip_prefix('/'))?;
    (!id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())).then_some(id)
}

fn xhs_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|ch| ch.is_ascii_hexdigit())
}

fn xhs_state(html: &str) -> AppResult<Value> {
    let script = html
        .split_once("window.__INITIAL_STATE__")
        .and_then(|(_, rest)| rest.trim_start().strip_prefix('='))
        .and_then(|rest| rest.split_once("</script>").map(|(script, _)| script))
        .ok_or("Không tìm thấy dữ liệu trang Xiaohongshu. Kiểm tra phiên đăng nhập.")?
        .trim()
        .trim_end_matches(';');
    if let Ok(state) = serde_json::from_str(script) {
        return Ok(state);
    }
    // Trang dùng literal JavaScript undefined trong một số trường. Giữ nguyên nội dung chuỗi.
    let mut normalized = String::with_capacity(script.len());
    let mut spans = script.split_inclusive('"');
    while let Some(outside) = spans.next() {
        normalized.push_str(&outside.replace("undefined", "null"));
        for inside in spans.by_ref() {
            normalized.push_str(inside);
            if inside.strip_suffix('"').is_none_or(|text| {
                text.bytes().rev().take_while(|&byte| byte == b'\\').count() % 2 == 0
            }) {
                break;
            }
        }
    }
    serde_json::from_str(&normalized).map_err(|_| "Dữ liệu trang Xiaohongshu không hợp lệ.".into())
}

fn xhs_likes(value: &Value) -> Option<i64> {
    integer(value).or_else(|| {
        let count = string(value)?.replace(',', "");
        let (number, multiplier) = if let Some(number) = count.strip_suffix('万') {
            (number, 10_000.0)
        } else if let Some(number) = count.strip_suffix(['K', 'k']) {
            (number, 1_000.0)
        } else if let Some(number) = count.strip_suffix(['M', 'm']) {
            (number, 1_000_000.0)
        } else if let Some(number) = count.strip_suffix('亿') {
            (number, 100_000_000.0)
        } else {
            (count.as_str(), 1.0)
        };
        number
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map(|value| (value * multiplier) as i64)
    })
}

#[derive(Clone, Copy)]
pub(super) enum XhsQuery<'a> {
    Profile { id: &'a str, videos_only: bool },
    Search(&'a str),
    Trending(&'a str),
}

pub(super) async fn xiaohongshu(
    backend: &Backend,
    query: XhsQuery<'_>,
    limit: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<Value>> {
    let route = backend.network.acquire(cancel).await?;
    route
        .run(
            xiaohongshu_scan(backend, &route.client, query, limit, cancel),
            cancel,
        )
        .await
}

pub(super) async fn xiaohongshu_scan(
    backend: &Backend,
    client: &Client,
    query: XhsQuery<'_>,
    limit: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<Value>> {
    let mut url = parse_web_url(XHS_ROOT)?;
    match query {
        XhsQuery::Profile { id, .. } => {
            if !xhs_id(id) {
                return Err("Nhập mã hoặc liên kết hồ sơ Xiaohongshu hợp lệ.".into());
            }
            url.set_path(&format!("/user/profile/{id}"));
        }
        XhsQuery::Search(keyword) => set_xhs_search(&mut url, keyword),
        XhsQuery::Trending(topic) => {
            if matches!(topic, "" | "all") {
                url.set_path("/explore");
            } else if let Some((_, _, keyword, channel)) =
                XHS_TOPICS.iter().find(|entry| entry.0 == topic)
            {
                if channel.is_empty() {
                    set_xhs_search(&mut url, keyword);
                } else {
                    url.set_path("/explore");
                    url.query_pairs_mut().append_pair("channel_id", channel);
                }
            } else {
                set_xhs_search(&mut url, topic);
            }
        }
    }
    let explore = url.path() == "/explore";
    let cookie = cookie(backend, "xiaohongshu")?;
    let mut request = client
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Referer", XHS_ROOT)
        .header("Accept-Language", "zh-CN,zh;q=0.9")
        .header("Accept", "text/html,application/xhtml+xml")
        .timeout(Duration::from_secs(10));
    if let Some(cookie) = &cookie {
        request = request.header("Cookie", cookie.as_str()?);
    }
    let body = read_body(request, MAX_BODY, cancel)
        .await
        .map_err(|error| match status(error.as_ref()) {
            Some(301 | 302 | 303 | 307 | 308 | 401 | 403) => XHS_LOGIN.into(),
            _ => error,
        })?;
    let state = xhs_state(std::str::from_utf8(&body)?)?;
    let owner = &state["user"]["userPageData"]["basicInfo"];
    let profile = matches!(query, XhsQuery::Profile { .. });
    let videos_only = matches!(
        query,
        XhsQuery::Profile {
            videos_only: true,
            ..
        }
    );
    let feed = if profile {
        &state["user"]["notes"]
    } else if explore {
        &state["feed"]["feeds"]
    } else {
        state["search"]
            .get("feeds")
            .unwrap_or(&state["search"]["notes"])
    };
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for node in items(feed).iter().flat_map(|node| {
        node.as_array()
            .map_or(std::slice::from_ref(node), Vec::as_slice)
    }) {
        cancel.check()?;
        let card = &node["noteCard"];
        if videos_only && card["type"] != "video" {
            continue;
        }
        let Some(id) = string(&node["id"])
            .or_else(|| string(&card["noteId"]))
            .filter(|id| card.is_object() && xhs_id(id) && seen.insert(*id))
        else {
            continue;
        };
        let mut link = parse_web_url(&source_url(XHS_ROOT, &["explore", id])?)?;
        if let Some(token) = string(&node["xsecToken"]).or_else(|| string(&card["xsecToken"])) {
            link.query_pairs_mut().append_pair("xsec_token", token);
        }
        let cover = &card["cover"];
        let user = &card["user"];
        rows.push(json!({
            "id":id,"title":string(&card["displayTitle"]).unwrap_or("Xiaohongshu"),
            "uploader":string(&user["nickname"]).or_else(|| string(&user["nickName"]))
                .or_else(|| string(&owner["nickname"])).or_else(|| string(&owner["nickName"])),
            "webpage_url":link.as_str(), "catalog_kind":"note",
            "thumbnail":string(&cover["urlDefault"]).or_else(|| string(&cover["urlPre"]))
                .or_else(|| items(&cover["infoList"]).last().and_then(|item| string(&item["url"]))),
            "like_count":xhs_likes(&card["interactInfo"]["likedCount"]),
        }));
        if rows.len() >= limit {
            break;
        }
    }
    if rows.is_empty() {
        return Err(if videos_only {
            "Hồ sơ Xiaohongshu không trả ghi chú video công khai."
        } else if profile {
            "Hồ sơ Xiaohongshu không có ghi chú hoặc cần đăng nhập."
        } else {
            XHS_LOGIN
        }
        .into());
    }
    Ok(rows)
}

fn set_xhs_search(url: &mut supermooo_ai::reqwest::Url, keyword: &str) {
    url.set_path("/search_result/");
    url.query_pairs_mut()
        .append_pair("keyword", keyword)
        .append_pair("type", "51");
}

pub(super) async fn weibo_trending(
    backend: &Backend,
    limit: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<Value>> {
    let cookie = cookie(backend, "weibo")?;
    let route = backend.network.acquire(cancel).await?;
    let mut request = route
        .client
        .get("https://weibo.com/ajax/side/hotSearch")
        .header("User-Agent", USER_AGENT)
        .header("Referer", "https://weibo.com/")
        .header("Accept", "application/json")
        .timeout(Duration::from_secs(10));
    if let Some(cookie) = &cookie {
        request = request.header("Cookie", cookie.as_str()?);
    }
    let data = route
        .run(read_json(request, MAX_BODY, cancel), cancel)
        .await
        .map_err(|error| match status(error.as_ref()) {
            Some(301 | 302 | 303 | 307 | 308 | 401 | 403) => {
                "Weibo yêu cầu cookie còn hiệu lực ở Cài đặt → Nền tảng.".into()
            }
            _ => error,
        })?;
    let rows = items(&data["data"]["realtime"])
        .iter()
        .take(limit)
        .enumerate()
        .filter_map(|(index, item)| {
            let word = string(&item["word"])?;
            let mut link = parse_web_url("https://s.weibo.com/weibo").ok()?;
            link.query_pairs_mut().append_pair("q", word);
            Some(json!({
                "id":word, "title":format!("#{} {word}", index + 1),
                "webpage_url":link.as_str(), "view_count":integer(&item["num"]), "topic":true,
            }))
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return Err(
            "Weibo không trả danh sách hot search. Kiểm tra cookie nếu nguồn yêu cầu đăng nhập."
                .into(),
        );
    }
    Ok(rows)
}
