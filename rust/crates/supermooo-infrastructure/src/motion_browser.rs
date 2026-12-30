use crate::{
    cancellation::Cancellation, devtools_socket::DevToolsSocket, process::ProcessTree,
    resources::RuntimeResources,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use supermooo_core::{AppResult, paths::AppPaths};
use tokio::{process::Command, sync::mpsc};

const ORIGIN: &str = "http://hf.local";

pub struct Capture {
    pub root: PathBuf,
    pub page: String,
    pub html: String,
    pub files: BTreeMap<String, PathBuf>,
    pub variables: Value,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub fps: u32,
    pub alpha: bool,
    pub frames: u32,
}

pub async fn capture(
    paths: &AppPaths,
    work: &Path,
    config: Capture,
    frames: mpsc::Sender<Vec<u8>>,
    resources: &RuntimeResources,
    cancel: &Cancellation,
) -> AppResult<()> {
    let directory = work.join("edge-profile");
    let mut command = Command::new(find_browser(paths)?);
    command.args([
        "--headless=new",
        "--remote-debugging-port=0",
        "--remote-debugging-address=127.0.0.1",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-networking",
        "--disable-component-update",
        "--disable-sync",
        "--disable-background-timer-throttling",
        "--disable-features=MediaRouter,OptimizationHints,Translate,AutofillServerCommunication",
        "--proxy-server=http://127.0.0.1:1",
        "--proxy-bypass-list=<-loopback>",
        "--host-resolver-rules=MAP * ~NOTFOUND",
        "--enable-unsafe-swiftshader",
        "--use-angle=swiftshader",
        "--force-color-profile=srgb",
        "--hide-scrollbars",
        "--mute-audio",
    ]);
    let mut profile = std::ffi::OsString::from("--user-data-dir=");
    profile.push(&directory);
    command
        .arg(profile)
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000 | 0x0000_4000)
        .kill_on_drop(true);
    cancel.check()?;
    let mut child = command.spawn()?;
    let tree = ProcessTree::attach(&child)?;
    let _tracked = resources.track_process();
    let result = async {
        let port = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let Some(status) = child.try_wait()? {
                    return AppResult::<u16>::Err(format!("Edge dừng sớm ({status}).").into());
                }
                if let Ok(content) =
                    tokio::fs::read_to_string(directory.join("DevToolsActivePort")).await
                    && let Some(port) = content.lines().next().and_then(|s| s.parse::<u16>().ok())
                {
                    return Ok(port);
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .map_err(|_| "Edge không mở kênh DevTools trong thời gian chờ.")??;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()?;
        let targets = client
            .get(format!("http://127.0.0.1:{port}/json/list"))
            .send()
            .await?
            .error_for_status()?
            .json::<Vec<Value>>()
            .await?;
        let id = targets
            .iter()
            .find(|t| t["type"] == "page")
            .and_then(|t| t["id"].as_str())
            .ok_or("Edge không tạo trang xem trước.")?;
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err("Mã trang DevTools không hợp lệ.".into());
        }
        let socket_path = format!("/devtools/page/{id}");
        let capture_cancel = cancel.clone();
        tokio::task::spawn_blocking(move || {
            render(port, &socket_path, config, frames, &capture_cancel)
        })
        .await?
    };
    let result = tokio::select! {
        result = result => result,
        _ = cancel.cancelled() => Err(crate::cancellation::Cancelled.into()),
    };
    let stopped = tree.stop().await;
    drop(tree);
    let waited = child.wait().await;
    result?;
    stopped?;
    waited?;
    Ok(())
}

pub fn find_browser(paths: &AppPaths) -> AppResult<PathBuf> {
    let candidates = [
        paths.tool("edge/msedge.exe"),
        paths.tool("chromium/chrome.exe"),
    ];
    candidates
        .into_iter()
        .chain(
            ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"]
                .into_iter()
                .filter_map(std::env::var_os)
                .flat_map(|root| {
                    let root = PathBuf::from(root);
                    [
                        root.join("Microsoft/Edge/Application/msedge.exe"),
                        root.join("Google/Chrome/Application/chrome.exe"),
                    ]
                }),
        )
        .find(|path| path.is_file())
        .or_else(|| playwright_browser(paths))
        .ok_or_else(|| "Không tìm thấy Edge, Chromium hoặc Chrome trên máy.".into())
}

pub fn playwright_browser(paths: &AppPaths) -> Option<PathBuf> {
    let configured = paths
        .child_environment()
        .get("PLAYWRIGHT_BROWSERS_PATH")
        .map(PathBuf::from);
    let directory = std::env::var_os("PLAYWRIGHT_BROWSERS_PATH")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or(configured)
        .or_else(|| {
            supermooo_core::platform::local_app_data()
                .ok()
                .map(|path| path.join("ms-playwright"))
        })?;
    std::fs::read_dir(directory)
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name();
            let revision = name
                .to_str()?
                .strip_prefix("chromium-")?
                .parse::<u32>()
                .ok()?;
            let path = ["chrome-win64/chrome.exe", "chrome-win/chrome.exe"]
                .into_iter()
                .map(|name| entry.path().join(name))
                .find(|path| path.is_file())?;
            Some((revision, path))
        })
        .max_by_key(|(revision, _)| *revision)
        .map(|(_, path)| path)
}

fn render(
    port: u16,
    path: &str,
    config: Capture,
    frames: mpsc::Sender<Vec<u8>>,
    cancel: &Cancellation,
) -> AppResult<()> {
    let root = config.root.canonicalize()?;
    let vendor = resolve(&root, "vendor/index.json")
        .map(|path| -> AppResult<HashMap<String, [String; 2]>> {
            let bytes = std::fs::read(path)?;
            Ok(serde_json::from_slice::<HashMap<String, [String; 2]>>(
                &bytes,
            )?)
        })
        .transpose()?
        .unwrap_or_default();
    let shim = resolve(&root, "runtime/virtual-time.js").ok_or("Thiếu virtual-time.js.")?;
    let shim = std::fs::read_to_string(shim)?;
    let script = format!(
        "globalThis.__HF_RENDER_FPS={};globalThis.__HF_RENDER_CAPTURE_MODE=true;globalThis.__hf=globalThis.__hf||{{}};globalThis.__hfVariables={};\n{shim}",
        config.fps, config.variables
    );
    let url = format!("{ORIGIN}/{}", config.page);
    let mut page = DevTools {
        socket: DevToolsSocket::connect(port, path)?,
        root,
        vendor,
        url: url.clone(),
        html: config.html,
        files: config.files,
        serial: 0,
        routes: HashSet::new(),
        page_error: None,
        cancel,
    };
    page.command("Page.enable", json!({}))?;
    page.command("Runtime.enable", json!({}))?;
    page.command("Network.enable", json!({}))?;
    page.command("Network.setBypassServiceWorker", json!({"bypass":true}))?;
    page.command("Emulation.setDeviceMetricsOverride",json!({"width":config.width,"height":config.height,"deviceScaleFactor":config.scale,"mobile":false}))?;
    if config.alpha {
        page.command(
            "Emulation.setDefaultBackgroundColorOverride",
            json!({"color":{"r":0,"g":0,"b":0,"a":0}}),
        )?;
    }
    page.command(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({"source":script}),
    )?;
    page.command(
        "Fetch.enable",
        json!({"patterns":[{"urlPattern":"*","requestStage":"Request"}]}),
    )?;
    let navigation = page.command("Page.navigate", json!({"url":url}))?;
    if let Some(error) = navigation["errorText"].as_str() {
        return Err(format!("Không mở được mẫu đồ hoạ: {error}").into());
    }
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        if page.eval("Boolean(window.__hf && typeof window.__hf.seek === 'function' && window.__hf.duration > 0)",false)?==true {break;}
        if Instant::now() >= deadline {
            return Err(format!(
                "Mẫu đồ hoạ không khởi động được. {}",
                page.page_error.unwrap_or_default()
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(65));
    }
    page.eval(
        "document.fonts ? document.fonts.ready.then(() => true) : true",
        true,
    )?;
    let parameters = if config.alpha {
        json!({"format":"png","optimizeForSpeed":true})
    } else {
        json!({"format":"jpeg","quality":92,"optimizeForSpeed":true})
    };
    for frame in 0..config.frames {
        cancel.check()?;
        let time = f64::from(frame) / f64::from(config.fps);
        page.eval(&format!("window.__hf.seek({time})"), false)?;
        let shot = page.command("Page.captureScreenshot", parameters.clone())?;
        let bytes = STANDARD.decode(
            shot["data"]
                .as_str()
                .ok_or("Edge không trả ảnh của khung hình.")?,
        )?;
        frames
            .blocking_send(bytes)
            .map_err(|_| "Luồng nhận hình đồ hoạ đã đóng.")?;
    }
    Ok(())
}

struct DevTools<'a> {
    socket: DevToolsSocket,
    root: PathBuf,
    vendor: HashMap<String, [String; 2]>,
    url: String,
    html: String,
    files: BTreeMap<String, PathBuf>,
    serial: u64,
    routes: HashSet<u64>,
    page_error: Option<String>,
    cancel: &'a Cancellation,
}

impl DevTools<'_> {
    fn send(&mut self, method: &str, params: Value) -> AppResult<u64> {
        self.serial += 1;
        self.socket.send(&serde_json::to_vec(
            &json!({"id":self.serial,"method":method,"params":params}),
        )?)?;
        Ok(self.serial)
    }
    fn command(&mut self, method: &str, params: Value) -> AppResult<Value> {
        let id = self.send(method, params)?;
        loop {
            self.cancel.check()?;
            let message: Value = serde_json::from_slice(&self.socket.receive()?)?;
            if let Some(ack) = message["id"].as_u64() {
                if ack != id && !self.routes.remove(&ack) {
                    continue;
                }
                if let Some(error) = message["error"]["message"].as_str() {
                    return Err(format!("DevTools {method}: {error}").into());
                }
                if ack == id {
                    return Ok(message["result"].clone());
                }
            } else if message["method"] == "Fetch.requestPaused" {
                self.serve(&message["params"])?;
            } else if message["method"] == "Runtime.exceptionThrown" && self.page_error.is_none() {
                let details = &message["params"]["exceptionDetails"];
                self.page_error = details["exception"]["description"]
                    .as_str()
                    .or_else(|| details["text"].as_str())
                    .map(|s| s.lines().next().unwrap_or_default().to_owned());
            }
        }
    }
    fn eval(&mut self, expression: &str, wait: bool) -> AppResult<Value> {
        let value = self.command(
            "Runtime.evaluate",
            json!({"expression":expression,"returnByValue":true,"awaitPromise":wait}),
        )?;
        if let Some(error) = value["exceptionDetails"]["exception"]["description"].as_str() {
            return Err(format!(
                "Mẫu đồ hoạ lỗi: {}",
                error.lines().next().unwrap_or_default()
            )
            .into());
        }
        Ok(value["result"]["value"].clone())
    }
    fn serve(&mut self, request: &Value) -> AppResult<()> {
        let id = request["requestId"]
            .as_str()
            .ok_or("Yêu cầu tài nguyên thiếu mã.")?;
        let url = request["request"]["url"]
            .as_str()
            .ok_or("Yêu cầu tài nguyên thiếu URL.")?;
        let parsed = reqwest::Url::parse(url)?;
        if matches!(parsed.scheme(), "data" | "blob") {
            let reply = self.send("Fetch.continueRequest", json!({"requestId":id}))?;
            self.routes.insert(reply);
            return Ok(());
        }
        let local = parsed.scheme() == "http"
            && parsed.host_str() == Some("hf.local")
            && parsed.port().is_none();
        let content = if url == self.url {
            Some((
                "text/html; charset=utf-8".to_owned(),
                self.html.as_bytes().to_vec(),
            ))
        } else if local {
            let relative = decoded_path(parsed.path().trim_start_matches('/'))?;
            let found = if let Some(key) = relative.strip_prefix("__files/") {
                self.files.get(key).cloned()
            } else {
                resolve(&self.root, &relative)
            };
            found
                .map(|path| read_asset(&path, mime(&path)))
                .transpose()?
        } else if let Some([path, mime]) = self.vendor.get(url) {
            resolve(&self.root, &format!("vendor/{path}"))
                .map(|path| read_asset(&path, mime))
                .transpose()?
        } else {
            None
        };
        let reply=match content {
            Some((mime,body))=>self.send("Fetch.fulfillRequest",json!({"requestId":id,"responseCode":200,
                "responseHeaders":[{"name":"Content-Type","value":mime},{"name":"Access-Control-Allow-Origin","value":"*"}],
                "body":STANDARD.encode(body)}))?,
            None if local=>self.send("Fetch.fulfillRequest",json!({"requestId":id,"responseCode":404,"body":""}))?,
            None=>self.send("Fetch.failRequest",json!({"requestId":id,"errorReason":"BlockedByClient"}))?,
        };
        self.routes.insert(reply);
        Ok(())
    }
}

fn read_asset(path: &Path, mime: &str) -> AppResult<(String, Vec<u8>)> {
    if std::fs::metadata(path)?.len() > 32 * 1024 * 1024 {
        return Err("Tài nguyên đồ hoạ vượt 32 MB.".into());
    }
    Ok((mime.to_owned(), std::fs::read(path)?))
}
fn resolve(root: &Path, path: &str) -> Option<PathBuf> {
    let candidate = root.join(path).canonicalize().ok()?;
    (candidate.starts_with(root) && candidate.is_file()).then_some(candidate)
}
fn decoded_path(path: &str) -> AppResult<String> {
    let bytes = path.as_bytes();
    let mut result = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let pair = path
                .get(i + 1..i + 3)
                .ok_or("URL tài nguyên không hợp lệ.")?;
            result.push(u8::from_str_radix(pair, 16)?);
            i += 3;
        } else {
            result.push(bytes[i]);
            i += 1;
        }
    }
    Ok(String::from_utf8(result)?)
}
fn mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}
