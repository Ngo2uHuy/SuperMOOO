use std::path::PathBuf;
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_data::settings::{SettingsStore, field};

#[derive(Clone, Copy, Debug)]
pub enum ToolKind {
    Ffmpeg,
    Ffprobe,
    YtDlp,
    NativeTtsServer,
    Python,
}

impl ToolKind {
    pub const ALL: [Self; 5] = [
        Self::Ffmpeg,
        Self::Ffprobe,
        Self::YtDlp,
        Self::NativeTtsServer,
        Self::Python,
    ];
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ffmpeg => "FFmpeg",
            Self::Ffprobe => "FFprobe",
            Self::YtDlp => "yt-dlp",
            Self::NativeTtsServer => "NativeTtsServer",
            Self::Python => "Python",
        }
    }
    pub const fn setting(self) -> &'static str {
        match self {
            Self::Ffmpeg => "Ffmpeg",
            Self::Ffprobe => "Ffprobe",
            Self::YtDlp => "YtDlp",
            Self::NativeTtsServer => "NativeTtsServer",
            Self::Python => "Python",
        }
    }
    pub const fn executable(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg.exe",
            Self::Ffprobe => "ffprobe.exe",
            Self::YtDlp => "yt-dlp.exe",
            Self::NativeTtsServer => "audiocpp_server.exe",
            Self::Python => "python.exe",
        }
    }
}

#[derive(Clone)]
pub struct ToolLocator {
    paths: AppPaths,
    settings: SettingsStore,
}

impl ToolLocator {
    pub fn new(paths: AppPaths, settings: SettingsStore) -> Self {
        Self { paths, settings }
    }
    pub fn resolve(&self, kind: ToolKind) -> AppResult<PathBuf> {
        let settings = self.settings.get("tools")?;
        let configured = field(&settings, kind.setting())
            .and_then(|value| value.as_str())
            .filter(|path| !path.trim().is_empty());
        if let Some(path) = configured {
            let path = PathBuf::from(path);
            if path.is_file() {
                return Ok(path);
            }
        }
        let mut candidates = Vec::new();
        if matches!(kind, ToolKind::Python) {
            candidates.push(
                self.paths
                    .worker_venv()
                    .join("Scripts")
                    .join(kind.executable()),
            );
        }
        for root in self.paths.tool_roots() {
            candidates.push(if matches!(kind, ToolKind::NativeTtsServer) {
                root.join("native_tts").join(kind.executable())
            } else {
                root.join(kind.executable())
            });
        }
        if configured.is_none()
            && let Some(search_path) = std::env::var_os("PATH")
        {
            candidates.extend(
                std::env::split_paths(&search_path).map(|path| path.join(kind.executable())),
            );
        }
        candidates.into_iter().find(|path| path.is_file()).ok_or_else(||
            format!("Không tìm thấy công cụ {}. Đặt đường dẫn ở Cài đặt → Đường dẫn & công cụ hoặc chép vào thư mục tools.", kind.name()).into())
    }
}
