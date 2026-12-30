use super::ai_settings::select;
use super::{Instant, NativeApp, egui};
use crate::backend::{
    TtsAction, TtsCommand, VoiceListOwner, YouTubeAction, YouTubeBatchRequest, YouTubeCommand,
    YouTubeScript,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use supermooo_ai::tts::voices::VoiceInfo;
use supermooo_core::platform;
use supermooo_data::settings::field;
use supermooo_workflows::{
    script_library::{self, ScriptFile, SlideOrder},
    youtube::YouTubeRequest,
};

struct ScriptRow {
    file: ScriptFile,
    selected: bool,
}
#[derive(Default)]
pub(super) struct YouTubeState {
    request: YouTubeRequest,
    loaded: bool,
    script_folder: String,
    slide_folder: String,
    output_folder: String,
    pasted_name: String,
    scripts: Vec<ScriptRow>,
    slides: Vec<PathBuf>,
    order: SlideOrder,
    family: String,
    voices: Vec<VoiceInfo>,
    voice_revision: u64,
    voice_request: Option<String>,
    library_jobs: HashMap<String, YouTubeAction>,
    preparing: Option<String>,
    jobs: HashSet<String>,
    early_finished: HashMap<String, Result<serde_json::Value, String>>,
    preview_job: Option<String>,
    outputs: Vec<PathBuf>,
    warnings: Vec<String>,
    saved: Option<serde_json::Value>,
}
impl YouTubeState {
    fn busy(&self) -> bool {
        self.preparing.is_some() || !self.jobs.is_empty() || self.preview_job.is_some()
    }
    fn preferences(&self) -> serde_json::Value {
        serde_json::json!({"Language":self.request.language.as_deref().unwrap_or("vi"),"VoiceId":self.request.voice_id,"Speed":self.request.speed,"Height":self.request.height,"Export":self.request.export,"ScriptFolder":self.script_folder,"SlideFolder":self.slide_folder,"IntroPath":self.request.intro_path.as_ref().map(|p|p.to_string_lossy()).unwrap_or_default(),"OutroPath":self.request.outro_path.as_ref().map(|p|p.to_string_lossy()).unwrap_or_default(),"OutputFolder":self.output_folder,"KenBurns":self.request.ken_burns,"Fade":self.request.fade,"Waveform":self.request.waveform,"WaveColor":self.request.waveform_color,"SlideOrder":self.order,"RustFamily":self.family})
    }
    fn apply_preferences(&mut self, value: &serde_json::Value) {
        let text = |key: &str| field(value, key).and_then(serde_json::Value::as_str);
        if let Some(language) =
            text("Language").filter(|l| supermooo_core::languages::ALL.iter().any(|a| a.0 == *l))
        {
            self.request.language = Some(language.into());
        }
        if let Some(voice) = text("VoiceId").filter(|s| !s.is_empty()) {
            self.request.voice_id = voice.into();
        }
        if let Some(speed) = field(value, "Speed")
            .and_then(serde_json::Value::as_f64)
            .filter(|s| (0.5..=2.0).contains(s))
        {
            self.request.speed = speed;
        }
        if let Some(height) = field(value, "Height")
            .and_then(serde_json::Value::as_i64)
            .filter(|h| [720, 1080, 1440].contains(h))
        {
            self.request.height = height as i32;
        }
        if let Some(export) = field(value, "Export").filter(|v| !v.is_null()) {
            self.request.export = serde_json::from_value(export.clone()).ok();
        }
        for (key, target) in [
            ("KenBurns", &mut self.request.ken_burns),
            ("Fade", &mut self.request.fade),
            ("Waveform", &mut self.request.waveform),
        ] {
            if let Some(value) = field(value, key).and_then(serde_json::Value::as_bool) {
                *target = value;
            }
        }
        if let Some(color) = text("WaveColor").filter(|s| {
            s.strip_prefix('#')
                .is_some_and(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        }) {
            self.request.waveform_color = color.into();
        }
        self.order = field(value, "SlideOrder")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        for (key, target) in [
            ("ScriptFolder", &mut self.script_folder),
            ("SlideFolder", &mut self.slide_folder),
            ("OutputFolder", &mut self.output_folder),
        ] {
            if let Some(path) = text(key).filter(|p| Path::new(p).is_dir()) {
                *target = path.into();
            }
        }
        self.request.intro_path = text("IntroPath")
            .filter(|p| Path::new(p).is_file())
            .map(PathBuf::from);
        self.request.outro_path = text("OutroPath")
            .filter(|p| Path::new(p).is_file())
            .map(PathBuf::from);
        if let Some(family) = text("RustFamily") {
            self.family = family.into();
        } else if let Some(provider) =
            supermooo_ai::tts::routing::provider_for(&self.request.voice_id)
                .filter(|p| supermooo_ai::tts::cloud::is_cloud(p))
        {
            self.family = provider.into();
        }
    }
}
impl NativeApp {
    pub(super) fn creator_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.creator_talkshow, false, "Video YouTube");
            ui.selectable_value(&mut self.creator_talkshow, true, "Talkshow");
        });
        ui.separator();
        if self.creator_talkshow {
            self.talkshow_panel(ui);
        } else {
            self.youtube_panel(ui);
        }
    }
    fn youtube_load_voices(&mut self) {
        if let Some(id) = self.youtube.voice_request.take() {
            self.backend.cancel(&id);
        }
        self.youtube.voice_revision += 1;
        match self.backend.load_tts_voices(
            &self.runtime,
            VoiceListOwner::YouTube,
            self.youtube.voice_revision,
            (!self.youtube.family.is_empty()).then(|| self.youtube.family.clone()),
            self.youtube.request.language.clone(),
            self.events.clone(),
        ) {
            Ok(id) => self.youtube.voice_request = Some(id),
            Err(error) => self.report_error(error.to_string()),
        }
    }
    pub(super) fn youtube_voices_received(
        &mut self,
        revision: u64,
        result: Result<Vec<VoiceInfo>, String>,
    ) {
        if revision != self.youtube.voice_revision {
            return;
        }
        self.youtube.voice_request = None;
        match result {
            Ok(voices) => {
                if !voices.iter().any(|v| v.id == self.youtube.request.voice_id) {
                    self.youtube.request.voice_id =
                        voices.first().map_or_else(String::new, |v| v.id.clone());
                }
                self.youtube.voices = voices;
            }
            Err(error) => self.report_error(error),
        }
    }
    fn youtube_library(&mut self, command: YouTubeCommand) {
        let action = command.action;
        let old = self
            .youtube
            .library_jobs
            .iter()
            .filter(|(_, kind)| **kind == action)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in old {
            self.backend.cancel(&id);
            self.youtube.library_jobs.remove(&id);
        }
        match self
            .backend
            .submit_youtube_library(&self.runtime, command, self.events.clone())
        {
            Ok(id) => {
                self.youtube.library_jobs.insert(id, action);
            }
            Err(error) => self.report_error(error.to_string()),
        }
    }
    pub(super) fn youtube_library_received(
        &mut self,
        id: &str,
        result: Result<serde_json::Value, String>,
    ) {
        if self.youtube.library_jobs.remove(id).is_none() {
            return;
        }
        match result {
            Ok(value) => {
                if let Some(scripts) = value.get("scripts") {
                    match serde_json::from_value::<Vec<ScriptFile>>(scripts.clone()) {
                        Ok(files) => {
                            self.youtube.scripts = files
                                .into_iter()
                                .map(|file| ScriptRow {
                                    file,
                                    selected: true,
                                })
                                .collect()
                        }
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
                if let Some(scripts) = value.get("addedScripts") {
                    match serde_json::from_value::<Vec<ScriptFile>>(scripts.clone()) {
                        Ok(files) => {
                            for file in files {
                                if !self.youtube.scripts.iter().any(|r| {
                                    r.file
                                        .path
                                        .to_string_lossy()
                                        .eq_ignore_ascii_case(&file.path.to_string_lossy())
                                }) {
                                    self.youtube.scripts.push(ScriptRow {
                                        file,
                                        selected: true,
                                    });
                                }
                            }
                        }
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
                if let Some(slides) = value.get("slides") {
                    match serde_json::from_value(slides.clone()) {
                        Ok(slides) => self.youtube.slides = slides,
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
                if let Some(warnings) = value.get("warnings").and_then(serde_json::Value::as_array)
                {
                    self.youtube.warnings = warnings
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect();
                    if !self.youtube.warnings.is_empty() {
                        self.toast = Some((
                            format!(
                                "Có {} tệp không đọc được; xem chi tiết trên màn.",
                                self.youtube.warnings.len()
                            ),
                            Instant::now(),
                        ));
                    }
                }
            }
            Err(error) => self.report_error(error),
        }
    }
    pub(super) fn youtube_batch_received(&mut self, id: &str, result: Result<Vec<String>, String>) {
        if self.youtube.preparing.as_deref() != Some(id) {
            return;
        }
        self.youtube.preparing = None;
        match result {
            Ok(ids) => {
                for id in ids {
                    self.youtube.jobs.insert(id.clone());
                    if let Some(result) = self.youtube.early_finished.remove(&id) {
                        self.youtube_finished(&id, &result);
                    }
                }
                self.toast = Some(("Đã đưa video YouTube vào hàng đợi.".into(), Instant::now()));
            }
            Err(error) => self.report_error(error),
        }
        self.youtube.early_finished.clear();
    }
    pub(super) fn youtube_finished(
        &mut self,
        id: &str,
        result: &Result<serde_json::Value, String>,
    ) {
        if self.youtube.preview_job.as_deref() == Some(id) {
            self.youtube.preview_job = None;
            if let Ok(value) = result
                && let Some(path) = value.get("path").and_then(serde_json::Value::as_str)
                && let Err(error) = platform::play_wav(Some(Path::new(path)))
            {
                self.report_error(error.to_string());
            }
            return;
        }
        if !self.youtube.jobs.remove(id) {
            if self.youtube.preparing.is_some() {
                self.youtube
                    .early_finished
                    .insert(id.into(), result.clone());
            }
            return;
        }
        if let Ok(value) = result {
            if let Some(path) = value.get("path").and_then(serde_json::Value::as_str) {
                self.youtube.outputs.push(PathBuf::from(path));
            }
            self.youtube.warnings = value
                .get("warnings")
                .and_then(serde_json::Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
        }
    }
    fn youtube_panel(&mut self, ui: &mut egui::Ui) {
        if !self.youtube.loaded {
            self.youtube.loaded = true;
            match self.backend.settings.get("ui.s03") {
                Ok(value) => self.youtube.apply_preferences(&value),
                Err(error) => self.report_error(error.to_string()),
            }
            self.youtube.saved = Some(self.youtube.preferences());
            self.youtube_load_voices();
            if !self.youtube.script_folder.is_empty() {
                self.youtube_library(YouTubeCommand {
                    action: YouTubeAction::ScanScripts,
                    source_path: Some(PathBuf::from(&self.youtube.script_folder)),
                    ..Default::default()
                });
            }
            if !self.youtube.slide_folder.is_empty() {
                self.youtube_library(YouTubeCommand {
                    action: YouTubeAction::ScanSlides,
                    source_path: Some(PathBuf::from(&self.youtube.slide_folder)),
                    ..Default::default()
                });
            }
        }
        ui.heading("Video YouTube từ kịch bản");
        let mut browse = None;
        let mut scan_scripts = false;
        let mut scan_slides = false;
        let mut add_scripts = false;
        let mut add_slides = false;
        let mut preview = false;
        let mut start = false;
        let mut reload = false;
        let mut error = None;
        let busy = self.youtube.busy();
        ui.add_enabled_ui(!busy, |ui| {
            ui.label("Thư mục kịch bản (.txt, .docx)");
            ui.horizontal(|ui| {
                ui.text_edit_singleline(&mut self.youtube.script_folder);
                if ui.button("Chọn thư mục kịch bản…").clicked() {
                    browse = Some("scripts");
                }
                scan_scripts = ui.button("Quét kịch bản").clicked();
            });
            ui.horizontal(|ui| {
                add_scripts = ui.button("Thêm kịch bản…").clicked();
                if ui.button("Chọn / bỏ tất cả").clicked() {
                    let selected = !self.youtube.scripts.iter().all(|r| r.selected);
                    for row in &mut self.youtube.scripts {
                        row.selected = selected;
                    }
                }
            });
            let selected = self.youtube.scripts.iter().filter(|s| s.selected).count();
            ui.label(format!(
                "Đã chọn {selected}/{} kịch bản",
                self.youtube.scripts.len()
            ));
            egui::ScrollArea::vertical()
                .id_salt("youtube-scripts")
                .max_height(200.0)
                .show(ui, |ui| {
                    for row in &mut self.youtube.scripts {
                        ui.checkbox(
                            &mut row.selected,
                            format!("{} · {} từ", row.file.name, row.file.words),
                        )
                        .on_hover_text(format!(
                            "{}\n{}",
                            row.file.path.display(),
                            row.file.preview
                        ));
                    }
                });
            ui.label("Hoặc dán kịch bản");
            ui.horizontal(|ui| {
                ui.label("Tên video");
                ui.text_edit_singleline(&mut self.youtube.pasted_name);
            });
            ui.add(
                egui::TextEdit::multiline(&mut self.youtube.request.text)
                    .desired_rows(7)
                    .desired_width(f32::INFINITY)
                    .char_limit(20_000),
            );
            ui.label(format!(
                "{} / 20.000 ký tự",
                self.youtube.request.text.encode_utf16().count()
            ));
            ui.collapsing("Ảnh / clip nền", |ui| {
                ui.label(
                    "Mỗi kịch bản dùng một ảnh hoặc clip; không chọn thì dùng nền tối mặc định.",
                );
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.youtube.slide_folder);
                    if ui.button("Chọn thư mục slide…").clicked() {
                        browse = Some("slides");
                    }
                    scan_slides = ui.button("Quét slide").clicked();
                });
                ui.horizontal(|ui| {
                    add_slides = ui.button("Thêm ảnh / clip…").clicked();
                    if ui.button("Xoá danh sách slide").clicked() {
                        self.youtube.slides.clear();
                    }
                });
                let mut order = match self.youtube.order {
                    SlideOrder::Random => "Random",
                    SlideOrder::Alphabetical => "Alphabetical",
                    SlideOrder::Sequential => "Sequential",
                }
                .to_owned();
                if select(
                    ui,
                    "youtube-slide-order",
                    &mut order,
                    &[
                        ("Random", "Ngẫu nhiên"),
                        ("Alphabetical", "Theo tên"),
                        ("Sequential", "Lần lượt"),
                    ],
                    self.filters.entry("youtube-slide-order").or_default(),
                ) {
                    self.youtube.order = match order.as_str() {
                        "Alphabetical" => SlideOrder::Alphabetical,
                        "Sequential" => SlideOrder::Sequential,
                        _ => SlideOrder::Random,
                    };
                }
                egui::ScrollArea::vertical()
                    .id_salt("youtube-slides")
                    .max_height(140.0)
                    .show(ui, |ui| {
                        for (i, path) in self.youtube.slides.iter().enumerate() {
                            ui.label(format!("{}. {}", i + 1, path.display()));
                        }
                    });
            });
            ui.collapsing("Giọng đọc", |ui| {
                ui.label("Danh sách giọng");
                reload |= select(
                    ui,
                    "youtube-voice-family",
                    &mut self.youtube.family,
                    &[
                        ("", "Tất cả giọng local"),
                        ("openai", "OpenAI"),
                        ("gemini", "Gemini"),
                        ("elevenlabs", "ElevenLabs"),
                        ("google", "Google Cloud"),
                    ],
                    self.filters.entry("youtube-voice-family").or_default(),
                );
                let mut language = self
                    .youtube
                    .request
                    .language
                    .clone()
                    .unwrap_or_else(|| "vi".into());
                ui.label("Ngôn ngữ");
                if select(
                    ui,
                    "youtube-language",
                    &mut language,
                    supermooo_core::languages::ALL,
                    self.filters.entry("youtube-language").or_default(),
                ) {
                    self.youtube.request.language = Some(language);
                    reload = true;
                }
                let voices = self
                    .youtube
                    .voices
                    .iter()
                    .map(|v| (v.id.as_str(), v.name.as_str()))
                    .collect::<Vec<_>>();
                select(
                    ui,
                    "youtube-voice",
                    &mut self.youtube.request.voice_id,
                    &voices,
                    self.filters.entry("youtube-voice").or_default(),
                );
                ui.add(
                    egui::Slider::new(&mut self.youtube.request.speed, 0.5..=2.0)
                        .text("Tốc độ đọc"),
                );
                ui.horizontal(|ui| {
                    reload |= ui.button("Tải danh sách giọng").clicked();
                    preview = ui
                        .add_enabled(
                            self.youtube.voice_request.is_none()
                                && !self.youtube.request.voice_id.is_empty(),
                            egui::Button::new("Nghe thử"),
                        )
                        .clicked();
                });
            });
            ui.collapsing("Hình ảnh & xuất file", |ui| {
                ui.horizontal(|ui| {
                    ui.label("Độ phân giải");
                    for height in [720, 1080, 1440] {
                        ui.selectable_value(
                            &mut self.youtube.request.height,
                            height,
                            format!("{height}p"),
                        );
                    }
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.youtube.request.ken_burns, "Ken Burns");
                    ui.checkbox(&mut self.youtube.request.fade, "Fade");
                    ui.checkbox(&mut self.youtube.request.waveform, "Sóng âm");
                });
                ui.label("Màu sóng âm (#RRGGBB)");
                ui.text_edit_singleline(&mut self.youtube.request.waveform_color);
                let export = self
                    .youtube
                    .request
                    .export
                    .get_or_insert_with(Default::default);
                ui.label("Xuất cho");
                select(
                    ui,
                    "youtube-target",
                    &mut export.target,
                    supermooo_media::export::TARGETS,
                    self.filters.entry("youtube-target").or_default(),
                );
                ui.label("Chất lượng");
                select(
                    ui,
                    "youtube-quality",
                    &mut export.quality,
                    &[
                        ("draft", "Nháp (720p, nhanh)"),
                        ("standard", "Chuẩn (1080p)"),
                        ("high", "Cao (1080p)"),
                        ("4k", "4K (YouTube ngang)"),
                    ],
                    self.filters.entry("youtube-quality").or_default(),
                );
                ui.label("Khớp khung");
                select(
                    ui,
                    "youtube-fit",
                    &mut export.fit,
                    &[
                        ("blur", "Nền mờ"),
                        ("crop", "Cắt giữa"),
                        ("pad", "Viền đen"),
                    ],
                    self.filters.entry("youtube-fit").or_default(),
                );
                optional_path(ui, "Intro", &mut self.youtube.request.intro_path);
                if ui.button("Chọn intro…").clicked() {
                    browse = Some("intro");
                }
                optional_path(ui, "Outro", &mut self.youtube.request.outro_path);
                if ui.button("Chọn outro…").clicked() {
                    browse = Some("outro");
                }
                ui.label("Thư mục xuất (trống = thư mục YouTube)");
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.youtube.output_folder);
                    if ui.button("Chọn thư mục xuất…").clicked() {
                        browse = Some("output");
                    }
                });
            });
            start = ui
                .add_enabled(
                    self.youtube.voice_request.is_none()
                        && self.youtube.library_jobs.is_empty()
                        && (!self.youtube.request.text.trim().is_empty() || selected > 0)
                        && !self.youtube.request.voice_id.is_empty(),
                    egui::Button::new("Dựng video YouTube"),
                )
                .clicked();
        });
        if self.youtube.preparing.is_some() || !self.youtube.jobs.is_empty() {
            ui.label(format!(
                "Còn {} video trong hàng đợi.",
                self.youtube.jobs.len()
            ));
            if ui.button("Huỷ batch YouTube").clicked() {
                if let Some(id) = &self.youtube.preparing {
                    self.backend.cancel(id);
                }
                for id in &self.youtube.jobs {
                    self.backend.cancel(id);
                }
            }
        }
        if !self.youtube.library_jobs.is_empty() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Đang đọc thư viện…");
                if ui.button("Huỷ đọc thư viện").clicked() {
                    for id in self.youtube.library_jobs.keys() {
                        self.backend.cancel(id);
                    }
                    self.youtube.library_jobs.clear();
                }
            });
        }
        if let Some(target) = browse {
            if ["intro", "outro"].contains(&target) {
                match platform::pick_media_file() {
                    Ok(Some(path)) => {
                        if target == "intro" {
                            self.youtube.request.intro_path = Some(path)
                        } else {
                            self.youtube.request.outro_path = Some(path)
                        }
                    }
                    Ok(None) => {}
                    Err(e) => error = Some(e.to_string()),
                }
            } else {
                match platform::pick_folder("Chọn thư mục") {
                    Ok(Some(path)) => match target {
                        "scripts" => {
                            self.youtube.script_folder = path.to_string_lossy().into_owned();
                            scan_scripts = true;
                        }
                        "slides" => {
                            self.youtube.slide_folder = path.to_string_lossy().into_owned();
                            scan_slides = true;
                        }
                        _ => self.youtube.output_folder = path.to_string_lossy().into_owned(),
                    },
                    Ok(None) => {}
                    Err(e) => error = Some(e.to_string()),
                }
            }
        }
        if add_scripts {
            match platform::pick_creator_scripts() {
                Ok(files) if !files.is_empty() => self.youtube_library(YouTubeCommand {
                    action: YouTubeAction::LoadScripts,
                    files,
                    ..Default::default()
                }),
                Ok(_) => {}
                Err(e) => error = Some(e.to_string()),
            }
        }
        if add_slides {
            match platform::pick_creator_slides() {
                Ok(files) => {
                    for file in files {
                        if !script_library::is_slide(&file) || !file.is_file() {
                            error = Some(format!("Slide không hợp lệ: {}", file.display()));
                            break;
                        }
                        if !self.youtube.slides.contains(&file) {
                            self.youtube.slides.push(file);
                        }
                    }
                }
                Err(e) => error = Some(e.to_string()),
            }
        }
        if scan_scripts {
            self.youtube_library(YouTubeCommand {
                action: YouTubeAction::ScanScripts,
                source_path: Some(PathBuf::from(self.youtube.script_folder.trim())),
                ..Default::default()
            });
        }
        if scan_slides {
            self.youtube_library(YouTubeCommand {
                action: YouTubeAction::ScanSlides,
                source_path: Some(PathBuf::from(self.youtube.slide_folder.trim())),
                ..Default::default()
            });
        }
        if reload {
            self.youtube_load_voices();
        }
        if preview {
            match self.backend.submit_tts(
                &self.runtime,
                TtsCommand {
                    action: TtsAction::Preview,
                    voice_id: Some(self.youtube.request.voice_id.clone()),
                    language: self.youtube.request.language.clone(),
                    ..Default::default()
                },
                "S03",
                self.events.clone(),
            ) {
                Ok(id) => {
                    self.active_job = Some(id.clone());
                    self.youtube.preview_job = Some(id);
                }
                Err(e) => error = Some(e.to_string()),
            }
        }
        let preferences = self.youtube.preferences();
        if self.youtube.saved.as_ref() != Some(&preferences) {
            match self.backend.save_screen_preferences(
                &self.runtime,
                "ui.s03",
                preferences.clone(),
                self.events.clone(),
            ) {
                Ok(()) => self.youtube.saved = Some(preferences),
                Err(e) => error = Some(e.to_string()),
            }
        }
        if start {
            let mut scripts = self
                .youtube
                .scripts
                .iter()
                .filter(|row| row.selected)
                .map(|row| YouTubeScript {
                    name: row.file.name.clone(),
                    text: None,
                    path: Some(row.file.path.clone()),
                })
                .collect::<Vec<_>>();
            if !self.youtube.request.text.trim().is_empty() {
                let name = if self.youtube.pasted_name.trim().is_empty() {
                    format!("Script_{}", chrono::Local::now().format("%H%M%S"))
                } else {
                    self.youtube.pasted_name.trim().to_owned()
                };
                scripts.push(YouTubeScript {
                    name,
                    text: Some(self.youtube.request.text.clone()),
                    path: None,
                });
            }
            let folder = self.youtube.output_folder.trim();
            match self.backend.submit_youtube_batch(
                &self.runtime,
                YouTubeBatchRequest {
                    scripts,
                    slides: self.youtube.slides.clone(),
                    template: self.youtube.request.clone(),
                    slide_order: self.youtube.order,
                    output_folder: (!folder.is_empty()).then(|| PathBuf::from(folder)),
                },
                self.events.clone(),
            ) {
                Ok(id) => {
                    self.youtube.preparing = Some(id);
                    self.youtube.early_finished.clear();
                    self.youtube.warnings.clear();
                    self.toast = Some((
                        "Đang kiểm tra và xếp hàng video YouTube.".into(),
                        Instant::now(),
                    ));
                }
                Err(e) => error = Some(e.to_string()),
            }
        }
        for warning in &self.youtube.warnings {
            ui.colored_label(ui.visuals().warn_fg_color, warning);
        }
        if !self.youtube.outputs.is_empty() {
            ui.collapsing("Video đã dựng", |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("youtube-results")
                    .max_height(240.0)
                    .show(ui, |ui| {
                        for path in self.youtube.outputs.iter().rev() {
                            ui.horizontal(|ui| {
                                ui.label(path.display().to_string());
                                if ui.button("Mở video").clicked()
                                    && let Err(e) = platform::open_media_file(path)
                                {
                                    error = Some(e.to_string());
                                }
                                if ui.button("Mở thư mục").clicked()
                                    && let Err(e) = platform::reveal_file(path)
                                {
                                    error = Some(e.to_string());
                                }
                            });
                        }
                    });
            });
        }
        if let Some(error) = error {
            self.report_error(error);
        }
        self.jobs(ui, Some("screen:S03"));
    }
}
fn optional_path(ui: &mut egui::Ui, label: &str, path: &mut Option<PathBuf>) {
    ui.label(label);
    let mut text = path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    if ui.text_edit_singleline(&mut text).changed() {
        *path = (!text.trim().is_empty()).then(|| PathBuf::from(text.trim().trim_matches('"')));
    }
}
