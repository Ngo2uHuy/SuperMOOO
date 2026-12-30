use super::{
    Backend, Client, Credentials, Source, json, number, parse_web_url, text, trend_providers::tikwm,
};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};
use supermooo_core::AppResult;
use supermooo_infrastructure::cancellation::{Cancellation, Cancelled};

pub(in crate::backend) async fn fetch(
    backend: &Backend,
    input: &str,
    platform: &str,
    limit: usize,
    cancel: &Cancellation,
) -> AppResult<Option<Value>> {
    let source = match platform {
        "bilibili" => Source::Bilibili,
        "tiktok" => Source::TikTok,
        _ => return Ok(None),
    };
    let credentials = Credentials::load(backend, source)?;
    let route = backend.network.acquire(cancel).await?;
    let client = credentials.client(&route, cancel);
    match source {
        Source::Bilibili => bilibili(&client, input, limit).await,
        Source::TikTok => tiktok(&client, input, limit).await,
        _ => Ok(None),
    }
}

async fn bilibili(client: &Client<'_>, input: &str, limit: usize) -> AppResult<Option<Value>> {
    let url = parse_web_url(input)?;
    let Some(bvid) = url.path_segments().into_iter().flatten().find(|part| {
        part.starts_with("BV")
            && part.len() == 12
            && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
    }) else {
        return Ok(None);
    };
    let mut comments = Vec::new();
    let mut seen = HashSet::new();
    let referer = "https://www.bilibili.com/";
    for page in 1..=limit.div_ceil(20) {
        if page > 1 {
            pause(client.cancel, 1).await?;
        }
        let target =
            format!("https://api.bilibili.com/x/v2/reply?type=1&sort=1&ps=20&pn={page}&oid={bvid}");
        let loaded = client.read(&target, Source::Bilibili, referer, None).await;
        client.cancel.check()?;
        let Ok(body) = loaded else { break };
        if number(&body["code"]) != Some(0) {
            break;
        }
        let data = &body["data"];
        let Some(items) = data["replies"].as_array() else {
            break;
        };
        let before = comments.len();
        for item in items {
            let Some(message) = text(&item["content"]["message"]) else {
                continue;
            };
            if text(&item["rpid"]).is_some_and(|id| !seen.insert(id)) {
                continue;
            }
            let member = &item["member"];
            let profile = number(&member["mid"])
                .filter(|id| *id > 0)
                .map(|id| format!("https://space.bilibili.com/{id}"));
            comments.push(json!({"author":text(&member["uname"]), "author_url":profile,
                "text":message, "like_count":number(&item["like"]), "timestamp":number(&item["ctime"])}));
        }
        if comments.len() == before
            || comments.len() >= limit
            || number(&data["page"]["count"]).is_some_and(|count| page as i64 * 20 >= count)
        {
            break;
        }
    }
    comments.truncate(limit);
    Ok((!comments.is_empty())
        .then(|| json!({"title":format!("Bilibili {bvid}"),"comments":comments})))
}

async fn tiktok(client: &Client<'_>, input: &str, limit: usize) -> AppResult<Option<Value>> {
    let Some(id) = tiktok_video_id(client, input).await? else {
        return Ok(None);
    };
    let public_url = format!("https://www.tiktok.com/video/{id}");
    let mut comments = tiktok_pages(client, &id, &public_url, limit, false).await?;
    if comments.is_empty() {
        comments = tiktok_pages(client, &id, &public_url, limit, true).await?;
    }
    if comments.is_empty() {
        return Ok(None);
    }
    let mut oembed = parse_web_url("https://www.tiktok.com/oembed")?;
    oembed.query_pairs_mut().append_pair("url", &public_url);
    let title = client
        .read(oembed.as_str(), Source::TikTok, &public_url, None)
        .await;
    client.cancel.check()?;
    let title = title
        .ok()
        .and_then(|body| text(&body["title"]).or_else(|| text(&body["author_name"])))
        .unwrap_or_else(|| format!("TikTok {id}"));
    Ok(Some(json!({"title":title,"comments":comments})))
}

async fn tiktok_video_id(client: &Client<'_>, input: &str) -> AppResult<Option<String>> {
    let mut url = parse_web_url(input)?;
    for _ in 0..4 {
        if supermooo_media::download::detect_platform(url.as_str()) != "tiktok" {
            return Ok(None);
        }
        let mut parts = url.path_segments().into_iter().flatten();
        if parts.find(|part| *part == "video").is_some()
            && let Some(id) = parts.next().filter(|id| {
                !id.is_empty() && id.len() <= 25 && id.bytes().all(|byte| byte.is_ascii_digit())
            })
        {
            return Ok(Some(id.into()));
        }
        let request = client
            .route
            .client
            .get(url.clone())
            .timeout(Duration::from_secs(5));
        let response = client
            .route
            .run(async { Ok(request.send().await?) }, client.cancel)
            .await;
        client.cancel.check()?;
        let next = response
            .ok()
            .filter(|response| response.status().is_redirection())
            .and_then(|response| {
                url.join(response.headers().get("location")?.to_str().ok()?)
                    .ok()
            })
            .and_then(|url| parse_web_url(url.as_str()).ok());
        let Some(next) = next else { return Ok(None) };
        url = next;
    }
    Ok(None)
}

async fn tiktok_pages(
    client: &Client<'_>,
    id: &str,
    public_url: &str,
    limit: usize,
    fallback: bool,
) -> AppResult<Vec<Value>> {
    let mut comments = Vec::new();
    let mut ids = HashSet::new();
    let mut cursors = HashSet::new();
    let mut cursor = 0;
    for page in 0..limit.div_ceil(20) {
        if page > 0 {
            pause(client.cancel, 1).await?;
        }
        if !cursors.insert(cursor) {
            break;
        }
        let cursor_text = cursor.to_string();
        let count = (limit - comments.len()).min(50).to_string();
        let loaded = if fallback {
            tikwm(
                client.route,
                client.cancel,
                "comment/list",
                &[
                    ("url", public_url),
                    ("cursor", &cursor_text),
                    ("count", &count),
                ],
            )
            .await
        } else {
            let mut target = parse_web_url("https://www.tiktok.com/api/comment/list/")?;
            target.query_pairs_mut().extend_pairs([
                ("aweme_id", id),
                ("cursor", &cursor_text),
                ("count", &count),
                ("aid", "1988"),
            ]);
            client
                .read(target.as_str(), Source::TikTok, public_url, None)
                .await
        };
        client.cancel.check()?;
        let Ok(body) = loaded else { break };
        let Some(items) = body["comments"].as_array() else {
            break;
        };
        let before = comments.len();
        for item in items {
            let Some(message) = text(&item["text"]) else {
                continue;
            };
            if text(&item["cid"]).is_some_and(|id| !ids.insert(id)) {
                continue;
            }
            let user = &item["user"];
            let handle = text(&user["unique_id"]).or_else(|| text(&user["sec_uid"]));
            let profile = handle
                .as_deref()
                .filter(|handle| {
                    handle
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
                })
                .map(|handle| format!("https://www.tiktok.com/@{handle}"));
            comments.push(json!({"author":text(&user["nickname"]).or(handle),"author_url":profile,
                "text":message,"like_count":number(&item["digg_count"]).or_else(|| number(&item["likes"])),"timestamp":number(&item["create_time"])}));
        }
        let more = body["has_more"].as_bool() == Some(true) || number(&body["has_more"]) == Some(1);
        let Some(next) = number(&body["cursor"]).filter(|n| *n >= 0) else {
            break;
        };
        if !more || comments.len() == before || comments.len() >= limit {
            break;
        }
        cursor = next;
    }
    comments.truncate(limit);
    Ok(comments)
}

async fn pause(cancel: &Cancellation, seconds: u64) -> AppResult<()> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Cancelled.into()),
        _ = tokio::time::sleep(Duration::from_secs(seconds)) => Ok(()),
    }
}
