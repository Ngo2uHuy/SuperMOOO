use super::{
    SceneScript, WhiteboardManifest, WhiteboardScene, default_logo_position, default_voice,
    default_watermark_position, image_decoder, project_assets, read_manifest, write_manifest,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use supermooo_core::{AppResult, platform};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    export::ExportSettings,
    subtitles::{Cue, Document, Style},
    whiteboard::{DrawingOptions, Hand},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepairProject {
    version: u32,
    #[serde(default)]
    job_id: String,
    input: Input,
    script: Script,
    scenes: Vec<RepairScene>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Script {
    title: String,
    scenes: Vec<SceneScript>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepairScene {
    image: PathBuf,
    audio: PathBuf,
    #[serde(default)]
    locked: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Input {
    aspect: String,
    style: String,
    branding: Option<Branding>,
    intro_outro: bool,
    step_options: Steps,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Steps {
    voice: Voice,
    images: Images,
    render: Render,
    intro_outro: IntroOutro,
    finalize: Finalize,
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Voice {
    voice_id: String,
    language: Option<String>,
    speed: f64,
}
impl Default for Voice {
    fn default() -> Self {
        Self {
            voice_id: default_voice(),
            language: None,
            speed: 1.0,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Images {
    provider: Option<String>,
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Render {
    fps: i32,
    subtitles: bool,
    draw_speed: f64,
    color_fade_sec: f64,
    tail_hold_sec: f64,
    hand: LegacyHand,
    custom_hand_path: Option<PathBuf>,
}
impl Default for Render {
    fn default() -> Self {
        let options = DrawingOptions::default();
        Self {
            fps: 30,
            subtitles: true,
            draw_speed: options.draw_speed,
            color_fade_sec: options.color_fade_sec,
            tail_hold_sec: options.tail_hold_sec,
            hand: LegacyHand::Number(1),
            custom_hand_path: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum LegacyHand {
    Name(String),
    Number(usize),
}
impl LegacyHand {
    fn to_hand(&self) -> AppResult<Hand> {
        match self {
            Self::Number(0) => Ok(Hand::None),
            Self::Number(1) => Ok(Hand::GoldPen),
            Self::Number(2) => Ok(Hand::Custom),
            Self::Name(name) => match name.to_ascii_lowercase().as_str() {
                "none" => Ok(Hand::None),
                "goldpen" => Ok(Hand::GoldPen),
                "custom" => Ok(Hand::Custom),
                _ => Err("Kiểu tay vẽ trong dữ liệu WPF không hợp lệ.".into()),
            },
            _ => Err("Kiểu tay vẽ trong dữ liệu WPF không hợp lệ.".into()),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct IntroOutro {
    intro_path: Option<PathBuf>,
    outro_path: Option<PathBuf>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Finalize {
    export: Option<ExportSettings>,
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Branding {
    subtitle_mode: String,
    subtitle: Style,
    subtitle_max_chars: usize,
    subtitle_upper_case: bool,
    watermark_enabled: bool,
    watermark_text: String,
    watermark_position: String,
    watermark_x: Option<f64>,
    watermark_y: Option<f64>,
    watermark_font: String,
    watermark_size: i32,
    watermark_color: String,
    watermark_outline: String,
    watermark_opacity: f64,
    logo_path: Option<PathBuf>,
    logo_position: String,
    logo_x: Option<f64>,
    logo_y: Option<f64>,
    logo_size_percent: f64,
    logo_opacity: f64,
}
impl Default for Branding {
    fn default() -> Self {
        Self {
            subtitle_mode: "burn".into(),
            subtitle: Style {
                font_name: "Segoe UI".into(),
                font_size: 54,
                outline: 6,
                bold: true,
                position_y: Some(86.0),
                ..Default::default()
            },
            subtitle_max_chars: 42,
            subtitle_upper_case: false,
            watermark_enabled: true,
            watermark_text: String::new(),
            watermark_position: default_watermark_position(),
            watermark_x: None,
            watermark_y: None,
            watermark_font: "Segoe UI".into(),
            watermark_size: 40,
            watermark_color: "#FFFFFF".into(),
            watermark_outline: "#000000".into(),
            watermark_opacity: 0.85,
            logo_path: None,
            logo_position: default_logo_position(),
            logo_x: None,
            logo_y: None,
            logo_size_percent: 12.0,
            logo_opacity: 0.9,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Presentation {
    source_job_id: String,
    pub art_style: String,
    pub image_model: Option<String>,
    pub burn_subtitles: bool,
    pub write_srt: bool,
    pub subtitle: Style,
    subtitle_max_chars: usize,
    subtitle_upper_case: bool,
    pub watermark_x: Option<f64>,
    pub watermark_y: Option<f64>,
    pub watermark_font: String,
    pub watermark_size: i32,
    pub watermark_color: String,
    pub watermark_outline: String,
    pub watermark_opacity: f64,
    pub logo_x: Option<f64>,
    pub logo_y: Option<f64>,
    pub logo_size_percent: f64,
    pub logo_opacity: f64,
    pub intro: Option<PathBuf>,
    pub outro: Option<PathBuf>,
    pub export: Option<ExportSettings>,
}

impl Presentation {
    pub fn captions(&self, narration: &str, duration: f64) -> Document {
        let text = if self.subtitle_upper_case {
            narration.to_uppercase()
        } else {
            narration.to_owned()
        };
        let width = self.subtitle_max_chars.clamp(16, 60) * 2;
        let mut parts = vec![String::new()];
        let mut length = 0;
        for word in text.split_whitespace() {
            let word_length = word.chars().count();
            if length > 0 && length + 1 + word_length > width {
                parts.push(String::new());
                length = 0;
            }
            let part = parts.last_mut().expect("caption group");
            if length > 0 {
                part.push(' ');
                length += 1;
            }
            part.push_str(word);
            length += word_length;
        }
        let total = parts.iter().map(|part| part.chars().count()).sum::<usize>();
        let mut offset = 0;
        let mut cues = Vec::new();
        for part in parts.into_iter().filter(|part| !part.is_empty()) {
            let start = duration * offset as f64 / total as f64;
            offset += part.chars().count();
            cues.push(Cue {
                index: cues.len() + 1,
                start,
                end: duration * offset as f64 / total as f64,
                text: part,
                ..Default::default()
            });
        }
        Document { cues }
    }
}

pub(super) async fn import(
    path: &Path,
    cancel: &Cancellation,
) -> AppResult<(PathBuf, WhiteboardManifest)> {
    let source = std::path::absolute(path)?;
    let repair = source.parent().ok_or("Thiếu thư mục repair của WPF.")?;
    if !source
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("state.json"))
        || !repair
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("repair"))
    {
        return Err("Chọn file repair/state.json trong thư mục video vẽ tay WPF.".into());
    }
    if tokio::fs::metadata(&source).await?.len() > 2 * 1024 * 1024 {
        return Err("Dữ liệu sửa cảnh WPF vượt 2 MiB.".into());
    }
    let project: RepairProject = serde_json::from_slice(&tokio::fs::read(&source).await?)?;
    if project.version != 1
        || !(1..=30).contains(&project.scenes.len())
        || project.scenes.len() != project.script.scenes.len()
    {
        return Err("Phiên bản hoặc danh sách cảnh WPF không hợp lệ.".into());
    }
    let folder = repair.parent().ok_or("Thiếu thư mục video WPF.")?;
    let manifest_path = folder.join("SuperMOOO-Rust.whiteboard.json");
    if manifest_path.is_file() {
        let existing = read_manifest(&manifest_path)?;
        if !existing
            .legacy
            .as_ref()
            .is_some_and(|old| old.source_job_id == project.job_id)
        {
            return Err("Thư mục đã có manifest Rust của dự án khác.".into());
        }
        return Ok((manifest_path, existing));
    }
    let Input {
        aspect,
        style,
        branding,
        intro_outro,
        step_options,
    } = project.input;
    let Steps {
        voice,
        images,
        render,
        intro_outro: bookends,
        finalize,
    } = step_options;
    let aspect = if aspect.is_empty() {
        "16:9".into()
    } else {
        aspect
    };
    if !matches!(aspect.as_str(), "16:9" | "9:16")
        || !(1..=60).contains(&render.fps)
        || !(0.5..=2.0).contains(&voice.speed)
        || voice.voice_id.trim().is_empty()
    {
        return Err("Cấu hình khung hình hoặc lời đọc WPF không hợp lệ.".into());
    }
    let hand = render.hand.to_hand()?;
    let assets = project_assets(&manifest_path)?.join(platform::new_id()?);
    tokio::fs::create_dir(&assets).await?;
    let custom_hand_path = if hand == Hand::Custom {
        let original = render
            .custom_hand_path
            .as_ref()
            .ok_or("Dự án WPF thiếu ảnh tay vẽ.")?;
        let image = nearby(folder, original);
        if image_decoder(&image)? != "png" {
            return Err("Ảnh tay vẽ WPF phải là PNG.".into());
        }
        let target = copy_asset(&image, &assets, "hand", cancel).await?;
        let tip = image.with_extension("json");
        if tip.is_file() {
            tokio::fs::copy(tip, target.with_extension("json")).await?;
        }
        Some(target)
    } else {
        None
    };
    let drawing = DrawingOptions {
        draw_speed: render.draw_speed,
        color_fade_sec: render.color_fade_sec,
        tail_hold_sec: render.tail_hold_sec,
        hand,
        custom_hand_path,
    };
    drawing.validate()?;
    let branding = branding.unwrap_or_default();
    let logo_path = if branding.watermark_enabled {
        copy_optional(folder, branding.logo_path, &assets, "logo", cancel).await?
    } else {
        None
    };
    let (intro, outro) = if intro_outro {
        (
            copy_optional(folder, bookends.intro_path, &assets, "intro", cancel).await?,
            copy_optional(folder, bookends.outro_path, &assets, "outro", cancel).await?,
        )
    } else {
        (None, None)
    };
    let mut scenes = Vec::with_capacity(project.scenes.len());
    let repair_root = repair.canonicalize()?;
    for (index, (scene, script)) in project
        .scenes
        .into_iter()
        .zip(project.script.scenes)
        .enumerate()
    {
        cancel.check()?;
        let index = index + 1;
        let image = confined_file(repair, &repair_root, &scene.image)?;
        image_decoder(&image)?;
        let audio = confined_file(repair, &repair_root, &scene.audio)?;
        let clip = PathBuf::from("clips").join(format!("scene_{index:03}.mp4"));
        let clip_path = if repair.join(&clip).is_file() {
            let clip = confined_file(repair, &repair_root, &clip)?;
            Some(copy_asset(&clip, &assets, &format!("clip-{index:03}"), cancel).await?)
        } else {
            None
        };
        scenes.push(WhiteboardScene {
            narration: script.narration,
            image_prompt: script.image_prompt,
            image_path: copy_asset(&image, &assets, &format!("image-{index:03}"), cancel).await?,
            audio_path: copy_asset(&audio, &assets, &format!("audio-{index:03}"), cancel).await?,
            clip_path,
            locked: scene.locked,
        });
    }
    let manifest = WhiteboardManifest {
        title: project.script.title,
        aspect,
        fps: render.fps,
        video_path: folder.join("SuperMOOO-Rust.mp4"),
        voice_id: voice.voice_id,
        voice_language: voice.language,
        voice_speed: voice.speed,
        image_provider: images.provider,
        watermark_text: if branding.watermark_enabled {
            branding.watermark_text
        } else {
            String::new()
        },
        watermark_position: branding.watermark_position,
        logo_path,
        logo_position: branding.logo_position,
        drawing: Some(drawing),
        needs_rebuild: true,
        scenes,
        legacy: Some(Presentation {
            source_job_id: project.job_id,
            art_style: style,
            image_model: images.model,
            burn_subtitles: render.subtitles
                && matches!(branding.subtitle_mode.as_str(), "burn" | "both"),
            write_srt: matches!(branding.subtitle_mode.as_str(), "srt" | "both"),
            subtitle: branding.subtitle,
            subtitle_max_chars: branding.subtitle_max_chars,
            subtitle_upper_case: branding.subtitle_upper_case,
            watermark_x: branding.watermark_x,
            watermark_y: branding.watermark_y,
            watermark_font: branding.watermark_font,
            watermark_size: branding.watermark_size,
            watermark_color: branding.watermark_color,
            watermark_outline: branding.watermark_outline,
            watermark_opacity: branding.watermark_opacity,
            logo_x: branding.logo_x,
            logo_y: branding.logo_y,
            logo_size_percent: branding.logo_size_percent,
            logo_opacity: branding.logo_opacity,
            intro,
            outro,
            export: finalize.export,
        }),
    };
    cancel.check()?;
    write_manifest(&manifest_path, &manifest)?;
    Ok((manifest_path, manifest))
}

fn confined_file(folder: &Path, root: &Path, relative: &Path) -> AppResult<PathBuf> {
    if !relative
        .components()
        .all(|component| matches!(component, std::path::Component::Normal(_)))
    {
        return Err("Đường dẫn cảnh WPF phải nằm trong thư mục repair.".into());
    }
    let path = folder.join(relative);
    if !path.is_file() || !path.canonicalize()?.starts_with(root) {
        return Err(format!("Thiếu tài sản cảnh WPF: {}", relative.display()).into());
    }
    Ok(path)
}

fn nearby(folder: &Path, path: &Path) -> PathBuf {
    folder.join(path)
}

async fn copy_optional(
    folder: &Path,
    original: Option<PathBuf>,
    assets: &Path,
    name: &str,
    cancel: &Cancellation,
) -> AppResult<Option<PathBuf>> {
    if let Some(path) = original.filter(|path| !path.as_os_str().is_empty()) {
        return copy_asset(&nearby(folder, &path), assets, name, cancel)
            .await
            .map(Some);
    }
    Ok(None)
}

async fn copy_asset(
    source: &Path,
    assets: &Path,
    name: &str,
    cancel: &Cancellation,
) -> AppResult<PathBuf> {
    cancel.check()?;
    if !source.is_file() {
        return Err(format!("Không tìm thấy tài sản WPF: {}", source.display()).into());
    }
    let ext = source
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|ext| ext.len() <= 12 && ext.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .unwrap_or("bin");
    let target = assets.join(name).with_extension(ext);
    tokio::fs::copy(source, &target).await?;
    cancel.check()?;
    Ok(target)
}

pub(super) fn art_prompt(style: &str) -> &'static str {
    match style.to_ascii_lowercase().as_str() {
        "stickman" => {
            "minimal stick figure doodle, thick black marker lines, pure white background, few accent colors, no text, simple and clear"
        }
        "cartoon" => {
            "cute 2D cartoon vector art, thick black outlines, flat pastel colors, pure white background, no text, expressive characters"
        }
        "infographic" => {
            "business infographic flat vector icons, black line art with orange and teal accents, pure white background, no text, clean layout"
        }
        _ => {
            "flat 2D vector illustration, whiteboard doodle style, clean bold black outlines, pure white background, limited soft color palette, no text, no watermark, centered composition"
        }
    }
}
