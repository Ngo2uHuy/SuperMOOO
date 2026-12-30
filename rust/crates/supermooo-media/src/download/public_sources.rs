use super::{RemoteMediaInfo, kwai};
use reqwest::Url;
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
use supermooo_core::AppResult;
use supermooo_infrastructure::{cancellation::Cancellation, network::router::parse_web_url};

pub const DESKTOP_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

#[derive(Clone, Copy)]
pub(super) enum Source {
    ReelShort,
    Hongguo,
    Kuaishou,
}

pub(super) struct Resolved {
    pub media_url: String,
    pub info: RemoteMediaInfo,
}

impl Source {
    pub fn detect(url: &Url) -> Option<Self> {
        match url.host_str()? {
            "www.reelshort.com" | "reelshort.com" => Some(Self::ReelShort),
            "www.hongguoduanju.com" | "hongguoduanju.com" => Some(Self::Hongguo),
            host if kwai::page_host(host) => Some(Self::Kuaishou),
            _ => None,
        }
    }

    pub async fn resolve(
        self,
        client: &reqwest::Client,
        url: Url,
        cancel: &Cancellation,
    ) -> AppResult<Resolved> {
        match self {
            Self::ReelShort => {
                let (page, html) = self.fetch(client, url, cancel).await?;
                reelshort(&page, &html)
            }
            Self::Hongguo => {
                let (page, html) = hongguo_player(client, url, cancel).await?;
                hongguo(&page, &html)
            }
            Self::Kuaishou => {
                if kwai::is_feed(&url) {
                    return Err("Hãy quét trang khám phá Kuaishou rồi chọn một video.".into());
                }
                let (page, html) = self.fetch(client, url, cancel).await?;
                if kwai::is_feed(&page) {
                    return Err("Liên kết Kuaishou đã chuyển về trang khám phá.".into());
                }
                kwai::resolve(&page, &html)
            }
        }
    }

    pub async fn list(
        self,
        client: &reqwest::Client,
        url: Url,
        limit: usize,
        cancel: &Cancellation,
    ) -> AppResult<Vec<Value>> {
        match self {
            Self::ReelShort => {
                let (page, html) = self.fetch(client, url, cancel).await?;
                if reel_kind(&page) == Some("episodes") {
                    return Ok(vec![catalog_row(reelshort(&page, &html)?.info)]);
                }
                reelshort_catalog(&page, &html)
            }
            Self::Hongguo => {
                let (page, html) = hongguo_player(client, url, cancel).await?;
                let candidates = hongguo_links(
                    &page,
                    &html,
                    hong_series(&page).ok_or("Thiếu mã phim Hongguo.")?,
                )?;
                let mut entries = hongguo(&page, &html)
                    .ok()
                    .map(|video| catalog_row(video.info))
                    .into_iter()
                    .collect::<Vec<_>>();
                for candidate in candidates
                    .into_iter()
                    .filter(|target| target != &page)
                    .take(19)
                {
                    let (target, body) = self.fetch(client, candidate, cancel).await?;
                    if let Ok(video) = hongguo(&target, &body) {
                        entries.push(catalog_row(video.info));
                    }
                }
                if entries.is_empty() {
                    return Err("Không tìm thấy tập Hongguo công khai.".into());
                }
                Ok(entries)
            }
            Self::Kuaishou if kwai::is_feed(&url) => {
                let (page, html) = self.fetch(client, url, cancel).await?;
                if !kwai::is_feed(&page) {
                    return Err("Trang khám phá Kuaishou đã chuyển hướng.".into());
                }
                kwai::feed(&html, limit)
            }
            Self::Kuaishou => {
                let info = self.resolve(client, url, cancel).await?.info;
                if info.extra["webpage_url"].is_string() {
                    Ok(vec![info.extra])
                } else {
                    Ok(vec![catalog_row(info)])
                }
            }
        }
    }

    fn validate(self, url: &Url) -> AppResult<()> {
        let same_source = matches!(
            (self, Self::detect(url)),
            (Self::ReelShort, Some(Self::ReelShort))
                | (Self::Hongguo, Some(Self::Hongguo))
                | (Self::Kuaishou, Some(Self::Kuaishou))
        );
        let valid_path = match self {
            Self::ReelShort => reel_kind(url).is_some(),
            Self::Hongguo => {
                hong_series(url).is_some() || url.path().trim_end_matches('/') == "/detail"
            }
            Self::Kuaishou => url.path() != "/",
        };
        if !same_source
            || url.scheme() != "https"
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || !valid_path
        {
            return Err(match self {
                Self::Kuaishou => "Dùng liên kết HTTPS của Kuaishou hoặc Kwai.",
                _ => "Dán liên kết HTTPS trang phim hoặc tập trên ReelShort hoặc Hongguo.",
            }
            .into());
        }
        Ok(())
    }

    async fn fetch(
        self,
        client: &reqwest::Client,
        mut url: Url,
        cancel: &Cancellation,
    ) -> AppResult<(Url, String)> {
        let maximum = match self {
            Self::ReelShort => 6,
            Self::Hongguo => 4,
            Self::Kuaishou => 8,
        } * 1024
            * 1024;
        let call = async {
            for hop in 0..=4 {
                self.validate(&url)?;
                let mut request = client.get(url.clone());
                let agent = if matches!(self, Self::Kuaishou) {
                    request = request.header("Referer", "https://v.kuaishou.com/");
                    if url.domain().is_some_and(|host| {
                        host.ends_with("kuaishou.com") || host.ends_with("gifshow.com")
                    }) {
                        kwai::MOBILE_AGENT
                    } else {
                        DESKTOP_AGENT
                    }
                } else {
                    DESKTOP_AGENT
                };
                let mut response = request
                    .header("User-Agent", agent)
                    .send()
                    .await
                    .map_err(|_| "Không kết nối được trang nguồn.")?;
                if response.status().is_redirection() && !matches!(self, Self::Hongguo) && hop < 4 {
                    let next = response
                        .headers()
                        .get(reqwest::header::LOCATION)
                        .and_then(|value| value.to_str().ok())
                        .ok_or("Trang nguồn chuyển hướng thiếu địa chỉ.")?;
                    url = url.join(next)?;
                    continue;
                }
                if !response.status().is_success() {
                    return Err(
                        format!("Trang nguồn trả HTTP {}.", response.status().as_u16()).into(),
                    );
                }
                let mut body = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| "Không đọc được trang nguồn.")?
                {
                    if body.len().saturating_add(chunk.len()) > maximum {
                        return Err("Trang nguồn vượt giới hạn kích thước.".into());
                    }
                    body.extend_from_slice(&chunk);
                }
                return Ok((url, String::from_utf8_lossy(&body).into_owned()));
            }
            Err("Trang nguồn chuyển hướng quá nhiều.".into())
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(supermooo_infrastructure::cancellation::Cancelled.into()),
            result = tokio::time::timeout(Duration::from_secs(40), call) => result.map_err(|_| "Hết thời gian chờ trang nguồn.")?,
        }
    }
}

fn reel_kind(url: &Url) -> Option<&str> {
    let mut parts = url.path().trim_end_matches('/').rsplit('/');
    parts.next()?;
    parts
        .next()
        .filter(|part| matches!(*part, "movie" | "episodes"))
}

fn catalog_row(info: RemoteMediaInfo) -> Value {
    json!({"id": info.id, "title": info.title, "uploader": info.author, "duration": info.duration_seconds, "thumbnail": info.thumbnail_url, "webpage_url": info.url, "upload_date": info.extra["upload_date"]})
}

fn next_data(html: &str) -> AppResult<Value> {
    let regex = regex::Regex::new(
        r#"(?is)<script\b[^>]*\bid=[\"']__NEXT_DATA__[\"'][^>]*>(.*?)</script>"#,
    )?;
    let body = regex
        .captures(html)
        .and_then(|capture| capture.get(1))
        .ok_or("Trang ReelShort không có dữ liệu tập.")?
        .as_str();
    Ok(serde_json::from_str(body).map_err(|_| "Dữ liệu trang ReelShort không hợp lệ.")?)
}

fn string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn media_url(value: &str, reelshort: bool) -> AppResult<Url> {
    let url = parse_web_url(value)?;
    let host = url.host_str().unwrap_or_default();
    let valid_host = if reelshort {
        host.ends_with(".crazymaplestudios.com") || host.ends_with(".reelshort.com")
    } else {
        host == "hongguoduanju.com" || host == "www.hongguoduanju.com"
    };
    let path = url.path().to_ascii_lowercase();
    if url.scheme() != "https"
        || url.port().is_some()
        || !valid_host
        || !(path.ends_with(".mp4") || path.ends_with(".m3u8"))
    {
        return Err("Nguồn không trả luồng video HTTPS công khai hợp lệ.".into());
    }
    Ok(url)
}

fn reelshort(page: &Url, html: &str) -> AppResult<Resolved> {
    if reel_kind(page) != Some("episodes") {
        return Err(
            "Liên kết ReelShort là cả bộ phim. Lấy danh sách để chọn tập công khai.".into(),
        );
    }
    let root = next_data(html)?;
    let data = reel_data(&root)?;
    let serial = data.get("serial_number").and_then(Value::as_i64);
    let paid_start = data
        .get("paid_start")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    if serial.is_some_and(|number| paid_start > 0 && number >= paid_start) {
        return Err("Tập ReelShort này bị khóa hoặc trả phí.".into());
    }
    let media = media_url(
        data["video_url"]
            .as_str()
            .ok_or("ReelShort không trả luồng video công khai.")?,
        true,
    )?;
    let title = string(data, "book_title").unwrap_or_else(|| "ReelShort".into());
    let title = serial.map_or(title.clone(), |number| format!("{title} — Tập {number}"));
    Ok(Resolved {
        media_url: media.to_string(),
        info: RemoteMediaInfo {
            url: page.to_string(),
            platform: "reelshort".into(),
            id: string(data, "chapter_id"),
            title: Some(title),
            author: Some("ReelShort".into()),
            duration_seconds: data["duration"]
                .as_f64()
                .filter(|duration| *duration > 0.0 && *duration < 86400.0),
            thumbnail_url: string(data, "video_pic").or_else(|| string(data, "book_pic")),
            extra: json!({"access":"public", "series":data["book_title"], "episode":serial}),
        },
    })
}

fn reel_data(root: &Value) -> AppResult<&Value> {
    let props = &root["props"]["pageProps"];
    if !props["data"].is_object() {
        return Err("ReelShort không trả thông tin bộ phim hoặc tập này.".into());
    }
    if props["web_prohibit"].as_i64() != Some(0) {
        return Err("ReelShort không cho phép xem nội dung này trên web.".into());
    }
    Ok(&props["data"])
}

fn links(page: &Url, html: &str) -> AppResult<Vec<Url>> {
    let pattern = regex::Regex::new(r#"(?i)\bhref=[\"']([^\"']+)[\"']"#)?;
    Ok(pattern
        .captures_iter(html)
        .filter_map(|capture| {
            let href = quick_xml::escape::unescape(capture.get(1)?.as_str()).ok()?;
            page.join(&href).ok()
        })
        .collect())
}

fn reelshort_catalog(page: &Url, html: &str) -> AppResult<Vec<Value>> {
    let root = next_data(html)?;
    let data = reel_data(&root)?;
    let id = data["book_id"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or("ReelShort không trả mã phim.")?;
    let episodes = data["online_base"]
        .as_array()
        .ok_or("ReelShort không trả danh sách tập công khai.")?;
    let title = data["book_title"].as_str().unwrap_or("ReelShort");
    let paid_start = data["paid_start"].as_i64().unwrap_or_default();
    if paid_start <= 0 && data["is_paid"].as_i64() != Some(0) {
        return Err("Không xác định được các tập ReelShort miễn phí.".into());
    }
    let links = links(page, html)?
        .into_iter()
        .filter(|link| {
            Source::ReelShort.validate(link).is_ok() && reel_kind(link) == Some("episodes")
        })
        .collect::<Vec<_>>();
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for episode in episodes {
        let Some(serial) = episode["serial_number"]
            .as_i64()
            .filter(|number| *number >= 0)
        else {
            continue;
        };
        let Some(chapter) = episode["chapter_id"]
            .as_str()
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        if episode["status"].as_i64() != Some(1) || paid_start > 0 && serial >= paid_start {
            continue;
        }
        let suffix = format!("-{id}-{chapter}");
        let Some(link) = links.iter().find(|link| link.path().ends_with(&suffix)) else {
            continue;
        };
        if seen.insert(link.path()) {
            entries.push(json!({"id": chapter, "title":format!("{title} — Tập {serial}"), "uploader":"ReelShort", "webpage_url":link.as_str(), "thumbnail": episode.get("video_pic").or_else(|| data.get("book_pic")), "timestamp":episode["publish_at"]}));
        }
        if entries.len() == 200 {
            break;
        }
    }
    if entries.is_empty() {
        return Err("Bộ phim ReelShort này không có tập công khai để tải.".into());
    }
    Ok(entries)
}

fn digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn hong_episode_id(value: &str) -> bool {
    digits(value)
        || value.strip_prefix("v1_").is_some_and(|id| {
            (8..=128).contains(&id.len())
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        })
}

fn hong_series(url: &Url) -> Option<&str> {
    let mut parts = url
        .path()
        .trim_end_matches('/')
        .strip_prefix("/player/")?
        .split('/');
    let series = parts.next().filter(|part| digits(part))?;
    (parts.next().is_none_or(hong_episode_id) && parts.next().is_none()).then_some(series)
}

fn hongguo_links(page: &Url, html: &str, series: &str) -> AppResult<Vec<Url>> {
    let mut seen = HashSet::new();
    Ok(links(page, html)?
        .into_iter()
        .filter(|link| {
            Source::Hongguo.validate(link).is_ok()
                && hong_series(link) == Some(series)
                && seen.insert(link.clone())
        })
        .take(20)
        .collect())
}

async fn hongguo_player(
    client: &reqwest::Client,
    url: Url,
    cancel: &Cancellation,
) -> AppResult<(Url, String)> {
    let (page, html) = Source::Hongguo.fetch(client, url, cancel).await?;
    if hong_series(&page).is_some() {
        return Ok((page, html));
    }
    let series = page
        .query_pairs()
        .find_map(|(key, value)| (key == "series_id" && digits(&value)).then_some(value))
        .ok_or("Liên kết Hongguo thiếu series_id hợp lệ.")?;
    let player = hongguo_links(&page, &html, &series)?
        .into_iter()
        .next()
        .ok_or("Hongguo không công khai trang tập của bộ phim này.")?;
    Source::Hongguo.fetch(client, player, cancel).await
}

fn hongguo(page: &Url, html: &str) -> AppResult<Resolved> {
    let regex = regex::Regex::new(
        r#"(?is)<script\b[^>]*\btype=[\"']application/ld\+json[\"'][^>]*>(.*?)</script>"#,
    )?;
    for capture in regex.captures_iter(html) {
        let Ok(root) =
            serde_json::from_str::<Value>(capture.get(1).map_or("", |value| value.as_str()))
        else {
            continue;
        };
        let empty = &[];
        let objects = root.as_array().map(Vec::as_slice).unwrap_or(empty);
        let graph = root["@graph"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(empty);
        let objects = std::iter::once(&root).chain(objects).chain(graph);
        for item in objects {
            if item["@type"].as_str() != Some("VideoObject") {
                continue;
            }
            let media = item["contentUrl"]
                .as_str()
                .and_then(|value| media_url(value, false).ok());
            let Some(media) = media else { continue };
            let parts = media.path().split('/').collect::<Vec<_>>();
            let ["", "video", "public", id, file] = parts.as_slice() else {
                continue;
            };
            if !hong_episode_id(id) || !file.strip_suffix("p.mp4").is_some_and(digits) {
                continue;
            }
            let date = item["uploadDate"].as_str().and_then(|date| date.get(..10)).filter(|date| {
                let parts = date.split('-').collect::<Vec<_>>();
                matches!(parts.as_slice(), [year, month, day] if year.len() == 4 && month.len() == 2 && day.len() == 2 && digits(year) && digits(month) && digits(day))
            }).map(|date| date.replace('-', ""));
            return Ok(Resolved {
                media_url: media.to_string(),
                info: RemoteMediaInfo {
                    url: page.to_string(),
                    platform: "hongguo".into(),
                    id: Some((*id).into()),
                    title: string(item, "name"),
                    author: Some("Hongguo".into()),
                    duration_seconds: item["duration"].as_str().and_then(iso_duration),
                    thumbnail_url: string(item, "image")
                        .or_else(|| item["thumbnailUrl"][0].as_str().map(str::to_owned)),
                    extra: json!({"availability":"public", "ext":"mp4", "upload_date":date, "height":item["height"]}),
                },
            });
        }
    }
    Err("Hongguo không công khai luồng video của tập này trên web.".into())
}

fn iso_duration(value: &str) -> Option<f64> {
    let mut rest = value.strip_prefix("PT")?;
    let mut seconds = 0.0;
    for (suffix, scale) in [('H', 3600.0), ('M', 60.0), ('S', 1.0)] {
        if let Some((number, tail)) = rest.split_once(suffix) {
            let number = number
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite() && *value >= 0.0)?;
            seconds += number * scale;
            rest = tail;
        }
    }
    (rest.is_empty() && seconds > 0.0 && seconds < 86_400.0).then_some(seconds)
}
