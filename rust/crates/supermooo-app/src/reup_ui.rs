use super::{Instant, NativeApp, egui};
use crate::{
    backend::{ReupAction, ReupCommand, TtsAction, TtsCommand, VoiceListOwner},
    ui::ai_settings::select,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use supermooo_ai::tts::voices::VoiceInfo;
use supermooo_core::{AppResult, platform};
use supermooo_data::settings::field;
use supermooo_media::{
    reup::{self, IntroOutro, LogoOptions, ReupEffectProfile, SubtitleBurn},
    subtitles::{Cue, Document, Style},
};
use supermooo_workflows::{
    reup::{ReupRequest, ReupVoiceover},
    subtitles,
    tts_studio::StudioRequest,
};

enum Pending {
    Frame,
    Preview,
    Voice { offset: f64, append: bool },
    Metadata(ReupAction),
}
pub(super) struct ReupState {
    loaded: bool,
    sources: String,
    selected_source: usize,
    output: String,
    profile: ReupEffectProfile,
    script: String,
    voice: String,
    language: String,
    speed: f64,
    pitch: f64,
    script_on_export: bool,
    append: bool,
    voices: Vec<VoiceInfo>,
    voice_revision: u64,
    voice_request: Option<String>,
    at: f64,
    filters: [String; 18],
    pending: HashMap<String, Pending>,
    jobs: HashSet<String>,
    outputs: Vec<PathBuf>,
    warnings: Vec<String>,
    saved: Option<Value>,
    confirm_batch: bool,
    burn_subtitles: bool,
    library: Vec<supermooo_data::media_files::MediaFileRecord>,
    library_filter: String,
    library_selected: HashSet<String>,
    fonts: Vec<String>,
    projects: Vec<Value>,
    project: String,
    metadata_latest: HashMap<ReupAction, String>,
    info: Option<supermooo_media::probe::MediaInfo>,
    info_source: String,
    style_id: String,
    preview: crate::media_preview::MediaPreview,
}
impl Default for ReupState {
    fn default() -> Self {
        Self {
            loaded: false,
            sources: String::new(),
            selected_source: 0,
            output: String::new(),
            profile: ReupEffectProfile::default(),
            script: String::new(),
            voice: "cpp_vieneu_minh_quan_pro".into(),
            language: "vi".into(),
            speed: 1.0,
            pitch: 0.0,
            script_on_export: false,
            append: false,
            voices: Vec::new(),
            voice_revision: 0,
            voice_request: None,
            at: 0.0,
            filters: Default::default(),
            pending: HashMap::new(),
            jobs: HashSet::new(),
            outputs: Vec::new(),
            warnings: Vec::new(),
            saved: None,
            confirm_batch: false,
            burn_subtitles: true,
            library: Vec::new(),
            library_filter: String::new(),
            library_selected: HashSet::new(),
            fonts: Vec::new(),
            projects: Vec::new(),
            project: String::new(),
            metadata_latest: HashMap::new(),
            info: None,
            info_source: String::new(),
            style_id: "ClassicWhite".into(),
            preview: Default::default(),
        }
    }
}
impl ReupState {
    fn preferences(&self) -> Value {
        let p = &self.profile;
        json!({"PresetId":p.preset_id,"Language":self.language,"VoiceId":self.voice,"OutputFolder":self.output,"Aspect":p.canvas.aspect,"Fit":p.canvas.fit,"Height":p.output.height,"Fps":p.output.fps,"Export":p.output.export,"RustProfile":p,"RustBurnSubtitles":self.burn_subtitles})
    }
    fn source(&self) -> String {
        self.sources
            .lines()
            .filter(|s| !s.trim().is_empty())
            .nth(self.selected_source)
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .into()
    }
    fn request(&self, source: String) -> ReupRequest {
        let mut profile = self.profile.clone();
        if !self.burn_subtitles {
            profile.subtitles = None;
        }
        ReupRequest {
            source,
            profile,
            burn_subtitles: Some(self.burn_subtitles),
            output_folder: (!self.output.trim().is_empty()).then(|| self.output.trim().into()),
            voiceover: (self.script_on_export && !self.script.trim().is_empty()).then(|| {
                ReupVoiceover {
                    script: self.script.clone(),
                    options: supermooo_workflows::voice_steps::TtsOptions {
                        voice_id: self.voice.clone(),
                        language: Some(self.language.clone()),
                        speed: self.speed,
                        pitch_semitones: self.pitch,
                        ..Default::default()
                    },
                }
            }),
            ..Default::default()
        }
    }
    fn busy(&self) -> bool {
        self.pending.values().any(|p|!matches!(p,Pending::Metadata(a) if !matches!(a,ReupAction::OpenProject|ReupAction::SaveProject))) || !self.jobs.is_empty()
    }
}
impl NativeApp {
    pub(super) fn reup_preview_visible(&mut self, visible: bool) {
        if let Err(e) = self.reup.preview.visible(visible) {
            self.report_error(e.to_string());
        }
    }
    pub(super) fn reup_close_preview(&mut self) -> bool {
        self.reup.preview.shutdown();
        self.reup.preview.is_closed()
    }
    pub(super) fn reup_preview_closed(&self) -> bool {
        self.reup.preview.is_closed()
    }
    pub(super) fn reup_preview_panel(&mut self, ctx: &egui::Context) {
        if !self.reup.preview.has_source() {
            return;
        }
        let occluded = self.show_help
            || self.confirm_exit
            || !self.errors.is_empty()
            || self.confirm_retry.is_some()
            || self.confirm_restart.is_some()
            || self.reup.confirm_batch;
        let mut error = None;
        egui::SidePanel::right("reup-native-preview")
            .default_width(400.0)
            .min_width(280.0)
            .max_width(800.0)
            .resizable(true)
            .show(ctx, |ui| {
                ui.heading("Xem trước");
                error = self.reup.preview.show(ui, occluded);
            });
        if let Some(e) = error {
            self.report_error(e);
        }
    }
    fn reup_metadata(&mut self, action: ReupAction) {
        let command = ReupCommand {
            action,
            query: self.reup.library_filter.clone(),
            project_folder: self.reup.project.clone().into(),
            request: ReupRequest {
                source: self.reup.source(),
                profile: self.reup.profile.clone(),
                ..Default::default()
            },
            ..Default::default()
        };
        match self
            .backend
            .submit_reup_operation(&self.runtime, command, self.events.clone())
        {
            Ok(id) => {
                if let Some(old) = self.reup.metadata_latest.insert(action, id.clone()) {
                    self.backend.cancel(&old);
                }
                self.reup.pending.insert(id, Pending::Metadata(action));
            }
            Err(e) => self.report_error(e.to_string()),
        }
    }
    pub(super) fn reup_add_sources(&mut self, paths: Vec<PathBuf>) {
        if self.reup.busy() {
            return;
        }
        let source = paths
            .iter()
            .map(|p| p.to_string_lossy())
            .collect::<Vec<_>>()
            .join("\n");
        match expand_sources(&source) {
            Ok(found) => {
                let mut have = self
                    .reup
                    .sources
                    .lines()
                    .map(|s| s.trim().trim_matches('"').to_lowercase())
                    .collect::<HashSet<_>>();
                for path in found {
                    if have.insert(path.to_lowercase()) {
                        if !self.reup.sources.trim().is_empty() {
                            self.reup.sources.push('\n');
                        }
                        self.reup.sources.push_str(&path);
                    }
                }
            }
            Err(e) => self.report_error(e.to_string()),
        }
    }
    fn reup_extract_audio(&mut self) {
        let request = crate::backend::MediaRequest {
            action: crate::backend::Action::ExtractAudio,
            input_path: self.reup.source().into(),
            target_format: supermooo_media::tools::ConvertFormat::Mp3,
            bitrate: "192k".into(),
            output_folder: (!self.reup.output.trim().is_empty())
                .then(|| self.reup.output.trim().into()),
            ..Default::default()
        };
        match self
            .backend
            .submit(&self.runtime, request, "S06", self.events.clone())
        {
            Ok(id) => {
                self.reup.jobs.insert(id.clone());
                self.active_job = Some(id);
                self.toast = Some(("Đã xếp hàng tách MP3.".into(), Instant::now()));
            }
            Err(e) => self.report_error(e.to_string()),
        }
    }
    fn reup_load_voices(&mut self) {
        if let Some(id) = self.reup.voice_request.take() {
            self.backend.cancel(&id);
        }
        self.reup.voice_revision = self.reup.voice_revision.wrapping_add(1);
        match self.backend.load_tts_voices(
            &self.runtime,
            VoiceListOwner::Reup,
            self.reup.voice_revision,
            None,
            Some(self.reup.language.clone()),
            self.events.clone(),
        ) {
            Ok(id) => self.reup.voice_request = Some(id),
            Err(e) => self.report_error(e.to_string()),
        }
    }
    pub(super) fn reup_voices_received(
        &mut self,
        revision: u64,
        result: Result<Vec<VoiceInfo>, String>,
    ) {
        if revision != self.reup.voice_revision {
            return;
        }
        self.reup.voice_request = None;
        match result {
            Ok(v) => self.reup.voices = v,
            Err(e) => self.report_error(e),
        }
    }
    pub(super) fn reup_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if let Some(action) = self.reup.pending.remove(id) {
            if let Pending::Metadata(action) = action {
                if self.reup.metadata_latest.get(&action).map(String::as_str) != Some(id) {
                    return;
                }
                self.reup.metadata_latest.remove(&action);
                if let Ok(value) = result {
                    match action {
                        ReupAction::Fonts => {
                            match serde_json::from_value::<Vec<String>>(value.clone()) {
                                Ok(fonts) => self.reup.fonts = fonts,
                                Err(e) => self.report_error(e.to_string()),
                            }
                        }
                        ReupAction::Library => match serde_json::from_value(value.clone()) {
                            Ok(rows) => self.reup.library = rows,
                            Err(e) => self.report_error(e.to_string()),
                        },
                        ReupAction::Projects => {
                            self.reup.projects = value.as_array().cloned().unwrap_or_default()
                        }
                        ReupAction::OpenProject => {
                            if let Some(source) = value["source"].as_str() {
                                self.reup.sources = source.into();
                                self.reup.selected_source = 0;
                            }
                            if let Some(profile) = value.get("profile").filter(|v| !v.is_null()) {
                                match serde_json::from_value(profile.clone()) {
                                    Ok(p) => self.reup.profile = p,
                                    Err(e) => self.report_error(e.to_string()),
                                }
                            }
                            if let Some(folder) = value["folder"].as_str() {
                                self.reup.output = folder.into();
                            }
                            self.reup.script_on_export = false;
                            self.toast = Some(("Đã mở dự án Reup.".into(), Instant::now()));
                        }
                        ReupAction::SaveProject => {
                            self.toast =
                                Some(("Đã lưu hồ sơ vào dự án Reup.".into(), Instant::now()))
                        }
                        ReupAction::Info => match serde_json::from_value::<
                            supermooo_media::probe::MediaInfo,
                        >(value.clone())
                        {
                            Ok(info) => {
                                self.reup.at =
                                    self.reup.at.min((info.duration_seconds - 0.1).max(0.0));
                                self.reup.info = Some(info);
                            }
                            Err(e) => self.report_error(e.to_string()),
                        },
                        _ => {}
                    }
                }
                return;
            }
            if let Ok(value) = result {
                match action {
                    Pending::Frame | Pending::Preview => {
                        if let Some(path) = value["path"].as_str()
                            && let Err(e) =
                                self.reup.preview.open(&self.backend.paths, Path::new(path))
                        {
                            self.report_error(e.to_string());
                        }
                    }
                    Pending::Voice { offset, append } => {
                        if let Some(path) = value["path"].as_str() {
                            self.reup.profile.audio.voiceover_path = Some(path.into());
                            self.reup.profile.audio.voiceover_offset = offset;
                            let mut document = if append {
                                self.reup
                                    .profile
                                    .subtitles
                                    .as_ref()
                                    .map(|s| s.document.clone())
                                    .unwrap_or_default()
                            } else {
                                Document::default()
                            };
                            if let Some(cues) = value["cues"].as_array() {
                                for c in cues {
                                    if let (Some(start), Some(end), Some(text)) =
                                        (c["start"].as_f64(), c["end"].as_f64(), c["text"].as_str())
                                    {
                                        document.cues.push(Cue {
                                            index: document.cues.len() + 1,
                                            start: start + offset,
                                            end: end + offset,
                                            text: text.into(),
                                            ..Default::default()
                                        });
                                    }
                                }
                            }
                            let style = self
                                .reup
                                .profile
                                .subtitles
                                .as_ref()
                                .map(|s| s.style.clone())
                                .unwrap_or(Style {
                                    position_y: Some(82.0),
                                    bold: true,
                                    ..Default::default()
                                });
                            self.reup.profile.subtitles = Some(SubtitleBurn {
                                document,
                                style,
                                time_base: "Output".into(),
                            });
                            self.reup.script_on_export = false;
                            self.toast = Some((
                                "Đã gắn giọng đọc và phụ đề vào hồ sơ Reup.".into(),
                                Instant::now(),
                            ));
                        }
                    }
                    Pending::Metadata(_) => {}
                }
            }
            return;
        }
        if self.reup.jobs.remove(id)
            && let Ok(v) = result
        {
            if let Some(path) = v["path"].as_str() {
                self.reup.outputs.push(path.into());
            }
            if let Some(w) = v["warnings"].as_array() {
                self.reup
                    .warnings
                    .extend(w.iter().filter_map(Value::as_str).map(str::to_owned));
            }
        }
    }
    fn reup_preview(&mut self, frame: bool) {
        let action = if frame {
            ReupAction::Frame
        } else {
            ReupAction::Preview
        };
        let result = platform::new_id().and_then(|id| {
            let output = self
                .backend
                .paths
                .cache(if frame { "frames" } else { "preview" })
                .join(format!("reup-{id}.{}", if frame { "png" } else { "mp4" }));
            self.backend.submit_reup_operation(
                &self.runtime,
                ReupCommand {
                    action,
                    request: self.reup.request(self.reup.source()),
                    output_path: output,
                    at: self.reup.at,
                    seconds: 6.0,
                    ..Default::default()
                },
                self.events.clone(),
            )
        });
        match result {
            Ok(id) => {
                self.reup.pending.insert(
                    id.clone(),
                    if frame {
                        Pending::Frame
                    } else {
                        Pending::Preview
                    },
                );
                self.active_job = Some(id);
            }
            Err(e) => self.report_error(e.to_string()),
        }
    }
    fn reup_voice(&mut self) {
        let result = platform::new_id().and_then(|id| {
            self.backend.submit_tts(
                &self.runtime,
                TtsCommand {
                    action: TtsAction::Studio,
                    studio_request: Some(StudioRequest {
                        text: self.reup.script.clone(),
                        voice_id: self.reup.voice.clone(),
                        language: Some(self.reup.language.clone()),
                        speed: self.reup.speed,
                        pitch_semitones: self.reup.pitch,
                        output_path: self
                            .backend
                            .paths
                            .cache("voiceover")
                            .join(format!("reup-{id}.wav")),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                "S06",
                self.events.clone(),
            )
        });
        match result {
            Ok(id) => {
                self.reup.pending.insert(
                    id.clone(),
                    Pending::Voice {
                        offset: self.reup.profile.audio.voiceover_offset,
                        append: self.reup.append,
                    },
                );
                self.active_job = Some(id);
                self.toast = Some(("Đã xếp hàng tạo giọng đọc.".into(), Instant::now()));
            }
            Err(e) => self.report_error(e.to_string()),
        }
    }
    fn reup_export(&mut self, batch: bool) {
        let result = (|| -> AppResult<Vec<ReupRequest>> {
            let sources = if batch {
                expand_sources(&self.reup.sources)?
            } else {
                vec![self.reup.source()]
            };
            if self.reup.script_on_export && self.reup.script.trim().is_empty() {
                return Err("Nhập kịch bản cần đọc hoặc bỏ lựa chọn tạo giọng lúc xuất.".into());
            }
            let requests = sources
                .into_iter()
                .map(|s| self.reup.request(s))
                .collect::<Vec<_>>();
            for request in &requests {
                supermooo_workflows::reup::validate(request)?;
            }
            Ok(requests)
        })();
        match result {
            Ok(requests) => {
                let mut ids = Vec::new();
                for request in requests {
                    match self.backend.submit_reup(
                        &self.runtime,
                        request,
                        "S06",
                        self.events.clone(),
                    ) {
                        Ok(id) => ids.push(id),
                        Err(e) => {
                            for id in ids {
                                self.backend.cancel(&id);
                            }
                            self.report_error(e.to_string());
                            return;
                        }
                    }
                }
                let count = ids.len();
                self.reup.jobs.extend(ids);
                self.toast = Some((format!("Đã xếp hàng {count} video Reup."), Instant::now()));
            }
            Err(e) => self.report_error(e.to_string()),
        }
    }
    fn reup_load_subtitles(&mut self) -> AppResult<()> {
        if let Some(path) = platform::pick_subtitle_file(false, false)? {
            if std::fs::metadata(&path)?.len() > 4_194_304 {
                return Err("Phụ đề vượt giới hạn 4 MB.".into());
            }
            let entries = subtitles::read(&path)?;
            subtitles::validate(&entries, None)?;
            let style = self
                .reup
                .profile
                .subtitles
                .as_ref()
                .map(|s| s.style.clone())
                .unwrap_or_default();
            self.reup.profile.subtitles = Some(SubtitleBurn {
                document: Document {
                    cues: entries
                        .into_iter()
                        .enumerate()
                        .map(|(i, e)| Cue {
                            index: i + 1,
                            start: e.start,
                            end: e.end,
                            text: e.text,
                            words: e.words.map(|words| {
                                words
                                    .into_iter()
                                    .map(|w| supermooo_media::subtitles::Word {
                                        text: w.text,
                                        start: w.start,
                                        end: w.end,
                                    })
                                    .collect()
                            }),
                            ..Default::default()
                        })
                        .collect(),
                },
                style,
                time_base: "Source".into(),
            });
        }
        Ok(())
    }
    pub(super) fn reup_studio_panel(&mut self, ui: &mut egui::Ui) {
        if !self.reup.loaded {
            self.reup.loaded = true;
            match reup::preset("tiktok") {
                Ok(p) => self.reup.profile = p,
                Err(e) => self.report_error(e.to_string()),
            }
            match self.backend.settings.get("ui.s06") {
                Ok(v) => {
                    let text = |k| field(&v, k).and_then(Value::as_str);
                    if let Some(id) = text("PresetId")
                        && let Ok(p) = reup::preset(id)
                    {
                        self.reup.profile = p;
                    }
                    if let Some(value) = field(&v, "RustProfile") {
                        match serde_json::from_value::<ReupEffectProfile>(value.clone()) {
                            Ok(p) if p.validate().is_ok() => self.reup.profile = p,
                            _ => self.report_error(
                                "Hồ sơ Reup đã lưu không hợp lệ; đã dùng mẫu mặc định.".into(),
                            ),
                        }
                    } else {
                        if let Some(t) = text("Aspect") {
                            self.reup.profile.canvas.aspect = t.into();
                        }
                        if let Some(t) = text("Fit") {
                            self.reup.profile.canvas.fit = t.into();
                        }
                        if let Some(h) = field(&v, "Height")
                            .and_then(Value::as_i64)
                            .filter(|h| (360..=2160).contains(h))
                        {
                            self.reup.profile.output.height = h as i32;
                        }
                        if let Some(f) = field(&v, "Fps")
                            .and_then(Value::as_i64)
                            .filter(|f| (1..=120).contains(f))
                        {
                            self.reup.profile.output.fps = f as i32;
                        }
                        if let Some(e) = field(&v, "Export").filter(|e| !e.is_null()) {
                            self.reup.profile.output.export =
                                serde_json::from_value(e.clone()).ok();
                        }
                    }
                    if let Some(t) = text("Language") {
                        self.reup.language = t.into();
                    }
                    if let Some(t) = text("VoiceId") {
                        self.reup.voice = t.into();
                    }
                    if let Some(t) = text("OutputFolder") {
                        self.reup.output = t.into();
                    }
                    self.reup.burn_subtitles = field(&v, "RustBurnSubtitles")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                }
                Err(e) => self.report_error(e.to_string()),
            }
            self.reup.saved = Some(self.reup.preferences());
            self.reup_load_voices();
            self.reup_metadata(ReupAction::Fonts);
            self.reup_metadata(ReupAction::Library);
            self.reup_metadata(ReupAction::Projects);
        }
        let source = self.reup.source();
        if self.reup.info_source != source {
            self.reup.info_source = source.clone();
            self.reup.info = None;
            if Path::new(&source).is_file() {
                self.reup_metadata(ReupAction::Info);
            }
        }
        ui.heading("Reup Studio");
        let busy = self.reup.busy();
        let mut preview = None;
        let mut export = None;
        let mut voice = false;
        let mut load_sub = false;
        let mut reload_voices = false;
        let mut metadata = None;
        let mut extract = false;
        let mut timeline = false;
        ui.add_enabled_ui(!busy, |ui| {
            ui.collapsing("Dự án Reup đã lưu", |ui| {
                let projects = self
                    .reup
                    .projects
                    .iter()
                    .filter_map(|p| Some((p["folder"].as_str()?, p["name"].as_str()?)))
                    .collect::<Vec<_>>();
                select(
                    ui,
                    "reup-project",
                    &mut self.reup.project,
                    &projects,
                    &mut self.reup.filters[17],
                );
                ui.horizontal(|ui| {
                    if ui.button("Tải danh sách dự án").clicked() {
                        metadata = Some(ReupAction::Projects);
                    }
                    if ui
                        .add_enabled(!self.reup.project.is_empty(), egui::Button::new("Mở dự án"))
                        .clicked()
                    {
                        metadata = Some(ReupAction::OpenProject);
                    }
                    if ui
                        .add_enabled(
                            !self.reup.project.is_empty(),
                            egui::Button::new("Lưu hồ sơ vào dự án"),
                        )
                        .clicked()
                    {
                        metadata = Some(ReupAction::SaveProject);
                    }
                });
            });
            ui.collapsing("Video đã tải", |ui| {
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.reup.library_filter);
                    if ui.button("Lọc / tải lại").clicked() {
                        metadata = Some(ReupAction::Library);
                    }
                });
                egui::ScrollArea::vertical()
                    .id_salt("reup-library")
                    .max_height(180.0)
                    .show(ui, |ui| {
                        for row in &self.reup.library {
                            let mut checked = self.reup.library_selected.contains(&row.path);
                            let name = Path::new(&row.path)
                                .file_stem()
                                .unwrap_or_default()
                                .to_string_lossy();
                            if ui
                                .checkbox(&mut checked, name.as_ref())
                                .on_hover_text(row.source_url.as_deref().unwrap_or(&row.path))
                                .changed()
                            {
                                if checked {
                                    self.reup.library_selected.insert(row.path.clone());
                                } else {
                                    self.reup.library_selected.remove(&row.path);
                                }
                            }
                        }
                    });
                if ui.button("Thêm video đã chọn").clicked() {
                    let paths = self
                        .reup
                        .library
                        .iter()
                        .filter(|r| self.reup.library_selected.contains(&r.path))
                        .map(|r| PathBuf::from(&r.path))
                        .collect::<Vec<_>>();
                    if paths.is_empty() {
                        self.report_error("Chọn ít nhất một video đã tải.".into());
                    } else {
                        self.reup_add_sources(paths);
                    }
                }
            });
            ui.label("Nguồn video / liên kết (mỗi dòng một nguồn; xuất hàng loạt nhận cả thư mục)");
            ui.add(
                egui::TextEdit::multiline(&mut self.reup.sources)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal(|ui| {
                if ui.button("Thêm video…").clicked() {
                    match platform::pick_movie_files() {
                        Ok(paths) => {
                            if !paths.is_empty() {
                                self.reup_add_sources(paths)
                            }
                        }
                        Err(e) => self.report_error(e.to_string()),
                    }
                }
                if ui.button("Thêm thư mục…").clicked() {
                    match platform::pick_folder("Chọn thư mục video") {
                        Ok(Some(p)) => self.reup_add_sources(vec![p]),
                        Ok(None) => {}
                        Err(e) => self.report_error(e.to_string()),
                    }
                }
            });
            let rows = self
                .reup
                .sources
                .lines()
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>();
            let max = rows.len().saturating_sub(1);
            self.reup.selected_source = self.reup.selected_source.min(max);
            ui.horizontal(|ui| {
                ui.label("Nguồn đang chọn (từ 1)");
                let mut selected = self.reup.selected_source + 1;
                ui.add(egui::DragValue::new(&mut selected).range(1..=max + 1));
                self.reup.selected_source = selected - 1;
                ui.label(
                    rows.get(self.reup.selected_source)
                        .copied()
                        .unwrap_or("Chưa chọn"),
                );
            });
            let presets = match reup::presets() {
                Ok(p) => p
                    .iter()
                    .map(|p| (p.id.as_str(), p.name.as_str()))
                    .collect::<Vec<_>>(),
                Err(_) => Vec::new(),
            };
            ui.horizontal(|ui| {
                if ui.button("Bỏ nguồn đang chọn").clicked() {
                    let mut sources = self
                        .reup
                        .sources
                        .lines()
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned)
                        .collect::<Vec<_>>();
                    if self.reup.selected_source < sources.len() {
                        sources.remove(self.reup.selected_source);
                        self.reup.sources = sources.join("\n");
                        self.reup.selected_source = self
                            .reup
                            .selected_source
                            .min(sources.len().saturating_sub(1));
                    }
                }
                if ui
                    .add_enabled(
                        Path::new(&self.reup.source()).is_file(),
                        egui::Button::new("Tách MP3"),
                    )
                    .clicked()
                {
                    extract = true;
                }
                if ui
                    .add_enabled(
                        Path::new(&self.reup.source()).is_file(),
                        egui::Button::new("Chuyển sang Timeline"),
                    )
                    .clicked()
                {
                    timeline = true;
                }
            });
            if let Some(info) = &self.reup.info {
                let (w, h) = info.display_size();
                ui.label(format!(
                    "{w}×{h} · {:.2} giây · {}",
                    info.duration_seconds,
                    info.video
                        .as_ref()
                        .map(|v| format!("{:.2} fps", v.fps))
                        .unwrap_or_default()
                ));
            }
            let mut preset = self.reup.profile.preset_id.clone();
            ui.horizontal(|ui| {
                ui.label("Mẫu Reup");
                select(
                    ui,
                    "reup-preset",
                    &mut preset,
                    &presets,
                    &mut self.reup.filters[0],
                );
                if ui.button("Nạp lại mẫu").clicked() {
                    match reup::apply_preset(&preset, &self.reup.profile) {
                        Ok(p) => self.reup.profile = p,
                        Err(e) => self.report_error(e.to_string()),
                    }
                }
            });
            if preset != self.reup.profile.preset_id {
                match reup::apply_preset(&preset, &self.reup.profile) {
                    Ok(p) => self.reup.profile = p,
                    Err(e) => self.report_error(e.to_string()),
                }
            }
            ui.collapsing("Khung hình & hiệu ứng", |ui| {
                let p = &mut self.reup.profile;
                ui.horizontal(|ui| {
                    ui.label("Tỉ lệ");
                    select(
                        ui,
                        "reup-aspect",
                        &mut p.canvas.aspect,
                        &[
                            ("Original", "Gốc"),
                            ("9:16", "9:16"),
                            ("16:9", "16:9"),
                            ("1:1", "1:1"),
                            ("4:5", "4:5"),
                            ("3:4", "3:4"),
                        ],
                        &mut self.reup.filters[1],
                    );
                    select(
                        ui,
                        "reup-fit",
                        &mut p.canvas.fit,
                        &[("Contain", "Vừa khung"), ("Cover", "Lấp khung")],
                        &mut self.reup.filters[2],
                    );
                    ui.checkbox(&mut p.canvas.blur_background, "Nền mờ");
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut p.video.flip_h, "Lật ngang");
                    ui.label("Cắt từ (giây)");
                    let mut start = p.video.trim_start.unwrap_or(0.0);
                    if ui
                        .add(
                            egui::DragValue::new(&mut start)
                                .range(0.0..=14400.0)
                                .speed(0.1),
                        )
                        .changed()
                    {
                        p.video.trim_start = (start > 0.0).then_some(start);
                    }
                    let mut end = p.video.trim_end.is_some();
                    if ui.checkbox(&mut end, "Đến").changed() {
                        p.video.trim_end = end.then_some(start + 10.0);
                    }
                    if let Some(end) = &mut p.video.trim_end {
                        ui.add(egui::DragValue::new(end).range(0.1..=14400.0).speed(0.1));
                    }
                });
                for (value, min, max, label) in [
                    (&mut p.video.speed, 0.5, 2.0, "Tốc độ"),
                    (&mut p.video.zoom_percent, 100.0, 115.0, "Thu phóng (%)"),
                    (&mut p.video.brightness, -1.0, 1.0, "Độ sáng"),
                    (&mut p.video.contrast, 0.0, 3.0, "Tương phản"),
                    (&mut p.video.saturation, 0.0, 3.0, "Bão hoà"),
                ] {
                    ui.add(egui::Slider::new(value, min..=max).text(label));
                }
                let mut logo = p.logo.is_some();
                if ui.checkbox(&mut logo, "Chèn logo").changed() {
                    p.logo = logo.then(LogoOptions::default);
                }
                if let Some(l) = &mut p.logo {
                    let mut logo_path = Some(l.path.clone());
                    optional_path(ui, "Logo", &mut logo_path);
                    l.path = logo_path.unwrap_or_default();
                    select(
                        ui,
                        "reup-logo",
                        &mut l.position,
                        &[
                            ("TL", "Trên trái"),
                            ("TR", "Trên phải"),
                            ("BL", "Dưới trái"),
                            ("BR", "Dưới phải"),
                            ("Center", "Giữa"),
                        ],
                        &mut self.reup.filters[3],
                    );
                    ui.add(egui::Slider::new(&mut l.opacity, 0.0..=1.0).text("Độ đậm logo"));
                    ui.add(
                        egui::Slider::new(&mut l.max_width_percent, 5.0..=50.0)
                            .text("Rộng logo (%)"),
                    );
                }
            });
            ui.collapsing("Âm thanh & tách giọng gốc", |ui| {
                let a = &mut self.reup.profile.audio;
                ui.checkbox(&mut a.mute_original, "Tắt tiếng gốc");
                ui.add(egui::Slider::new(&mut a.original_volume, 0.0..=4.0).text("Âm lượng gốc"));
                ui.checkbox(&mut a.separate_vocals, "Tách giọng gốc");
                select(
                    ui,
                    "reup-separate",
                    &mut a.separation_quality,
                    &[
                        ("roformer", "Chất lượng cao (RoFormer)"),
                        ("mdx", "Nhanh (MDX Voc_FT)"),
                    ],
                    &mut self.reup.filters[4],
                );
                ui.checkbox(&mut a.smart_ducking, "Tự hạ nền khi có giọng đọc");
                select(
                    ui,
                    "reup-denoise",
                    &mut a.denoise,
                    &[("Off", "Giữ nguyên"), ("Fast", "Khử nhiễu nhanh")],
                    &mut self.reup.filters[5],
                );
                let effects = supermooo_media::effects::presets()
                    .map(|v| {
                        v.iter()
                            .map(|e| (e.id.as_str(), e.name.as_str()))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let mut effect = a.voice_effect.clone().unwrap_or("None".into());
                if select(
                    ui,
                    "reup-effect",
                    &mut effect,
                    &effects,
                    &mut self.reup.filters[6],
                ) {
                    a.voice_effect = Some(effect);
                }
                ui.add(
                    egui::Slider::new(&mut a.pitch_semitones, -6.0..=6.0).text("Cao độ tiếng gốc"),
                );
                optional_path(ui, "File lời đọc", &mut a.voiceover_path);
                ui.add(
                    egui::DragValue::new(&mut a.voiceover_offset)
                        .range(-14400.0..=14400.0)
                        .speed(0.1)
                        .prefix("Lệch lời đọc (giây): "),
                );
                ui.add(
                    egui::Slider::new(&mut a.voiceover_volume, 0.0..=4.0).text("Âm lượng lời đọc"),
                );
                optional_path(ui, "Nhạc nền", &mut a.bgm_path);
                ui.add(egui::Slider::new(&mut a.bgm_volume, 0.0..=1.0).text("Âm lượng nhạc"));
                ui.checkbox(&mut a.bgm_loop, "Lặp nhạc");
            });
            ui.collapsing("Giọng đọc kịch bản", |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.reup.script)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY),
                );
                ui.horizontal(|ui| {
                    ui.label("Ngôn ngữ");
                    reload_voices = select(
                        ui,
                        "reup-language",
                        &mut self.reup.language,
                        supermooo_core::languages::ALL,
                        &mut self.reup.filters[7],
                    );
                    if ui.button("Tải giọng").clicked() {
                        reload_voices = true;
                    }
                });
                let voices = self
                    .reup
                    .voices
                    .iter()
                    .map(|v| (v.id.as_str(), v.name.as_str()))
                    .collect::<Vec<_>>();
                select(
                    ui,
                    "reup-voice",
                    &mut self.reup.voice,
                    &voices,
                    &mut self.reup.filters[8],
                );
                ui.add(egui::Slider::new(&mut self.reup.speed, 0.5..=2.0).text("Tốc độ đọc"));
                ui.add(egui::Slider::new(&mut self.reup.pitch, -12.0..=12.0).text("Cao độ đọc"));
                ui.checkbox(
                    &mut self.reup.append,
                    "Nối phụ đề tự sinh vào phụ đề hiện có",
                );
                ui.checkbox(
                    &mut self.reup.script_on_export,
                    "Tạo giọng từ kịch bản khi xuất",
                );
                if ui
                    .add_enabled(
                        !self.reup.script.trim().is_empty(),
                        egui::Button::new("Tạo giọng từ kịch bản"),
                    )
                    .clicked()
                {
                    voice = true;
                }
            });
            ui.collapsing("Phụ đề", |ui| {
                ui.checkbox(&mut self.reup.burn_subtitles, "Ép cứng phụ đề");
                ui.horizontal(|ui| {
                    if ui.button("Nạp phụ đề…").clicked() {
                        load_sub = true;
                    }
                    if ui.button("Bỏ phụ đề khỏi hồ sơ").clicked() {
                        self.reup.profile.subtitles = None;
                    }
                });
                if let Some(s) = &mut self.reup.profile.subtitles {
                    let styles = supermooo_media::subtitles::presets().unwrap_or_default();
                    let choices = styles
                        .iter()
                        .map(|s| (s.id.as_str(), s.name.as_str()))
                        .collect::<Vec<_>>();
                    if select(
                        ui,
                        "reup-subtitle-style",
                        &mut self.reup.style_id,
                        &choices,
                        &mut self.reup.filters[16],
                    ) && let Some(p) = styles.iter().find(|s| s.id == self.reup.style_id)
                    {
                        s.style = p.style.clone();
                    }
                    select(
                        ui,
                        "reup-timebase",
                        &mut s.time_base,
                        &[("Source", "Theo nguồn"), ("Output", "Theo video xuất")],
                        &mut self.reup.filters[9],
                    );
                    ui.horizontal(|ui| {
                        ui.label("Font");
                        let current = s.style.font_name.clone();
                        let mut fonts = self
                            .reup
                            .fonts
                            .iter()
                            .map(|s| (s.as_str(), s.as_str()))
                            .collect::<Vec<_>>();
                        if !fonts.iter().any(|(f, _)| *f == current) {
                            fonts.push((&current, &current));
                        }
                        select(
                            ui,
                            "reup-subtitle-font",
                            &mut s.style.font_name,
                            &fonts,
                            &mut self.reup.filters[15],
                        );
                        ui.add(egui::DragValue::new(&mut s.style.font_size).range(8..=200));
                        ui.checkbox(&mut s.style.bold, "Đậm");
                    });
                    ui.horizontal(|ui| {
                        ui.label("Màu chữ (#RRGGBB)");
                        ui.text_edit_singleline(&mut s.style.primary_color);
                        ui.label("Màu viền");
                        ui.text_edit_singleline(&mut s.style.outline_color);
                        ui.add(
                            egui::DragValue::new(&mut s.style.outline)
                                .range(0..=6)
                                .prefix("Viền: "),
                        );
                        ui.checkbox(&mut s.style.box_background, "Hộp nền");
                    });
                    let mut y = s.style.position_y.unwrap_or(82.0);
                    if ui
                        .add(egui::Slider::new(&mut y, 50.0..=95.0).text("Vị trí dọc (%)"))
                        .changed()
                    {
                        s.style.position_y = Some(y);
                    }
                    let mut remove = None;
                    egui::ScrollArea::vertical()
                        .id_salt("reup-cues")
                        .max_height(230.0)
                        .show(ui, |ui| {
                            for c in &mut s.document.cues {
                                ui.push_id(c.index, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.add(egui::DragValue::new(&mut c.start).speed(0.1));
                                        ui.label("→");
                                        ui.add(egui::DragValue::new(&mut c.end).speed(0.1));
                                        ui.text_edit_singleline(&mut c.text);
                                        if ui.button("Bỏ câu").clicked() {
                                            remove = Some(c.index);
                                        }
                                    });
                                });
                            }
                        });
                    if let Some(index) = remove {
                        s.document.cues.retain(|c| c.index != index);
                    }
                    if ui.button("Thêm câu phụ đề").clicked() {
                        let index = s.document.cues.iter().map(|c| c.index).max().unwrap_or(0) + 1;
                        let start = s.document.cues.last().map_or(0.0, |c| c.end);
                        s.document.cues.push(Cue {
                            index,
                            start,
                            end: start + 2.0,
                            ..Default::default()
                        });
                    }
                } else {
                    ui.label("Chưa có phụ đề.");
                    if ui.button("Tạo phụ đề trống").clicked() {
                        self.reup.profile.subtitles = Some(SubtitleBurn {
                            style: Style {
                                bold: true,
                                position_y: Some(82.0),
                                ..Default::default()
                            },
                            ..Default::default()
                        });
                    }
                }
            });
            ui.collapsing("Đầu ra & intro/outro", |ui| {
                let p = &mut self.reup.profile;
                let export = p.output.export.get_or_insert_with(Default::default);
                ui.label("Xuất cho");
                let changed = select(
                    ui,
                    "reup-export-target",
                    &mut export.target,
                    supermooo_media::export::TARGETS,
                    &mut self.reup.filters[12],
                );
                let quality = select(
                    ui,
                    "reup-export-quality",
                    &mut export.quality,
                    &[
                        ("draft", "Nháp"),
                        ("standard", "Tiêu chuẩn"),
                        ("high", "Cao"),
                        ("4k", "4K"),
                    ],
                    &mut self.reup.filters[13],
                );
                let fit = select(
                    ui,
                    "reup-export-fit",
                    &mut export.fit,
                    &[
                        ("blur", "Nền mờ"),
                        ("crop", "Cắt lấp khung"),
                        ("pad", "Viền đen"),
                    ],
                    &mut self.reup.filters[14],
                );
                if changed || quality || fit {
                    p.canvas.aspect = match export.target.as_str() {
                        "youtube" | "facebook_landscape" => "16:9",
                        "youtube_shorts" | "tiktok" | "facebook_reels" | "instagram_reels" => {
                            "9:16"
                        }
                        "facebook_feed" | "instagram_feed" => "4:5",
                        "facebook_square" => "1:1",
                        _ => "Original",
                    }
                    .into();
                    p.canvas.fit = if export.fit == "crop" {
                        "Cover"
                    } else {
                        "Contain"
                    }
                    .into();
                    p.canvas.blur_background = export.fit == "blur";
                    p.output.height = if export.quality == "draft" {
                        720
                    } else if export.quality == "4k" && export.target == "youtube" {
                        2160
                    } else {
                        1080
                    };
                    p.output.fps = 30;
                    p.output.bitrate_kbps = None;
                }
                ui.horizontal(|ui| {
                    ui.label("Cạnh ngắn (giữ nguyên khi tỉ lệ Gốc)");
                    ui.add(egui::DragValue::new(&mut p.output.height).range(360..=2160));
                    ui.label("FPS");
                    ui.add(egui::DragValue::new(&mut p.output.fps).range(1..=120));
                });
                select(
                    ui,
                    "reup-encoder",
                    &mut p.output.encoder,
                    &[
                        ("auto", "Tự động"),
                        ("x264", "CPU x264"),
                        ("nvenc", "NVIDIA NVENC"),
                        ("qsv", "Intel Quick Sync"),
                        ("amf", "AMD AMF"),
                    ],
                    &mut self.reup.filters[10],
                );
                ui.horizontal(|ui| {
                    ui.label("Preset encoder");
                    ui.text_edit_singleline(&mut p.output.preset);
                    let mut enabled = p.output.bitrate_kbps.is_some();
                    if ui.checkbox(&mut enabled, "Bitrate (kbps)").changed() {
                        p.output.bitrate_kbps = enabled.then_some(4500);
                    }
                    if let Some(b) = &mut p.output.bitrate_kbps {
                        ui.add(egui::DragValue::new(b).range(100..=200_000));
                    }
                });
                ui.checkbox(&mut p.output.strip_metadata, "Xoá metadata");
                select(
                    ui,
                    "reup-long-voice",
                    &mut p.output.when_voice_longer,
                    &[
                        ("FreezeLastFrame", "Giữ khung cuối"),
                        ("LoopVideo", "Lặp video"),
                        ("CutVoice", "Cắt lời đọc theo video"),
                    ],
                    &mut self.reup.filters[11],
                );
                ui.horizontal(|ui| {
                    ui.label("Mẫu tên file");
                    ui.text_edit_singleline(&mut p.output.file_name_template);
                });
                let io = p.intro_outro.get_or_insert_with(IntroOutro::default);
                optional_path(ui, "Intro", &mut io.intro_path);
                optional_path(ui, "Outro", &mut io.outro_path);
            });
            ui.horizontal(|ui| {
                ui.label("Thư mục xuất");
                ui.text_edit_singleline(&mut self.reup.output);
                if ui.button("Chọn thư mục xuất…").clicked() {
                    match platform::pick_folder("Chọn thư mục xuất Reup") {
                        Ok(Some(p)) => self.reup.output = p.to_string_lossy().into_owned(),
                        Ok(None) => {}
                        Err(e) => self.report_error(e.to_string()),
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut self.reup.at)
                        .range(
                            0.0..=self
                                .reup
                                .info
                                .as_ref()
                                .map_or(14400.0, |i| (i.duration_seconds - 0.1).max(0.0)),
                        )
                        .speed(0.1)
                        .prefix("Xem tại (giây): "),
                );
                if ui.button("Chụp khung").clicked() {
                    preview = Some(true);
                }
                if ui.button("Xem đoạn 6 s").clicked() {
                    preview = Some(false);
                }
            });
            ui.horizontal(|ui| {
                if ui.button("Xuất video đang chọn").clicked() {
                    export = Some(false);
                }
                if ui.button("Xuất hàng loạt…").clicked() {
                    self.reup.confirm_batch = true;
                }
            });
        });
        if self.reup.confirm_batch {
            egui::Window::new("Xuất Reup hàng loạt").collapsible(false).resizable(false).show(ui.ctx(),|ui|{ui.label("Dùng chung hồ sơ hiện tại cho mọi nguồn; tạo giọng kịch bản sẽ chạy riêng cho từng video.");ui.horizontal(|ui|{if ui.button("Bắt đầu xuất hàng loạt").clicked(){self.reup.confirm_batch=false;export=Some(true);}
if ui.button("Quay lại").clicked(){self.reup.confirm_batch=false;}});});
        }
        if reload_voices {
            self.reup_load_voices();
        }
        if let Some(action) = metadata {
            self.reup_metadata(action);
        }
        if extract {
            self.reup_extract_audio();
        }
        if timeline {
            let request = self.reup.request(self.reup.source());
            self.timeline_from_reup(request.source.into(), request.profile);
        }
        if load_sub && let Err(e) = self.reup_load_subtitles() {
            self.report_error(e.to_string());
        }
        if let Some(frame) = preview {
            self.reup_preview(frame);
        }
        if voice {
            self.reup_voice();
        }
        if let Some(batch) = export {
            self.reup_export(batch);
        }
        let value = self.reup.preferences();
        if self.reup.saved.as_ref() != Some(&value) {
            self.reup.saved = Some(value.clone());
            if let Err(e) = self.backend.save_screen_preferences(
                &self.runtime,
                "ui.s06",
                value,
                self.events.clone(),
            ) {
                self.report_error(e.to_string());
            }
        }
        for warning in &self.reup.warnings {
            ui.colored_label(egui::Color32::YELLOW, warning);
        }
        for path in self.reup.outputs.clone() {
            ui.horizontal(|ui| {
                ui.label(path.to_string_lossy());
                if ui.button("Mở thành phẩm").clicked()
                    && let Err(e) = platform::open_media_file(&path)
                {
                    self.report_error(e.to_string());
                }
            });
        }
        self.jobs(ui, Some("screen:S06"));
    }
}
fn optional_path(ui: &mut egui::Ui, label: &str, path: &mut Option<PathBuf>) {
    let mut text = path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label(label);
        if ui.text_edit_singleline(&mut text).changed() {
            *path = (!text.trim().is_empty()).then(|| text.trim().into());
        }
        if ui.button(format!("Chọn {label}…")).clicked() {
            match platform::pick_media_file() {
                Ok(Some(p)) => *path = Some(p),
                Ok(None) => {}
                Err(e) => platform::show_error(&e.to_string()),
            }
        }
    });
}
fn expand_sources(text: &str) -> AppResult<Vec<String>> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for line in text
        .lines()
        .map(|s| s.trim().trim_matches('"'))
        .filter(|s| !s.is_empty())
    {
        let p = Path::new(line);
        let mut entries = if p.is_dir() {
            let mut entries = std::fs::read_dir(p)?
                .map(|e| e.map(|e| e.path()))
                .collect::<Result<Vec<_>, _>>()?;
            entries.retain(|p| {
                p.is_file()
                    && p.extension().is_some_and(|e| {
                        [
                            "mp4", "mkv", "mov", "avi", "webm", "flv", "ts", "m4v", "wmv",
                        ]
                        .iter()
                        .any(|s| e.eq_ignore_ascii_case(s))
                    })
            });
            entries.sort();
            entries
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        } else {
            vec![line.into()]
        };
        for source in entries.drain(..) {
            if seen.insert(source.clone()) {
                found.push(source);
            }
            if found.len() > 200 {
                return Err("Tối đa 200 video mỗi lượt xuất hàng loạt.".into());
            }
        }
    }
    if found.is_empty() {
        return Err("Chưa có video nào để xuất.".into());
    }
    Ok(found)
}
