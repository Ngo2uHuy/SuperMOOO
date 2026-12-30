use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use supermooo_core::AppResult;

pub fn validate_url(url: &str) -> AppResult<()> {
    http_endpoint(url).map(|_| ())
}

fn http_endpoint(url: &str) -> AppResult<reqwest::Url> {
    let mut address = reqwest::Url::parse(url).map_err(|_| "Địa chỉ TikFinity không hợp lệ.")?;
    if address.host_str() == Some("localhost") {
        address.set_host(Some("127.0.0.1"))?;
    }
    let ip = address
        .host_str()
        .unwrap_or_default()
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .ok();
    if address.scheme() != "ws"
        || ip.is_none_or(|ip| !ip.is_loopback())
        || !address.username().is_empty()
        || address.password().is_some()
        || address.fragment().is_some()
    {
        return Err(
            "Địa chỉ TikFinity phải là WebSocket cục bộ, ví dụ ws://localhost:21213/.".into(),
        );
    }
    address
        .set_scheme("http")
        .map_err(|_| "Địa chỉ TikFinity không hợp lệ.")?;
    Ok(address)
}

#[cfg(windows)]
pub async fn listen(
    url: &str,
    idle_minutes: u32,
    cancel: &crate::cancellation::Cancellation,
    mut receive: impl FnMut(Event) -> AppResult<()>,
    mut status: impl FnMut(&str),
) -> AppResult<()> {
    use crate::local_websocket;
    use std::time::{Duration, Instant};
    let address = http_endpoint(url)?;
    let client = reqwest::Client::builder()
        .http1_only()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let idle = Duration::from_secs(u64::from(idle_minutes.clamp(1, 120)) * 60);
    let lifetime = Instant::now();
    let mut deduper = Deduper::default();
    let mut delay = 1;
    while !cancel.is_cancelled() {
        let connected = tokio::select! {
            _ = cancel.cancelled() => break,
            result = tokio::time::timeout(Duration::from_secs(4), local_websocket::connect_loopback(&client, address.clone())) => result,
        };
        if let Ok(Ok(mut socket)) = connected {
            status("Đã kết nối TikFinity");
            while !cancel.is_cancelled() {
                let received = tokio::select! {
                    _ = cancel.cancelled() => break,
                    result = tokio::time::timeout(idle, local_websocket::read_text(&mut socket, 262_144)) => result,
                };
                let Ok(Ok(Some(frame))) = received else {
                    break;
                };
                delay = 1;
                let Ok(events) = parse(&frame) else {
                    continue;
                };
                for event in events {
                    cancel.check()?;
                    let elapsed = i64::try_from(lifetime.elapsed().as_millis()).unwrap_or(i64::MAX);
                    if !deduper.duplicate(&event, elapsed) {
                        receive(event)?;
                    }
                }
            }
        }
        if cancel.is_cancelled() {
            break;
        }
        status(&format!("Mất kết nối TikFinity · thử lại sau {delay} giây"));
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
        }
        delay = (delay * 2).min(30);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Chat,
    Gift,
    Like,
    Follow,
    Share,
    Member,
    ViewerCount,
    Subscribe,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub kind: Kind,
    pub user_id: String,
    pub nickname: String,
    pub avatar_url: String,
    pub text: String,
    pub gift_id: String,
    pub gift_name: String,
    pub gift_image: String,
    pub coins: u32,
    pub repeat_count: u32,
    pub repeat_end: bool,
    pub like_count: u32,
    pub viewer_count: u32,
    pub message_id: String,
}

pub fn parse(frame: &[u8]) -> AppResult<Vec<Event>> {
    if frame.len() > 262_144 {
        return Err("Gói TikFinity vượt 256 KiB.".into());
    }
    let raw: Value = serde_json::from_slice(frame)?;
    check_depth(&raw, 1)?;
    Ok(match &raw {
        Value::Array(batch) => batch.iter().take(100).filter_map(parse_one).collect(),
        _ => parse_one(&raw).into_iter().collect(),
    })
}

fn check_depth(value: &Value, depth: usize) -> AppResult<()> {
    if depth > 32 {
        return Err("Gói TikFinity lồng quá 32 mức.".into());
    }
    match value {
        Value::Object(object) => object
            .values()
            .try_for_each(|item| check_depth(item, depth + 1)),
        Value::Array(values) => values
            .iter()
            .try_for_each(|item| check_depth(item, depth + 1)),
        _ => Ok(()),
    }
}

fn parse_one(raw: &Value) -> Option<Event> {
    if !raw.is_object() {
        return None;
    }
    let data = child(raw, "data");
    let d = data.unwrap_or(raw);
    let name = event_name(raw).or_else(|| data.and_then(event_name))?;
    let kind = match name.as_str() {
        "chat" | "comment" | "message" => Kind::Chat,
        "member" | "join" | "viewerjoin" => Kind::Member,
        "gift" => Kind::Gift,
        "like" => Kind::Like,
        "follow" => Kind::Follow,
        "share" => Kind::Share,
        "subscribe" | "sub" => Kind::Subscribe,
        "roomuser" | "roomstats" | "viewercount" => Kind::ViewerCount,
        "social" => {
            let label = text(d, &["displayType", "label"])?.to_lowercase();
            if label.contains("follow") {
                Kind::Follow
            } else if label.contains("share") {
                Kind::Share
            } else {
                return None;
            }
        }
        _ => return None,
    };
    let nested = child(d, "user")
        .or_else(|| child(d, "userData"))
        .or_else(|| child(d, "author"));
    let user = nested.unwrap_or(d);
    let unique = text(user, &["uniqueId", "unique_id", "username"])
        .or_else(|| text(d, &["uniqueId", "unique_id", "username"]));
    let nickname = text(user, &["nickname", "displayName", "display_name"])
        .or_else(|| nested.and_then(|u| text(u, &["name"])))
        .or_else(|| text(d, &["nickname"]))
        .or_else(|| unique.clone());
    let id = text(user, &["userId", "user_id"])
        .or_else(|| nested.and_then(|u| text(u, &["id"])))
        .or_else(|| text(d, &["userId", "user_id"]))
        .or(unique)
        .or_else(|| nickname.clone());
    if id.is_none() && kind != Kind::ViewerCount {
        return None;
    }
    let message_id = text(d, &["msgId", "msg_id", "messageId", "eventId"])
        .or_else(|| text(raw, &["msgId", "eventId"]))
        .or_else(|| data.and_then(|_| text(raw, &["id"])));
    let empty = Value::Null;
    let mut event = Event {
        kind,
        user_id: clean(id.as_deref().unwrap_or_default(), 128),
        nickname: clean(nickname.as_deref().unwrap_or_default(), 80),
        avatar_url: image_url(
            &[
                (
                    child(user, "userDetails").unwrap_or(&empty),
                    &["profilePictureUrls"],
                ),
                (
                    child(d, "userDetails").unwrap_or(&empty),
                    &["profilePictureUrls"],
                ),
                (user, &["profilePictureUrls"]),
                (d, &["profilePictureUrls"]),
                (
                    child(user, "profilePicture").unwrap_or(&empty),
                    &["urls", "url_list"],
                ),
                (
                    user,
                    &[
                        "profilePictureUrlHD",
                        "profilePictureUrl",
                        "avatarUrl",
                        "avatar",
                        "picture",
                    ],
                ),
                (d, &["profilePictureUrl", "avatarUrl", "avatar"]),
            ],
            true,
        ),
        text: clean(
            text(d, &["comment", "text", "content", "message"])
                .as_deref()
                .unwrap_or_default(),
            1000,
        ),
        gift_id: String::new(),
        gift_name: String::new(),
        gift_image: String::new(),
        coins: 0,
        repeat_count: 1,
        repeat_end: true,
        like_count: number(d, &["likeCount", "like_count"])
            .or_else(|| (kind == Kind::Like).then(|| number(d, &["count"]).unwrap_or(1.0)))
            .unwrap_or_default()
            .clamp(0.0, 1_000_000.0) as u32,
        viewer_count: number(d, &["viewerCount", "viewer_count"])
            .unwrap_or_default()
            .clamp(0.0, f64::from(i32::MAX)) as u32,
        message_id: clean(message_id.as_deref().unwrap_or_default(), 128),
    };
    if kind == Kind::Gift {
        let gift = child(d, "gift")
            .or_else(|| child(d, "giftDetails"))
            .or_else(|| child(d, "extendedGiftInfo"))
            .unwrap_or(&empty);
        event.gift_id = clean(
            text(d, &["giftId", "gift_id"])
                .or_else(|| text(gift, &["id", "giftId", "gift_id"]))
                .as_deref()
                .unwrap_or_default(),
            128,
        );
        event.gift_name = clean(
            text(d, &["giftName", "gift_name"])
                .or_else(|| text(gift, &["giftName", "name"]))
                .as_deref()
                .unwrap_or_default(),
            100,
        );
        event.gift_image = image_url(
            &[
                (d, &["giftPictureUrl"]),
                (gift, &["giftPictureUrl", "imageUrl", "pictureUrl"]),
                (
                    child(gift, "giftImage").unwrap_or(&empty),
                    &["url", "giftPictureUrl"],
                ),
                (child(gift, "image").unwrap_or(&empty), &["url", "url_list"]),
                (
                    child(d, "extendedGiftInfo")
                        .and_then(|v| child(v, "image"))
                        .unwrap_or(&empty),
                    &["url", "url_list"],
                ),
            ],
            false,
        );
        event.repeat_count = number(d, &["repeatCount", "repeat_count", "count"])
            .unwrap_or(1.0)
            .clamp(1.0, 100_000.0) as u32;
        event.coins = number(gift, &["diamondCount", "diamond_count"])
            .or_else(|| number(d, &["diamondCount", "diamond_count", "coins"]))
            .or_else(|| {
                number(d, &["totalDiamondCount", "giftValue", "totalCoins"])
                    .map(|value| value / f64::from(event.repeat_count))
            })
            .unwrap_or_default()
            .clamp(0.0, 1_000_000.0) as u32;
        let streakable = number(d, &["giftType"])
            .or_else(|| number(gift, &["giftType"]))
            .is_none_or(|value| value == 1.0);
        event.repeat_end = !streakable
            || d.get("repeatEnd").is_none_or(|value| {
                value.is_null()
                    || value.as_bool() == Some(true)
                    || value.as_i64() == Some(1)
                    || value
                        .as_str()
                        .is_some_and(|text| text == "1" || text.eq_ignore_ascii_case("true"))
            });
    }
    Some(event)
}

fn image_url(sources: &[(&Value, &[&str])], prefer_still: bool) -> String {
    let mut fallback = None;
    for (source, fields) in sources {
        for name in *fields {
            let Some(value) = source.get(name) else {
                continue;
            };
            let values = value
                .as_array()
                .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
            for text in values
                .iter()
                .take(8)
                .filter_map(Value::as_str)
                .filter(|text| text.len() <= 2048)
            {
                let Ok(url) = reqwest::Url::parse(text) else {
                    continue;
                };
                if url.scheme() != "https"
                    || url.host_str().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                {
                    continue;
                }
                let path = url.path().to_ascii_lowercase();
                if !prefer_still
                    || [".jpeg", ".jpg", ".png"]
                        .iter()
                        .any(|ext| path.ends_with(ext) || path.contains(&format!("{ext}~")))
                {
                    return text.into();
                }
                fallback.get_or_insert(text);
            }
        }
    }
    fallback.unwrap_or_default().to_owned()
}

fn event_name(raw: &Value) -> Option<String> {
    let name: String = text(raw, &["event", "eventType", "type", "name"])?
        .to_ascii_lowercase()
        .chars()
        .filter(char::is_ascii_lowercase)
        .collect();
    (!name.is_empty()).then_some(name)
}

fn child<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|value| value.is_object())
}

fn text(value: &Value, fields: &[&str]) -> Option<String> {
    fields
        .iter()
        .filter_map(|key| value.get(*key))
        .find_map(|item| {
            let value = match item {
                Value::String(value) => value.trim().to_owned(),
                Value::Number(number) => number.to_string(),
                _ => return None,
            };
            (!value.is_empty()).then_some(value)
        })
}

fn number(value: &Value, fields: &[&str]) -> Option<f64> {
    fields.iter().find_map(|key| {
        let item = value.get(*key)?;
        item.as_f64()
            .or_else(|| item.as_str()?.trim().parse().ok())
            .filter(|value| value.is_finite())
    })
}

fn clean(value: &str, max: usize) -> String {
    let mut length = 0;
    value
        .chars()
        .take_while(|ch| {
            length += ch.len_utf16();
            length <= max
        })
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

#[derive(Default)]
pub struct Deduper {
    expires: HashMap<Identity, i64>,
    ordered: VecDeque<(Identity, i64)>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Identity {
    kind: Kind,
    packet: String,
    user: String,
    gift: String,
    gift_name: String,
    text: String,
    like_count: u32,
    viewer_count: u32,
    streak: Option<(u32, bool)>,
}

impl Deduper {
    pub fn duplicate(&mut self, event: &Event, now: i64) -> bool {
        const MAX: usize = 20_000;
        while self
            .ordered
            .front()
            .is_some_and(|(_, at)| *at <= now || self.ordered.len() >= MAX)
        {
            let Some((key, at)) = self.ordered.pop_front() else {
                break;
            };
            if self.expires.get(&key) == Some(&at) {
                self.expires.remove(&key);
            }
        }
        let known = !event.message_id.is_empty();
        let key = Identity {
            kind: event.kind,
            packet: event.message_id.clone(),
            user: if known {
                String::new()
            } else {
                event.user_id.clone()
            },
            gift: if known {
                String::new()
            } else {
                event.gift_id.clone()
            },
            gift_name: if known {
                String::new()
            } else {
                event.gift_name.clone()
            },
            text: if known {
                String::new()
            } else {
                event.text.clone()
            },
            like_count: if known { 0 } else { event.like_count },
            viewer_count: if known { 0 } else { event.viewer_count },
            streak: (event.kind == Kind::Gift).then_some((event.repeat_count, event.repeat_end)),
        };
        if self.expires.get(&key).is_some_and(|at| *at > now) {
            return true;
        }
        let expires = now.saturating_add(if known { 600_000 } else { 2500 });
        self.expires.insert(key.clone(), expires);
        self.ordered.push_back((key, expires));
        false
    }
}
