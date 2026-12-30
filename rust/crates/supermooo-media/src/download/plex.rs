use super::{DownloadFormat, DownloadRequest, RemoteMediaInfo, YtDlpDownloader, format_number};
use crate::ffmpeg::{FfmpegJob, Progress};
use quick_xml::{
    Reader, XmlVersion,
    events::{BytesStart, Event},
};
use reqwest::{Client, RequestBuilder, Url, header};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};
use supermooo_core::AppResult;
use supermooo_data::settings::field;
use supermooo_infrastructure::{
    cancellation::Cancellation,
    network::{account_route::read_body, router::parse_web_url},
};
use tokio::io::AsyncWriteExt;

const SERVER_SETTINGS: &str = "download.plex";
const DEFAULT_SERVER: &str = "http://127.0.0.1:32400";

pub(super) fn handles(url: &Url) -> bool {
    url.host_str() == Some("app.plex.tv") || metadata_key(url.path()).is_some()
}

fn digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn metadata_key(path: &str) -> Option<&str> {
    let path = path.trim_end_matches('/');
    let key = path.strip_prefix("/library/metadata/")?;
    digits(key.strip_suffix("/children").unwrap_or(key)).then_some(path)
}

fn part_extension(key: &str) -> Option<&str> {
    let mut segments = key.strip_prefix("/library/parts/")?.split('/');
    if !digits(segments.next()?) || !digits(segments.next()?) {
        return None;
    }
    let extension = segments.next()?.strip_prefix("file.")?;
    (segments.next().is_none()
        && !extension.is_empty()
        && extension.bytes().all(|byte| byte.is_ascii_alphanumeric()))
    .then_some(extension)
}

fn validate_server(input: &str) -> AppResult<Url> {
    let url = parse_web_url(input)?;
    let host = url.host_str().unwrap_or_default().trim_end_matches('.');
    if host == "plex.tv"
        || host.ends_with(".plex.tv")
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Nhập địa chỉ gốc của Plex Media Server, ví dụ http://127.0.0.1:32400.".into());
    }
    Ok(url)
}

fn request(client: &Client, uri: Url, token: &header::HeaderValue) -> RequestBuilder {
    client
        .get(uri)
        .header("X-Plex-Token", token.clone())
        .header("X-Plex-Product", "SuperMOOO")
        .header("X-Plex-Client-Identifier", "SuperMOOO-download")
}

#[derive(Default)]
struct Item {
    key: Option<String>,
    title: Option<String>,
    series: Option<String>,
    id: Option<String>,
    duration: Option<f64>,
    directory: bool,
    has_media: bool,
    parts: Vec<String>,
}

#[derive(Default)]
struct Metadata {
    identity: Option<String>,
    items: Vec<Item>,
}

fn xml_attr(tag: &BytesStart<'_>, name: &str) -> AppResult<Option<String>> {
    tag.try_get_attribute(name)?
        .map(|attr| Ok(attr.normalized_value(XmlVersion::Implicit1_0)?.into_owned()))
        .transpose()
}

fn parse_metadata(body: &[u8], cancel: &Cancellation) -> AppResult<Metadata> {
    let mut output = Metadata::default();
    let mut reader = Reader::from_reader(body);
    let mut path: Vec<Vec<u8>> = Vec::new();
    let mut root_seen = false;
    let mut first_media = false;
    loop {
        cancel.check()?;
        let event = reader.read_event()?;
        match event {
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                let name = tag.name();
                match path.as_slice() {
                    [] if !root_seen && name.as_ref() == b"MediaContainer" => {
                        root_seen = true;
                        output.identity = xml_attr(tag, "machineIdentifier")?;
                    }
                    [] => return Err("Server không trả metadata Plex hợp lệ.".into()),
                    [_] if matches!(name.as_ref(), b"Video" | b"Directory") => {
                        output.items.push(Item {
                            id: xml_attr(tag, "ratingKey")?,
                            key: xml_attr(tag, "key")?,
                            title: xml_attr(tag, "title")?,
                            series: xml_attr(tag, "grandparentTitle")?,
                            duration: xml_attr(tag, "duration")?
                                .and_then(|value| value.parse::<f64>().ok())
                                .filter(|ms| *ms > 0.0 && *ms < 86_400_000.0)
                                .map(|ms| ms / 1000.0),
                            directory: name.as_ref() == b"Directory",
                            ..Item::default()
                        });
                    }
                    [_, video] if video == b"Video" && name.as_ref() == b"Media" => {
                        let item = output.items.last_mut().ok_or("Thiếu video Plex.")?;
                        first_media = !item.has_media;
                        item.has_media = true;
                    }
                    [_, video, media]
                        if video == b"Video"
                            && media == b"Media"
                            && first_media
                            && name.as_ref() == b"Part" =>
                    {
                        output
                            .items
                            .last_mut()
                            .ok_or("Thiếu video Plex.")?
                            .parts
                            .push(xml_attr(tag, "key")?.unwrap_or_default());
                    }
                    _ => {}
                }
                if matches!(event, Event::Start(_)) {
                    path.push(name.as_ref().to_vec());
                    if path.len() > 64 {
                        return Err("Metadata Plex lồng quá sâu.".into());
                    }
                }
            }
            Event::End(_) => {
                path.pop().ok_or("Metadata Plex đóng thẻ sai.")?;
            }
            Event::DocType(_) => return Err("Metadata Plex chứa DTD.".into()),
            Event::Eof if root_seen && path.is_empty() => return Ok(output),
            Event::Eof => return Err("Server không trả metadata Plex hợp lệ.".into()),
            _ => {}
        }
    }
}

async fn metadata(
    client: &Client,
    url: Url,
    token: &header::HeaderValue,
    cancel: &Cancellation,
) -> AppResult<Metadata> {
    let body = read_body(
        request(client, url, token).timeout(Duration::from_secs(30)),
        4 * 1024 * 1024,
        cancel,
    )
    .await?;
    parse_metadata(&body, cancel)
}

struct Target {
    server: Url,
    key: String,
    token: header::HeaderValue,
}

impl YtDlpDownloader {
    pub fn plex_server(&self) -> AppResult<String> {
        let settings = self.settings.get(SERVER_SETTINGS)?;
        Ok(field(&settings, "ServerUrl")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_SERVER)
            .to_owned())
    }

    pub fn save_plex_server(&self, input: &str) -> AppResult<String> {
        let url = validate_server(input)?;
        self.settings
            .set_field(SERVER_SETTINGS, "ServerUrl", json!(url.as_str()))?;
        Ok(url.into())
    }

    async fn plex_target(
        &self,
        client: &Client,
        input: &Url,
        cancel: &Cancellation,
    ) -> AppResult<Target> {
        let server = validate_server(&self.plex_server()?)?;
        let token = self
            .secrets
            .get("platform:plex", "token")?
            .ok_or("Nhập token Plex tại Cài đặt → Nền tảng → Plex.")?;
        let mut token = header::HeaderValue::from_str(token.as_str()?.trim())
            .map_err(|_| "Token Plex không hợp lệ.")?;
        if token.is_empty() {
            return Err("Nhập token Plex tại Cài đặt → Nền tảng → Plex.".into());
        }
        token.set_sensitive(true);
        let key = if input.host_str() == Some("app.plex.tv") {
            let (path, query) = input
                .fragment()
                .and_then(|fragment| fragment.split_once('?'))
                .ok_or("Thiếu liên kết chi tiết Plex Web.")?;
            let (machine, _) = path
                .trim_start_matches('!')
                .strip_prefix("/server/")
                .and_then(|value| value.split_once('/'))
                .filter(|(machine, _)| {
                    !machine.is_empty() && machine.bytes().all(|byte| byte.is_ascii_alphanumeric())
                })
                .ok_or("Thiếu mã server trong liên kết Plex Web.")?;
            let mut fragment_url = server.clone();
            fragment_url.set_query(Some(query));
            let key = fragment_url
                .query_pairs()
                .find(|(name, _)| name == "key")
                .map(|(_, key)| key.into_owned())
                .ok_or("Thiếu mục phim/tập Plex trong liên kết.")?;
            let key = metadata_key(&key).ok_or("Đường dẫn metadata Plex không hợp lệ.")?;
            let identity = metadata(client, server.join("identity")?, &token, cancel).await?;
            if identity.identity.as_deref() != Some(machine) {
                return Err("Link Plex thuộc server khác với địa chỉ đã lưu.".into());
            }
            key.to_owned()
        } else {
            if input.origin() != server.origin()
                || input.query().is_some()
                || input.fragment().is_some()
            {
                return Err(
                    "Link Plex phải thuộc đúng server đã lưu và không chứa token trong URL.".into(),
                );
            }
            metadata_key(input.path())
                .ok_or("Đường dẫn metadata Plex không hợp lệ.")?
                .to_owned()
        };
        Ok(Target { server, key, token })
    }

    pub(super) async fn list_plex(
        &self,
        input: &Url,
        cancel: &Cancellation,
    ) -> AppResult<Vec<Value>> {
        let lease = self.network.acquire(cancel).await?;
        lease.run(async {
            let client = &lease.client;
            let target = self.plex_target(client, input, cancel).await?;
            let mut data = metadata(client, target.server.join(&target.key)?, &target.token, cancel).await?;
            if data.items.iter().all(|item| item.directory) && !target.key.ends_with("/children") {
                let url = target.server.join(&format!("{}/children?X-Plex-Container-Start=0&X-Plex-Container-Size=200", target.key))?;
                data = metadata(client, url, &target.token, cancel).await?;
            }
            let mut entries = Vec::new();
            for item in data.items.iter().filter(|item| !item.directory).chain(data.items.iter().filter(|item| item.directory)).take(200) {
                let Some(key) = item.key.as_deref().and_then(metadata_key) else { continue; };
                entries.push(json!({"title": item.title.as_deref().unwrap_or("Mục Plex"), "webpage_url": target.server.join(key)?.as_str(), "uploader": if item.directory {"Thư mục Plex"} else {"Plex Media Server"}, "directory": item.directory, "duration":item.duration}));
            }
            if entries.is_empty() {
                return Err("Không có phim/tập trong mục Plex này hoặc tài khoản không có quyền truy cập.".into());
            }
            Ok(entries)
        }, cancel).await
    }

    pub(super) async fn download_plex(
        &self,
        input: &Url,
        options: &DownloadRequest,
        work: &Path,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<(PathBuf, RemoteMediaInfo)> {
        let lease = self.network.acquire(cancel).await?;
        let (file, info) = lease
            .run(
                async {
                    let client = &lease.client;
                    let target = self.plex_target(client, input, cancel).await?;
                    let data = metadata(
                        client,
                        target.server.join(&target.key)?,
                        &target.token,
                        cancel,
                    )
                    .await?;
                    let mut videos = data.items.into_iter().filter(|item| !item.directory);
                    let video = videos.next().filter(|_| videos.next().is_none()).ok_or(
                        "Link Plex là thư mục/series. Lấy danh sách và chọn một tập để tải.",
                    )?;
                    let [key] = video.parts.as_slice() else {
                        return Err("Plex cần một file nguồn duy nhất cho mỗi mục tải.".into());
                    };
                    let extension = part_extension(key)
                        .ok_or("Plex không trả file nguồn trực tiếp có thể tải.")?;
                    let id = video
                        .id
                        .filter(|id| digits(id))
                        .ok_or("ID video Plex không hợp lệ.")?;
                    let media_url = target.server.join(&format!("{key}?download=1"))?;
                    let mut response = request(client, media_url, &target.token)
                        .timeout(Duration::from_secs(6 * 3600))
                        .send()
                        .await
                        .map_err(|_| "Không kết nối được Plex Media Server.")?;
                    if !response.status().is_success() {
                        return Err(format!(
                            "Plex trả HTTP {}. Kiểm tra địa chỉ, token và quyền tải.",
                            response.status().as_u16()
                        )
                        .into());
                    }
                    let mime = response
                        .headers()
                        .get(header::CONTENT_TYPE)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.split(';').next())
                        .map(str::trim)
                        .unwrap_or_default();
                    if matches!(
                        mime,
                        "text/html" | "application/json" | "application/xml" | "text/xml"
                    ) {
                        return Err("Plex trả trang thông báo thay vì file video.".into());
                    }
                    let file = work.join(format!("Plex_{id}.{extension}"));
                    let mut writer = tokio::fs::File::create_new(&file).await?;
                    let expected = response.content_length();
                    let mut size = 0_u64;
                    while let Some(chunk) = response
                        .chunk()
                        .await
                        .map_err(|_| "Mất kết nối khi tải file Plex.")?
                    {
                        cancel.check()?;
                        writer.write_all(&chunk).await?;
                        size += chunk.len() as u64;
                        if let Some(progress) = &progress {
                            let fraction =
                                expected.filter(|total| *total > 0).map_or(-1.0, |total| {
                                    (0.85 * size as f64 / total as f64).min(0.85)
                                });
                            progress(fraction, "Đang tải file gốc từ Plex");
                        }
                    }
                    writer.flush().await?;
                    if size == 0 || expected.is_some_and(|total| size != total) {
                        return Err("File Plex rỗng hoặc chưa tải đủ.".into());
                    }
                    let title = video.title.as_deref().unwrap_or("Video Plex");
                    let title = video
                        .series
                        .map_or_else(|| title.to_owned(), |series| format!("{series} - {title}"));
                    let info = RemoteMediaInfo {
                        url: input.as_str().into(),
                        platform: "plex".into(),
                        id: Some(id),
                        title: Some(title),
                        author: None,
                        duration_seconds: video.duration,
                        thumbnail_url: None,
                        extra: json!({"extension": format!(".{extension}")}),
                    };
                    Ok((file, info))
                },
                cancel,
            )
            .await?;
        drop(lease);
        if options.format == DownloadFormat::Best
            && options.section_start.is_none()
            && options.section_end.is_none()
        {
            return Ok((file, info));
        }
        let output = self
            .convert_plex(options, &file, info.duration_seconds, progress, cancel)
            .await?;
        Ok((output, info))
    }

    async fn convert_plex(
        &self,
        options: &DownloadRequest,
        file: &Path,
        duration: Option<f64>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<PathBuf> {
        let start = options.section_start.unwrap_or(0.0);
        let mut args: Vec<OsString> = Vec::new();
        if start > 0.0 {
            args.extend(["-ss".into(), format_number(start, 6).into()]);
        }
        args.extend(["-i".into(), file.into()]);
        if let Some(end) = options.section_end {
            args.extend(["-t".into(), format_number(end - start, 6).into()]);
        }
        let size = match options.format {
            DownloadFormat::Best4K => Some(2160),
            DownloadFormat::P1080 => Some(1080),
            DownloadFormat::P720 => Some(720),
            DownloadFormat::P480 => Some(480),
            _ => None,
        };
        let stem = file
            .file_stem()
            .ok_or("File Plex không hợp lệ.")?
            .to_string_lossy();
        let output = if options.format == DownloadFormat::AudioBest {
            args.extend(["-vn", "-c:a", "libmp3lame", "-b:a", "320k"].map(OsString::from));
            file.with_file_name(format!("{stem}.mp3"))
        } else {
            if let Some(height) = size {
                args.extend(["-vf".into(), format!("scale=-2:'min({height},ih)'").into()]);
                args.extend(
                    ["-c:v", "libx264", "-preset", "veryfast", "-crf", "21"].map(OsString::from),
                );
            } else {
                args.extend(["-c:v", "copy"].map(OsString::from));
            }
            if options.format == DownloadFormat::VideoMuted {
                args.push("-an".into());
            } else {
                args.extend(["-c:a", "aac", "-b:a", "192k"].map(OsString::from));
            }
            file.with_file_name(format!("{stem}_converted.mp4"))
        };
        let duration = options
            .section_end
            .or(duration)
            .map(|end| end - start)
            .filter(|length| *length > 0.0);
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    args,
                    Some(output.clone()),
                    duration,
                    "Đang chuyển định dạng Plex",
                ),
                progress,
                cancel,
            )
            .await?;
        Ok(output)
    }
}
