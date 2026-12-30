use crate::{
    dubbing::{DubbingLayout, DubbingRequest},
    reup::ReupRequest,
    review::{ReviewOptions, ReviewRequest},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use supermooo_core::{AppResult, languages};
use supermooo_media::{export::ExportSettings, reup};

pub const VIDEO_MODES: &[(&str, &str)] = &[
    ("localize", "Lồng tiếng video"),
    ("review", "Review phim"),
    ("summary", "Tóm tắt phim"),
    ("reup", "Video → bản xuất mới"),
];
pub const EXTRA_MODES: &[(&str, &str)] = &[
    ("subtitles", "Tạo & dịch phụ đề"),
    ("script", "Kịch bản → video"),
    ("voice", "Văn bản → giọng đọc"),
    ("audio", "Xử lý audio"),
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AutoRequest {
    pub mode: String,
    pub sources: Vec<String>,
    #[serde(alias = "Text")]
    pub text: String,
    pub srt_path: Option<PathBuf>,
    pub source_language: String,
    pub target_language: String,
    pub translate: bool,
    pub ai: bool,
    pub narration: bool,
    pub target_seconds: f64,
    pub style: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub lessons: Option<String>,
    pub voice_id: String,
    pub speed: f64,
    pub aspect: String,
    pub resolution: i32,
    pub export: Option<ExportSettings>,
    pub fit: String,
    pub volume: f64,
    pub music_path: Option<PathBuf>,
    pub music_volume: f64,
    pub captions: bool,
    #[serde(alias = "Slide")]
    pub slide: Option<PathBuf>,
    #[serde(alias = "BackgroundVideo")]
    pub background_video: Option<PathBuf>,
    pub reup_preset: String,
    #[serde(alias = "Operation")]
    pub operation: String,
    pub output_folder: Option<PathBuf>,
    pub delivery: Option<Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for AutoRequest {
    fn default() -> Self {
        Self {
            mode: "localize".into(),
            sources: Vec::new(),
            text: String::new(),
            srt_path: None,
            source_language: "auto".into(),
            target_language: "vi".into(),
            translate: false,
            ai: true,
            narration: true,
            target_seconds: 60.0,
            style: "Kịch tính".into(),
            provider_id: None,
            model: None,
            lessons: None,
            voice_id: "cpp_vieneu_ngoc_huyen".into(),
            speed: 1.0,
            aspect: "16:9".into(),
            resolution: 720,
            export: None,
            fit: "contain".into(),
            volume: 0.15,
            music_path: None,
            music_volume: 0.12,
            captions: true,
            slide: None,
            background_video: None,
            reup_preset: "tiktok".into(),
            operation: "trim_silence".into(),
            output_folder: None,
            delivery: None,
            extra: Map::new(),
        }
    }
}

impl AutoRequest {
    pub fn validate_video(&self) -> AppResult<()> {
        if self.mode != "highlights" && !VIDEO_MODES.iter().any(|(mode, _)| *mode == self.mode) {
            return Err(
                "Chọn Lồng tiếng video, Review phim, Tóm tắt phim hoặc Video → bản xuất mới."
                    .into(),
            );
        }
        for path in [self.music_path.as_deref(), self.srt_path.as_deref()]
            .into_iter()
            .flatten()
        {
            if !path.as_os_str().is_empty() && !path.is_file() {
                return Err(format!("Không tìm thấy tệp {}.", path.display()).into());
            }
        }
        languages::locale_code(&self.source_language)?;
        if languages::locale_code(&self.target_language)? == "auto" {
            return Err("Chọn ngôn ngữ đích cụ thể.".into());
        }
        if !(0.5..=2.0).contains(&self.speed)
            || !(360..=2160).contains(&self.resolution)
            || ![self.volume, self.music_volume]
                .into_iter()
                .all(|n| (0.0..=4.0).contains(&n))
        {
            return Err("Tốc độ, âm lượng hoặc độ phân giải xuất không hợp lệ.".into());
        }
        if !matches!(
            self.fit.to_ascii_lowercase().as_str(),
            "contain" | "cover" | "crop" | "pad" | "blur"
        ) {
            return Err("Cách lấp khung không hợp lệ.".into());
        }
        if self.mode == "reup" {
            self.reup_profile()?.validate()?;
        } else if self.mode == "localize" {
            if self.voice_id.trim().is_empty() {
                return Err("Chọn giọng lồng tiếng.".into());
            }
            reup::dimensions(
                &reup::CanvasOptions {
                    aspect: self.aspect.clone(),
                    ..Default::default()
                },
                self.resolution,
                (1920, 1080),
            )?;
        } else {
            self.review_options(None).validate_inputs()?;
        }
        Ok(())
    }

    pub fn localize(&self, source: PathBuf, output: PathBuf) -> DubbingRequest {
        let subtitle_path = self.srt_path.clone().unwrap_or_default();
        DubbingRequest {
            use_asr: subtitle_path.as_os_str().is_empty(),
            subtitle_path,
            source_path: source,
            source_language: self.source_language.clone(),
            language: Some(self.target_language.clone()),
            output_path: output,
            voice_id: self.voice_id.clone(),
            speed: self.speed,
            original_volume: self.volume.min(1.0),
            bgm_path: nonempty(self.music_path.as_deref()),
            bgm_volume: self.music_volume,
            translate: self.translate,
            burn_subtitles: self.captions,
            use_edited_subtitles: false,
            layout: Some(DubbingLayout {
                aspect: self.aspect.clone(),
                height: self.resolution,
                fit: self.fit.clone(),
                export: self.export.clone(),
            }),
            ..Default::default()
        }
    }

    fn review_options(&self, folder: Option<PathBuf>) -> ReviewOptions {
        ReviewOptions {
            mode: self.mode.clone(),
            target_seconds: self.target_seconds,
            ai: self.ai,
            style: self.style.clone(),
            source_language: self.source_language.clone(),
            language: self.target_language.clone(),
            provider_id: self.provider_id.clone(),
            model: self.model.clone(),
            lessons: self.lessons.clone(),
            translate: self.translate,
            narration: self.narration,
            voice_id: self.voice_id.clone(),
            speed: self.speed,
            aspect: self.aspect.clone(),
            fit: self.fit.clone(),
            height: self.resolution,
            export: self.export.clone(),
            captions: self.captions,
            volume: self.volume.min(1.0),
            music_path: nonempty(self.music_path.as_deref()),
            music_volume: self.music_volume,
            srt_path: nonempty(self.srt_path.as_deref()),
            delivery: self.delivery.clone(),
            output_folder: folder,
            ..Default::default()
        }
    }

    pub fn review(&self, source: String, name: String, folder: Option<PathBuf>) -> ReviewRequest {
        ReviewRequest {
            source,
            name,
            scenes: None,
            options: self.review_options(folder),
        }
    }

    fn reup_profile(&self) -> AppResult<reup::ReupEffectProfile> {
        let mut profile = reup::preset(&self.reup_preset)?;
        profile.canvas.aspect.clone_from(&self.aspect);
        profile.canvas.fit = match self.fit.to_ascii_lowercase().as_str() {
            "cover" | "crop" => "Cover",
            _ => "Contain",
        }
        .into();
        profile.canvas.blur_background = self.fit.eq_ignore_ascii_case("blur");
        profile.video.speed = self.speed;
        profile.audio.original_volume = self.volume;
        profile.audio.bgm_path = nonempty(self.music_path.as_deref());
        profile.audio.bgm_volume = self.music_volume;
        profile.output.height = self.resolution;
        profile.apply_export(self.export.as_ref());
        Ok(profile)
    }

    pub fn reup(
        &self,
        source: String,
        name: String,
        folder: Option<PathBuf>,
        output_name: String,
    ) -> AppResult<ReupRequest> {
        Ok(ReupRequest {
            source,
            name,
            output_folder: folder,
            output_name,
            profile: self.reup_profile()?,
            delivery: self.delivery.clone(),
            ..Default::default()
        })
    }
}

fn nonempty(path: Option<&Path>) -> Option<PathBuf> {
    path.filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_owned)
}

pub fn expand_sources(text: &str, mode: &str) -> AppResult<Vec<String>> {
    let accepts = |path: &Path| {
        let audio = path.extension().is_some_and(|e| {
            ["wav", "mp3", "m4a", "flac", "ogg"]
                .iter()
                .any(|ext| e.eq_ignore_ascii_case(ext))
        });
        match mode {
            "voice" | "script" => crate::script_library::is_script(path),
            "audio" => audio,
            "subtitles" => audio || crate::reup::is_video(path),
            _ => crate::reup::is_video(path),
        }
    };
    let mut paths = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for value in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if crate::review_pipeline::is_url(value) {
            if matches!(mode, "voice" | "script") {
                return Err("Chọn văn bản hoặc tệp TXT/DOCX.".into());
            }
            supermooo_infrastructure::network::router::parse_web_url(value)?;
            if seen.insert(value.to_owned()) {
                paths.push(value.to_owned());
            }
        } else {
            let path = Path::new(value);
            let mut files = Vec::new();
            if path.is_dir() {
                for entry in path.read_dir()? {
                    let entry = entry?;
                    let path = entry.path();
                    if path.is_file() && accepts(&path) {
                        files.push(path);
                    }
                }
                files.sort_by_key(|path| path.to_string_lossy().to_lowercase());
            } else if path.is_file() {
                if matches!(mode, "voice" | "script" | "audio" | "subtitles") && !accepts(path) {
                    return Err(format!("Định dạng nguồn không phù hợp: {value}").into());
                }
                files.push(path.to_owned());
            } else {
                return Err(format!("Không tìm thấy nguồn: {value}").into());
            }
            for file in files {
                let path = std::path::absolute(file)?.to_string_lossy().into_owned();
                if seen.insert(path.to_lowercase()) {
                    paths.push(path);
                }
            }
        }
        if paths.len() > 50 {
            return Err("Hàng đợi tối đa 50 nguồn.".into());
        }
    }
    Ok(paths)
}
