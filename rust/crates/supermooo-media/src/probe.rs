use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    ffi::OsString,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    process::{self, ProcessSpec},
    tools::{ToolKind, ToolLocator},
};
use tokio::sync::Mutex;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoStreamInfo {
    #[serde(default)]
    pub pixel_format: Option<String>,
    #[serde(default)]
    pub duration_seconds: Option<f64>,
    pub codec: String,
    pub width: i32,
    pub height: i32,
    pub fps: f64,
    pub rotation: i32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStreamInfo {
    #[serde(default)]
    pub duration_seconds: Option<f64>,
    pub codec: String,
    pub sample_rate: i32,
    pub channels: i32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfo {
    pub path: PathBuf,
    pub duration_seconds: f64,
    pub size_bytes: u64,
    pub container: Option<String>,
    pub video: Option<VideoStreamInfo>,
    pub audio: Option<AudioStreamInfo>,
}

impl MediaInfo {
    pub fn display_size(&self) -> (i32, i32) {
        match &self.video {
            Some(video) if matches!(video.rotation, 90 | 270) => (video.height, video.width),
            Some(video) => (video.width, video.height),
            None => (0, 0),
        }
    }
}

struct CacheEntry {
    size: u64,
    modified: SystemTime,
    info: MediaInfo,
}
#[derive(Default)]
struct ProbeCache {
    entries: HashMap<String, CacheEntry>,
    recent: VecDeque<String>,
}

pub struct MediaProbe {
    paths: AppPaths,
    tools: ToolLocator,
    gates: Vec<Mutex<()>>,
    cache: Mutex<ProbeCache>,
}

impl MediaProbe {
    pub fn new(paths: AppPaths, tools: ToolLocator) -> Arc<Self> {
        Arc::new(Self {
            paths,
            tools,
            gates: (0..32).map(|_| Mutex::new(())).collect(),
            cache: Mutex::new(ProbeCache::default()),
        })
    }

    pub async fn probe(&self, path: &Path, cancel: &Cancellation) -> AppResult<MediaInfo> {
        cancel.check()?;
        let full = std::path::absolute(path)?;
        let key = full.to_string_lossy().to_lowercase();
        let mut hash = std::hash::DefaultHasher::new();
        key.hash(&mut hash);
        let _gate = tokio::select! {
            gate = self.gates[hash.finish() as usize % self.gates.len()].lock() => gate,
            _ = cancel.cancelled() => { cancel.check()?; unreachable!() },
        };
        let metadata = tokio::fs::metadata(&full).await?;
        if !metadata.is_file() {
            return Err("Tệp nguồn không phải là file media.".into());
        }
        let modified = metadata.modified()?;
        {
            let mut cache = self.cache.lock().await;
            if let Some(entry) = cache
                .entries
                .get(&key)
                .filter(|entry| entry.size == metadata.len() && entry.modified == modified)
            {
                let mut info = entry.info.clone();
                info.path = path.into();
                cache.recent.retain(|recent| recent != &key);
                cache.recent.push_back(key);
                return Ok(info);
            }
        }
        let mut spec = ProcessSpec::new(
            self.tools.resolve(ToolKind::Ffprobe)?,
            [
                OsString::from("-v"),
                "error".into(),
                "-print_format".into(),
                "json".into(),
                "-show_streams".into(),
                "-show_format".into(),
                full.as_os_str().into(),
            ],
        );
        spec.environment = self.paths.child_environment();
        spec.capture_stdout = true;
        let result = process::run(spec, None, cancel, None).await?;
        if result.exit_code != 0 {
            return Err(format!(
                "ffprobe lỗi (mã {}): {}",
                result.exit_code,
                result.output_tail.join(" | ")
            )
            .into());
        }
        let mut info = parse(&result.stdout, &full)?;
        let refreshed = tokio::fs::metadata(&full).await?;
        if refreshed.len() == metadata.len() && refreshed.modified()? == modified {
            let mut cache = self.cache.lock().await;
            cache.recent.retain(|recent| recent != &key);
            cache.recent.push_back(key.clone());
            cache.entries.insert(
                key,
                CacheEntry {
                    size: metadata.len(),
                    modified,
                    info: info.clone(),
                },
            );
            while cache.entries.len() > 256 {
                if let Some(oldest) = cache.recent.pop_front() {
                    cache.entries.remove(&oldest);
                }
            }
        }
        info.path = path.into();
        Ok(info)
    }
}

pub fn parse(json: &str, path: &Path) -> AppResult<MediaInfo> {
    let root: Value = serde_json::from_str(json)
        .map_err(|error| format!("ffprobe trả dữ liệu không phải JSON: {error}"))?;
    let streams = root["streams"]
        .as_array()
        .filter(|streams| !streams.is_empty())
        .ok_or("File không có luồng media nào.")?;
    let video = streams.iter().find(|stream| {
        stream["codec_type"] == "video"
            && number(&stream["disposition"]["attached_pic"]) != Some(1.0)
    });
    let audio = streams
        .iter()
        .find(|stream| stream["codec_type"] == "audio");
    let duration_seconds = number(&root["format"]["duration"])
        .or_else(|| video.and_then(|video| number(&video["duration"])))
        .or_else(|| audio.and_then(|audio| number(&audio["duration"])))
        .unwrap_or_default();
    let size_bytes = match number(&root["format"]["size"]) {
        Some(size) if size >= 0.0 => size as u64,
        _ => std::fs::metadata(path)?.len(),
    };
    let video = video.map(|stream| {
        let mut rotation = number(&stream["tags"]["rotate"]);
        if let Some(side) = stream["side_data_list"].as_array() {
            for item in side {
                if let Some(value) = number(&item["rotation"]) {
                    rotation = Some(value);
                }
            }
        }
        VideoStreamInfo {
            pixel_format: stream["pix_fmt"].as_str().map(str::to_owned),
            duration_seconds: number(&stream["duration"]),
            codec: stream["codec_name"].as_str().unwrap_or_default().into(),
            width: number(&stream["width"]).unwrap_or_default() as i32,
            height: number(&stream["height"]).unwrap_or_default() as i32,
            fps: (rate(&stream["avg_frame_rate"])
                .or_else(|| rate(&stream["r_frame_rate"]))
                .unwrap_or_default()
                * 1000.0)
                .round_ties_even()
                / 1000.0,
            rotation: (rotation.unwrap_or_default().round_ties_even() as i32).rem_euclid(360),
        }
    });
    let audio = audio.map(|stream| AudioStreamInfo {
        duration_seconds: number(&stream["duration"]),
        codec: stream["codec_name"].as_str().unwrap_or_default().into(),
        sample_rate: number(&stream["sample_rate"]).unwrap_or_default() as i32,
        channels: number(&stream["channels"]).unwrap_or_default() as i32,
    });
    Ok(MediaInfo {
        path: path.into(),
        duration_seconds,
        size_bytes,
        container: root["format"]["format_name"].as_str().map(Into::into),
        video,
        audio,
    })
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|value| value.is_finite())
}

fn rate(value: &Value) -> Option<f64> {
    let mut parts = value.as_str()?.split('/');
    let numerator: f64 = parts.next()?.parse().ok()?;
    let denominator: f64 = match parts.next() {
        Some(value) => value.parse().ok()?,
        None => 1.0,
    };
    if numerator == 0.0 || denominator == 0.0 {
        return None;
    }
    Some(numerator / denominator).filter(|rate| rate.is_finite())
}
