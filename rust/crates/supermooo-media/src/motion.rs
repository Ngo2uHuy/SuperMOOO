use crate::{
    encoder::EncoderProfile,
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    overlay::TemporaryDirectory,
    tools::format_number,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::{
    cancellation::{Cancellation, Cancelled},
    motion_browser::{self, Capture},
    process::StdinWriter,
    resources::RuntimeResources,
};
use tokio::io::AsyncWriteExt;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MotionField {
    pub key: String,
    pub kind: String,
    pub label: String,
    pub default: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub options: Vec<MotionOption>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MotionOption {
    pub value: String,
    pub label: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MotionTemplate {
    pub id: String,
    pub title: String,
    pub description: String,
    pub category: String,
    pub width: u32,
    pub height: u32,
    pub duration: f64,
    pub transparent: bool,
    pub thumbnail: Option<PathBuf>,
    pub fields: Vec<MotionField>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MotionRequest {
    pub template_id: String,
    pub values: BTreeMap<String, String>,
    pub duration: Option<f64>,
    pub transparent: bool,
    pub preview: bool,
}

pub const CATEGORIES: &[(&str, &str)] = &[
    ("title", "Tiêu đề / chữ"),
    ("lower-third", "Tên & chức danh"),
    ("transition", "Chuyển cảnh"),
    ("data", "Biểu đồ & bản đồ"),
    ("social", "Mạng xã hội & giao diện"),
    ("code", "Code"),
    ("gallery", "Băng chuyền ảnh"),
    ("background", "Nền & hiệu ứng"),
    ("other", "Khác"),
];

pub fn catalog(paths: &AppPaths) -> AppResult<Vec<MotionTemplate>> {
    let root = paths.tool("hyperframes");
    if !root.join("runtime/hyperframe.runtime.iife.js").is_file() {
        return Err("Thiếu thư viện mẫu đồ hoạ động (tools/hyperframes).".into());
    }
    let data: Value = serde_json::from_slice(&std::fs::read(root.join("catalog.json"))?)?;
    let titles: BTreeMap<String, String> = match std::fs::read(root.join("titles.vi.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(e.into()),
    };
    let mut result = Vec::new();
    for entry in data["blocks"]
        .as_array()
        .ok_or("Danh mục mẫu đồ hoạ không hợp lệ.")?
    {
        let id = entry["id"]
            .as_str()
            .filter(|id| safe_name(id))
            .ok_or("Mẫu đồ hoạ có mã không hợp lệ.")?;
        let width = entry["width"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| (4..=4096).contains(n))
            .ok_or("Chiều rộng mẫu không hợp lệ.")?;
        let height = entry["height"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| (4..=4096).contains(n))
            .ok_or("Chiều cao mẫu không hợp lệ.")?;
        let duration = entry["duration"]
            .as_f64()
            .filter(|n| *n > 0.0 && n.is_finite())
            .ok_or("Thời lượng mẫu không hợp lệ.")?;
        let mut fields = Vec::new();
        for (section, prefix, key) in [
            ("variables", "var", "id"),
            ("css", "css", "key"),
            ("texts", "text", "id"),
        ] {
            let Some(items) = entry[section].as_array() else {
                continue;
            };
            for (i, field) in items.iter().enumerate() {
                let Some(name) = field[key].as_str() else {
                    continue;
                };
                if !safe_name(name) {
                    continue;
                }
                let kind = match field["type"].as_str().unwrap_or("text") {
                    "string" | "text" => "string",
                    "number" => "number",
                    "color" => "color",
                    "boolean" | "toggle" => "boolean",
                    "enum" | "select" | "variant" => "enum",
                    "font" => "font",
                    "image" => "image",
                    _ => continue,
                };
                let label = field["label"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        if section == "texts" {
                            format!("Chữ {}", i + 1)
                        } else {
                            name.to_owned()
                        }
                    });
                let options = field["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| {
                        let value = if v.is_object() {
                            scalar(&v["value"])?
                        } else {
                            scalar(v)?
                        };
                        let label = v["label"].as_str().unwrap_or(&value).to_owned();
                        Some(MotionOption { value, label })
                    })
                    .collect();
                fields.push(MotionField {
                    key: format!("{prefix}:{name}"),
                    kind: kind.into(),
                    label,
                    default: scalar(&field["default"]).unwrap_or_default(),
                    min: field["min"].as_f64(),
                    max: field["max"].as_f64(),
                    step: field["step"].as_f64(),
                    options,
                });
            }
        }
        let thumbnail = root.join("thumbs").join(format!("{id}.jpg"));
        result.push(MotionTemplate {
            id: id.into(),
            title: titles
                .get(id)
                .cloned()
                .or_else(|| scalar(&entry["title"]))
                .unwrap_or_else(|| id.into()),
            description: scalar(&entry["description"]).unwrap_or_default(),
            category: scalar(&entry["category"]).unwrap_or_else(|| "other".into()),
            width,
            height,
            duration,
            transparent: entry["transparent"].as_bool().unwrap_or(false),
            thumbnail: thumbnail.is_file().then_some(thumbnail),
            fields,
        });
    }
    result.sort_by_cached_key(|item| item.title.to_lowercase());
    Ok(result)
}

pub struct MotionRenderer<'a> {
    pub paths: &'a AppPaths,
    pub ffmpeg: &'a FfmpegRunner,
    pub resources: &'a RuntimeResources,
}
impl MotionRenderer<'_> {
    pub async fn render(
        &self,
        request: MotionRequest,
        output: &Path,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<f64> {
        let paths = self.paths.clone();
        let id = request.template_id.clone();
        let template = tokio::task::spawn_blocking(move || -> AppResult<MotionTemplate> {
            catalog(&paths)?
                .into_iter()
                .find(|m| m.id == id)
                .ok_or_else(|| format!("Không có mẫu đồ hoạ: {id}").into())
        })
        .await??;
        let duration = request.duration.unwrap_or(template.duration);
        if !duration.is_finite() {
            return Err("Thời lượng đồ hoạ không hợp lệ.".into());
        }
        let duration = (duration.clamp(0.5, 120.0) * 1000.0).round_ties_even() / 1000.0;
        let fps = if request.preview { 15 } else { 30 };
        let scale = if request.preview { 0.5 } else { 1.0 };
        let frames = (duration * f64::from(fps) - 1e-6).ceil() as u32;
        let duration = f64::from(frames) / f64::from(fps);
        let alpha = request.transparent || (request.preview && template.transparent);
        let mov = request.transparent && !request.preview;
        let extension = if mov { "mov" } else { "mp4" };
        if !output
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
        {
            return Err(format!("Đồ hoạ phải xuất file .{extension}.").into());
        }
        if output.exists() {
            return Err("File đồ hoạ đã tồn tại.".into());
        }
        let root = self.paths.tool("hyperframes").canonicalize()?;
        let relative = format!("blocks/{0}/{0}.html", template.id);
        let page = root.join(&relative).canonicalize()?;
        if !page.starts_with(&root) {
            return Err("Đường dẫn mẫu nằm ngoài thư viện đồ hoạ.".into());
        }
        let html = tokio::fs::read_to_string(page).await?;
        let (html, files, variables) = prepare(html, &template, &request)?;
        let width = ((f64::from(template.width) * scale).round_ties_even() as u32) / 2 * 2;
        let height = ((f64::from(template.height) * scale).round_ties_even() as u32) / 2 * 2;
        let config = Capture {
            root,
            page: relative,
            html,
            files,
            variables,
            width: template.width,
            height: template.height,
            scale,
            fps,
            alpha,
            frames,
        };
        let work = TemporaryDirectory::new(self.paths, "motion-browser")?;
        let mut args: Vec<OsString> = vec![
            "-f".into(),
            "image2pipe".into(),
            "-framerate".into(),
            fps.to_string().into(),
            "-c:v".into(),
            if alpha { "png".into() } else { "mjpeg".into() },
            "-i".into(),
            "pipe:0".into(),
        ];
        if mov {
            args.extend([
                "-vf".into(),
                format!("scale={width}:{height},format=yuva444p10le").into(),
                "-c:v".into(),
                "prores_ks".into(),
                "-profile:v".into(),
                "4444".into(),
                "-pix_fmt".into(),
                "yuva444p10le".into(),
                "-vendor".into(),
                "apl0".into(),
                "-an".into(),
            ]);
        } else {
            let graph = if alpha {
                format!(
                    "color=c=0x2b2f36:s={width}x{height}:r={fps}[bg];[0:v]scale={width}:{height},format=rgba[fg];[bg][fg]overlay=shortest=1,format=yuv420p[v]"
                )
            } else {
                format!("[0:v]scale={width}:{height}:in_range=pc:out_range=tv,format=yuv420p[v]")
            };
            args.extend([
                "-f".into(),
                "lavfi".into(),
                "-i".into(),
                "anullsrc=r=48000:cl=stereo".into(),
                "-filter_complex".into(),
                graph.into(),
                "-map".into(),
                "[v]".into(),
                "-map".into(),
                "1:a:0".into(),
            ]);
            args.extend(EncoderProfile::X264.video_args(
                Some("veryfast"),
                None,
                if request.preview { 26 } else { 18 },
            ));
            args.extend(
                ["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"].map(OsString::from),
            );
        }
        args.extend([
            "-r".into(),
            fps.to_string().into(),
            "-frames:v".into(),
            frames.to_string().into(),
            "-t".into(),
            format_number(duration, 6).into(),
        ]);
        let mut job = FfmpegJob::new(
            args,
            Some(output.to_owned()),
            Some(duration),
            "Dựng đồ hoạ động",
        );
        job.replace_existing = false;
        job.light = request.preview && duration <= 4.0;
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(1);
        let writer: StdinWriter = Box::new(move |mut io| {
            Box::pin(async move {
                let mut written = 0;
                while let Some(frame) = rx.recv().await {
                    io.write_all(&frame).await?;
                    written += 1;
                }
                if written != frames {
                    return Err("Edge không dựng đủ số khung hình.".into());
                }
                Ok(())
            })
        });
        if let Some(progress) = &progress {
            progress(-1.0, "Mở mẫu đồ hoạ…");
        }
        let run_cancel = Cancellation::default();
        let pipeline = async {
            let capture = async {
                let result = motion_browser::capture(
                    self.paths,
                    work.path(),
                    config,
                    tx,
                    self.resources,
                    &run_cancel,
                )
                .await;
                if result.is_err() {
                    run_cancel.cancel();
                }
                result
            };
            let encode = async {
                let result = self
                    .ffmpeg
                    .run_with_stdin(job, progress, &run_cancel, Some(writer))
                    .await;
                if result.is_err() {
                    run_cancel.cancel();
                }
                result
            };
            let (capture, encode) = tokio::join!(capture, encode);
            match capture {
                Err(error) if !error.is::<Cancelled>() => Err(error),
                _ => encode.map(|_| ()),
            }
        };
        tokio::pin!(pipeline);
        tokio::select! {
            result = &mut pipeline => result?,
            _ = cancel.cancelled() => {
                run_cancel.cancel();
                let _ = pipeline.await;
                return Err(Cancelled.into());
            }
        }
        Ok(duration)
    }
}

type ImageFiles = BTreeMap<String, PathBuf>;
fn prepare(
    mut html: String,
    template: &MotionTemplate,
    request: &MotionRequest,
) -> AppResult<(String, ImageFiles, Value)> {
    let mut css = String::new();
    let mut files = BTreeMap::new();
    let mut variables = serde_json::Map::new();
    for field in &template.fields {
        let Some(raw) = request.values.get(&field.key) else {
            continue;
        };
        let value = raw.trim();
        let Some((prefix, name)) = field.key.split_once(':') else {
            continue;
        };
        if raw.len() > 65536 {
            return Err(format!("Nội dung {} quá dài.", field.label).into());
        }
        if prefix == "text" {
            if raw != &field.default {
                replace_text(&mut html, name, raw);
            }
            continue;
        }
        if value.is_empty() || value == field.default {
            continue;
        }
        let node = match field.kind.as_str() {
            "number" => {
                let number = value.replace(',', ".").parse::<f64>()?;
                let (min, max) = (field.min.unwrap_or(f64::MIN), field.max.unwrap_or(f64::MAX));
                if !number.is_finite() || max < min {
                    return Err(format!("{} phải là số hợp lệ.", field.label).into());
                }
                json!(number.clamp(min, max))
            }
            "boolean" => json!(value.eq_ignore_ascii_case("true")),
            "image" => {
                let path = PathBuf::from(value).canonicalize()?;
                let extension = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if !path.is_file()
                    || !["png", "jpg", "jpeg", "webp", "gif", "svg"].contains(&extension.as_str())
                {
                    return Err(format!("{} phải là ảnh trên máy.", field.label).into());
                }
                let key = format!("img{}.{extension}", files.len());
                files.insert(key.clone(), path);
                json!(format!("/__files/{key}"))
            }
            _ => json!(raw),
        };
        if prefix == "css" {
            let value = if field.kind == "number" {
                node.to_string()
            } else {
                node.as_str().unwrap_or(value).to_owned()
            };
            if !name.starts_with("--") || value.contains([';', '{', '}', '<', '>', '\\']) {
                return Err(format!("Giá trị CSS không hợp lệ: {}.", field.label).into());
            }
            css.push_str(&format!("{name}:{value} !important;"));
        } else {
            variables.insert(name.into(), node);
        }
    }
    let style = if css.is_empty() {
        String::new()
    } else {
        format!("<style>[data-composition-id][data-composition-id]{{{css}}}</style>")
    };
    let head = format!("{style}<script src=\"/runtime/hyperframe.runtime.iife.js\"></script>");
    let tail = r#"<script src="/runtime/render-mode.js"></script><script src="/runtime/bridge.js"></script>"#;
    let at = html.to_ascii_lowercase().find("</head>").unwrap_or(0);
    html.insert_str(at, &head);
    let at = html
        .to_ascii_lowercase()
        .rfind("</body>")
        .unwrap_or(html.len());
    html.insert_str(at, tail);
    Ok((html, files, Value::Object(variables)))
}

fn replace_text(html: &mut String, id: &str, value: &str) {
    let needle = format!("id=\"{id}\"");
    let escaped = value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
        .replace("\r\n", "\n")
        .replace('\n', "<br>");
    let mut pos = 0;
    while let Some(found) = html[pos..].find(&needle) {
        let at = pos + found;
        pos = at + needle.len();
        if !html[..at].ends_with(char::is_whitespace) {
            continue;
        }
        let Some(start) = html[..at].rfind('<') else {
            continue;
        };
        let Some(end) = html[pos..].find('>').map(|i| i + pos + 1) else {
            continue;
        };
        if html[start..at].contains('>') {
            continue;
        }
        let Some(close) = html[end..].find('<').map(|i| i + end) else {
            continue;
        };
        let Some(tag) = html[start + 1..at].split_ascii_whitespace().next() else {
            continue;
        };
        if !html[close..].starts_with(&format!("</{tag}")) {
            continue;
        }
        html.replace_range(end..close, &escaped);
        pos = end + escaped.len();
    }
}
fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value.clone()),
        Value::Bool(_) | Value::Number(_) => Some(value.to_string()),
        _ => None,
    }
}
fn safe_name(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 81
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
