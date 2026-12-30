use super::{RemoteMediaInfo, public_sources::Resolved};
use regex::Regex;
use reqwest::Url;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::LazyLock};
use supermooo_core::AppResult;
use supermooo_infrastructure::network::router::parse_web_url;

pub(super) const FEED_URL: &str = "https://www.kwai.com/foryou";
pub(super) const MOBILE_AGENT: &str =
    "Mozilla/5.0 (iPhone; CPU iPhone OS 16_6 like Mac OS X) AppleWebKit/605.1.15";

static CLIP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:timestamp:\s*([0-9]+|[A-Za-z_$]\w*)\s*,\s*)?\bcaption:\s*("(?:\\.|[^"\\])*"|[A-Za-z_$]\w*)"#)
        .expect("Biểu thức dữ liệu Kwai")
});
static VIDEO_SRC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<(?:video|source)\b[^>]*\ssrc\s*=\s*["']([^"']+)["']"#)
        .expect("Biểu thức nguồn video")
});
static POSTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<video\b[^>]*\bposter\s*=\s*["']([^"']+)["']"#).expect("Biểu thức ảnh bìa")
});
static TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<title>(.*?)</title>").expect("Biểu thức tiêu đề"));

struct Clip {
    id: String,
    title: String,
    author: Option<String>,
    handle: Option<String>,
    media: Url,
    thumbnail: Option<String>,
    timestamp: Option<i64>,
    views: Option<i64>,
    likes: Option<i64>,
    comments: Option<i64>,
}

fn domain(host: &str, domains: &[&str]) -> bool {
    domains.iter().any(|base| {
        host == *base
            || host
                .strip_suffix(base)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

pub(super) fn page_host(host: &str) -> bool {
    domain(host, &["kwai.com", "kuaishou.com", "gifshow.com"])
}

pub(super) fn is_feed(page: &Url) -> bool {
    page.host_str()
        .is_some_and(|host| domain(host, &["kwai.com"]))
        && matches!(page.path().trim_end_matches('/'), "/explore" | "/foryou")
}

fn media_url(value: &str) -> Option<Url> {
    let url = parse_web_url(value).ok()?;
    (url.scheme() == "https"
        && url.port().is_none()
        && url.path().to_ascii_lowercase().ends_with(".mp4")
        && domain(
            url.host_str()?,
            &[
                "kwai.net",
                "kwai.com",
                "kuaishou.com",
                "kwaicdn.com",
                "gifshow.com",
                "yximgs.com",
            ],
        ))
    .then_some(url)
}

fn html_text(value: &str) -> String {
    quick_xml::escape::unescape(value).map_or_else(|_| value.to_owned(), |value| value.into_owned())
}

fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    Some(text.split_once(key)?.1.trim_start())
}

fn number(text: &str, key: &str) -> Option<i64> {
    let (value, _) = field(text, key)?.split_once([',', '}'])?;
    value.trim().parse::<i64>().ok().filter(|value| *value >= 0)
}

fn string_field(text: &str, key: &str) -> Option<String> {
    let value = field(text, key)?;
    let mut chars = value.strip_prefix('"')?.char_indices();
    while let Some((index, ch)) = chars.next() {
        match ch {
            '\\' => {
                chars.next()?;
            }
            '"' => return serde_json::from_str(&value[..index + 2]).ok(),
            _ => (),
        }
    }
    None
}

fn cdn(text: &str, key: &str) -> Option<String> {
    let (entries, _) = field(text, key)?.split_once(']')?;
    string_field(entries, "url:")
}

fn valid_id(id: &str) -> bool {
    (1..=80).contains(&id.len())
        && id
            .bytes()
            .all(|value| value.is_ascii_alphanumeric() || b"-_".contains(&value))
}

fn clips(html: &str) -> impl Iterator<Item = Clip> + '_ {
    let state = html
        .split_once("window.__NUXT__")
        .and_then(|(_, rest)| rest.split_once("</script>"))
        .map_or("", |(script, _)| script);
    let mut entries = CLIP.captures_iter(state).peekable();
    std::iter::from_fn(move || {
        while let Some(caption) = entries.next() {
            let end = entries
                .peek()
                .map_or(state.len(), |next| next.get(0).unwrap().start());
            let row = &state[caption.get(0).unwrap().end()..end];
            let Some(id) = string_field(row, "photo_id_str:").filter(|id| valid_id(id)) else {
                continue;
            };
            let Some(media) = cdn(row, "main_mv_urls:").and_then(|value| media_url(&value)) else {
                continue;
            };
            let title = serde_json::from_str::<String>(&caption[2]).unwrap_or_default();
            let title = html_text(title.trim());
            return Some(Clip {
                id,
                title,
                author: string_field(row, "user_name:"),
                handle: string_field(row, "kwai_id:").filter(|value| valid_id(value)),
                media,
                thumbnail: cdn(row, "cover_thumbnail_urls:")
                    .and_then(|value| parse_web_url(&value).ok())
                    .map(Into::into),
                timestamp: caption
                    .get(1)
                    .and_then(|value| value.as_str().parse::<i64>().ok())
                    .map(|timestamp| timestamp / 1000),
                views: number(row, "view_count:"),
                likes: number(row, "like_count:"),
                comments: number(row, "comment_count:"),
            });
        }
        None
    })
}

impl Clip {
    fn page(&self) -> String {
        match &self.handle {
            Some(handle) => format!("https://www.kwai.com/@{handle}/video/{}", self.id),
            None => format!("https://www.kwai.com/video/{}", self.id),
        }
    }

    fn row(&self, page: &str) -> Value {
        let title = if self.title.is_empty() {
            "Kuaishou"
        } else {
            self.title.as_str()
        };
        json!({
            "id": self.id, "title": title.chars().take(80).collect::<String>(),
            "uploader": self.author.as_ref().or(self.handle.as_ref()), "channel_id": self.handle,
            "webpage_url": page, "thumbnail": self.thumbnail, "timestamp": self.timestamp,
            "view_count": self.views, "like_count": self.likes, "comment_count": self.comments,
        })
    }
}

pub(super) fn feed(html: &str, limit: usize) -> AppResult<Vec<Value>> {
    let mut seen = HashSet::new();
    let rows = clips(html)
        .filter(|clip| seen.insert(clip.id.clone()))
        .take(limit)
        .map(|clip| clip.row(&clip.page()))
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return Err("Kuaishou không trả video công khai trong trang khám phá.".into());
    }
    Ok(rows)
}

pub(super) fn resolve(page: &Url, html: &str) -> AppResult<Resolved> {
    let id = page
        .path_segments()
        .and_then(|mut parts| parts.rfind(|part| !part.is_empty()))
        .filter(|part| valid_id(part));
    if let Some(clip) = id.and_then(|id| clips(html).find(|clip| clip.id == id)) {
        let info = RemoteMediaInfo {
            url: page.as_str().into(),
            platform: "kuaishou".into(),
            id: Some(clip.id.clone()),
            title: (!clip.title.is_empty()).then(|| clip.title.clone()),
            author: clip.author.clone().or_else(|| clip.handle.clone()),
            duration_seconds: None,
            thumbnail_url: clip.thumbnail.clone(),
            extra: clip.row(page.as_str()),
        };
        return Ok(Resolved {
            media_url: clip.media.into(),
            info,
        });
    }
    if page
        .host_str()
        .is_some_and(|host| domain(host, &["kwai.com"]))
        && page.path().contains("/video/")
        && html.contains("window.__NUXT__")
    {
        return Err("Kwai không trả luồng MP4 cho video đã chọn.".into());
    }
    let media = VIDEO_SRC
        .captures_iter(html)
        .find_map(|capture| media_url(&html_text(&capture[1])))
        .ok_or("Trang Kuaishou không có luồng MP4 công khai.")?;
    let title = TITLE.captures(html).map(|capture| {
        html_text(&capture[1])
            .replace(" - 快手", "")
            .trim()
            .to_owned()
    });
    let thumbnail = POSTER
        .captures(html)
        .and_then(|capture| parse_web_url(&html_text(&capture[1])).ok())
        .map(Into::into);
    Ok(Resolved {
        media_url: media.into(),
        info: RemoteMediaInfo {
            url: page.as_str().into(),
            platform: "kuaishou".into(),
            id: id.map(str::to_owned),
            title,
            author: None,
            duration_seconds: None,
            thumbnail_url: thumbnail,
            extra: Value::Null,
        },
    })
}
