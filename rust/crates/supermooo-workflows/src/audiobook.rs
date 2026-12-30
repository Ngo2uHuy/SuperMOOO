mod import;
mod prepare;
mod render;

pub use import::{import, natural_compare};
pub use prepare::Silence;
pub use render::{Renderer, clean_project_temp, temp_usage};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
use supermooo_core::{AppResult, platform};
use supermooo_media::{export::ExportSettings, overlay::TemporaryDirectory, stage::protect_output};

const MAX_CHAPTERS: usize = 500;
const PROJECT_LIMIT: u64 = 128 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Project {
    pub version: u32,
    pub id: String,
    pub title: String,
    pub author: String,
    pub chapters: Vec<Chapter>,
    pub options: Options,
    pub output_folder: Option<PathBuf>,
    pub output_video_path: Option<PathBuf>,
    pub output_m4b_path: Option<PathBuf>,
    pub output_mp3_path: Option<PathBuf>,
    pub chapters_path: Option<PathBuf>,
    pub subtitle_path: Option<PathBuf>,
    pub updated_at: String,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            version: 1,
            id: String::new(),
            title: "Sách nói mới".into(),
            author: String::new(),
            chapters: Vec::new(),
            options: Options::default(),
            output_folder: None,
            output_video_path: None,
            output_m4b_path: None,
            output_mp3_path: None,
            chapters_path: None,
            subtitle_path: None,
            updated_at: String::new(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Chapter {
    pub id: String,
    pub title: String,
    pub source_path: Option<PathBuf>,
    pub is_text: bool,
    pub source_text: String,
    pub text: String,
    pub prepared_key: Option<String>,
    pub image_path: Option<PathBuf>,
    pub clip_start: Option<f64>,
    pub clip_end: Option<f64>,
    pub duration_seconds: f64,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Options {
    pub mode: String,
    pub source_language: String,
    pub target_language: String,
    pub translation_context: String,
    pub retell_style: String,
    pub retell_extra: String,
    pub llm_provider: Option<String>,
    pub llm_model: Option<String>,
    pub voice_id: String,
    pub speed: f64,
    pub reuse_cache: bool,
    pub auto_clean_temp: bool,
    pub merge_chapters: bool,
    pub chapter_gap_seconds: f64,
    pub loudness: String,
    pub clean_voice: bool,
    pub bgm_path: Option<PathBuf>,
    pub bgm_volume: f64,
    pub export_video: bool,
    pub export_m4b: bool,
    pub export_mp3: bool,
    pub export_chapter_list: bool,
    pub subtitles: bool,
    pub background: String,
    pub background_path: Option<PathBuf>,
    pub background_color: String,
    pub height: i32,
    pub export: Option<ExportSettings>,
    pub show_chapter_title: bool,
    pub title_seconds: f64,
    pub visualizer: String,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mode: "keep".into(),
            source_language: "auto".into(),
            target_language: "vi".into(),
            translation_context: String::new(),
            retell_style: "summary".into(),
            retell_extra: String::new(),
            llm_provider: None,
            llm_model: None,
            voice_id: String::new(),
            speed: 1.0,
            reuse_cache: true,
            auto_clean_temp: false,
            merge_chapters: false,
            chapter_gap_seconds: 1.5,
            loudness: "youtube".into(),
            clean_voice: false,
            bgm_path: None,
            bgm_volume: 0.12,
            export_video: true,
            export_m4b: true,
            export_mp3: true,
            export_chapter_list: true,
            subtitles: false,
            background: "image".into(),
            background_path: None,
            background_color: "#101820".into(),
            height: 1080,
            export: None,
            show_chapter_title: true,
            title_seconds: 5.0,
            visualizer: "none".into(),
            extra: BTreeMap::new(),
        }
    }
}

impl Project {
    pub fn new() -> AppResult<Self> {
        Ok(Self {
            id: platform::new_id()?,
            options: Options {
                background: "color".into(),
                voice_id: "cpp_vieneu_minh_quan_pro".into(),
                ..Options::default()
            },
            ..Self::default()
        })
    }

    pub fn validate(&self) -> AppResult<()> {
        let valid_id = |id: &str| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit());
        if self.version != 1 || !valid_id(&self.id) {
            return Err("Phiên bản hoặc mã dự án sách nói không hợp lệ.".into());
        }
        if self.chapters.len() > MAX_CHAPTERS {
            return Err("Sách nói tối đa 500 chương.".into());
        }
        let mut ids = HashSet::new();
        for chapter in &self.chapters {
            if !valid_id(&chapter.id)
                || !ids.insert(chapter.id.to_ascii_lowercase())
                || chapter.title.trim().is_empty()
                || chapter.title.encode_utf16().count() > 300
            {
                return Err("Mỗi chương cần mã riêng và tên từ 1–300 ký tự.".into());
            }
            let start = chapter.clip_start.unwrap_or_default();
            if !start.is_finite()
                || start < 0.0
                || chapter
                    .clip_end
                    .is_some_and(|end| !end.is_finite() || end <= start)
                || !chapter.duration_seconds.is_finite()
                || chapter.duration_seconds < 0.0
            {
                return Err("Mốc thời gian của chương không hợp lệ.".into());
            }
        }
        let o = &self.options;
        if !matches!(o.mode.as_str(), "keep" | "translate" | "retell")
            || !matches!(o.retell_style.as_str(), "summary" | "retell" | "keypoints")
            || !matches!(o.background.as_str(), "image" | "video" | "color")
            || !matches!(o.visualizer.as_str(), "none" | "waves" | "cqt")
            || !matches!(o.loudness.as_str(), "youtube" | "acx")
        {
            return Err(
                "Cấu hình chế độ lời, kiểu kể, nền, hình động hoặc âm lượng không hợp lệ.".into(),
            );
        }
        let color = o.background_color.as_bytes();
        if !matches!(o.height, 720 | 1080)
            || !(0.5..=2.0).contains(&o.speed)
            || !(0.0..=10.0).contains(&o.chapter_gap_seconds)
            || !(0.0..=1.0).contains(&o.bgm_volume)
            || !(0.0..=30.0).contains(&o.title_seconds)
            || color.len() != 7
            || color[0] != b'#'
            || !color[1..].iter().all(u8::is_ascii_hexdigit)
        {
            return Err(
                "Cấu hình kích thước, tốc độ, nghỉ, âm lượng, tiêu đề hoặc màu nền không hợp lệ."
                    .into(),
            );
        }
        Ok(())
    }

    pub fn files(&self) -> impl Iterator<Item = &PathBuf> {
        [
            &self.output_video_path,
            &self.output_m4b_path,
            &self.output_mp3_path,
            &self.chapters_path,
            &self.subtitle_path,
        ]
        .into_iter()
        .flatten()
    }

    pub fn add_chapters(&mut self, chapters: Vec<Chapter>) -> AppResult<()> {
        if self.chapters.len() + chapters.len() > MAX_CHAPTERS {
            return Err("Sách nói tối đa 500 chương.".into());
        }
        self.chapters.extend(chapters);
        Ok(())
    }

    fn inputs(&self) -> impl Iterator<Item = &Path> {
        self.chapters
            .iter()
            .flat_map(|chapter| [&chapter.source_path, &chapter.image_path])
            .chain([&self.options.bgm_path, &self.options.background_path])
            .flatten()
            .map(PathBuf::as_path)
    }
}

pub fn load(path: &Path) -> AppResult<Project> {
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    file.take(PROJECT_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > PROJECT_LIMIT {
        return Err("Dự án sách nói vượt 128 MB.".into());
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let mut project: Project = serde_json::from_slice(bytes)?;
    project.validate()?;
    let path = std::path::absolute(path)?;
    let parent = path.parent().ok_or("Thiếu thư mục dự án sách nói.")?;
    for field in project
        .chapters
        .iter_mut()
        .flat_map(|chapter| [&mut chapter.source_path, &mut chapter.image_path])
        .chain([
            &mut project.options.bgm_path,
            &mut project.options.background_path,
            &mut project.output_folder,
            &mut project.output_video_path,
            &mut project.output_mp3_path,
            &mut project.output_m4b_path,
            &mut project.chapters_path,
            &mut project.subtitle_path,
        ])
        .flatten()
    {
        if !field.as_os_str().is_empty() {
            *field = std::path::absolute(parent.join(&field))?;
        }
    }
    Ok(project)
}

pub fn save(project: &mut Project, path: &Path) -> AppResult<()> {
    project.validate()?;
    let path = std::path::absolute(path)?;
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        return Err("Dự án sách nói dùng đuôi .audiobook.json.".into());
    }
    let inputs = project
        .inputs()
        .chain(project.files().map(PathBuf::as_path))
        .filter(|path| !path.as_os_str().is_empty())
        .collect::<Vec<_>>();
    protect_output(&path, &inputs)?;
    let exists = path.try_exists()?;
    if exists && !load(&path)?.id.eq_ignore_ascii_case(&project.id) {
        return Err("File đích thuộc dự án sách nói khác.".into());
    }
    project.updated_at = platform::utc_now_iso();
    let bytes = serde_json::to_vec_pretty(project)?;
    if bytes.len() as u64 > PROJECT_LIMIT {
        return Err("Dự án sách nói vượt 128 MB.".into());
    }
    let staging = TemporaryDirectory::new_in(
        path.parent().ok_or("Thiếu thư mục dự án.")?,
        "audiobook-save",
    )?;
    let file = staging.path().join("project.json");
    std::fs::write(&file, bytes)?;
    if exists {
        std::fs::rename(file, path)?;
    } else {
        platform::publish_new(&file, &path)?;
    }
    Ok(())
}
