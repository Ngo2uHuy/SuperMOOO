use super::ai_settings::select;
use super::{Duration, Instant, NativeApp, combo, egui, ui_style};
use crate::backend::DubbingRequest;
use crate::backend::dubbing_batch::{DubbingBatch, PreparedDubbing};
use crate::backend::{DubbingFrame, Event};
use std::{collections::HashSet, path::PathBuf, sync::Arc};
use supermooo_ai::tts::voices::VoiceInfo;
use supermooo_core::{AppResult, platform};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    export::ExportSettings,
    overlay::{MaskRegion, MaskStyle, PercentBox},
    subtitles::{self, Style},
    tools::MaskOptions,
};
use supermooo_workflows::dubbing::{DubbingLayout, OverlayAsset, SubtitleBlur};

const ASPECTS: &[(&str, &str)] = &[
    ("original", "Giữ tỉ lệ nguồn"),
    ("1:1", "Vuông 1:1"),
    ("4:5", "Dọc 4:5"),
    ("3:4", "Dọc 3:4"),
    ("9:16", "Dọc 9:16"),
    ("16:9", "Ngang 16:9"),
];
const MASK_REGIONS: &[(MaskRegion, &str)] = &[
    (MaskRegion::Bottom, "Dải dưới"),
    (MaskRegion::BottomThick, "Dải dưới rộng"),
    (MaskRegion::Top, "Dải trên"),
    (MaskRegion::Center, "Dải giữa"),
];
const MASK_STYLES: &[(MaskStyle, &str)] = &[
    (MaskStyle::Blur, "Làm mờ"),
    (MaskStyle::Gradient, "Dải đen 90%"),
    (MaskStyle::BlackBox, "Hộp đen"),
];

pub(super) struct DubbingState {
    pub source: String,
    pub subtitle: String,
    pub output: String,
    subtitles_only: bool,
    pub language: String,
    pub voice: String,
    pub voices: Vec<VoiceInfo>,
    pub loading: bool,
    voices_attempted: bool,
    voice_request: Option<String>,
    voice_revision: u64,
    pub pending: Option<String>,
    locate_pending: Option<(String, PathBuf)>,
    batch_mode: bool,
    batch_sources: String,
    batch_recursive: bool,
    batch_output: String,
    batch_preparing: bool,
    batch_confirmation: Option<PreparedDubbing>,
    preview: FramePreview,
    pub mute_original: bool,
    pub original_volume: f64,
    pub voice_volume: f64,
    pub smart_ducking: bool,
    pub use_asr: bool,
    pub asr_model: String,
    pub source_language: String,
    speed: f64,
    auto_fit: bool,
    skip_failed_sentences: bool,
    overwrite: Option<DubbingRequest>,
    warnings: Vec<String>,
    result: Option<PathBuf>,
    translate: bool,
    translation_backend: String,
    translation_context: String,
    separate_vocals: bool,
    separation_quality: String,
    bgm_enabled: bool,
    bgm_path: String,
    bgm_volume: f64,
    burn_subtitles: bool,
    mask_enabled: bool,
    mask_region: MaskRegion,
    mask_style: MaskStyle,
    blur_enabled: bool,
    blur_area: String,
    blur_strength: i32,
    blur_feather: i32,
    blur_only_during_subtitles: bool,
    blur_on_text: bool,
    inpaint_subtitles: bool,
    inpaint_fast: bool,
    style_preset: String,
    subtitle_style: Style,
    karaoke: bool,
    word_color: String,
    export: Option<ExportSettings>,
    aspect: String,
    logo: String,
    logo_area: String,
    canvas: String,
    canvas_area: String,
    pip: String,
    pip_area: String,
    outro: String,
    mirror: bool,
    cut_meta: bool,
    use_edited_subtitles: bool,
    preferences_saved: Option<serde_json::Value>,
}

#[derive(Default)]
struct FramePreview {
    source: Option<PathBuf>,
    batch_source: Option<PathBuf>,
    at: f64,
    last: f64,
    revision: u64,
    pending: Option<Cancellation>,
    texture: Option<egui::TextureHandle>,
    error: Option<String>,
    cover: Option<Cancellation>,
    expanded: bool,
    drag_region_start: Option<PercentBox>,
    drag_region_current: Option<PercentBox>,
}

impl FramePreview {
    fn cancel_frame(&mut self) {
        if let Some(cancel) = self.pending.take() {
            cancel.cancel();
        }
        self.revision = self.revision.wrapping_add(1);
    }
}

impl Drop for FramePreview {
    fn drop(&mut self) {
        self.cancel_frame();
        if let Some(cancel) = &self.cover {
            cancel.cancel();
        }
    }
}

fn source_field(ui: &mut egui::Ui, path: &mut String, browse: &str) -> bool {
    let (_, chosen) = egui::containers::Sides::new().shrink_left().show(
        ui,
        |ui| {
            ui.add_sized(
                [ui.available_width(), ui.spacing().interact_size.y],
                egui::TextEdit::singleline(path)
                    .margin(egui::Margin::symmetric(10, 5))
                    .vertical_align(egui::Align::Center),
            );
        },
        |ui| ui.button(browse).clicked(),
    );
    chosen
}

fn percent_box(text: &str, label: &str) -> AppResult<PercentBox> {
    let values = text
        .split(',')
        .map(|part| part.trim().parse::<f64>())
        .collect::<Result<Vec<_>, _>>();
    let Ok([x, y, w, h]) = values.as_deref() else {
        return Err(format!("{label}: nhập bốn số x,y,w,h theo %, ví dụ 5,5,15,15.").into());
    };
    Ok(PercentBox {
        x: *x,
        y: *y,
        w: *w,
        h: *h,
    })
}

fn overlay_asset(path: &str, area: &str, label: &str) -> AppResult<Option<OverlayAsset>> {
    if path.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(OverlayAsset {
        file: PathBuf::from(path.trim()),
        area: Some(percent_box(area, label)?),
    }))
}

impl Default for DubbingState {
    fn default() -> Self {
        Self {
            source: String::new(),
            subtitle: String::new(),
            output: String::new(),
            subtitles_only: false,
            language: "vi".into(),
            voice: "cpp_vieneu_minh_quan_pro".into(),
            voices: Vec::new(),
            loading: false,
            voices_attempted: false,
            voice_request: None,
            voice_revision: 0,
            pending: None,
            locate_pending: None,
            batch_mode: false,
            batch_sources: String::new(),
            batch_recursive: false,
            batch_output: String::new(),
            batch_preparing: false,
            batch_confirmation: None,
            preview: FramePreview::default(),
            mute_original: false,
            original_volume: 0.15,
            voice_volume: 1.0,
            smart_ducking: true,
            use_asr: false,
            asr_model: String::new(),
            source_language: "auto".into(),
            speed: 1.0,
            auto_fit: true,
            skip_failed_sentences: false,
            overwrite: None,
            warnings: Vec::new(),
            result: None,
            translate: true,
            translation_backend: String::new(),
            translation_context: String::new(),
            separate_vocals: false,
            separation_quality: "roformer".into(),
            bgm_enabled: false,
            bgm_path: String::new(),
            bgm_volume: 0.12,
            burn_subtitles: true,
            mask_enabled: false,
            mask_region: MaskRegion::Bottom,
            mask_style: MaskStyle::Blur,
            blur_enabled: false,
            blur_area: "5,82,90,12".into(),
            blur_strength: 25,
            blur_feather: 10,
            blur_only_during_subtitles: true,
            blur_on_text: false,
            inpaint_subtitles: false,
            inpaint_fast: false,
            style_preset: "CapCutYellow".into(),
            subtitle_style: Style {
                font_size: 33,
                bold: true,
                position_y: Some(82.0),
                box_left: Some(5.0),
                box_width: Some(90.0),
                ..Default::default()
            },
            karaoke: true,
            word_color: "#FF6600".into(),
            export: None,
            aspect: "original".into(),
            logo: String::new(),
            logo_area: "5,5,15,15".into(),
            canvas: String::new(),
            canvas_area: "0,0,100,100".into(),
            pip: String::new(),
            pip_area: "70,65,28,28".into(),
            outro: String::new(),
            mirror: false,
            cut_meta: false,
            use_edited_subtitles: true,
            preferences_saved: None,
        }
    }
}
impl DubbingState {
    fn locate_source(&self) -> PathBuf {
        if self.batch_mode {
            self.preview.source.clone().unwrap_or_default()
        } else {
            PathBuf::from(self.source.trim())
        }
    }

    fn add_batch_sources(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        for path in paths {
            if !self.batch_sources.is_empty() && !self.batch_sources.ends_with('\n') {
                self.batch_sources.push('\n');
            }
            self.batch_sources.push_str(&path.to_string_lossy());
        }
    }

    fn request_for(&self, source: PathBuf, output: PathBuf) -> AppResult<DubbingRequest> {
        let mask = (self.subtitles_only && self.mask_enabled).then(|| MaskOptions {
            region: self.mask_region,
            style: self.mask_style,
            ..Default::default()
        });
        let subtitle_style = self.burn_subtitles.then(|| {
            if self.subtitles_only {
                let mut style = subtitles::presets()
                    .ok()
                    .and_then(|styles| styles.iter().find(|preset| preset.id == self.style_preset))
                    .map(|preset| preset.style.clone())
                    .unwrap_or_default();
                style.font_size = self.subtitle_style.font_size;
                style
            } else {
                let mut style = self.subtitle_style.clone();
                style.karaoke_color = self.karaoke.then(|| self.word_color.clone());
                style
            }
        });
        let subtitle_blur = if !self.subtitles_only && self.blur_enabled {
            Some(SubtitleBlur {
                area: percent_box(&self.blur_area, "Vùng làm mờ")?,
                strength: self.blur_strength,
                feather: self.blur_feather,
                only_during_subtitles: self.blur_only_during_subtitles,
            })
        } else {
            None
        };
        let (logo, canvas, pip) = if self.subtitles_only {
            (None, None, None)
        } else {
            (
                overlay_asset(&self.logo, &self.logo_area, "Logo")?,
                overlay_asset(&self.canvas, &self.canvas_area, "Canvas")?,
                overlay_asset(&self.pip, &self.pip_area, "Video PiP")?,
            )
        };
        Ok(DubbingRequest {
            source_path: source,
            subtitle_path: PathBuf::from(self.subtitle.trim()),
            use_asr: self.use_asr,
            asr_model: self.asr_model.clone(),
            source_language: self.source_language.clone(),
            voice_id: self.voice.clone(),
            language: Some(self.language.clone()),
            output_path: output,
            speed: self.speed,
            mute_original: self.mute_original,
            original_volume: self.original_volume,
            voice_volume: self.voice_volume,
            smart_ducking: self.smart_ducking,
            auto_fit: self.auto_fit,
            skip_failed_sentences: self.skip_failed_sentences,
            translate: self.translate,
            translation_backend: (!self.translation_backend.is_empty())
                .then(|| self.translation_backend.clone()),
            translation_context: (!self.translation_context.trim().is_empty())
                .then(|| self.translation_context.clone()),
            separate_vocals: self.separate_vocals,
            separation_quality: self.separation_quality.clone(),
            bgm_path: self
                .bgm_enabled
                .then(|| PathBuf::from(self.bgm_path.trim())),
            bgm_volume: self.bgm_volume,
            burn_subtitles: self.burn_subtitles,
            subtitles_only: self.subtitles_only,
            use_edited_subtitles: self.use_edited_subtitles,
            layout: ((!self.subtitles_only || self.burn_subtitles || mask.is_some())
                && (self.export.is_some() || (!self.subtitles_only && self.aspect != "original")))
                .then(|| DubbingLayout {
                    aspect: self.aspect.clone(),
                    height: 0,
                    fit: "contain".into(),
                    export: self.export.clone(),
                }),
            mask,
            subtitle_blur,
            subtitle_style,
            canvas,
            logo,
            pip,
            outro_file: (!self.subtitles_only && !self.outro.trim().is_empty())
                .then(|| PathBuf::from(self.outro.trim())),
            mirror: !self.subtitles_only && self.mirror,
            cut_meta: !self.subtitles_only && self.cut_meta,
            blur_on_text: !self.subtitles_only && self.blur_enabled && self.blur_on_text,
            inpaint_subtitles: !self.subtitles_only && self.blur_enabled && self.inpaint_subtitles,
            inpaint_fast: self.inpaint_fast,
            ..Default::default()
        })
    }
    fn preferences(&self) -> serde_json::Value {
        let export = self.export.clone().unwrap_or_default();
        let mut preferences = serde_json::json!({
            "RustSaved": true,
            "TargetLanguage": self.language,
            "VoiceId": self.voice,
            "SourceLanguage": self.source_language,
            "UseAsr": self.use_asr,
            "UseEditedSubtitles": self.use_edited_subtitles,
            "SubtitlesOnly": self.subtitles_only,
            "AsrModel": self.asr_model,
            "Translate": self.translate,
            "TranslationBackend": self.translation_backend,
            "Context": self.translation_context,
            "Speed": self.speed,
            "AutoFit": self.auto_fit,
            "SkipFailedSentences": self.skip_failed_sentences,
            "MuteOriginal": self.mute_original,
            "OriginalDb": 20.0 * self.original_volume.max(0.001).log10(),
            "VoiceDb": 20.0 * self.voice_volume.max(0.001).log10(),
            "RustOriginalVolume": self.original_volume,
            "RustVoiceVolume": self.voice_volume,
            "SmartAudio": self.smart_ducking,
            "SeparateVocals": self.separate_vocals,
            "SeparationQuality": self.separation_quality,
            "BgmEnabled": self.bgm_enabled,
            "BgmPath": self.bgm_path,
            "BgmVolume": self.bgm_volume,
            "BurnSubtitles": self.burn_subtitles,
            "AspectRatio": self.aspect,
            "Export": export,
        });
        let visual = serde_json::json!({
            "MaskEnabled": self.mask_enabled,
            "MaskRegion": self.mask_region as u8,
            "MaskStyle": self.mask_style as u8,
            "BlurEnabled": self.blur_enabled,
            "BlurBoxText": self.blur_area,
            "BlurStrength": self.blur_strength,
            "BlurFeather": self.blur_feather,
            "BlurOnlyDuringSubtitles": self.blur_only_during_subtitles,
            "BlurOnText": self.blur_on_text,
            "InpaintSubtitles": self.inpaint_subtitles,
            "InpaintFast": self.inpaint_fast,
            "StylePreset": self.style_preset,
            "FontName": self.subtitle_style.font_name,
            "FontSize": self.subtitle_style.font_size,
            "TextColor": self.subtitle_style.primary_color,
            "BackColor": self.subtitle_style.back_color,
            "BoxBackground": self.subtitle_style.box_background,
            "SubtitleY": self.subtitle_style.position_y,
            "SubtitleLeft": self.subtitle_style.box_left,
            "SubtitleWidth": self.subtitle_style.box_width,
            "Karaoke": self.karaoke,
            "WordColor": self.word_color,
            "LogoFile": self.logo,
            "LogoBoxText": self.logo_area,
            "CanvasFile": self.canvas,
            "CanvasBoxText": self.canvas_area,
            "PipFile": self.pip,
            "PipBoxText": self.pip_area,
            "OutroFile": self.outro,
            "Mirror": self.mirror,
            "CutMeta": self.cut_meta,
        });
        if let (Some(preferences), serde_json::Value::Object(visual)) =
            (preferences.as_object_mut(), visual)
        {
            preferences.extend(visual);
        }
        preferences
    }
    fn apply_preferences(&mut self, value: &serde_json::Value) {
        use supermooo_data::settings::field;
        if !["Saved", "RustSaved"]
            .iter()
            .any(|key| field(value, key).and_then(serde_json::Value::as_bool) == Some(true))
        {
            return;
        }
        let text = |name: &str| {
            field(value, name)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
        };
        let language = if text("TargetLanguage").is_empty() {
            text("Language")
        } else {
            text("TargetLanguage")
        };
        if supermooo_core::languages::ALL
            .iter()
            .any(|l| l.0 == language)
        {
            self.language = language.into();
        }
        for (key, target) in [
            ("VoiceId", &mut self.voice),
            ("AsrModel", &mut self.asr_model),
            ("TranslationBackend", &mut self.translation_backend),
            ("SeparationQuality", &mut self.separation_quality),
            ("BgmPath", &mut self.bgm_path),
            ("StylePreset", &mut self.style_preset),
            ("BlurBoxText", &mut self.blur_area),
            ("FontName", &mut self.subtitle_style.font_name),
            ("TextColor", &mut self.subtitle_style.primary_color),
            ("BackColor", &mut self.subtitle_style.back_color),
            ("WordColor", &mut self.word_color),
            ("LogoBoxText", &mut self.logo_area),
            ("CanvasBoxText", &mut self.canvas_area),
            ("PipBoxText", &mut self.pip_area),
        ] {
            if !text(key).is_empty() {
                *target = text(key).into();
            }
        }
        for (key, target) in [
            ("LogoFile", &mut self.logo),
            ("CanvasFile", &mut self.canvas),
            ("PipFile", &mut self.pip),
            ("OutroFile", &mut self.outro),
        ] {
            let path = text(key);
            if std::path::Path::new(path).is_file() {
                *target = path.into();
            }
        }
        if let Some(language) = field(value, "SourceLanguage").and_then(serde_json::Value::as_str) {
            self.source_language = if language.is_empty() {
                "auto"
            } else {
                language
            }
            .into();
        }
        self.translation_context = field(value, "Context")
            .or_else(|| field(value, "TranslationContext"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .into();
        if ASPECTS
            .iter()
            .any(|(aspect, _)| *aspect == text("AspectRatio"))
        {
            self.aspect = text("AspectRatio").into();
        }
        self.export = match field(value, "Export").filter(|export| !export.is_null()) {
            Some(export) => serde_json::from_value::<ExportSettings>(export.clone())
                .ok()
                .filter(|export| {
                    supermooo_media::export::TARGETS
                        .iter()
                        .any(|(id, _)| *id != "original" && *id == export.target)
                }),
            None => {
                let target = match self.aspect.as_str() {
                    "9:16" => Some("tiktok"),
                    "16:9" => Some("youtube"),
                    "1:1" => Some("facebook_square"),
                    "4:5" => Some("facebook_feed"),
                    _ => None,
                };
                target.map(|target| ExportSettings {
                    target: target.into(),
                    ..Default::default()
                })
            }
        };
        if let Some(raw) = field(value, "MaskRegion") {
            self.mask_region = raw
                .as_u64()
                .and_then(|n| MASK_REGIONS.get(n as usize).map(|(region, _)| *region))
                .or_else(|| serde_json::from_value(raw.clone()).ok())
                .filter(|region| MASK_REGIONS.iter().any(|(allowed, _)| allowed == region))
                .unwrap_or_default();
        }
        if let Some(raw) = field(value, "MaskStyle") {
            self.mask_style = raw
                .as_u64()
                .and_then(|n| MASK_STYLES.get(n as usize).map(|(style, _)| *style))
                .or_else(|| serde_json::from_value(raw.clone()).ok())
                .filter(|style| MASK_STYLES.iter().any(|(allowed, _)| allowed == style))
                .unwrap_or_default();
        }
        if let Some(size) = field(value, "FontSize").and_then(serde_json::Value::as_i64)
            && size > 0
        {
            self.subtitle_style.font_size = size.clamp(8, 200) as i32;
        }
        for (key, target, min, max) in [
            ("BlurStrength", &mut self.blur_strength, 1.0, 50.0),
            ("BlurFeather", &mut self.blur_feather, 0.0, 30.0),
        ] {
            if let Some(amount) = field(value, key).and_then(serde_json::Value::as_f64) {
                *target = amount.clamp(min, max) as i32;
            }
        }
        for (key, target, min) in [
            ("SubtitleY", &mut self.subtitle_style.position_y, 0.0),
            ("SubtitleLeft", &mut self.subtitle_style.box_left, 0.0),
            ("SubtitleWidth", &mut self.subtitle_style.box_width, 1.0),
        ] {
            if let Some(number) = field(value, key).and_then(serde_json::Value::as_f64) {
                *target = Some(number.clamp(min, 100.0));
            }
        }
        for (key, target) in [
            ("UseAsr", &mut self.use_asr),
            ("UseEditedSubtitles", &mut self.use_edited_subtitles),
            ("SubtitlesOnly", &mut self.subtitles_only),
            ("Translate", &mut self.translate),
            ("AutoFit", &mut self.auto_fit),
            ("SkipFailedSentences", &mut self.skip_failed_sentences),
            ("MuteOriginal", &mut self.mute_original),
            ("SmartAudio", &mut self.smart_ducking),
            ("SeparateVocals", &mut self.separate_vocals),
            ("BgmEnabled", &mut self.bgm_enabled),
            ("BurnSubtitles", &mut self.burn_subtitles),
            ("MaskEnabled", &mut self.mask_enabled),
            ("BlurEnabled", &mut self.blur_enabled),
            ("BlurOnText", &mut self.blur_on_text),
            ("InpaintSubtitles", &mut self.inpaint_subtitles),
            ("InpaintFast", &mut self.inpaint_fast),
            (
                "BlurOnlyDuringSubtitles",
                &mut self.blur_only_during_subtitles,
            ),
            ("BoxBackground", &mut self.subtitle_style.box_background),
            ("Karaoke", &mut self.karaoke),
            ("Mirror", &mut self.mirror),
            ("CutMeta", &mut self.cut_meta),
        ] {
            if let Some(value) = field(value, key).and_then(serde_json::Value::as_bool) {
                *target = value;
            }
        }
        if let Some(speed) = field(value, "Speed").and_then(serde_json::Value::as_f64) {
            self.speed = speed.clamp(0.5, 2.0);
        }
        for (db, linear, legacy, target, max) in [
            (
                "OriginalDb",
                "RustOriginalVolume",
                "OriginalVolume",
                &mut self.original_volume,
                1.0,
            ),
            (
                "VoiceDb",
                "RustVoiceVolume",
                "VoiceVolume",
                &mut self.voice_volume,
                2.0,
            ),
        ] {
            let gain = field(value, db)
                .and_then(serde_json::Value::as_f64)
                .map(|db| 10_f64.powf(db / 20.0));
            let precise = field(value, linear).and_then(serde_json::Value::as_f64);
            let zero = precise == Some(0.0)
                && field(value, db).and_then(serde_json::Value::as_f64) == Some(-60.0);
            // Bản Rust cũ lưu gain tuyến tính; ưu tiên dB chung nếu đã có.
            if let Some(gain) = gain
                .or(precise)
                .or_else(|| field(value, legacy).and_then(serde_json::Value::as_f64))
            {
                *target = if zero { 0.0 } else { gain.clamp(0.0, max) };
            }
        }
        if let Some(gain) = field(value, "BgmVolume").and_then(serde_json::Value::as_f64) {
            self.bgm_volume = gain.clamp(0.0, 1.0);
        }
    }
}
impl NativeApp {
    pub(super) fn dubbing_frame_received(
        &mut self,
        context: &egui::Context,
        revision: u64,
        result: Result<DubbingFrame, String>,
    ) {
        let preview = &mut self.dubbing.preview;
        if revision != preview.revision {
            return;
        }
        preview.pending = None;
        match result {
            Ok(frame) => {
                preview.last = frame.last;
                preview.at = frame.at;
                preview.texture = Some(context.load_texture(
                    "Khung xem trước S01",
                    frame.image,
                    egui::TextureOptions::LINEAR,
                ));
            }
            Err(error) => preview.error = Some(error),
        }
    }

    pub(super) fn dubbing_cover_received(&mut self, result: Result<PathBuf, String>) {
        self.dubbing.preview.cover = None;
        match result {
            Ok(path) => {
                self.toast = Some((
                    format!("Đã lưu ảnh bìa: {}", path.display()),
                    Instant::now(),
                ))
            }
            Err(error) => self.report_error(error),
        }
    }
    pub(super) fn dubbing_batch_prepared(&mut self, result: Result<PreparedDubbing, String>) {
        self.dubbing.batch_preparing = false;
        match result {
            Ok(jobs) => self.dubbing.batch_confirmation = Some(jobs),
            Err(error) => self.report_error(error),
        }
    }

    pub(super) fn dubbing_cover_busy(&self) -> bool {
        self.dubbing.preview.cover.is_some()
    }

    fn prepare_dubbing_batch(&mut self) {
        let state = &mut self.dubbing;
        let options = match state.request_for(PathBuf::new(), PathBuf::new()) {
            Ok(options) => options,
            Err(error) => {
                self.report_error(error.to_string());
                return;
            }
        };
        let sources = if state.batch_sources.trim().is_empty() {
            vec![state.source.trim().to_owned()]
        } else {
            state.batch_sources.lines().map(str::to_owned).collect()
        };
        let request = DubbingBatch {
            sources,
            recursive: state.batch_recursive,
            output_folder: (!state.batch_output.trim().is_empty())
                .then(|| PathBuf::from(state.batch_output.trim())),
            options,
        };
        state.batch_preparing = true;
        let (backend, events) = (Arc::clone(&self.backend), self.events.clone());
        self.runtime.spawn_blocking(move || {
            let result = backend
                .prepare_dubbing_batch(request, &mut HashSet::new())
                .map_err(|error| error.to_string());
            events.send(crate::backend::Event::DubbingBatchPrepared(result));
        });
    }

    fn request_dubbing_frame(&mut self) {
        let preview = &mut self.dubbing.preview;
        let Some(source) = preview.source.clone() else {
            return;
        };
        preview.cancel_frame();
        preview.error = None;
        let cancel = Cancellation::default();
        preview.pending = Some(cancel.clone());
        let backend = Arc::clone(&self.backend);
        let events = self.events.clone();
        let at = preview.at;
        let revision = preview.revision;
        self.runtime.spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
            }
            let result = backend
                .preview_dubbing_frame(&source, at, &cancel)
                .await
                .map_err(|error| error.to_string());
            if !cancel.is_cancelled() {
                events.send(Event::DubbingFrame(revision, result));
            }
        });
    }

    fn save_dubbing_cover(&mut self) {
        let preview = &mut self.dubbing.preview;
        let Some(source) = preview.source.clone() else {
            return;
        };
        let stem = source.file_stem().unwrap_or_default().to_string_lossy();
        let path = match platform::save_jpeg_file(&format!("{stem}_cover.jpg")) {
            Ok(Some(path)) => path,
            Ok(None) => return,
            Err(error) => {
                self.report_error(error.to_string());
                return;
            }
        };
        if !path.extension().is_some_and(|extension| {
            extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg")
        }) {
            self.report_error("Ảnh bìa cần có đuôi .jpg hoặc .jpeg.".into());
            return;
        }
        let overwrite = path.exists();
        let cancel = Cancellation::default();
        preview.cover = Some(cancel.clone());
        let at = preview.at;
        let (media, events) = (self.backend.media.clone(), self.events.clone());
        self.runtime.spawn(async move {
            let result = media
                .capture_frame(&source, &path, at, overwrite, &cancel)
                .await
                .map(|_| path)
                .map_err(|error| error.to_string());
            events.send(Event::DubbingCover(result));
        });
    }

    fn dubbing_frame_panel(&mut self, ui: &mut egui::Ui) {
        use supermooo_workflows::review_pipeline::is_url;

        let batch = self.dubbing.batch_mode;
        let source = self.dubbing.source.trim();
        let selected = if batch {
            self.dubbing.preview.batch_source.clone().or_else(|| {
                self.dubbing
                    .batch_sources
                    .lines()
                    .map(str::trim)
                    .find(|entry| {
                        !is_url(entry)
                            && supermooo_workflows::reup::is_video(std::path::Path::new(entry))
                    })
                    .map(PathBuf::from)
            })
        } else {
            (!source.is_empty() && !is_url(source)).then(|| PathBuf::from(source))
        };
        let preview = &mut self.dubbing.preview;
        let changed = preview.source != selected;
        if changed {
            preview.cancel_frame();
            preview.source = selected;
            preview.at = 2.0;
            preview.last = 0.0;
            preview.texture = None;
            preview.error = None;
            preview.expanded = false;
        }
        if changed && preview.source.is_some() {
            self.request_dubbing_frame();
        }
        if self.dubbing.preview.source.is_none() && !batch {
            return;
        }
        ui.add_space(10.0);
        let preview = &mut self.dubbing.preview;
        let mut choose = false;
        let mut refresh = false;
        let mut save = false;
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.heading("Khung xem trước");
                if batch {
                    choose = ui.button("Chọn video xem trước…").clicked();
                }
                if let Some(source) = &preview.source {
                    ui.weak(source.file_name().unwrap_or_default().to_string_lossy());
                }
            });
            if let Some(texture) = &preview.texture {
                let width = ui.available_width().min(640.0);
                let size = egui::vec2(width, width * 9.0 / 16.0);
                let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
                ui.painter().image(
                    texture.id(),
                    rect,
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
                let region = preview
                    .drag_region_current
                    .or_else(|| percent_box(&self.dubbing.blur_area, "Vùng làm mờ").ok());
                if self.dubbing.blur_enabled
                    && let Some(region) = region
                {
                    let overlay = egui::Rect::from_min_size(
                        egui::pos2(
                            rect.left() + rect.width() * region.x as f32 / 100.0,
                            rect.top() + rect.height() * region.y as f32 / 100.0,
                        ),
                        egui::vec2(
                            rect.width() * region.w as f32 / 100.0,
                            rect.height() * region.h as f32 / 100.0,
                        ),
                    );
                    ui.painter().rect_filled(
                        overlay,
                        3.0,
                        egui::Color32::from_rgba_unmultiplied(255, 193, 7, 55),
                    );
                    ui.painter().rect_stroke(
                        overlay,
                        3.0,
                        egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(255, 193, 7)),
                        egui::StrokeKind::Inside,
                    );
                    if response.drag_started() {
                        preview.drag_region_start = Some(region);
                    }
                    if response.dragged()
                        && let Some(start) = preview.drag_region_start
                    {
                        let dx = response.drag_delta().x / rect.width() * 100.0;
                        let dy = response.drag_delta().y / rect.height() * 100.0;
                        preview.drag_region_current = Some(PercentBox {
                            x: (start.x + f64::from(dx)).clamp(0.0, 100.0 - start.w),
                            y: (start.y + f64::from(dy)).clamp(0.0, 100.0 - start.h),
                            ..start
                        });
                    }
                }
                if response.drag_stopped() {
                    preview.drag_region_start = None;
                }
            }
            ui.horizontal_wrapped(|ui| {
                let slider = ui.add_enabled(
                    preview.last > 0.0,
                    egui::Slider::new(&mut preview.at, 0.0..=preview.last)
                        .suffix(" s")
                        .max_decimals(2),
                );
                if slider.drag_started() {
                    preview.cancel_frame();
                }
                refresh = slider.drag_stopped() || (slider.changed() && !slider.dragged());
                if preview.pending.is_some() || preview.cover.is_some() {
                    ui.spinner();
                }
                let can_save = preview.texture.is_some()
                    && preview.pending.is_none()
                    && preview.error.is_none()
                    && !slider.dragged()
                    && !refresh;
                save = ui
                    .add_enabled(
                        can_save && preview.cover.is_none(),
                        egui::Button::new("Lưu ảnh bìa…"),
                    )
                    .clicked();
                if ui
                    .add_enabled(preview.texture.is_some(), egui::Button::new("Phóng to"))
                    .clicked()
                {
                    preview.expanded = true;
                }
            });
            if let Some(error) = &preview.error {
                ui.label(error);
                refresh |= ui.button("Thử lại").clicked();
            }
        });
        let drag_region = preview.drag_region_current.take();
        if let Some(region) = drag_region {
            self.dubbing.blur_area = format!(
                "{:.1},{:.1},{:.1},{:.1}",
                region.x, region.y, region.w, region.h
            );
        }
        let preview = &mut self.dubbing.preview;
        if preview.expanded
            && let Some(texture) = &preview.texture
        {
            let mut open = true;
            egui::Window::new("Khung xem trước S01")
                .open(&mut open)
                .show(ui.ctx(), |ui| {
                    let width = ui.available_width().min(960.0);
                    ui.image((texture.id(), egui::vec2(width, width * 9.0 / 16.0)));
                });
            preview.expanded = open && !ui.input(|input| input.key_pressed(egui::Key::Escape));
        }
        if choose {
            match platform::pick_media_file() {
                Ok(Some(path)) => {
                    preview.batch_source = Some(path);
                    ui.ctx().request_repaint();
                }
                Ok(None) => {}
                Err(error) => self.report_error(error.to_string()),
            }
        }
        if refresh {
            self.request_dubbing_frame();
        }
        if save {
            self.save_dubbing_cover();
        }
    }

    fn dubbing_subtitle_controls(&mut self, ui: &mut egui::Ui) -> bool {
        let can_locate =
            self.dubbing.locate_pending.is_none() && self.dubbing.locate_source().is_file();
        let state = &mut self.dubbing;
        let mut locate = false;
        if state.subtitles_only {
            ui.checkbox(&mut state.mask_enabled, "Che vùng phụ đề cũ");
            if state.mask_enabled {
                ui.horizontal_wrapped(|ui| {
                    combo(
                        ui,
                        "dub-mask-region",
                        &mut state.mask_region,
                        MASK_REGIONS,
                        self.filters.entry("dub-mask-region").or_default(),
                    );
                    combo(
                        ui,
                        "dub-mask-style",
                        &mut state.mask_style,
                        MASK_STYLES,
                        self.filters.entry("dub-mask-style").or_default(),
                    );
                });
            }
        } else {
            ui.collapsing("Làm mờ phụ đề cũ", |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut state.blur_enabled, "Xử lý phụ đề gốc");
                    locate = ui
                        .add_enabled(can_locate, egui::Button::new("Tự tìm vùng bằng AI worker"))
                        .clicked();
                    if state.locate_pending.is_some() {
                        ui.spinner();
                    }
                });
                if state.blur_enabled {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Vùng x,y,w,h theo %");
                        ui.add(
                            egui::TextEdit::singleline(&mut state.blur_area).desired_width(150.0),
                        );
                        ui.checkbox(&mut state.inpaint_subtitles, "Xoá chữ bằng inpaint");
                    });
                    if state.inpaint_subtitles {
                        ui.checkbox(&mut state.inpaint_fast, "Inpaint nhanh");
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut state.blur_on_text, "Chỉ khi AI thấy chữ");
                            ui.add_enabled(
                                !state.blur_on_text,
                                egui::Checkbox::new(
                                    &mut state.blur_only_during_subtitles,
                                    "Chỉ mờ khi có phụ đề mới",
                                ),
                            );
                            ui.add(
                                egui::Slider::new(&mut state.blur_strength, 1..=50).text("Độ mờ"),
                            );
                            ui.add(
                                egui::Slider::new(&mut state.blur_feather, 0..=30).text("Mềm viền"),
                            );
                        });
                    }
                }
            });
        }
        if !state.burn_subtitles {
            return locate;
        }
        ui.collapsing("Kiểu chữ phụ đề", |ui| {
            let presets = subtitles::presets().unwrap_or(&[]);
            let choices = presets
                .iter()
                .map(|preset| (preset.id.as_str(), preset.name.as_str()))
                .collect::<Vec<_>>();
            ui.horizontal_wrapped(|ui| {
                select(
                    ui,
                    "dub-style-preset",
                    &mut state.style_preset,
                    &choices,
                    self.filters.entry("dub-style-preset").or_default(),
                );
                if !state.subtitles_only
                    && ui.button("Áp dụng mẫu").clicked()
                    && let Some(preset) = presets
                        .iter()
                        .find(|preset| preset.id == state.style_preset)
                {
                    let style = &mut state.subtitle_style;
                    style.font_name.clone_from(&preset.style.font_name);
                    style.font_size = preset.style.font_size;
                    style.primary_color.clone_from(&preset.style.primary_color);
                    style.back_color.clone_from(&preset.style.back_color);
                    style.box_background = preset.style.box_background;
                }
            });
            let style = &mut state.subtitle_style;
            ui.horizontal_wrapped(|ui| {
                ui.label("Cỡ chữ");
                ui.add(
                    egui::DragValue::new(&mut style.font_size)
                        .range(8..=200)
                        .suffix(" px"),
                );
                if !state.subtitles_only {
                    ui.label("Font chữ");
                    ui.add(
                        egui::TextEdit::singleline(&mut style.font_name)
                            .desired_width(130.0)
                            .char_limit(100),
                    );
                }
            });
            if state.subtitles_only {
                return;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Màu chữ");
                ui.add(
                    egui::TextEdit::singleline(&mut style.primary_color)
                        .desired_width(85.0)
                        .char_limit(9),
                );
                ui.checkbox(&mut style.box_background, "Hộp nền");
                if style.box_background {
                    ui.label("Màu nền");
                    ui.add(
                        egui::TextEdit::singleline(&mut style.back_color)
                            .desired_width(85.0)
                            .char_limit(9),
                    );
                }
            });
            ui.horizontal_wrapped(|ui| {
                for (label, value, default, min) in [
                    ("Vị trí dọc", &mut style.position_y, 82.0, 0.0),
                    ("Lề trái", &mut style.box_left, 5.0, 0.0),
                    ("Độ rộng", &mut style.box_width, 90.0, 1.0),
                ] {
                    let mut percent = value.unwrap_or(default);
                    ui.label(label);
                    if ui
                        .add(
                            egui::DragValue::new(&mut percent)
                                .range(min..=100.0)
                                .suffix("%"),
                        )
                        .changed()
                    {
                        *value = Some(percent);
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut state.karaoke, "Tô chữ theo lời đọc");
                if state.karaoke {
                    ui.label("Màu chữ khi nói");
                    ui.add(
                        egui::TextEdit::singleline(&mut state.word_color)
                            .desired_width(85.0)
                            .char_limit(9),
                    );
                }
            });
        });
        locate
    }

    fn locate_dubbing_text(&mut self) {
        let source = self.dubbing.locate_source();
        match self.backend.submit_locate_subtitles(
            &self.runtime,
            source.clone(),
            self.events.clone(),
        ) {
            Ok(id) => {
                self.dubbing.locate_pending = Some((id, source));
                self.toast = Some(("Đang dò vùng phụ đề bằng AI worker…".into(), Instant::now()));
            }
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn dubbing_locate_finished(
        &mut self,
        id: &str,
        result: &Result<serde_json::Value, String>,
    ) {
        if !self
            .dubbing
            .locate_pending
            .as_ref()
            .is_some_and(|(pending, _)| pending == id)
        {
            return;
        }
        let Some((_, source)) = self.dubbing.locate_pending.take() else {
            return;
        };
        if source != self.dubbing.locate_source() || self.dubbing.subtitles_only {
            return;
        }
        let Ok(value) = result else { return };
        match serde_json::from_value::<crate::backend::dubbing_text::TextBand>(value.clone()) {
            Ok(found) => {
                let message = if let Some(PercentBox { x, y, w, h }) = found.area {
                    self.dubbing.blur_area = format!("{x:.1},{y:.1},{w:.1},{h:.1}");
                    self.dubbing.blur_enabled = true;
                    let confidence = found.confidence * 100.0;
                    let note = if confidence < 50.0 {
                        " Kiểm tra lại vùng."
                    } else {
                        ""
                    };
                    format!(
                        "Tìm thấy vùng phụ đề ở {}/{} khung, tin cậy {confidence:.0}%.{note}",
                        found.frames_with_text, found.frames_sampled
                    )
                } else {
                    "Không thấy phụ đề cứng lặp lại trong video.".into()
                };
                self.toast = Some((message, Instant::now()));
            }
            Err(error) => self.report_error(error.to_string()),
        }
    }

    fn dubbing_video_controls(&mut self, ui: &mut egui::Ui) {
        if self.dubbing.subtitles_only {
            return;
        }
        let mut error = None;
        ui.collapsing("Tệp chèn và hiệu ứng hình", |ui| {
            let state = &mut self.dubbing;
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut state.mirror, "Lật gương video");
                ui.checkbox(&mut state.cut_meta, "Cắt 1,5 giây đầu");
            });
            ui.weak("Vùng x,y,w,h tính theo phần trăm khung xuất.");
            for (label, path, area, image) in [
                (
                    "Canvas",
                    &mut state.canvas,
                    Some(&mut state.canvas_area),
                    true,
                ),
                ("Logo", &mut state.logo, Some(&mut state.logo_area), true),
                (
                    "Video PiP",
                    &mut state.pip,
                    Some(&mut state.pip_area),
                    false,
                ),
                ("Outro", &mut state.outro, None, false),
            ] {
                ui.label(label);
                if source_field(ui, path, "Chọn tệp…") {
                    let result = if image {
                        platform::pick_image_files().map(|files| files.into_iter().next())
                    } else {
                        platform::pick_media_file()
                    };
                    match result {
                        Ok(Some(selected)) => *path = selected.to_string_lossy().into_owned(),
                        Ok(None) => {}
                        Err(cause) => error = Some(cause.to_string()),
                    }
                }
                if let Some(area) = area.filter(|_| !path.trim().is_empty()) {
                    ui.horizontal(|ui| {
                        ui.label("Vùng");
                        ui.add(egui::TextEdit::singleline(area).desired_width(150.0));
                    });
                }
            }
        });
        if let Some(error) = error {
            self.report_error(error);
        }
    }

    fn confirm_dubbing_batch(&mut self, context: &egui::Context) {
        let Some(jobs) = self.dubbing.batch_confirmation.as_ref() else {
            return;
        };
        let count = jobs.len();
        let mut approve = false;
        let mut cancel = false;
        egui::Window::new("Xác nhận chạy hàng loạt")
            .collapsible(false)
            .resizable(false)
            .show(context, |ui| {
                ui.label(format!(
                    "Đưa {count} nguồn vào hàng đợi, mỗi nguồn một tác vụ?"
                ));
                ui.horizontal(|ui| {
                    approve = ui.add(ui_style::primary("Đưa vào hàng đợi")).clicked();
                    cancel = ui.button("Quay lại").clicked();
                });
            });
        if approve && let Some(jobs) = self.dubbing.batch_confirmation.take() {
            match self
                .backend
                .enqueue_dubbing_batch(&self.runtime, jobs, &self.events)
            {
                Ok(ids) => {
                    self.toast = Some((format!("Đã xếp {} tác vụ.", ids.len()), Instant::now()))
                }
                Err(error) => self.report_error(error.to_string()),
            }
        } else if cancel {
            self.dubbing.batch_confirmation = None;
        }
    }

    fn dubbing_load_voices(&mut self) {
        if let Some(id) = self.dubbing.voice_request.take() {
            self.backend.cancel(&id);
        }
        self.dubbing.voices_attempted = true;
        self.dubbing.voice_revision = self.dubbing.voice_revision.wrapping_add(1);
        self.dubbing.loading = true;
        let id = self.backend.load_tts_voices(
            &self.runtime,
            crate::backend::VoiceListOwner::Dubbing,
            self.dubbing.voice_revision,
            None,
            Some(self.dubbing.language.clone()),
            self.events.clone(),
        );
        match id {
            Ok(id) => self.dubbing.voice_request = Some(id),
            Err(error) => {
                self.dubbing.loading = false;
                self.report_error(error.to_string());
            }
        }
    }
    pub(super) fn dubbing_voices_received(
        &mut self,
        revision: u64,
        result: Result<Vec<VoiceInfo>, String>,
    ) {
        if revision != self.dubbing.voice_revision {
            return;
        }
        self.dubbing.loading = false;
        self.dubbing.voice_request = None;
        match result {
            Ok(voices) => {
                self.dubbing.voices = voices;
                if !self
                    .dubbing
                    .voices
                    .iter()
                    .any(|voice| voice.id == self.dubbing.voice)
                {
                    self.dubbing.voice = self
                        .dubbing
                        .voices
                        .first()
                        .map(|voice| voice.id.clone())
                        .unwrap_or_default();
                }
            }
            Err(error) => self.report_error(error),
        }
    }
    pub(super) fn dubbing_finished(
        &mut self,
        id: &str,
        result: &Result<serde_json::Value, String>,
    ) {
        if self.dubbing.pending.as_deref() != Some(id) {
            return;
        }
        self.dubbing.pending = None;
        if let Ok(value) = result
            && let Some(path) = value.get("path").and_then(serde_json::Value::as_str)
        {
            self.dubbing.result = Some(PathBuf::from(path));
            self.dubbing.warnings = value
                .get("warnings")
                .and_then(serde_json::Value::as_array)
                .map(|warnings| {
                    warnings
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            self.toast = Some((
                if self.dubbing.subtitles_only {
                    "Đã xuất phụ đề."
                } else {
                    "Đã hoàn tất lồng tiếng video."
                }
                .into(),
                Instant::now(),
            ));
        }
    }
    fn start_dubbing(&mut self, request: DubbingRequest) {
        if let Err(error) = supermooo_workflows::dubbing::validate(&request) {
            self.report_error(error.to_string());
            return;
        }
        let message = if request.subtitles_only {
            "Đã xếp tác vụ tạo phụ đề."
        } else {
            "Đã xếp tác vụ lồng tiếng."
        };
        match self
            .backend
            .submit_dubbing(&self.runtime, request, self.events.clone())
        {
            Ok(id) => {
                self.active_job = Some(id.clone());
                self.dubbing.pending = Some(id);
                self.dubbing.result = None;
                self.dubbing.warnings.clear();
                self.toast = Some((message.into(), Instant::now()));
            }
            Err(error) => self.report_error(error.to_string()),
        }
    }
    pub(super) fn dubbing_panel(&mut self, ui: &mut egui::Ui) {
        if self.dubbing.preferences_saved.is_none() {
            match self.backend.settings.get("ui.s01") {
                Ok(value) => self.dubbing.apply_preferences(&value),
                Err(error) => self.report_error(error.to_string()),
            }
            self.dubbing.preferences_saved = Some(self.dubbing.preferences());
        }
        let ready = self.dubbing.pending.is_none()
            && !self.dubbing.batch_preparing
            && self.dubbing.batch_confirmation.is_none();
        if ready {
            let dropped: Vec<_> = ui.input(|input| {
                input
                    .raw
                    .dropped_files
                    .iter()
                    .filter_map(|file| file.path.clone())
                    .collect()
            });
            if dropped.len() > 1
                || dropped.iter().any(|path| path.is_dir())
                || (!dropped.is_empty() && self.dubbing.batch_mode)
            {
                self.dubbing.batch_mode = true;
                self.dubbing.add_batch_sources(dropped);
            } else if let Some(path) = dropped.into_iter().next() {
                self.dubbing.source = path.to_string_lossy().into_owned();
            }
        }
        let mut choose_source = false;
        let mut choose_subtitle = false;
        let mut choose_bgm = false;
        let mut submit = false;
        let mut batch_submit = false;
        let mut refresh = false;
        let mut error = None;
        let mut langs = vec![("auto", "Tự nhận diện")];
        langs.extend(supermooo_core::languages::ALL.iter().copied());
        ui.add_enabled_ui(ready, |ui| {
            ui.horizontal_wrapped(|ui| {
                let mode = &mut self.dubbing.subtitles_only;
                ui.selectable_value(mode, false, "Lồng tiếng video");
                ui.selectable_value(mode, true, "Chỉ phụ đề");
            });
            ui_style::card(ui).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.heading("Nguồn và phụ đề");
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut self.dubbing.batch_mode, false, "Một nguồn");
                    ui.selectable_value(&mut self.dubbing.batch_mode, true, "Chạy hàng loạt");
                });
                if self.dubbing.batch_mode {
                    ui.add(egui::TextEdit::multiline(&mut self.dubbing.batch_sources)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY)
                        .hint_text("Mỗi dòng một tệp, thư mục hoặc link HTTP(S)"));
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Thêm nhiều tệp…").clicked() {
                            match platform::pick_localize_sources() {
                                Ok(paths) => self.dubbing.add_batch_sources(paths),
                                Err(cause) => error = Some(cause.to_string()),
                            }
                        }
                        if ui.button("Thêm thư mục…").clicked() {
                            match platform::pick_folder("Chọn thư mục nguồn hàng loạt") {
                                Ok(Some(path)) => self.dubbing.add_batch_sources([path]),
                                Ok(None) => {}
                                Err(cause) => error = Some(cause.to_string()),
                            }
                        }
                        ui.checkbox(&mut self.dubbing.batch_recursive, "Quét thư mục con");
                    });
                } else {
                    ui.label(if self.dubbing.subtitles_only { "Video, audio hoặc link" } else { "Video hoặc link" });
                    choose_source = source_field(ui, &mut self.dubbing.source, "Chọn nguồn…");
                }
            ui.checkbox(
                &mut self.dubbing.use_asr,
                "Nhận diện thoại nếu chưa chọn phụ đề",
            );
            if self.dubbing.use_asr {
                ui.label("Model ASR (để trống để dùng mục Model AI ở S16)");
                ui.text_edit_singleline(&mut self.dubbing.asr_model);
                ui.small("Nhận diện dùng nhà cung cấp đã lưu ở S16. ASR cloud gửi âm thanh đến nhà cung cấp đó.");
            }
            ui.label("Phụ đề SRT/JSON (bản dịch dùng trước, rồi lời gốc)");
            ui.checkbox(&mut self.dubbing.use_edited_subtitles,"Dùng phụ đề đã lưu ở S02 khi chưa chọn file");
            choose_subtitle = source_field(ui, &mut self.dubbing.subtitle, "Chọn phụ đề…");
            });
        });
        self.dubbing_frame_panel(ui);
        ui.add_enabled_ui(ready, |ui| {
            ui.add_space(10.0);
            ui_style::card(ui).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.heading(if self.dubbing.subtitles_only { "Ngôn ngữ" } else { "Ngôn ngữ và giọng đọc" });
                ui.columns(2, |columns| {
                    columns[0].label("Ngôn ngữ nguồn (ASR / dịch)");
                    select(&mut columns[0],"dub_source_language",&mut self.dubbing.source_language,&langs,self.filters.entry("dub_source_language").or_default());
                    columns[1].label("Ngôn ngữ đọc / đích");
                    refresh |= select(
                        &mut columns[1],
                        "dub_language",
                        &mut self.dubbing.language,
                        &langs,
                        self.filters.entry("dub_language").or_default(),
                    );
                });
            ui.checkbox(&mut self.dubbing.translate,"Dịch phụ đề tự động");
            if self.dubbing.translate {
                select(ui,"dub_translator",&mut self.dubbing.translation_backend,&[("","Theo Cài đặt S16"),("auto","Tự chọn"),("local-mt","Hy-MT2 · local"),("llm","LLM"),("google-free","Google Translate · Internet")],self.filters.entry("dub_translator").or_default());
                ui.label("Ngữ cảnh dịch");
                ui.text_edit_singleline(&mut self.dubbing.translation_context);
                ui.small("Giữ bản dịch đã có nếu phù hợp hệ chữ ngôn ngữ đích. Tắt dịch để dùng nguyên lời gốc / bản dịch đã chọn.");
            }
            if self.dubbing.subtitles_only {
                return;
            }
            ui.label("Giọng");
            let voices: Vec<_> = self
                .dubbing
                .voices
                .iter()
                .map(|voice| (voice.id.as_str(), voice.name.as_str()))
                .collect();
            select(
                ui,
                "dub_voice",
                &mut self.dubbing.voice,
                &voices,
                self.filters.entry("dub_voice").or_default(),
            );
            if ui.button("Làm mới danh sách giọng").clicked() {
                refresh = true;
            }
            if self.dubbing.loading {
                ui.spinner();
            }
            ui.add(egui::Slider::new(&mut self.dubbing.speed, 0.5..=2.0).text("Tốc độ đọc"));
            ui.checkbox(&mut self.dubbing.auto_fit, "Tự ép tốc độ khớp ô phụ đề");
            ui.checkbox(
                &mut self.dubbing.skip_failed_sentences,
                "Bỏ qua câu TTS lỗi (ghi cảnh báo)",
            );
            });
            ui.add_space(10.0);
            ui_style::card(ui).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.heading(if self.dubbing.subtitles_only { "Xuất phụ đề" } else { "Âm thanh và xuất video" });
            if !self.dubbing.subtitles_only {
            ui.checkbox(&mut self.dubbing.mute_original, "Tắt tiếng gốc");
            if !self.dubbing.mute_original {
                ui.add(
                    egui::Slider::new(&mut self.dubbing.original_volume, 0.0..=1.0)
                        .text("Âm lượng gốc"),
                );
                ui.checkbox(&mut self.dubbing.separate_vocals,"Tách giọng gốc");
                if self.dubbing.separate_vocals {
                    select(ui,"dub_separation_quality",&mut self.dubbing.separation_quality,&[("roformer","Chất lượng cao · RoFormer"),("mdx","Nhanh · MDX Voc_FT")],self.filters.entry("dub_separation_quality").or_default());
                    ui.small("Giữ nền đã tách; thiếu model / worker sẽ dùng tiếng gốc và có cảnh báo.");
                }
            }
            ui.add(
                egui::Slider::new(&mut self.dubbing.voice_volume, 0.0..=2.0).text("Âm lượng giọng"),
            );
            ui.checkbox(&mut self.dubbing.smart_ducking, "Tự ducking nhạc nền");
            ui.checkbox(&mut self.dubbing.bgm_enabled,"Thêm nhạc nền từ file");
            if self.dubbing.bgm_enabled {
                choose_bgm=source_field(ui, &mut self.dubbing.bgm_path, "Chọn nhạc nền…");
                ui.add(egui::Slider::new(&mut self.dubbing.bgm_volume,0.0..=1.0).text("Âm lượng nhạc nền"));
            }
            }
            ui.checkbox(&mut self.dubbing.burn_subtitles,"Gắn phụ đề vào video");
            if self.dubbing_subtitle_controls(ui) {
                self.locate_dubbing_text();
            }
            self.dubbing_video_controls(ui);
            let srt_only = self.dubbing.subtitles_only && !self.dubbing.burn_subtitles && !self.dubbing.mask_enabled;
            if !srt_only {
                ui.push_id("s01-export", |ui| {
                    super::auto_reup_ui::export_picker(ui, &mut self.dubbing.export);
                });
                if self.dubbing.export.is_none() && !self.dubbing.subtitles_only {
                    ui.horizontal(|ui| {
                        ui.label("Tỉ lệ khung (tuỳ chỉnh)");
                        select(ui, "dub_aspect", &mut self.dubbing.aspect, ASPECTS, self.filters.entry("dub_aspect").or_default());
                    });
                }
            }
            let options_ready = (!self.dubbing.subtitle.trim().is_empty() || self.dubbing.use_asr || self.dubbing.use_edited_subtitles)
                && (self.dubbing.subtitles_only || (!self.dubbing.loading && !refresh && !self.dubbing.voice.trim().is_empty()));
            if self.dubbing.batch_mode {
                ui.label("Thư mục xuất");
                if source_field(ui, &mut self.dubbing.batch_output, "Chọn thư mục xuất…") {
                    match platform::pick_folder("Chọn thư mục xuất hàng loạt") {
                        Ok(Some(path)) => self.dubbing.batch_output = path.to_string_lossy().into_owned(),
                        Ok(None) => {},
                        Err(cause) => error = Some(cause.to_string()),
                    }
                }
                ui.weak("Để trống để xuất vào Localize trong thư mục thành phẩm.");
                batch_submit = ui.add_enabled(
                    options_ready && (!self.dubbing.batch_sources.trim().is_empty() || !self.dubbing.source.trim().is_empty()),
                    ui_style::primary("Chạy hàng loạt…"),
                ).clicked();
                if self.dubbing.batch_preparing {
                    ui.spinner();
                    ui.weak("Đang kiểm tra nguồn và tên tệp xuất…");
                }
                return;
            }
            ui.label(if srt_only { "Đường dẫn xuất SRT" } else { "Đường dẫn xuất MP4" });
            ui.add(egui::TextEdit::singleline(&mut self.dubbing.output)
                .hint_text("Để trống để dùng tên xuất mặc định")
                .desired_width(f32::INFINITY));
            if ui
                .add_enabled(
                    !self.dubbing.source.trim().is_empty() && options_ready,
                    ui_style::primary(if self.dubbing.subtitles_only { "Tạo phụ đề" } else { "Bắt đầu lồng tiếng" }),
                )
                .clicked()
            {
                submit = true;
            }
            });
        });
        if !self.dubbing.subtitles_only && (refresh || !self.dubbing.voices_attempted) {
            self.dubbing_load_voices();
        }
        if self.dubbing.preferences_saved.as_ref() != Some(&self.dubbing.preferences()) {
            let value = self.dubbing.preferences();
            if let Err(error) = self.backend.save_screen_preferences(
                &self.runtime,
                "ui.s01",
                value.clone(),
                self.events.clone(),
            ) {
                self.report_error(error.to_string());
            }
            self.dubbing.preferences_saved = Some(value);
        }
        if choose_source {
            match platform::pick_media_file() {
                Ok(Some(path)) => {
                    self.dubbing.source = path.to_string_lossy().into_owned();
                }
                Ok(None) => {}
                Err(cause) => error = Some(cause.to_string()),
            }
        }
        if choose_subtitle {
            match platform::pick_subtitle_file(false, false) {
                Ok(Some(path)) => self.dubbing.subtitle = path.to_string_lossy().into_owned(),
                Ok(None) => {}
                Err(cause) => error = Some(cause.to_string()),
            }
        }
        if choose_bgm {
            match platform::pick_media_file() {
                Ok(Some(path)) => self.dubbing.bgm_path = path.to_string_lossy().into_owned(),
                Ok(None) => {}
                Err(cause) => error = Some(cause.to_string()),
            }
        }
        if batch_submit {
            self.prepare_dubbing_batch();
        }
        if submit {
            let mut request = match self.dubbing.request_for(
                PathBuf::from(self.dubbing.source.trim()),
                PathBuf::from(self.dubbing.output.trim()),
            ) {
                Ok(request) => request,
                Err(error) => {
                    self.report_error(error.to_string());
                    return;
                }
            };
            if request.output_path.as_os_str().is_empty() && request.source_url().is_none() {
                request.output_path = request.output_for(&request.source_path);
            }
            if request.output_path.exists() {
                request.overwrite = true;
                match supermooo_workflows::dubbing::validate(&request) {
                    Ok(()) => self.dubbing.overwrite = Some(request),
                    Err(cause) => error = Some(cause.to_string()),
                }
            } else {
                self.start_dubbing(request);
            }
        }
        if let Some(request) = self.dubbing.overwrite.clone() {
            let mut confirm = false;
            let mut dismiss = false;
            egui::Window::new("Xác nhận ghi đè file")
                .collapsible(false)
                .resizable(false)
                .show(ui.ctx(), |ui| {
                    ui.label(format!(
                        "File đã tồn tại: {}",
                        request.output_path.display()
                    ));
                    ui.label("Ghi đè file này khi tác vụ hoàn tất?");
                    ui.horizontal(|ui| {
                        confirm = ui
                            .add_enabled(
                                self.dubbing.pending.is_none(),
                                egui::Button::new("Ghi đè file"),
                            )
                            .clicked();
                        dismiss = ui.button("Giữ file cũ").clicked();
                    });
                });
            if confirm {
                self.dubbing.overwrite = None;
                self.start_dubbing(request);
            } else if dismiss {
                self.dubbing.overwrite = None;
            }
        }
        if let Some(id) = self.dubbing.pending.clone() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if self.dubbing.subtitles_only {
                    "Đang tạo phụ đề…"
                } else {
                    "Đang lồng tiếng…"
                });
                if ui.button("Huỷ").clicked() {
                    self.backend.cancel(&id);
                }
            });
        }
        if let Some(error) = error {
            self.report_error(error);
        }
        if let Some(path) = &self.dubbing.result {
            ui.label(path.display().to_string());
            if ui.button("Mở thư mục kết quả").clicked()
                && let Err(error) = platform::reveal_file(path)
            {
                self.report_error(error.to_string());
            }
        }
        for warning in &self.dubbing.warnings {
            ui.colored_label(ui.visuals().warn_fg_color, warning);
        }
        self.confirm_dubbing_batch(ui.ctx());
        ui.add_space(12.0);
        self.jobs(ui, Some("screen:S01"));
    }
}
