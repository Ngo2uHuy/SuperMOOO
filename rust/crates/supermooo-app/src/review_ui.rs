use super::ai_settings::select;
use super::{Instant, NativeApp, egui};
use crate::backend::{ReviewAction, ReviewCommand, VoiceListOwner};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use supermooo_ai::tts::voices::VoiceInfo;
use supermooo_core::platform;
use supermooo_data::settings::field;
use supermooo_media::{export::ExportSettings, project::ExportMode};
use supermooo_workflows::{
    review::{ReviewOptions, ReviewRequest},
    review_script::{self, ScriptStyle},
    storyboard::ReviewScene,
    subtitles::{self, SubtitleEntry},
};

struct SceneRow {
    start: String,
    end: String,
    caption: String,
    narration: String,
    dialog: String,
}
impl SceneRow {
    fn from(s: ReviewScene) -> Self {
        Self {
            start: clock(s.start),
            end: clock(s.end),
            caption: s.caption,
            narration: s.narration,
            dialog: s.dialog,
        }
    }
    fn scene(&self) -> Result<ReviewScene, String> {
        let start = parse_clock(&self.start)?;
        let end = parse_clock(&self.end)?;
        if end <= start {
            return Err("Thời điểm kết thúc cảnh phải sau thời điểm bắt đầu.".into());
        }
        Ok(ReviewScene {
            start,
            end,
            caption: self.caption.clone(),
            narration: self.narration.trim().into(),
            dialog: self.dialog.trim().into(),
        })
    }
}
pub(super) struct ReviewState {
    loaded: bool,
    source: String,
    srt: String,
    music: String,
    output: String,
    options: ReviewOptions,
    style_id: String,
    styles: Vec<ScriptStyle>,
    num_scenes: usize,
    scene_pace: f64,
    model: String,
    family: String,
    voices: Vec<VoiceInfo>,
    voice_revision: u64,
    voice_request: Option<String>,
    models: Vec<String>,
    scenes: Vec<SceneRow>,
    entries: Vec<SubtitleEntry>,
    entry_source: String,
    operations: HashMap<String, (ReviewAction, String)>,
    jobs: HashSet<String>,
    early: HashMap<String, Result<Value, String>>,
    preparing: Option<String>,
    batch: String,
    outputs: Vec<PathBuf>,
    warnings: Vec<String>,
    projects: Vec<Value>,
    project: String,
    filters: [String; 15],
    saved: Option<Value>,
    replace_script: bool,
    confirm_batch: bool,
}
impl Default for ReviewState {
    fn default() -> Self {
        Self {
            loaded: false,
            source: String::new(),
            srt: String::new(),
            music: String::new(),
            output: String::new(),
            options: ReviewOptions::default(),
            style_id: "dramatic".into(),
            styles: Vec::new(),
            num_scenes: 4,
            scene_pace: 25.0,
            model: String::new(),
            family: String::new(),
            voices: Vec::new(),
            voice_revision: 0,
            voice_request: None,
            models: Vec::new(),
            scenes: Vec::new(),
            entries: Vec::new(),
            entry_source: String::new(),
            operations: HashMap::new(),
            jobs: HashSet::new(),
            early: HashMap::new(),
            preparing: None,
            batch: String::new(),
            outputs: Vec::new(),
            warnings: Vec::new(),
            projects: Vec::new(),
            project: String::new(),
            filters: Default::default(),
            saved: None,
            replace_script: false,
            confirm_batch: false,
        }
    }
}
impl ReviewState {
    fn busy(&self) -> bool {
        !self.operations.is_empty() || !self.jobs.is_empty() || self.preparing.is_some()
    }
    fn key(&self) -> String {
        format!("{}\n{}", self.source, self.srt)
    }
    fn options(&self) -> ReviewOptions {
        let mut o = self.options.clone();
        o.music_path = path(&self.music);
        o.srt_path = path(&self.srt);
        o.output_folder = path(&self.output);
        o.model = (!self.model.trim().is_empty()).then(|| self.model.trim().into());
        o.style = self
            .styles
            .iter()
            .find(|s| s.id == self.style_id)
            .map(|s| s.prompt_text().into())
            .unwrap_or_else(|| o.style.clone());
        o
    }
    fn preferences(&self) -> Value {
        let o = &self.options;
        json!({"Saved":true,"Language":o.language,"Style":self.style_id,"NumScenes":self.num_scenes,"ScenePace":self.scene_pace,"NarratorVoiceId":o.voice_id,"DialogVoiceId":o.dialog_voice_id,"Speed":o.speed,"CaptionColor":o.caption_color,"CardCaptions":o.card_captions,"GenerateThumbnail":o.thumbnail,"Captions":o.captions,"Fade":o.fade,"Aspect":o.aspect,"Height":o.height,"Export":o.export,"Volume":o.volume,"MusicPath":self.music,"MusicVolume":o.music_volume,"EachSceneOwnFile":o.export_mode==ExportMode::Individual,"OutputFolder":self.output,"AutoMode":o.mode,"TargetSeconds":o.target_seconds,"UseAi":o.ai,"Narrate":o.narration,"Translate":o.translate,"SplitEvenly":o.segment_seconds>0.0,"SegmentSeconds":if o.segment_seconds>0.0{o.segment_seconds}else{30.0},"RustProvider":o.provider_id,"RustModel":self.model,"RustAsrModel":o.asr_model,"RustSourceLanguage":o.source_language,"RustFamily":self.family})
    }
    fn apply_preferences(&mut self, v: &Value) {
        let text = |k| field(v, k).and_then(Value::as_str);
        if let Some(lang) =
            text("Language").filter(|s| supermooo_core::languages::ALL.iter().any(|(c, _)| c == s))
        {
            self.options.language = lang.into();
        }
        if let Some(style) = text("Style").filter(|s| !s.is_empty()) {
            self.style_id = style.into();
        }
        if field(v, "Saved").and_then(Value::as_bool) != Some(true) {
            return;
        }
        let o = &mut self.options;
        for (key, value) in [
            ("Speed", &mut o.speed),
            ("Fade", &mut o.fade),
            ("Volume", &mut o.volume),
            ("MusicVolume", &mut o.music_volume),
            ("TargetSeconds", &mut o.target_seconds),
            ("ScenePace", &mut self.scene_pace),
        ] {
            if let Some(n) = field(v, key)
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite())
            {
                *value = n;
            }
        }
        for (key, value) in [
            ("Captions", &mut o.captions),
            ("CardCaptions", &mut o.card_captions),
            ("GenerateThumbnail", &mut o.thumbnail),
            ("UseAi", &mut o.ai),
            ("Narrate", &mut o.narration),
            ("Translate", &mut o.translate),
        ] {
            if let Some(b) = field(v, key).and_then(Value::as_bool) {
                *value = b;
            }
        }
        if let Some(n) = field(v, "NumScenes")
            .and_then(Value::as_u64)
            .filter(|n| (1..=50).contains(n))
        {
            self.num_scenes = n as usize;
        }
        if let Some(n) = field(v, "Height")
            .and_then(Value::as_i64)
            .filter(|n| [360, 480, 720, 1080].contains(n))
        {
            o.height = n as i32;
        }
        for (key, value) in [
            ("NarratorVoiceId", &mut o.voice_id),
            ("CaptionColor", &mut o.caption_color),
            ("Aspect", &mut o.aspect),
            ("AutoMode", &mut o.mode),
            ("RustSourceLanguage", &mut o.source_language),
            ("RustAsrModel", &mut o.asr_model),
            ("RustFamily", &mut self.family),
            ("RustModel", &mut self.model),
        ] {
            if let Some(t) = text(key).filter(|s| !s.is_empty()) {
                *value = t.into();
            }
        }
        o.dialog_voice_id = text("DialogVoiceId")
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        o.provider_id = text("RustProvider")
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        o.export = field(v, "Export")
            .filter(|v| !v.is_null())
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .or_else(|| {
                Some(ExportSettings {
                    target: match o.aspect.as_str() {
                        "9:16" => "tiktok",
                        "16:9" => "youtube",
                        "1:1" => "facebook_square",
                        "4:5" => "facebook_feed",
                        _ => "original",
                    }
                    .into(),
                    ..Default::default()
                })
            });
        o.export_mode = if field(v, "EachSceneOwnFile").and_then(Value::as_bool) == Some(true) {
            ExportMode::Individual
        } else {
            ExportMode::Montage
        };
        if let Some(t) = text("MusicPath").filter(|p| Path::new(p).is_file()) {
            self.music = t.into();
        }
        if let Some(t) = text("OutputFolder").filter(|p| Path::new(p).is_dir()) {
            self.output = t.into();
        }
        if field(v, "SplitEvenly").and_then(Value::as_bool) == Some(true) {
            o.segment_seconds = field(v, "SegmentSeconds")
                .and_then(Value::as_f64)
                .filter(|s| (5.0..=600.0).contains(s))
                .unwrap_or(30.0);
        }
        o.speed = o.speed.clamp(0.5, 2.0);
        o.fade = o.fade.clamp(0.0, 2.0);
        o.volume = o.volume.clamp(0.0, 4.0);
        o.music_volume = o.music_volume.clamp(0.0, 1.0);
        o.target_seconds = o.target_seconds.clamp(5.0, 1800.0);
        self.scene_pace = self.scene_pace.clamp(1.0, 1800.0);
        if o.caption_color
            .strip_prefix('#')
            .is_none_or(|s| s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            o.caption_color = "#FFCC00".into();
        }
        if !["Original", "9:16", "16:9", "1:1", "4:5", "3:4"].contains(&o.aspect.as_str()) {
            o.aspect = "Original".into();
        }
        if !["review", "summary", "highlights"].contains(&o.mode.as_str()) {
            o.mode = "review".into();
        }
    }
}
impl NativeApp {
    fn review_load_voices(&mut self) {
        if let Some(id) = self.review.voice_request.take() {
            self.backend.cancel(&id);
        }
        self.review.voice_revision = self.review.voice_revision.wrapping_add(1);
        match self.backend.load_tts_voices(
            &self.runtime,
            VoiceListOwner::Review,
            self.review.voice_revision,
            (!self.review.family.is_empty()).then(|| self.review.family.clone()),
            Some(self.review.options.language.clone()),
            self.events.clone(),
        ) {
            Ok(id) => self.review.voice_request = Some(id),
            Err(e) => self.report_error(e.to_string()),
        }
    }
    pub(super) fn review_voices_received(
        &mut self,
        revision: u64,
        result: Result<Vec<VoiceInfo>, String>,
    ) {
        if revision != self.review.voice_revision {
            return;
        }
        self.review.voice_request = None;
        match result {
            Ok(voices) => {
                if !voices.iter().any(|v| v.id == self.review.options.voice_id)
                    && let Some(v) = voices
                        .iter()
                        .find(|v| v.gender == "female")
                        .or_else(|| voices.first())
                {
                    self.review.options.voice_id = v.id.clone();
                }
                if !voices
                    .iter()
                    .any(|v| Some(&v.id) == self.review.options.dialog_voice_id.as_ref())
                    && let Some(v) = voices
                        .iter()
                        .find(|v| v.gender == "male")
                        .or_else(|| voices.first())
                {
                    self.review.options.dialog_voice_id = Some(v.id.clone());
                }
                self.review.voices = voices;
            }
            Err(e) => self.report_error(e),
        }
    }
    fn review_operation(&mut self, action: ReviewAction, scene: Option<usize>) {
        let mut command = ReviewCommand {
            action,
            source_path: self.review.source.trim().into(),
            subtitle_path: path(&self.review.srt),
            options: self.review.options(),
            num_scenes: self.review.num_scenes,
            scene_pace: self.review.scene_pace,
            project_folder: self.review.project.clone().into(),
            ..Default::default()
        };
        if self.review.entry_source == self.review.key() {
            command.entries = self.review.entries.clone();
        }
        if let Some(i) = scene {
            let Some(row) = self.review.scenes.get(i) else {
                return;
            };
            command.raw = row.narration.clone();
            if action == ReviewAction::Frame {
                match row.scene() {
                    Ok(s) => command.source_seconds = Some(s.start),
                    Err(e) => {
                        self.report_error(e);
                        return;
                    }
                }
                match platform::new_id() {
                    Ok(id) => {
                        command.output_path = self
                            .backend
                            .paths
                            .cache("frames")
                            .join(format!("review-{id}.png"))
                    }
                    Err(e) => {
                        self.report_error(e.to_string());
                        return;
                    }
                }
            }
        }
        match self
            .backend
            .submit_review_operation(&self.runtime, command, self.events.clone())
        {
            Ok(id) => {
                self.review
                    .operations
                    .insert(id.clone(), (action, self.review.key()));
                self.active_job = Some(id);
                self.toast = Some((action.label().into(), Instant::now()));
            }
            Err(e) => self.report_error(e.to_string()),
        }
    }
    fn review_render(&mut self, auto: bool) {
        let scenes = if auto {
            None
        } else {
            match self
                .review
                .scenes
                .iter()
                .map(SceneRow::scene)
                .collect::<Result<Vec<_>, _>>()
            {
                Ok(rows) if !rows.is_empty() => Some(rows),
                Ok(_) => {
                    self.report_error("Chưa có cảnh nào để xuất.".into());
                    return;
                }
                Err(e) => {
                    self.report_error(e);
                    return;
                }
            }
        };
        let request = ReviewRequest {
            source: self.review.source.trim().into(),
            name: String::new(),
            scenes,
            options: self.review.options(),
        };
        match self
            .backend
            .submit_review(&self.runtime, request, "S04", self.events.clone())
        {
            Ok(id) => {
                self.review.jobs.insert(id.clone());
                self.active_job = Some(id);
                self.toast = Some(("Đã xếp hàng dựng review.".into(), Instant::now()));
            }
            Err(e) => self.report_error(e.to_string()),
        }
    }
    pub(super) fn review_batch_received(&mut self, id: &str, result: Result<Vec<String>, String>) {
        if self.review.preparing.as_deref() != Some(id) {
            return;
        }
        self.review.preparing = None;
        match result {
            Ok(ids) => {
                for id in ids {
                    self.review.jobs.insert(id.clone());
                    if let Some(result) = self.review.early.remove(&id) {
                        self.review_finished(&id, &result);
                    }
                }
                self.toast = Some(("Đã xếp hàng các phim.".into(), Instant::now()));
            }
            Err(e) => self.report_error(e),
        }
        self.review.early.clear();
    }
    pub(super) fn review_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if let Some((action, key)) = self.review.operations.remove(id) {
            match result {
                Err(e) => self.report_error(e.clone()),
                Ok(value) => {
                    if matches!(action, ReviewAction::GenerateScript | ReviewAction::Plan)
                        && key == self.review.key()
                        && let Some(rows) = value.get("scenes")
                    {
                        match serde_json::from_value::<Vec<ReviewScene>>(rows.clone()) {
                            Ok(rows) => {
                                self.review.scenes = rows.into_iter().map(SceneRow::from).collect()
                            }
                            Err(e) => self.report_error(e.to_string()),
                        }
                    }
                    if key == self.review.key()
                        && let Some(entries) = value.get("entries")
                    {
                        match serde_json::from_value(entries.clone()) {
                            Ok(entries) => {
                                self.review.entries = entries;
                                self.review.entry_source = key;
                            }
                            Err(e) => self.report_error(e.to_string()),
                        }
                    }
                    match action {
                        ReviewAction::Models => {
                            self.review.models = value
                                .get("models")
                                .and_then(Value::as_array)
                                .map(|v| {
                                    v.iter()
                                        .filter_map(Value::as_str)
                                        .map(str::to_owned)
                                        .collect()
                                })
                                .unwrap_or_default();
                        }
                        ReviewAction::Projects => {
                            self.review.projects = value.as_array().cloned().unwrap_or_default();
                        }
                        ReviewAction::OpenProject => {
                            if let Some(state) = value.get("state") {
                                if let Some(source) = state.get("source").and_then(Value::as_str) {
                                    self.review.source = source.into();
                                }
                                if let Some(options) = state.get("reviewOptions") {
                                    match serde_json::from_value::<ReviewOptions>(options.clone()) {
                                        Ok(options) => {
                                            self.review.model =
                                                options.model.clone().unwrap_or_default();
                                            self.review.output = options
                                                .output_folder
                                                .as_ref()
                                                .map(|p| p.to_string_lossy().into_owned())
                                                .unwrap_or_default();
                                            self.review.music = options
                                                .music_path
                                                .as_ref()
                                                .map(|p| p.to_string_lossy().into_owned())
                                                .unwrap_or_default();
                                            self.review.srt = options
                                                .srt_path
                                                .as_ref()
                                                .map(|p| p.to_string_lossy().into_owned())
                                                .unwrap_or_default();
                                            self.review.options = options;
                                            self.review_load_voices();
                                        }
                                        Err(e) => self.report_error(e.to_string()),
                                    }
                                }
                                if let Some(scenes) = state.get("reviewScenes") {
                                    match serde_json::from_value::<Vec<ReviewScene>>(scenes.clone())
                                    {
                                        Ok(rows) => {
                                            self.review.scenes =
                                                rows.into_iter().map(SceneRow::from).collect()
                                        }
                                        Err(e) => self.report_error(e.to_string()),
                                    }
                                }
                                self.review.entries.clear();
                                self.review.entry_source.clear();
                            }
                        }
                        ReviewAction::PreviewNarration => {
                            if let Some(path) = value.get("path").and_then(Value::as_str)
                                && let Err(e) = platform::play_wav(Some(Path::new(path)))
                            {
                                self.report_error(e.to_string());
                            }
                        }
                        ReviewAction::Frame => {
                            if let Some(path) = value.get("path").and_then(Value::as_str)
                                && let Err(e) = platform::open_media_file(Path::new(path))
                            {
                                self.report_error(e.to_string());
                            }
                        }
                        _ => {}
                    }
                }
            }
            return;
        }
        if !self.review.jobs.remove(id) {
            if self.review.preparing.is_some() {
                self.review.early.insert(id.into(), result.clone());
            }
            return;
        }
        match result {
            Ok(value) => {
                if let Some(warnings) = value.get("warnings").and_then(Value::as_array) {
                    let name = value
                        .get("path")
                        .and_then(Value::as_str)
                        .unwrap_or("Review");
                    for warning in warnings.iter().filter_map(Value::as_str) {
                        self.review.warnings.push(format!("{name}: {warning}"));
                    }
                }
                if let Some(files) = value.get("files").and_then(Value::as_array) {
                    for file in files.iter().filter_map(Value::as_str) {
                        let p = PathBuf::from(file);
                        if !self.review.outputs.contains(&p) {
                            self.review.outputs.push(p);
                        }
                    }
                }
                if let Some(scenes) = value.get("scenes")
                    && let Ok(rows) = serde_json::from_value::<Vec<ReviewScene>>(scenes.clone())
                {
                    self.review.scenes = rows.into_iter().map(SceneRow::from).collect();
                }
            }
            Err(e) => self.report_error(e.clone()),
        }
    }
    pub(super) fn review_panel(&mut self, ui: &mut egui::Ui) {
        if !self.review.loaded {
            self.review.loaded = true;
            match review_script::styles() {
                Ok(styles) => self.review.styles = styles,
                Err(e) => self.report_error(e.to_string()),
            }
            match self.backend.settings.get("ui.s04") {
                Ok(value) => self.review.apply_preferences(&value),
                Err(e) => self.report_error(e.to_string()),
            }
            self.review.saved = Some(self.review.preferences());
            self.review_load_voices();
            self.review_operation(ReviewAction::Projects, None);
        }
        let busy = self.review.busy();
        let mut operation = None;
        let mut render = None;
        let mut timeline = false;
        let mut voice_reload = false;
        let mut preview = None;
        let mut frame = None;
        let mut remove = None;
        let mut batch = false;
        let old_key = self.review.key();
        ui.heading("Review & tóm tắt phim");
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                ui.label("Phim / liên kết");
                ui.text_edit_singleline(&mut self.review.source);
                if ui.button("Chọn phim…").clicked() {
                    match platform::pick_media_file() {
                        Ok(Some(p)) => self.review.source = p.to_string_lossy().into_owned(),
                        Ok(None) => {}
                        Err(e) => self.report_error(e.to_string()),
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("SRT có sẵn");
                ui.text_edit_singleline(&mut self.review.srt);
                if ui.button("Chọn SRT…").clicked() {
                    match platform::pick_subtitle_file(false, false) {
                        Ok(Some(p)) => self.review.srt = p.to_string_lossy().into_owned(),
                        Ok(None) => {}
                        Err(e) => self.report_error(e.to_string()),
                    }
                }
                if ui.button("Bỏ SRT").clicked() {
                    self.review.srt.clear();
                }
            });
            ui.collapsing("Dự án đã dựng", |ui| {
                let labels = self
                    .review
                    .projects
                    .iter()
                    .filter_map(|p| {
                        Some((
                            p.get("folder")?.as_str()?.to_owned(),
                            p.get("name")?.as_str()?.to_owned(),
                        ))
                    })
                    .collect::<Vec<_>>();
                let choices = labels
                    .iter()
                    .map(|(a, b)| (a.as_str(), b.as_str()))
                    .collect::<Vec<_>>();
                select(
                    ui,
                    "review-project",
                    &mut self.review.project,
                    &choices,
                    &mut self.review.filters[0],
                );
                if ui.button("Tải dự án review").clicked() {
                    operation = Some(ReviewAction::Projects);
                }
                if ui
                    .add_enabled(
                        !self.review.project.is_empty(),
                        egui::Button::new("Mở dự án đã chọn"),
                    )
                    .clicked()
                {
                    operation = Some(ReviewAction::OpenProject);
                }
            });
            ui.collapsing("Nhận diện thoại / ASR", |ui| {
                ui.horizontal(|ui| {
                    ui.label("Ngôn ngữ nguồn");
                    let mut langs = vec![("auto", "Tự nhận diện")];
                    langs.extend(
                        supermooo_core::languages::ALL
                            .iter()
                            .copied()
                            .filter(|(c, _)| *c != "auto"),
                    );
                    select(
                        ui,
                        "review-source-language",
                        &mut self.review.options.source_language,
                        &langs,
                        &mut self.review.filters[1],
                    );
                    ui.label("Model ASR (để trống để dùng cài đặt)");
                    ui.text_edit_singleline(&mut self.review.options.asr_model);
                });
                ui.small("Dùng nhà cung cấp ASR đã lưu ở S16. ASR cloud gửi âm thanh đến nhà cung cấp đó.");
                if ui.button("Bóc transcript / nạp SRT").clicked() {
                    operation = Some(ReviewAction::Transcribe);
                }
                ui.label(format!("Đã nạp {} đoạn thoại.", self.review.entries.len()));
            });
            ui.separator();
            ui.strong("Kịch bản & giọng đọc");
            let style_labels = self
                .review
                .styles
                .iter()
                .map(|s| (s.id.as_str(), s.label.as_str()))
                .collect::<Vec<_>>();
            select(
                ui,
                "review-style",
                &mut self.review.style_id,
                &style_labels,
                &mut self.review.filters[2],
            );
            ui.horizontal(|ui| {
                ui.label("Ngôn ngữ lời bình");
                voice_reload |= select(
                    ui,
                    "review-language",
                    &mut self.review.options.language,
                    supermooo_core::languages::ALL,
                    &mut self.review.filters[3],
                );
            });
            ui.collapsing("AI viết lời bình", |ui| {
                let mut providers = vec![("", "Theo cài đặt hệ thống")];
                providers.extend(supermooo_ai::llm::SPECS.iter().map(|s| (s.id, s.name)));
                let mut provider = self.review.options.provider_id.clone().unwrap_or_default();
                if select(
                    ui,
                    "review-provider",
                    &mut provider,
                    &providers,
                    &mut self.review.filters[4],
                ) {
                    self.review.options.provider_id = (!provider.is_empty()).then_some(provider);
                    self.review.models.clear();
                    self.review.model.clear();
                }
                ui.horizontal(|ui| {
                    ui.label("Model AI");
                    ui.text_edit_singleline(&mut self.review.model);
                    if ui.button("Tải model AI").clicked() {
                        operation = Some(ReviewAction::Models);
                    }
                });
                let models = self
                    .review
                    .models
                    .iter()
                    .map(|s| (s.as_str(), s.as_str()))
                    .collect::<Vec<_>>();
                if !models.is_empty() {
                    select(
                        ui,
                        "review-model",
                        &mut self.review.model,
                        &models,
                        &mut self.review.filters[5],
                    );
                }
                ui.label("Mẫu chỉ thị Review dùng chung phần Prompts ở Cài đặt.");
            });
            ui.horizontal(|ui| {
                ui.label("Số cảnh");
                ui.add(egui::DragValue::new(&mut self.review.num_scenes).range(1..=50));
                ui.label("Nhịp cảnh (giây)");
                ui.add(egui::DragValue::new(&mut self.review.scene_pace).range(1.0..=1800.0));
                if ui
                    .add_enabled(
                        Path::new(&self.review.source).is_file(),
                        egui::Button::new("AI viết lời bình"),
                    )
                    .clicked()
                {
                    if self.review.scenes.is_empty() {
                        operation = Some(ReviewAction::GenerateScript);
                    } else {
                        self.review.replace_script = true;
                    }
                }
            });
            let mut voices = self
                .review
                .voices
                .iter()
                .map(|v| (v.id.clone(), v.name.clone()))
                .collect::<Vec<_>>();
            voices.sort_by(|a, b| a.1.cmp(&b.1));
            let choices = voices
                .iter()
                .map(|(id, name)| (id.as_str(), name.as_str()))
                .collect::<Vec<_>>();
            ui.label("Giọng dẫn chuyện");
            select(
                ui,
                "review-voice",
                &mut self.review.options.voice_id,
                &choices,
                &mut self.review.filters[6],
            );
            ui.label("Giọng thoại");
            let mut dialog = self
                .review
                .options
                .dialog_voice_id
                .clone()
                .unwrap_or_default();
            if select(
                ui,
                "review-dialog-voice",
                &mut dialog,
                &choices,
                &mut self.review.filters[7],
            ) {
                self.review.options.dialog_voice_id = (!dialog.is_empty()).then_some(dialog);
            }
            ui.horizontal(|ui| {
                ui.add(
                    egui::Slider::new(&mut self.review.options.speed, 0.5..=2.0).text("Tốc độ đọc"),
                );
                if ui.button("Làm mới giọng").clicked() {
                    voice_reload = true;
                }
                if self.review.voice_request.is_some() {
                    ui.spinner();
                }
            });
            ui.separator();
            ui.strong(format!("Các cảnh ({})", self.review.scenes.len()));
            for (i, row) in self.review.scenes.iter_mut().enumerate() {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong(format!("Cảnh {}", i + 1));
                        ui.add(egui::TextEdit::singleline(&mut row.start).desired_width(100.0));
                        ui.label("→");
                        ui.add(egui::TextEdit::singleline(&mut row.end).desired_width(100.0));
                        if ui.button("Đọc thử").clicked() {
                            preview = Some(i);
                        }
                        if ui.button("Xem khung").clicked() {
                            frame = Some(i);
                        }
                        if ui.button("Xoá cảnh").clicked() {
                            remove = Some(i);
                        }
                    });
                    ui.label("Lời bình");
                    ui.add(
                        egui::TextEdit::multiline(&mut row.narration)
                            .desired_rows(2)
                            .desired_width(f32::INFINITY),
                    );
                    ui.label("Thoại (giọng thứ hai)");
                    ui.add(
                        egui::TextEdit::multiline(&mut row.dialog)
                            .desired_rows(1)
                            .desired_width(f32::INFINITY),
                    );
                    if !row.caption.is_empty() {
                        ui.collapsing("Lời thoại gốc", |ui| {
                            ui.label(&row.caption);
                        });
                    }
                });
            }
            if ui.button("Thêm cảnh").clicked() {
                let start = self
                    .review
                    .scenes
                    .last()
                    .map_or(Ok(0.0), |r| parse_clock(&r.end));
                match start {
                    Ok(start) => self.review.scenes.push(SceneRow::from(ReviewScene {
                        start,
                        end: start + self.review.scene_pace,
                        ..Default::default()
                    })),
                    Err(e) => self.report_error(e),
                }
            }
            ui.collapsing("Khung hình, phụ đề và âm thanh", |ui| {
                select(
                    ui,
                    "review-aspect",
                    &mut self.review.options.aspect,
                    &[
                        ("Original", "Giữ tỉ lệ nguồn"),
                        ("9:16", "Dọc 9:16"),
                        ("16:9", "Ngang 16:9"),
                        ("1:1", "Vuông 1:1"),
                        ("4:5", "4:5"),
                        ("3:4", "3:4"),
                    ],
                    &mut self.review.filters[8],
                );
                select(
                    ui,
                    "review-fit",
                    &mut self.review.options.fit,
                    &[("Contain", "Vừa khung"), ("Cover", "Lấp khung")],
                    &mut self.review.filters[9],
                );
                let mut height = self.review.options.height.to_string();
                if select(
                    ui,
                    "review-height",
                    &mut height,
                    &[
                        ("360", "360p"),
                        ("480", "480p"),
                        ("720", "720p"),
                        ("1080", "1080p"),
                    ],
                    &mut self.review.filters[10],
                ) {
                    self.review.options.height = height.parse().unwrap_or(720);
                }
                let export = self
                    .review
                    .options
                    .export
                    .get_or_insert_with(Default::default);
                ui.label("Xuất cho");
                select(
                    ui,
                    "review-export",
                    &mut export.target,
                    supermooo_media::export::TARGETS,
                    &mut self.review.filters[11],
                );
                select(
                    ui,
                    "review-quality",
                    &mut export.quality,
                    &[
                        ("draft", "Nháp"),
                        ("standard", "Tiêu chuẩn"),
                        ("high", "Cao"),
                        ("4k", "4K"),
                    ],
                    &mut self.review.filters[12],
                );
                select(
                    ui,
                    "review-export-fit",
                    &mut export.fit,
                    &[
                        ("blur", "Nền mờ"),
                        ("crop", "Cắt lấp khung"),
                        ("pad", "Viền đen"),
                    ],
                    &mut self.review.filters[13],
                );
                ui.checkbox(&mut self.review.options.captions, "Vẽ phụ đề");
                ui.horizontal(|ui| {
                    ui.label("Màu chữ");
                    ui.text_edit_singleline(&mut self.review.options.caption_color);
                    ui.checkbox(
                        &mut self.review.options.card_captions,
                        "Chữ trên thẻ nền trắng",
                    );
                });
                ui.add(
                    egui::Slider::new(&mut self.review.options.fade, 0.0..=2.0).text("Fade (giây)"),
                );
                ui.add(
                    egui::Slider::new(&mut self.review.options.volume, 0.0..=4.0)
                        .text("Âm lượng nguồn"),
                );
                ui.horizontal(|ui| {
                    ui.label("Nhạc nền");
                    ui.text_edit_singleline(&mut self.review.music);
                    if ui.button("Chọn nhạc…").clicked() {
                        match platform::pick_media_file() {
                            Ok(Some(p)) => self.review.music = p.to_string_lossy().into_owned(),
                            Ok(None) => {}
                            Err(e) => self.report_error(e.to_string()),
                        }
                    }
                    if ui.button("Bỏ nhạc").clicked() {
                        self.review.music.clear();
                    }
                });
                ui.add(
                    egui::Slider::new(&mut self.review.options.music_volume, 0.0..=1.0)
                        .text("Âm lượng nhạc"),
                );
                let mut individual = self.review.options.export_mode == ExportMode::Individual;
                if ui
                    .checkbox(&mut individual, "Mỗi cảnh thành một file")
                    .changed()
                {
                    self.review.options.export_mode = if individual {
                        ExportMode::Individual
                    } else {
                        ExportMode::Montage
                    };
                }
                ui.checkbox(&mut self.review.options.thumbnail, "Tạo ảnh bìa (montage)");
            });
            ui.horizontal(|ui| {
                ui.label("Thư mục xuất");
                ui.text_edit_singleline(&mut self.review.output);
                if ui.button("Chọn thư mục xuất…").clicked() {
                    match platform::pick_folder("Thư mục xuất review") {
                        Ok(Some(p)) => self.review.output = p.to_string_lossy().into_owned(),
                        Ok(None) => {}
                        Err(e) => self.report_error(e.to_string()),
                    }
                }
            });
            if ui
                .add_enabled(
                    !self.review.scenes.is_empty() && !self.review.source.trim().is_empty(),
                    egui::Button::new("Xuất các cảnh đã sửa"),
                )
                .clicked()
            {
                render = Some(false);
            }
            timeline = ui
                .add_enabled(
                    Path::new(self.review.source.trim()).is_file(),
                    egui::Button::new("Chỉnh trong Timeline"),
                )
                .clicked();
            ui.collapsing("Tự động toàn bộ / hàng loạt", |ui| {
                select(
                    ui,
                    "review-mode",
                    &mut self.review.options.mode,
                    &[
                        ("review", "Review có nhận xét"),
                        ("summary", "Tóm tắt theo diễn biến"),
                        ("highlights", "Điểm nổi bật"),
                    ],
                    &mut self.review.filters[14],
                );
                ui.add(
                    egui::DragValue::new(&mut self.review.options.target_seconds)
                        .range(5.0..=1800.0)
                        .suffix(" giây"),
                );
                ui.checkbox(&mut self.review.options.ai, "AI chọn cảnh và viết lời bình");
                ui.checkbox(&mut self.review.options.narration, "Tạo giọng lời bình");
                ui.checkbox(
                    &mut self.review.options.translate,
                    "Dịch thoại trước khi chọn cảnh",
                );
                let mut split = self.review.options.segment_seconds > 0.0;
                if ui
                    .checkbox(&mut split, "Chia đều thay nhận diện thoại")
                    .changed()
                {
                    self.review.options.segment_seconds = if split { 30.0 } else { 0.0 };
                }
                if split {
                    ui.add(
                        egui::DragValue::new(&mut self.review.options.segment_seconds)
                            .range(5.0..=600.0)
                            .suffix(" giây/phần"),
                    );
                }
                if ui
                    .add_enabled(
                        !self.review.source.trim().is_empty(),
                        egui::Button::new("Chạy tự động phim này"),
                    )
                    .clicked()
                {
                    render = Some(true);
                }
                ui.label("Mỗi dòng là một video cục bộ hoặc liên kết http(s).");
                ui.add(
                    egui::TextEdit::multiline(&mut self.review.batch)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY),
                );
                if ui.button("Thêm phim hiện tại vào danh sách").clicked() {
                    if !self.review.batch.is_empty() {
                        self.review.batch.push('\n');
                    }
                    self.review.batch.push_str(&self.review.source);
                }
                if ui.button("Thêm nhiều phim…").clicked() {
                    match platform::pick_movie_files() {
                        Ok(files) => {
                            for file in files {
                                if !self.review.batch.is_empty() {
                                    self.review.batch.push('\n');
                                }
                                self.review.batch.push_str(&file.to_string_lossy());
                            }
                        }
                        Err(e) => self.report_error(e.to_string()),
                    }
                }
                if ui.button("Xoá danh sách").clicked() {
                    self.review.batch.clear();
                }
                if ui.button("Chạy hàng loạt").clicked() {
                    if self.review.batch.trim().is_empty() {
                        match platform::pick_folder("Chọn thư mục chứa phim") {
                            Ok(Some(folder)) => {
                                self.review.batch = folder.to_string_lossy().into_owned();
                                batch = true;
                            }
                            Ok(None) => {}
                            Err(e) => self.report_error(e.to_string()),
                        }
                    } else {
                        batch = true;
                    }
                }
            });
        });
        if old_key != self.review.key() {
            self.review.entries.clear();
            self.review.entry_source.clear();
        }
        if let Some(i) = remove {
            self.review.scenes.remove(i);
        }
        if voice_reload {
            self.review_load_voices();
        }
        if let Some(action) = operation {
            self.review_operation(action, None);
        }
        if let Some(i) = preview {
            self.review_operation(ReviewAction::PreviewNarration, Some(i));
        }
        if let Some(i) = frame {
            self.review_operation(ReviewAction::Frame, Some(i));
        }
        if let Some(auto) = render {
            self.review_render(auto);
        }
        if timeline {
            match self
                .review
                .scenes
                .iter()
                .map(SceneRow::scene)
                .collect::<Result<Vec<_>, _>>()
            {
                Ok(scenes) => self.timeline_from_review(
                    self.review.source.trim().into(),
                    self.review.options(),
                    scenes,
                ),
                Err(e) => self.report_error(e),
            }
        }
        if batch {
            self.review.confirm_batch = true;
        }
        if self.review.confirm_batch {
            egui::Modal::new(egui::Id::new("review-batch-confirm")).show(ui.ctx(),|ui|{
            ui.heading("Chạy review hàng loạt?");ui.label("Chạy tự động toàn bộ nguồn đã chọn với cùng thiết lập. Mỗi phim có thư mục dự án riêng.");
            if ui.button("Xác nhận chạy hàng loạt").clicked(){self.review.confirm_batch=false;
            let sources = self
                .review
                .batch
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            match self.backend.submit_review_batch(
                &self.runtime,
                sources,
                self.review.options(),
                self.events.clone(),
            ) {
                Ok(id) => self.review.preparing = Some(id),
                Err(e) => self.report_error(e.to_string()),
            }
            }
            if ui.button("Để sau").clicked(){self.review.confirm_batch=false;}
            });
        }
        if self.review.replace_script {
            egui::Modal::new(egui::Id::new("review-replace-script")).show(ui.ctx(), |ui| {
                ui.heading("Thay kịch bản hiện tại?");
                ui.label("Các cảnh đang sửa sẽ được thay bằng kịch bản AI mới.");
                if ui.button("Thay bằng kịch bản mới").clicked() {
                    self.review.replace_script = false;
                    self.review_operation(ReviewAction::GenerateScript, None);
                }
                if ui.button("Giữ lại").clicked() {
                    self.review.replace_script = false;
                }
            });
        }
        if busy && ui.button("Huỷ tác vụ S04 / batch").clicked() {
            for id in self
                .review
                .jobs
                .iter()
                .chain(self.review.operations.keys())
                .chain(self.review.preparing.iter())
            {
                self.backend.cancel(id);
            }
        }
        if self.review.busy() {
            ui.spinner();
        }
        if ui.button("Dừng nghe thử").clicked()
            && let Err(e) = platform::play_wav(None)
        {
            self.report_error(e.to_string());
        }
        for output in self.review.outputs.iter().rev().take(12) {
            ui.horizontal(|ui| {
                ui.label(output.file_name().unwrap_or_default().to_string_lossy());
                if ui.button("Mở file").clicked()
                    && let Err(e) = platform::open_media_file(output)
                {
                    self.events
                        .send(crate::backend::Event::Error(e.to_string()));
                }
                if ui.button("Mở thư mục").clicked()
                    && let Err(e) = platform::reveal_file(output)
                {
                    self.events
                        .send(crate::backend::Event::Error(e.to_string()));
                }
            });
        }
        let prefs = self.review.preferences();
        if !self.review.warnings.is_empty() {
            ui.collapsing(
                format!("Cảnh báo thành phẩm ({})", self.review.warnings.len()),
                |ui| {
                    egui::ScrollArea::vertical().max_height(180.0).show_rows(
                        ui,
                        20.0,
                        self.review.warnings.len(),
                        |ui, rows| {
                            for i in rows {
                                let warning = &self.review.warnings[i];
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(warning)
                                            .color(egui::Color32::from_rgb(230, 170, 70)),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(warning);
                            }
                        },
                    );
                },
            );
        }
        if self.review.saved.as_ref() != Some(&prefs) {
            self.review.saved = Some(prefs.clone());
            if let Err(e) = self.backend.save_screen_preferences(
                &self.runtime,
                "ui.s04",
                prefs,
                self.events.clone(),
            ) {
                self.report_error(e.to_string());
            }
        }
        self.jobs(ui, Some("screen:S04"));
    }
}
fn path(text: &str) -> Option<PathBuf> {
    (!text.trim().is_empty()).then(|| text.trim().into())
}
fn clock(seconds: f64) -> String {
    let ms = (seconds.max(0.0) * 1000.0).round() as u64;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}
fn parse_clock(text: &str) -> Result<f64, String> {
    let p = text.trim().split(':').collect::<Vec<_>>();
    if p.len() != 3 || p[0].is_empty() || !p[0].bytes().all(|b| b.is_ascii_digit()) {
        return Err("Mốc cảnh phải có dạng HH:MM:SS.".into());
    }
    let value = subtitles::parse_time(text).map_err(|e| e.to_string())?;
    if p[1].parse::<u32>().map_or(true, |n| n >= 60)
        || p[2].parse::<f64>().map_or(true, |n| n >= 60.0)
    {
        return Err("Mốc thời gian không hợp lệ.".into());
    }
    Ok(value)
}
