use crate::{
    ffmpeg::{FfmpegRunner, Progress},
    overlay::TemporaryDirectory,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::AppResult;
use supermooo_data::secrets::{Secret, SecretStore};
use supermooo_data::settings::SettingsStore;
use supermooo_infrastructure::{
    cancellation::Cancellation,
    network::router::{NetworkRouter, parse_web_url},
    process::{self, LineSink, ProcessResult, ProcessSpec, StdinWriter},
    tools::{ToolKind, ToolLocator},
};
use tokio::io::AsyncWriteExt;

mod kwai;
mod plex;
mod public_sources;

pub const KUAISHOU_FEED_URL: &str = kwai::FEED_URL;

#[derive(Default)]
struct ToolRoute<'a> {
    proxy: Option<&'a str>,
    cookie: Option<&'a Secret>,
    referer: Option<&'a str>,
    allow_user_config: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadFormat {
    #[default]
    Best,
    Best4K,
    P1080,
    P720,
    P480,
    AudioBest,
    VideoMuted,
}
impl DownloadFormat {
    pub const ALL: [Self; 7] = [
        Self::Best,
        Self::Best4K,
        Self::P1080,
        Self::P720,
        Self::P480,
        Self::AudioBest,
        Self::VideoMuted,
    ];
    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Best4K => &[
                "-f",
                "bv*[height<=2160]+ba/bv*+ba/b",
                "-S",
                "res,fps,vcodec:h264,acodec:m4a",
                "--merge-output-format",
                "mp4",
            ],
            Self::P1080 => &[
                "-f",
                "bv*[height<=1080]+ba/b[height<=1080]/b",
                "-S",
                "res,fps,vcodec:h264,acodec:m4a",
                "--merge-output-format",
                "mp4",
            ],
            Self::P720 => &[
                "-f",
                "bv*[height<=720]+ba/b[height<=720]/b",
                "-S",
                "res,fps,vcodec:h264,acodec:m4a",
                "--merge-output-format",
                "mp4",
            ],
            Self::P480 => &[
                "-f",
                "bv*[height<=480]+ba/b[height<=480]/b",
                "-S",
                "res,fps,vcodec:h264,acodec:m4a",
                "--merge-output-format",
                "mp4",
            ],
            Self::AudioBest => &[
                "-f",
                "ba/b",
                "-x",
                "--audio-format",
                "mp3",
                "--audio-quality",
                "320K",
            ],
            Self::VideoMuted => &[
                "-f",
                "bv*/b",
                "-S",
                "res,fps,vcodec:h264,acodec:m4a",
                "--merge-output-format",
                "mp4",
            ],
            Self::Best => &[
                "-f",
                "bv*+ba/b",
                "-S",
                "res,fps,vcodec:h264,acodec:m4a",
                "--merge-output-format",
                "mp4",
            ],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DownloadRequest {
    pub url: String,
    pub output_folder: PathBuf,
    pub format: DownloadFormat,
    pub no_watermark: bool,
    pub cookie_platform: Option<String>,
    pub section_start: Option<f64>,
    pub section_end: Option<f64>,
}
impl Default for DownloadRequest {
    fn default() -> Self {
        Self {
            url: String::new(),
            output_folder: PathBuf::new(),
            format: DownloadFormat::Best,
            no_watermark: true,
            cookie_platform: None,
            section_start: None,
            section_end: None,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteMediaInfo {
    pub url: String,
    pub platform: String,
    pub id: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub duration_seconds: Option<f64>,
    pub thumbnail_url: Option<String>,
    pub extra: serde_json::Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadResult {
    pub file_path: PathBuf,
    pub size_bytes: u64,
    pub info: RemoteMediaInfo,
}

pub struct YtDlpDownloader {
    tools: ToolLocator,
    paths: supermooo_core::paths::AppPaths,
    network: Arc<NetworkRouter>,
    secrets: SecretStore,
    settings: SettingsStore,
    ffmpeg: Arc<FfmpegRunner>,
}
impl YtDlpDownloader {
    pub fn new(
        paths: supermooo_core::paths::AppPaths,
        tools: ToolLocator,
        network: Arc<NetworkRouter>,
        secrets: SecretStore,
        settings: SettingsStore,
        ffmpeg: Arc<FfmpegRunner>,
    ) -> Arc<Self> {
        Arc::new(Self {
            paths,
            tools,
            network,
            secrets,
            settings,
            ffmpeg,
        })
    }

    fn platform_cookie(&self, target: &str, expected: Option<&str>) -> AppResult<Option<Secret>> {
        let Ok(url) = parse_web_url(target) else {
            // yt-dlp nhận cả truy vấn dạng ytsearch10: không có tên miền để gắn cookie.
            return Ok(None);
        };
        let Some(platform) = url.host_str().and_then(platform_for_host) else {
            return Ok(None);
        };
        if url.scheme() != "https" {
            return Ok(None);
        }
        if let Some(expected) = expected.map(str::trim).filter(|value| !value.is_empty())
            && !canonical_platform(expected).eq_ignore_ascii_case(platform)
        {
            return Err("Nền tảng của cookie không khớp tên miền nguồn.".into());
        }
        self.secrets.get(&format!("platform:{platform}"), "cookie")
    }

    async fn run_tool(
        &self,
        args: Vec<OsString>,
        route: ToolRoute<'_>,
        sink: Option<LineSink>,
        cancel: &Cancellation,
    ) -> AppResult<ProcessResult> {
        let cookie = route.cookie.map(Secret::as_str).transpose()?;
        if cookie.is_some_and(|value| value.bytes().any(|byte| byte.is_ascii_control())) {
            return Err(
                "Cookie nền tảng chứa ký tự điều khiển. Hãy lưu lại cookie trong Cài đặt.".into(),
            );
        }
        let cookie = cookie.map(str::trim).filter(|value| !value.is_empty());
        let mut arguments = vec!["--encoding".into(), "utf-8".into()];
        let custom_config = route.proxy.is_some() || cookie.is_some() || route.referer.is_some();
        if !route.allow_user_config || custom_config {
            arguments.push("--ignore-config".into());
        }
        let input = if custom_config {
            // yt-dlp đọc thông tin đăng nhập từ stdin để tránh lộ qua command line.
            arguments.extend(["--config-locations".into(), "-".into()]);
            let mut config = format!(
                "--proxy {}\n",
                serde_json::to_string(route.proxy.unwrap_or_default())?
            );
            if let Some(cookie) = cookie {
                config.push_str("--add-header ");
                config.push_str(&serde_json::to_string(&format!("Cookie:{cookie}"))?);
                config.push('\n');
            }
            if let Some(referer) = route.referer {
                config.push_str(&format!(
                    "--user-agent {}\n--referer {}\n",
                    serde_json::to_string(public_sources::DESKTOP_AGENT)?,
                    serde_json::to_string(referer)?
                ));
            }
            let writer: StdinWriter = Box::new(move |mut pipe| {
                Box::pin(async move {
                    pipe.write_all(config.as_bytes()).await?;
                    pipe.shutdown().await?;
                    Ok(())
                })
            });
            Some(writer)
        } else {
            arguments.extend(["--proxy".into(), "".into()]);
            None
        };
        arguments.extend(args);
        let mut spec = ProcessSpec::new(self.tools.resolve(ToolKind::YtDlp)?, arguments);
        spec.environment = self.paths.child_environment();
        if route.proxy.is_some() {
            spec.environment.insert("NO_PROXY".into(), String::new());
        }
        spec.capture_stdout = true;
        process::run_with_stdin(spec, sink, cancel, None, input).await
    }

    async fn run_on_app_route(
        &self,
        args: Vec<OsString>,
        target: &str,
        cancel: &Cancellation,
    ) -> AppResult<ProcessResult> {
        let cookie = self.platform_cookie(target, None)?;
        let lease = self.network.acquire(cancel).await?;
        lease
            .run(
                self.run_tool(
                    args,
                    ToolRoute {
                        proxy: lease.tools_proxy(),
                        cookie: cookie.as_ref(),
                        ..Default::default()
                    },
                    None,
                    cancel,
                ),
                cancel,
            )
            .await
    }

    pub async fn list_watch(
        &self,
        target: &str,
        cancel: &Cancellation,
    ) -> AppResult<Vec<serde_json::Value>> {
        let mut args: Vec<OsString> = [
            "--skip-download", "--playlist-end", "10",
            "--socket-timeout", "15", "--retries", "1", "--extractor-retries", "1",
            "--no-warnings", "--print",
            "%(.{id,title,uploader,channel,channel_id,channel_url,channel_follower_count,webpage_url,view_count,like_count,comment_count,repost_count})j",
            "--",
        ].into_iter().map(Into::into).collect();
        args.push(target.into());
        let result = self.run_on_app_route(args, target, cancel).await?;
        if result.exit_code != 0 {
            return Err(format!(
                "yt-dlp không kiểm tra được nguồn theo dõi (mã {}).",
                result.exit_code
            )
            .into());
        }
        let rows = result
            .stdout
            .lines()
            .filter(|line| !line.trim().is_empty())
            .take(10)
            .map(serde_json::from_str)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub async fn list_channel(
        &self,
        url: &str,
        limit: usize,
        detailed: bool,
        platform: &str,
        proxy: Option<&str>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<serde_json::Value>> {
        let mut args: Vec<OsString> = [
            "--skip-download",
            "--no-warnings",
            "--playlist-end",
            &limit.to_string(),
            "--socket-timeout",
            "15",
            "--retries",
            "1",
            "--extractor-retries",
            "1",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        if !detailed {
            args.push("--flat-playlist".into());
        }
        args.extend([
            "--print".into(),
            "%(.{id,ie_key,title,uploader,channel,channel_id,webpage_url,url,duration,view_count,like_count,comment_count,timestamp,upload_date,thumbnail,thumbnails})j".into(),
            "--".into(),
            url.into(),
        ]);
        let cookie = self.platform_cookie(url, Some(platform))?;
        let result = self
            .run_tool(
                args,
                ToolRoute {
                    proxy,
                    cookie: cookie.as_ref(),
                    ..Default::default()
                },
                None,
                cancel,
            )
            .await?;
        if result.exit_code != 0 {
            return Err(
                format!("Không quét được kênh qua yt-dlp (mã {}).", result.exit_code).into(),
            );
        }
        Ok(result
            .stdout
            .lines()
            .filter(|line| !line.trim().is_empty())
            .take(limit)
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?)
    }
    pub async fn comments(
        &self,
        url: &str,
        limit: usize,
        cancel: &Cancellation,
    ) -> AppResult<(String, serde_json::Value)> {
        let url = url.trim();
        if !(url.starts_with("https://") || url.starts_with("http://"))
            || url.len() > 4096
            || url.chars().any(char::is_whitespace)
            || url
                .split('/')
                .nth(2)
                .is_none_or(|host| host.is_empty() || host.contains('@'))
        {
            return Err("Nhập URL http(s) của video hoặc bài viết.".into());
        }
        if !(1..=20_000).contains(&limit) {
            return Err("Số bình luận phải từ 1 đến 20.000.".into());
        }
        let platform = detect_platform(url);
        let work = TemporaryDirectory::new_in(&self.paths.cache("comments"), "aivs-comments")?;
        let comments_path = work.path().join("comments.json");
        let mut args: Vec<OsString> = [
            "--skip-download",
            "--no-playlist",
            "--playlist-items",
            "1",
            "--write-comments",
            "--no-warnings",
            "--print-to-file",
            "%(.{title,uploader,comments})j",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        args.push(comments_path.clone().into());
        if platform == "youtube" {
            args.extend([
                "--extractor-args".into(),
                format!("youtube:max_comments={limit}").into(),
            ]);
        }
        args.extend(["--".into(), url.into()]);
        let result = self.run_on_app_route(args, url, cancel).await?;
        if result.exit_code != 0 {
            return Err(
                format!("yt-dlp không lấy được bình luận (mã {}).", result.exit_code).into(),
            );
        }
        if tokio::fs::metadata(&comments_path).await?.len() > 64 * 1024 * 1024 {
            return Err("Dữ liệu bình luận vượt giới hạn 64 MB.".into());
        }
        let bytes = tokio::fs::read(&comments_path).await?;
        cancel.check()?;
        let value: serde_json::Value = serde_json::from_slice(&bytes)?;
        if !value["comments"].is_array() {
            return Err("Nguồn chưa trả danh sách bình luận qua yt-dlp.".into());
        }
        Ok((platform, value))
    }
    pub async fn download(
        &self,
        request: DownloadRequest,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<DownloadResult> {
        self.download_named(request, None, progress, cancel).await
    }

    pub async fn list_catalog(
        &self,
        input: &str,
        limit: usize,
        detailed: bool,
        cancel: &Cancellation,
    ) -> AppResult<Vec<serde_json::Value>> {
        let url = parse_web_url(input)?;
        let limit = limit.clamp(1, 200);
        if plex::handles(&url) {
            let mut rows = self.list_plex(&url, cancel).await?;
            rows.truncate(limit);
            return Ok(rows);
        }
        if let Some(source) = public_sources::Source::detect(&url) {
            let lease = self.network.acquire(cancel).await?;
            let mut rows = lease
                .run(source.list(&lease.client, url, limit, cancel), cancel)
                .await?;
            rows.truncate(limit);
            return Ok(rows);
        }
        let platform = detect_platform(url.as_str());
        self.tool_catalog(url.as_str(), &platform, limit, detailed, cancel)
            .await
    }

    pub async fn search_catalog(
        &self,
        platform: &str,
        keyword: &str,
        limit: usize,
        detailed: bool,
        cancel: &Cancellation,
    ) -> AppResult<Vec<serde_json::Value>> {
        let prefix = match platform {
            "youtube" => "ytsearch",
            "bilibili" => "bilisearch",
            _ => return Err("Nền tảng này chưa hỗ trợ tìm kiếm bằng yt-dlp.".into()),
        };
        let keyword = keyword.trim();
        if keyword.is_empty() || keyword.len() > 1024 || keyword.chars().any(char::is_control) {
            return Err("Nhập từ khóa tìm kiếm hợp lệ.".into());
        }
        let limit = limit.clamp(1, 50);
        let target = format!("{prefix}{limit}:{keyword}");
        self.tool_catalog(&target, platform, limit, detailed, cancel)
            .await
    }

    async fn tool_catalog(
        &self,
        target: &str,
        platform: &str,
        limit: usize,
        detailed: bool,
        cancel: &Cancellation,
    ) -> AppResult<Vec<serde_json::Value>> {
        let lease = self.network.acquire(cancel).await?;
        let rows = lease
            .run(
                self.list_channel(
                    target,
                    limit,
                    detailed,
                    platform,
                    lease.tools_proxy(),
                    cancel,
                ),
                cancel,
            )
            .await?;
        let entries: Vec<_> = rows
            .into_iter()
            .filter_map(|mut row| {
                let target = ["webpage_url", "url"]
                    .into_iter()
                    .find_map(|key| parse_web_url(row[key].as_str()?).ok())
                    .or_else(|| {
                        let id = row["id"].as_str()?;
                        if id.is_empty()
                            || !id.bytes().all(|byte| {
                                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
                            })
                        {
                            return None;
                        }
                        match row["ie_key"].as_str()? {
                            "Youtube" => {
                                parse_web_url(&format!("https://www.youtube.com/watch?v={id}")).ok()
                            }
                            "BiliBili" => {
                                parse_web_url(&format!("https://www.bilibili.com/video/{id}")).ok()
                            }
                            _ => None,
                        }
                    })?;
                row["webpage_url"] = target.as_str().into();
                Some(row)
            })
            .collect();
        if entries.is_empty() {
            return Err("Không tìm thấy mục nào trong nguồn video.".into());
        }
        Ok(entries)
    }

    pub async fn download_named(
        &self,
        request: DownloadRequest,
        name: Option<&str>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<DownloadResult> {
        let url = request.url.trim();
        let parsed = parse_web_url(url)?;
        let start = request.section_start.unwrap_or(0.0);
        if !start.is_finite()
            || start < 0.0
            || request
                .section_end
                .is_some_and(|end| !end.is_finite() || end <= start)
        {
            return Err("Khoảng cắt video không hợp lệ.".into());
        }
        if request.output_folder.as_os_str().is_empty() {
            return Err("Chọn thư mục lưu video.".into());
        }
        let folder = std::path::absolute(&request.output_folder)?;
        let work = TemporaryDirectory::new_in(&folder, "aivs-dl")?;
        if plex::handles(&parsed) {
            let (file, info) = self
                .download_plex(&parsed, &request, work.path(), progress.clone(), cancel)
                .await?;
            return finish_download(&file, info, work.path(), &folder, name, progress, cancel);
        }
        let lease = self.network.acquire(cancel).await?;
        let resolved = if let Some(source) = public_sources::Source::detect(&parsed) {
            Some(
                lease
                    .run(source.resolve(&lease.client, parsed, cancel), cancel)
                    .await?,
            )
        } else {
            None
        };
        let download_url = resolved
            .as_ref()
            .map_or(url, |source| source.media_url.as_str());
        let cookie = if resolved
            .as_ref()
            .is_some_and(|source| source.info.platform == "kuaishou")
        {
            None
        } else {
            self.platform_cookie(url, request.cookie_platform.as_deref())?
        };
        let mut args: Vec<OsString> = [
            "--newline",
            "--no-playlist",
            "--playlist-items",
            "1",
            "--windows-filenames",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        if let Ok(ffmpeg) = self.tools.resolve(ToolKind::Ffmpeg) {
            args.extend(["--ffmpeg-location".into(), ffmpeg.into()]);
        }
        args.extend(request.format.args().iter().map(OsString::from));
        if request.no_watermark && !matches!(request.format, DownloadFormat::AudioBest) {
            let index = args
                .iter()
                .position(|arg| arg == "-f")
                .ok_or("Thiếu format yt-dlp.")?
                + 1;
            let current = args[index].to_string_lossy();
            args[index]=format!("({current})[has_watermark!=?1][is_watermarked!=?1][format_note!~=?'(?i)\\bwatermarked\\b']").into();
        }
        if request.section_start.is_some() || request.section_end.is_some() {
            let start = request.section_start.unwrap_or(0.0);
            let end = request
                .section_end
                .map_or("inf".into(), |value| format_number(value, 3));
            args.extend([
                "--download-sections".into(),
                format!("*{}-{end}", format_number(start, 3)).into(),
            ]);
        }
        args.extend([
            "-o".into(),
            work.path().join("%(title).120s [%(id)s].%(ext)s").into(),
            "--no-simulate".into(),
            "--no-quiet".into(),
            "--print".into(),
            "after_move:AIVS_FILE:%(filepath)s".into(),
            "--print".into(),
            "after_move:AIVS_INFO:%(.{id,title,uploader,channel,duration,thumbnail,webpage_url})j"
                .into(),
            "--".into(),
            download_url.into(),
        ]);
        let sink: LineSink = Arc::new({
            let progress = progress.clone();
            move |line: &str| {
                if let Some(percent) = line
                    .strip_prefix("[download] ")
                    .and_then(|value| value.strip_suffix('%'))
                    .and_then(|value| value.parse::<f64>().ok())
                    && let Some(progress) = &progress
                {
                    progress((percent / 100.0).min(0.99), "Đang tải video");
                }
            }
        });
        let proxy = lease.tools_proxy();
        let result = lease
            .run(
                self.run_tool(
                    args,
                    ToolRoute {
                        proxy,
                        cookie: cookie.as_ref(),
                        referer: resolved.as_ref().map(|source| source.info.url.as_str()),
                        allow_user_config: name.is_none(),
                    },
                    Some(sink),
                    cancel,
                ),
                cancel,
            )
            .await?;
        if result.exit_code != 0 {
            if proxy.is_some() {
                return Err(format!(
                    "yt-dlp lỗi qua proxy (mã {}). Kiểm tra tuyến và liên kết nguồn.",
                    result.exit_code
                )
                .into());
            }
            if cookie.is_some() {
                return Err(format!(
                    "yt-dlp lỗi (mã {}). Kiểm tra liên kết và cookie nền tảng đã lưu.",
                    result.exit_code
                )
                .into());
            }
            return Err(format!(
                "yt-dlp lỗi (mã {}): {}",
                result.exit_code,
                result.output_tail.join(" | ")
            )
            .into());
        }
        drop(lease);
        let file = result
            .stdout
            .lines()
            .find_map(|line| line.strip_prefix("AIVS_FILE:"))
            .map(PathBuf::from)
            .ok_or("Không tìm thấy file tải hoàn tất.")?;
        let info = resolved.map(|source| source.info).unwrap_or_else(|| {
            result
                .stdout
                .lines()
                .find_map(|line| line.strip_prefix("AIVS_INFO:"))
                .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
                .map(|json| RemoteMediaInfo {
                    url: json["webpage_url"].as_str().unwrap_or(url).into(),
                    platform: detect_platform(url),
                    id: json["id"].as_str().map(Into::into),
                    title: json["title"].as_str().map(Into::into),
                    author: json["uploader"]
                        .as_str()
                        .or_else(|| json["channel"].as_str())
                        .map(Into::into),
                    duration_seconds: json["duration"].as_f64(),
                    thumbnail_url: json["thumbnail"].as_str().map(Into::into),
                    extra: json,
                })
                .unwrap_or(RemoteMediaInfo {
                    url: url.into(),
                    platform: detect_platform(url),
                    id: None,
                    title: None,
                    author: None,
                    duration_seconds: None,
                    thumbnail_url: None,
                    extra: serde_json::Value::Null,
                })
        });
        finish_download(&file, info, work.path(), &folder, name, progress, cancel)
    }
}

fn finish_download(
    file: &Path,
    info: RemoteMediaInfo,
    work: &Path,
    folder: &Path,
    name: Option<&str>,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<DownloadResult> {
    cancel.check()?;
    let file = file.canonicalize()?;
    let metadata = std::fs::metadata(&file)?;
    if !file.starts_with(work.canonicalize()?) || !metadata.is_file() {
        return Err("File tải hoàn tất nằm ngoài thư mục tạm.".into());
    }
    let mut target_name = PathBuf::from(file.file_name().ok_or("Tên file tải không hợp lệ.")?);
    if let Some(name) = name {
        if name.trim().is_empty() || Path::new(name).file_name().is_none_or(|item| item != name) {
            return Err("Tên file tải không hợp lệ.".into());
        }
        target_name = PathBuf::from(name);
        if let Some(extension) = file.extension() {
            target_name.as_mut_os_string().push(".");
            target_name.as_mut_os_string().push(extension);
        }
    }
    let target = unique_target(folder, target_name.as_os_str());
    supermooo_core::platform::publish_new(&file, &target)?;
    if let Some(progress) = progress {
        progress(1.0, "Đã tải video");
    }
    Ok(DownloadResult {
        file_path: target,
        size_bytes: metadata.len(),
        info,
    })
}
fn unique_target(folder: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let base = folder.join(name);
    if !base.exists() {
        return base;
    }
    let stem = Path::new(name)
        .file_stem()
        .unwrap_or(name)
        .to_string_lossy();
    let ext = Path::new(name)
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    for index in 2..100_000 {
        let path = folder.join(format!("{stem}_{index}{ext}"));
        if !path.exists() {
            return path;
        }
    }
    folder.join(format!("{stem}_{}{}", supermooo_core::now_ms(), ext))
}
pub fn detect_platform(url: &str) -> String {
    parse_web_url(url)
        .ok()
        .and_then(|url| platform_for_host(url.host_str()?))
        .unwrap_or("other")
        .into()
}

fn canonical_platform(platform: &str) -> &str {
    match platform.to_ascii_lowercase().as_str() {
        "xhs" => "xiaohongshu",
        "x" => "twitter",
        "fb" => "facebook",
        "ig" => "instagram",
        _ => platform,
    }
}

fn platform_for_host(host: &str) -> Option<&'static str> {
    const DOMAINS: &[(&str, &[&str])] = &[
        ("youtube", &["youtube.com", "youtu.be"]),
        ("tiktok", &["tiktok.com"]),
        ("facebook", &["facebook.com", "fb.watch", "fb.gg"]),
        ("instagram", &["instagram.com", "instagr.am"]),
        ("douyin", &["douyin.com", "iesdouyin.com"]),
        ("xiaohongshu", &["xiaohongshu.com", "xhslink.com"]),
        ("weibo", &["weibo.com", "weibo.cn"]),
        ("bilibili", &["bilibili.com", "b23.tv"]),
        ("kuaishou", &["kuaishou.com", "kwai.com", "gifshow.com"]),
        ("twitter", &["twitter.com", "x.com"]),
        ("threads", &["threads.net", "threads.com"]),
        ("hongguo", &["hongguoduanju.com"]),
        ("reelshort", &["reelshort.com"]),
    ];
    let host = host.trim_end_matches('.');
    DOMAINS.iter().find_map(|(platform, domains)| {
        domains
            .iter()
            .any(|domain| {
                host == *domain
                    || host
                        .strip_suffix(domain)
                        .is_some_and(|prefix| prefix.ends_with('.'))
            })
            .then_some(*platform)
    })
}
fn format_number(value: f64, digits: usize) -> String {
    let factor = 10_f64.powi(digits as i32);
    let value = (value * factor).round_ties_even() / factor;
    format!("{value:.precision$}", precision = digits)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}
