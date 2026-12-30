use crate::broadcast::byte_range;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    io,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use supermooo_core::{AppResult, platform};
use supermooo_infrastructure::local_websocket;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::{JoinHandle, JoinSet},
};

macro_rules! web {
    ($name:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../src/SuperMOOO.Workflows/LiveGame/Web/",
            $name
        ))
    };
}
macro_rules! temple {
    ($name:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../src/SuperMOOO.Workflows/LiveGame/Themes/temple/",
            $name
        ))
    };
}

pub trait Source: Send + Sync {
    fn snapshot(&self) -> Value;
    fn simulate(&self, action: &str, text: Option<&str>) -> AppResult<()>;
}

pub struct Overlay {
    url: String,
    task: JoinHandle<()>,
    audio: AudioLibrary,
}

const MAX_AUDIO_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct AudioLibrary(Arc<Mutex<VecDeque<AudioClip>>>);

struct AudioClip {
    key: String,
    wav: Arc<[u8]>,
}

impl AudioLibrary {
    pub const MAX_WAV_BYTES: usize = 4 * 1024 * 1024;

    pub fn register(&self, wav: Vec<u8>) -> AppResult<String> {
        if wav.len() > Self::MAX_WAV_BYTES
            || !wav.starts_with(b"RIFF")
            || wav.get(8..12) != Some(b"WAVE")
        {
            return Err("Giọng đọc Live tương tác phải là WAV tối đa 4 MiB.".into());
        }
        let key = platform::new_id()?;
        let mut clips = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        clips.push_back(AudioClip {
            key: key.clone(),
            wav: wav.into(),
        });
        while clips.len() > 40
            || clips.iter().map(|clip| clip.wav.len()).sum::<usize>() > MAX_AUDIO_BYTES
        {
            clips.pop_front();
        }
        Ok(format!("/media/{key}"))
    }

    fn get(&self, key: &str) -> Option<Arc<[u8]>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|clip| clip.key == key)
            .map(|clip| clip.wav.clone())
    }
}

impl Overlay {
    pub async fn start(port: u16, theme: PathBuf, source: Arc<dyn Source>) -> AppResult<Self> {
        if port != 0 && (port < 1024 || matches!(port, 8765 | 18089..=18091 | 18120)) {
            return Err(
                "Cổng overlay phải từ 1024 đến 65535 và khác cổng TTS, S20 hoặc OAuth.".into(),
            );
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
        let authority = listener.local_addr()?.to_string();
        let key = platform::new_id()?.replace('-', "") + &platform::new_id()?.replace('-', "");
        let url = format!("http://{authority}/?key={key}");
        let assets = Assets::load(theme).await;
        let audio = AudioLibrary::default();
        let state = Arc::new(Server {
            key,
            authority,
            assets,
            source,
            audio: audio.clone(),
            clients: Semaphore::new(4),
            last_simulation: Mutex::new(None),
        });
        let task = tokio::spawn(serve(listener, state));
        Ok(Self { url, task, audio })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn audio(&self) -> AudioLibrary {
        self.audio.clone()
    }

    pub async fn stop(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Server {
    key: String,
    authority: String,
    assets: Assets,
    source: Arc<dyn Source>,
    audio: AudioLibrary,
    clients: Semaphore,
    last_simulation: Mutex<Option<Instant>>,
}

#[derive(Default)]
struct Assets {
    theme: PathBuf,
    music: Vec<PathBuf>,
    backgrounds: BTreeMap<String, PathBuf>,
}

impl Assets {
    async fn load(theme: PathBuf) -> Self {
        let mut assets = Self {
            theme,
            ..Self::default()
        };
        if let Ok(mut dir) = tokio::fs::read_dir(assets.theme.join("music")).await {
            while let Ok(Some(entry)) = dir.next_entry().await {
                let path = entry.path();
                if matches!(extension(&path).as_str(), "mp3" | "ogg" | "wav")
                    && safe_file(&assets.theme, &path, 200 << 20).await
                {
                    assets.music.push(path);
                }
            }
            assets
                .music
                .sort_by_cached_key(|path| path.to_string_lossy().to_lowercase());
            assets.music.truncate(300);
        }
        let active = assets.theme.join("active.json");
        if safe_file(&assets.theme, &active, 1 << 20).await
            && let Ok(bytes) = tokio::fs::read(active).await
            && let Ok(manifest) = serde_json::from_slice::<Value>(&bytes)
            && let Some(folder) = manifest["folder"]
                .as_str()
                .filter(|name| valid_name(name, false))
        {
            for mode in ["morning", "afternoon", "night"] {
                let file = assets.theme.join(folder).join(format!("{mode}.mp4"));
                if safe_file(&assets.theme, &file, 200 << 20).await {
                    assets.backgrounds.insert(mode.into(), file);
                }
            }
        }
        assets
    }
}

async fn serve(listener: TcpListener, server: Arc<Server>) {
    let mut requests = JoinSet::new();
    loop {
        tokio::select! {
            Some(_) = requests.join_next(), if !requests.is_empty() => {}
            accepted = listener.accept(), if requests.len() < 32 => {
                let Ok((socket, _)) = accepted else { break };
                let server = server.clone();
                requests.spawn(async move { let _ = handle(socket, &server).await; });
            }
        }
    }
}

struct Request {
    method: String,
    target: String,
    fields: HashMap<String, String>,
}

impl Request {
    async fn read(socket: &mut BufReader<TcpStream>) -> io::Result<Option<Self>> {
        let mut limited = (&mut *socket).take(8193);
        let mut line = String::new();
        limited.read_line(&mut line).await?;
        let Some(line) = line.strip_suffix("\r\n") else {
            return Ok(None);
        };
        let mut parts = line.split_ascii_whitespace();
        let (Some(method), Some(target), Some("HTTP/1.1" | "HTTP/1.0"), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Ok(None);
        };
        let mut request = Self {
            method: method.into(),
            target: target.into(),
            fields: HashMap::new(),
        };
        loop {
            let mut line = String::new();
            limited.read_line(&mut line).await?;
            if limited.limit() == 0 {
                return Ok(None);
            }
            let Some(line) = line.strip_suffix("\r\n") else {
                return Ok(None);
            };
            if line.is_empty() {
                return Ok(Some(request));
            }
            let Some((name, value)) = line.split_once(':') else {
                return Ok(None);
            };
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                || request
                    .fields
                    .insert(name.to_ascii_lowercase(), value.trim().into())
                    .is_some()
            {
                return Ok(None);
            }
        }
    }

    fn field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).map(String::as_str)
    }
}

async fn handle(socket: TcpStream, server: &Server) -> io::Result<()> {
    let mut socket = BufReader::new(socket);
    let request =
        tokio::time::timeout(Duration::from_secs(5), Request::read(&mut socket)).await??;
    let Some(request) = request else {
        return status(socket.get_mut(), "400 Bad Request").await;
    };
    let Some((path, query)) = request.target.split_once('?') else {
        return status(socket.get_mut(), "403 Forbidden").await;
    };
    if request.field("host") != Some(&server.authority)
        || request
            .field("origin")
            .is_some_and(|origin| origin != format!("http://{}", server.authority))
        || !query
            .split('&')
            .any(|field| field.strip_prefix("key=") == Some(&server.key))
    {
        return status(socket.get_mut(), "403 Forbidden").await;
    }
    if request.field("transfer-encoding").is_some() {
        return status(socket.get_mut(), "400 Bad Request").await;
    }
    if matches!(path, "/ws" | "/ws/live") && request.method == "GET" {
        return websocket(socket, server, &request).await;
    }
    tokio::time::timeout(Duration::from_secs(90), async {
        if request.method == "POST" {
            if path != "/api/live/simulate" {
                return status(socket.get_mut(), "404 Not Found").await;
            }
            return simulate(&mut socket, server, &request).await;
        }
        if !matches!(request.method.as_str(), "GET" | "HEAD") {
            return status(socket.get_mut(), "405 Method Not Allowed").await;
        }
        if request
            .field("content-length")
            .is_some_and(|length| length != "0")
        {
            return status(socket.get_mut(), "400 Bad Request").await;
        }
        respond(socket.get_mut(), server, &request, path).await
    })
    .await?
}

async fn websocket(
    socket: BufReader<TcpStream>,
    server: &Server,
    request: &Request,
) -> io::Result<()> {
    let mut socket = socket;
    let Some(key) = request.field("sec-websocket-key") else {
        return status(socket.get_mut(), "400 Bad Request").await;
    };
    if !request
        .field("upgrade")
        .is_some_and(|name| name.eq_ignore_ascii_case("websocket"))
        || !request.field("connection").is_some_and(|values| {
            values
                .split(',')
                .any(|value| value.trim().eq_ignore_ascii_case("upgrade"))
        })
        || request.field("sec-websocket-version") != Some("13")
        || request
            .field("content-length")
            .is_some_and(|length| length != "0")
    {
        return status(socket.get_mut(), "400 Bad Request").await;
    }
    let Ok(accept) = local_websocket::accept_key(key) else {
        return status(socket.get_mut(), "400 Bad Request").await;
    };
    let Ok(_client) = server.clients.try_acquire() else {
        return status(socket.get_mut(), "503 Service Unavailable").await;
    };
    let headers = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    tokio::time::timeout(Duration::from_secs(5), socket.write_all(headers.as_bytes())).await??;
    let (mut read, mut write) = tokio::io::split(socket);
    let mut interval = tokio::time::interval(Duration::from_millis(500));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut client = Client::default();
    let mut last = Instant::now();
    loop {
        let control = local_websocket::read_control(&mut read);
        tokio::pin!(control);
        loop {
            tokio::select! {
                result = &mut control => {
                    let (opcode, data) = result?;
                    match opcode {
                        8 => { local_websocket::send(&mut write, 8, &data).await?; return Ok(()) }
                        9 => local_websocket::send(&mut write, 10, &data).await?,
                        _ => {}
                    }
                    break;
                }
                _ = interval.tick() => {
                    let snapshot = server.source.snapshot();
                    if let Some(message) = client.message(snapshot, &server.assets) {
                        local_websocket::send(&mut write, 1, &serde_json::to_vec(&message)?).await?;
                        last = Instant::now();
                    } else if last.elapsed() >= Duration::from_secs(15) {
                        local_websocket::send(&mut write, 1, b"{\"t\":\"ping\"}").await?;
                        last = Instant::now();
                    }
                }
            }
        }
    }
}

#[derive(Default)]
struct Client {
    session: Option<String>,
    head: Value,
    viewers: BTreeMap<String, Value>,
    seq: u64,
    audio_seq: u64,
    settings: Value,
}

impl Client {
    fn message(&mut self, mut snapshot: Value, assets: &Assets) -> Option<Value> {
        use serde_json::json;
        let session = snapshot["session"].as_str().unwrap_or_default().to_owned();
        let mut viewers = BTreeMap::new();
        if let Some(rows) = snapshot["viewers"].as_array() {
            for row in rows {
                if let Some(id) = row["id"].as_str() {
                    viewers.insert(id.to_owned(), row.clone());
                }
            }
        }
        let effects = snapshot["effects"]
            .as_array()
            .map_or_else(Vec::new, |rows| {
                rows.iter()
                    .filter(|row| row["seq"].as_u64().is_some_and(|seq| seq > self.seq))
                    .cloned()
                    .collect()
            });
        let next_seq = effects
            .last()
            .and_then(|row| row["seq"].as_u64())
            .unwrap_or(self.seq);
        if self.session.as_ref() != Some(&session) || self.settings != snapshot["settings"] {
            self.session = Some(session);
            self.head = snapshot["head"].clone();
            self.viewers = viewers;
            self.seq = next_seq;
            self.audio_seq = snapshot["audio"]["seq"].as_u64().unwrap_or_default();
            self.settings = snapshot["settings"].clone();
            snapshot["t"] = json!("full");
            snapshot["backgrounds"] = json!(
                assets
                    .backgrounds
                    .keys()
                    .map(|mode| (mode, format!("/background/{mode}")))
                    .collect::<BTreeMap<_, _>>()
            );
            snapshot["playlist"] = json!(
                (0..assets.music.len())
                    .map(|index| format!("/theme/music/{index}"))
                    .collect::<Vec<_>>()
            );
            return Some(snapshot);
        }
        self.seq = next_seq;
        let mut message = json!({"t":"delta"});
        if snapshot["head"] != self.head {
            self.head = snapshot["head"].take();
            message["head"] = self.head.clone();
        }
        if self.viewers != viewers {
            let mut upsert = Vec::new();
            let mut touch = Vec::new();
            for (id, viewer) in &viewers {
                match self.viewers.get(id) {
                    Some(old) if old == viewer => {}
                    Some(old)
                        if ["name", "gold", "title", "avatar"]
                            .into_iter()
                            .all(|key| old[key] == viewer[key]) =>
                    {
                        touch.push(json!([id, viewer["seen"]]));
                    }
                    _ => upsert.push(viewer.clone()),
                }
            }
            let remove = self
                .viewers
                .keys()
                .filter(|id| !viewers.contains_key(*id))
                .collect::<Vec<_>>();
            message["viewers"] = json!({"upsert":upsert,"touch":touch,"remove":remove});
            self.viewers = viewers;
        }
        if !effects.is_empty() {
            message["effects"] = json!(effects);
        }
        if let Some(seq) = snapshot["audio"]["seq"]
            .as_u64()
            .filter(|seq| *seq > self.audio_seq)
        {
            self.audio_seq = seq;
            message["audio"] = snapshot["audio"].take();
        }
        (message.as_object()?.len() > 1).then_some(message)
    }
}

async fn simulate(
    socket: &mut BufReader<TcpStream>,
    server: &Server,
    request: &Request,
) -> io::Result<()> {
    if request.field("origin") != Some(&format!("http://{}", server.authority)) {
        return status(socket.get_mut(), "403 Forbidden").await;
    }
    if server.source.snapshot()["simulated"] != true {
        return status(socket.get_mut(), "409 Conflict").await;
    }
    let length = request
        .field("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|size| (1..=4096).contains(size));
    let Some(length) = length.filter(|_| {
        request
            .field("content-type")
            .is_some_and(|value| value.split(';').next() == Some("application/json"))
    }) else {
        return status(socket.get_mut(), "400 Bad Request").await;
    };
    let mut bytes = vec![0; length];
    tokio::time::timeout(Duration::from_secs(3), socket.read_exact(&mut bytes)).await??;
    let Ok(payload) = serde_json::from_slice::<Value>(&bytes) else {
        return status(socket.get_mut(), "400 Bad Request").await;
    };
    let Some(action) = payload["action"].as_str() else {
        return status(socket.get_mut(), "400 Bad Request").await;
    };
    let rate_limited = {
        let mut last = server
            .last_simulation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if last.is_some_and(|last| last.elapsed() < Duration::from_millis(250)) {
            true
        } else {
            *last = Some(Instant::now());
            false
        }
    };
    let result = if rate_limited {
        "429 Too Many Requests"
    } else if server
        .source
        .simulate(action, payload["text"].as_str())
        .is_ok()
    {
        "204 No Content"
    } else {
        "400 Bad Request"
    };
    status(socket.get_mut(), result).await
}

async fn respond(
    socket: &mut TcpStream,
    server: &Server,
    request: &Request,
    path: &str,
) -> io::Result<()> {
    let head = request.method == "HEAD";
    let file = match path {
        "/" => {
            let html = String::from_utf8_lossy(web!("index.html")).replace("__KEY__", &server.key);
            let csp = format!(
                "Content-Security-Policy: default-src 'self'; script-src 'self' 'unsafe-eval'; worker-src 'self' blob:; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src 'self' blob: data:; media-src 'self' blob:; connect-src 'self' ws://{}; frame-ancestors 'none'; object-src 'none'; base-uri 'none'\r\n",
                server.authority
            );
            header(
                socket,
                "200 OK",
                "text/html; charset=utf-8",
                html.len() as u64,
                &csp,
            )
            .await?;
            if !head {
                socket.write_all(html.as_bytes()).await?;
            }
            return Ok(());
        }
        "/static/game.js" => {
            return bytes(
                socket,
                "text/javascript; charset=utf-8",
                web!("game.js"),
                head,
            )
            .await;
        }
        "/static/pixi.min.js" => {
            return bytes(
                socket,
                "text/javascript; charset=utf-8",
                web!("pixi.min.js"),
                head,
            )
            .await;
        }
        _ => path.strip_prefix("/theme/"),
    };
    let range = request.field("range");
    if let Some(key) = path.strip_prefix("/media/")
        && let Some(wav) = server.audio.get(key)
    {
        return memory_wav(socket, &wav, range, head).await;
    }
    if let Some(index) = file
        .and_then(|name| name.strip_prefix("music/"))
        .and_then(|value| value.parse::<usize>().ok())
    {
        if let Some(path) = server.assets.music.get(index)
            && safe_file(&server.assets.theme, path, 200 << 20).await
        {
            return media(socket, path, mime(path), range, head).await;
        }
    } else if let Some(name) =
        file.filter(|name| valid_name(name, true) && !name.eq_ignore_ascii_case("active.json"))
    {
        let custom = server.assets.theme.join(name);
        let kind = mime(&custom);
        let max = if kind.starts_with("image/") {
            16 << 20
        } else if kind == "application/json" {
            1 << 20
        } else {
            200 << 20
        };
        if kind != "application/octet-stream" && safe_file(&server.assets.theme, &custom, max).await
        {
            return media(socket, &custom, kind, range, head).await;
        }
        let asset: Option<&[u8]> = match name {
            "theme.json" => Some(temple!("theme.json")),
            "monk.json" => Some(temple!("monk.json")),
            "monk.png" => Some(temple!("monk.png")),
            "monk_gold.png" => Some(temple!("monk_gold.png")),
            "monk_blue.png" => Some(temple!("monk_blue.png")),
            "backdrop.jpg" => Some(temple!("backdrop.jpg")),
            "mo.wav" => Some(temple!("mo.wav")),
            "bell.wav" => Some(temple!("bell.wav")),
            "gong.wav" => Some(temple!("gong.wav")),
            "temple_zen.mp3" => Some(temple!("temple_zen.mp3")),
            _ => None,
        };
        if let Some(asset) = asset {
            return bytes(socket, kind, asset, head).await;
        }
    } else if let Some(path) = path
        .strip_prefix("/background/")
        .and_then(|mode| server.assets.backgrounds.get(mode))
        && safe_file(&server.assets.theme, path, 200 << 20).await
    {
        return media(socket, path, "video/mp4", range, head).await;
    }
    status(socket, "404 Not Found").await
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn mime(path: &Path) -> &'static str {
    match extension(path).as_str() {
        "json" => "application/json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

fn valid_name(name: &str, allow_dot: bool) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && !name.starts_with('.')
        && !name.contains("..")
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'-' | b'_')
                || (allow_dot && byte == b'.')
        })
}

async fn safe_file(root: &Path, file: &Path, max: u64) -> bool {
    let Ok(root_absolute) = tokio::fs::canonicalize(root).await else {
        return false;
    };
    let Ok(absolute) = tokio::fs::canonicalize(file).await else {
        return false;
    };
    if !absolute.starts_with(root_absolute) {
        return false;
    }
    tokio::fs::symlink_metadata(file)
        .await
        .is_ok_and(|metadata| {
            metadata.is_file() && !metadata.is_symlink() && (1..=max).contains(&metadata.len())
        })
}

pub async fn theme_config(root: &Path) -> AppResult<Value> {
    let mut theme =
        serde_json::from_slice::<serde_json::Map<String, Value>>(temple!("theme.json"))?;
    let custom = root.join("theme.json");
    if safe_file(root, &custom, 1 << 20).await
        && let Ok(bytes) = tokio::fs::read(custom).await
        && let Ok(values) = serde_json::from_slice::<serde_json::Map<String, Value>>(&bytes)
    {
        theme.extend(values);
    }
    Ok(Value::Object(theme))
}

async fn media(
    socket: &mut TcpStream,
    path: &Path,
    kind: &str,
    range: Option<&str>,
    head: bool,
) -> io::Result<()> {
    let mut file = tokio::fs::File::open(path).await?;
    let length = file.metadata().await?.len();
    let (start, count) = if let Some(range) = range {
        let Some((start, end)) = byte_range(range, length) else {
            return header(
                socket,
                "416 Range Not Satisfiable",
                kind,
                0,
                &format!("Content-Range: bytes */{length}\r\n"),
            )
            .await;
        };
        let count = end - start + 1;
        header(
            socket,
            "206 Partial Content",
            kind,
            count,
            &format!("Accept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{length}\r\n"),
        )
        .await?;
        (start, count)
    } else {
        header(socket, "200 OK", kind, length, "Accept-Ranges: bytes\r\n").await?;
        (0, length)
    };
    if !head {
        file.seek(io::SeekFrom::Start(start)).await?;
        tokio::io::copy(&mut file.take(count), socket).await?;
    }
    Ok(())
}

async fn memory_wav(
    socket: &mut TcpStream,
    wav: &[u8],
    range: Option<&str>,
    head: bool,
) -> io::Result<()> {
    let length = wav.len() as u64;
    let (start, end) = if let Some(range) = range {
        let Some((start, end)) = byte_range(range, length) else {
            return header(
                socket,
                "416 Range Not Satisfiable",
                "audio/wav",
                0,
                &format!("Content-Range: bytes */{length}\r\n"),
            )
            .await;
        };
        header(
            socket,
            "206 Partial Content",
            "audio/wav",
            end - start + 1,
            &format!("Accept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{length}\r\n"),
        )
        .await?;
        (start as usize, end as usize + 1)
    } else {
        header(
            socket,
            "200 OK",
            "audio/wav",
            length,
            "Accept-Ranges: bytes\r\n",
        )
        .await?;
        (0, wav.len())
    };
    if !head {
        socket.write_all(&wav[start..end]).await?;
    }
    Ok(())
}

async fn status(socket: &mut TcpStream, code: &str) -> io::Result<()> {
    header(socket, code, "text/plain", 0, "").await
}

async fn bytes(socket: &mut TcpStream, mime: &str, bytes: &[u8], head: bool) -> io::Result<()> {
    header(socket, "200 OK", mime, bytes.len() as u64, "").await?;
    if !head {
        socket.write_all(bytes).await?;
    }
    Ok(())
}

async fn header(
    socket: &mut TcpStream,
    status: &str,
    mime: &str,
    size: u64,
    extra: &str,
) -> io::Result<()> {
    socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {size}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n{extra}\r\n").as_bytes()).await
}
