use serde_json::json;
use std::{
    collections::VecDeque,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use supermooo_core::{AppResult, platform};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};

const PAGE: &[u8] = include_bytes!("../../../../src/SuperMOOO.Workflows/Live/Web/broadcast.html");
const SCRIPT: &[u8] = include_bytes!("../../../../src/SuperMOOO.Workflows/Live/Web/broadcast.js");
const CONFIG: &[u8] =
    include_bytes!("../../../../src/SuperMOOO.Workflows/Live/Web/broadcast-config.mjs");

#[derive(Clone)]
struct Media {
    id: String,
    path: PathBuf,
    mime: &'static str,
}

impl Media {
    fn open(path: &Path) -> AppResult<Self> {
        let path = std::path::absolute(path)?;
        if !path.is_file() {
            return Err("Không tìm thấy file phát OBS.".into());
        }
        let ext = path
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mime = match ext.as_str() {
            "mp4" | "m4v" => "video/mp4",
            "webm" => "video/webm",
            "mov" => "video/quicktime",
            "mkv" => "video/x-matroska",
            "wav" => "audio/wav",
            "mp3" => "audio/mpeg",
            "m4a" => "audio/mp4",
            "ogg" => "audio/ogg",
            _ => return Err("File phát OBS không có định dạng được hỗ trợ.".into()),
        };
        Ok(Self {
            id: platform::new_id()?,
            path,
            mime,
        })
    }

    fn url(&self) -> String {
        format!("/media/{}", self.id)
    }
}

struct Item {
    seq: u64,
    kind: &'static str,
    media: Media,
    text: String,
}

#[derive(Default)]
struct Playlist {
    loop_media: Option<Media>,
    queue: VecDeque<Item>,
    next: u64,
}

#[derive(Default)]
pub struct Broadcast {
    running: Option<(u16, JoinHandle<()>)>,
    playlist: Arc<Mutex<Playlist>>,
}

impl Drop for Broadcast {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Broadcast {
    pub fn port(&self) -> Option<u16> {
        self.running
            .as_ref()
            .filter(|(_, handle)| !handle.is_finished())
            .map(|(port, _)| *port)
    }

    pub fn queue_len(&self) -> usize {
        playlist(&self.playlist).queue.len()
    }

    pub async fn start(&mut self, port: u16, loop_path: Option<&Path>) -> AppResult<()> {
        if port < 1024 || [8765, 18089, 18090, 18091].contains(&port) {
            return Err(
                "Chọn cổng OBS từ 1024 trở lên và bỏ qua các cổng AI/OAuth đã dùng.".into(),
            );
        }
        if self.port().is_some() {
            return Ok(());
        }
        self.stop();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .await
            .map_err(|e| format!("Không mở được cổng OBS {port}: {e}"))?;
        self.set_loop(loop_path)?;
        let shared = self.playlist.clone();
        self.running = Some((port, tokio::spawn(serve(listener, shared, port))));
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some((_, task)) = self.running.take() {
            task.abort();
        }
        *playlist(&self.playlist) = Playlist::default();
    }

    pub fn set_loop(&self, path: Option<&Path>) -> AppResult<()> {
        let media = path.map(Media::open).transpose()?;
        if media
            .as_ref()
            .is_some_and(|file| !file.mime.starts_with("video/"))
        {
            return Err("Chọn file video làm nền OBS.".into());
        }
        playlist(&self.playlist).loop_media = media;
        Ok(())
    }

    pub fn enqueue(&self, path: &Path, is_clip: bool, text: String) -> AppResult<u64> {
        if self.port().is_none() {
            return Err("Hãy bật máy chủ phát OBS trước.".into());
        }
        let media = Media::open(path)?;
        let (kind, allowed) = if is_clip {
            ("clip", "video/")
        } else {
            ("speech", "audio/")
        };
        if !media.mime.starts_with(allowed) {
            return Err("Định dạng file không phù hợp với kiểu phát OBS.".into());
        }
        let mut state = playlist(&self.playlist);
        if state.queue.len() >= 20 {
            state.queue.pop_front();
        }
        state.next += 1;
        let seq = state.next;
        state.queue.push_back(Item {
            seq,
            kind,
            media,
            text,
        });
        Ok(seq)
    }
}

fn playlist(state: &Mutex<Playlist>) -> std::sync::MutexGuard<'_, Playlist> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn serve(listener: TcpListener, shared: Arc<Mutex<Playlist>>, port: u16) {
    let mut requests = JoinSet::new();
    loop {
        tokio::select! {
            Some(_) = requests.join_next(), if !requests.is_empty() => {},
            accepted = listener.accept(), if requests.len() < 32 => {
                let Ok((mut socket, _)) = accepted else { break; };
                let shared = shared.clone();
                requests.spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(90), handle(&mut socket, &shared, port)).await;
                });
            }
        }
    }
}

async fn header(socket: &mut TcpStream) -> std::io::Result<String> {
    let mut bytes = Vec::with_capacity(1024);
    let mut buffer = [0u8; 1024];
    while bytes.len() < 8192 {
        let read = socket.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..read]);
        if let Some(end) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
            if end > 8192 || bytes[end + 4..].iter().any(|v| !v.is_ascii_whitespace()) {
                break;
            }
            return String::from_utf8(bytes[..end].to_vec())
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e));
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "Invalid HTTP request",
    ))
}

async fn handle(
    socket: &mut TcpStream,
    shared: &Mutex<Playlist>,
    port: u16,
) -> std::io::Result<()> {
    let Ok(Ok(header)) = tokio::time::timeout(Duration::from_secs(5), header(socket)).await else {
        return Ok(());
    };
    let mut lines = header.split("\r\n");
    let mut line = lines.next().unwrap_or_default().split_ascii_whitespace();
    let method = line.next().unwrap_or_default();
    let target = line.next().unwrap_or_default();
    if !matches!(line.next(), Some("HTTP/1.0" | "HTTP/1.1"))
        || line.next().is_some()
        || !target.starts_with('/')
    {
        return reply(socket, "400 Bad Request", "text/plain", b"", false).await;
    }
    let mut host = None;
    let mut origin = None;
    let mut range = None;
    for line in lines {
        let Some((key, value)) = line.split_once(':') else {
            return reply(socket, "400 Bad Request", "text/plain", b"", false).await;
        };
        let key = key.to_ascii_lowercase();
        let value = value.trim();
        let slot = match key.as_str() {
            "host" => &mut host,
            "origin" => &mut origin,
            "range" => &mut range,
            "transfer-encoding" => {
                return reply(socket, "400 Bad Request", "text/plain", b"", false).await;
            }
            "content-length" if value != "0" => {
                return reply(socket, "400 Bad Request", "text/plain", b"", false).await;
            }
            _ => continue,
        };
        if slot.replace(value).is_some() {
            return reply(socket, "400 Bad Request", "text/plain", b"", false).await;
        }
    }
    let local = format!("127.0.0.1:{port}");
    let localhost = format!("localhost:{port}");
    if host.is_none_or(|host| {
        !host.eq_ignore_ascii_case(&local) && !host.eq_ignore_ascii_case(&localhost)
    }) || origin.is_some_and(|origin| {
        !origin.eq_ignore_ascii_case(&format!("http://{local}"))
            && !origin.eq_ignore_ascii_case(&format!("http://{localhost}"))
    }) {
        return reply(socket, "403 Forbidden", "text/plain", b"", false).await;
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let head = method == "HEAD";
    match (method, path) {
        ("GET" | "HEAD", "/" | "/broadcast") => {
            reply(socket, "200 OK", "text/html; charset=utf-8", PAGE, head).await
        }
        ("GET" | "HEAD", "/static/broadcast.js") => {
            reply(
                socket,
                "200 OK",
                "text/javascript; charset=utf-8",
                SCRIPT,
                head,
            )
            .await
        }
        ("GET" | "HEAD", "/static/broadcast-config.mjs") => {
            reply(
                socket,
                "200 OK",
                "text/javascript; charset=utf-8",
                CONFIG,
                head,
            )
            .await
        }
        ("GET" | "HEAD", "/api/now") => {
            let now = {
                let mut state = playlist(shared);
                while state
                    .queue
                    .front()
                    .is_some_and(|item| !item.media.path.is_file())
                {
                    state.queue.pop_front();
                }
                let item = state.queue.front().map(|item| json!({"seq": item.seq, "kind": item.kind, "url": item.media.url(), "text": item.text}));
                let media = state
                    .loop_media
                    .as_ref()
                    .filter(|media| media.path.is_file())
                    .map(Media::url)
                    .unwrap_or_default();
                json!({"loop": media, "item": item}).to_string()
            };
            reply(
                socket,
                "200 OK",
                "application/json; charset=utf-8",
                now.as_bytes(),
                head,
            )
            .await
        }
        ("POST", "/api/done") => {
            if let Some(seq) = query
                .split('&')
                .find_map(|part| part.strip_prefix("seq=")?.parse::<u64>().ok())
            {
                let mut state = playlist(shared);
                if state.queue.front().is_some_and(|item| item.seq == seq) {
                    state.queue.pop_front();
                }
            }
            reply(socket, "204 No Content", "text/plain", b"", false).await
        }
        ("GET" | "HEAD", _) if path.starts_with("/media/") => {
            let file = {
                let state = playlist(shared);
                let id = &path[7..];
                state
                    .loop_media
                    .iter()
                    .chain(state.queue.iter().map(|item| &item.media))
                    .find(|media| media.id == id)
                    .cloned()
            };
            if let Some(file) = file {
                send_media(socket, file, range, head).await
            } else {
                reply(socket, "404 Not Found", "text/plain", b"", head).await
            }
        }
        _ => reply(socket, "404 Not Found", "text/plain", b"", head).await,
    }
}

async fn reply(
    socket: &mut TcpStream,
    status: &str,
    mime: &str,
    bytes: &[u8],
    head: bool,
) -> std::io::Result<()> {
    send_header(socket, status, mime, bytes.len() as u64, "").await?;
    if !head {
        socket.write_all(bytes).await?;
    }
    Ok(())
}

async fn send_header(
    socket: &mut TcpStream,
    status: &str,
    mime: &str,
    bytes: u64,
    extra: &str,
) -> std::io::Result<()> {
    let headers = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {bytes}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'self'; style-src 'self' 'unsafe-inline'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'\r\nConnection: close\r\n{extra}\r\n"
    );
    socket.write_all(headers.as_bytes()).await
}

pub(crate) fn byte_range(range: &str, length: u64) -> Option<(u64, u64)> {
    if length == 0 {
        return None;
    }
    let (start, end) = range.strip_prefix("bytes=")?.split_once('-')?;
    if start.is_empty() {
        let tail: u64 = end.parse().ok()?;
        return (tail > 0).then(|| (length.saturating_sub(tail), length - 1));
    }
    let start: u64 = start.parse().ok()?;
    let end = if end.is_empty() {
        length - 1
    } else {
        end.parse::<u64>().ok()?.min(length - 1)
    };
    (start <= end).then_some((start, end))
}

async fn send_media(
    socket: &mut TcpStream,
    media: Media,
    range: Option<&str>,
    head: bool,
) -> std::io::Result<()> {
    let Ok(mut file) = File::open(media.path).await else {
        return reply(socket, "404 Not Found", "text/plain", b"", head).await;
    };
    let length = file.metadata().await?.len();
    let (start, bytes) = if let Some(range) = range {
        let Some((start, end)) = byte_range(range, length) else {
            return send_header(
                socket,
                "416 Range Not Satisfiable",
                media.mime,
                0,
                &format!("Accept-Ranges: bytes\r\nContent-Range: bytes */{length}\r\n"),
            )
            .await;
        };
        let bytes = end - start + 1;
        send_header(
            socket,
            "206 Partial Content",
            media.mime,
            bytes,
            &format!("Accept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{length}\r\n"),
        )
        .await?;
        (start, bytes)
    } else {
        send_header(
            socket,
            "200 OK",
            media.mime,
            length,
            "Accept-Ranges: bytes\r\n",
        )
        .await?;
        (0, length)
    };
    if !head {
        file.seek(std::io::SeekFrom::Start(start)).await?;
        tokio::io::copy(&mut file.take(bytes), socket).await?;
    }
    Ok(())
}
