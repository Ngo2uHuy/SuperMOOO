use super::{Instant, NativeApp, egui};
use crate::{
    backend::{TimelineAction, TimelineCommand},
    media_preview::MediaPreview,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::platform;
use supermooo_media::{
    reup::ReupEffectProfile,
    timeline::{Clip, MIN_DURATION, TimelineProject, Track},
};

pub(super) struct TimelineState {
    project: TimelineProject,
    file: String,
    output: String,
    input: String,
    track: Track,
    playhead: f64,
    selected: Option<usize>,
    draft: Option<Clip>,
    job: Option<(String, TimelineAction)>,
    confirm: Option<(TimelineCommand, &'static str)>,
    dirty: bool,
    undo: Vec<TimelineProject>,
    redo: Vec<TimelineProject>,
    preview: MediaPreview,
    result: Option<PathBuf>,
    warnings: Vec<String>,
    export_filters: [String; 3],
    snap: bool,
    drag: Option<ClipDrag>,
    motion_job: Option<String>,
    motion_template: String,
    motion_values: BTreeMap<String, String>,
    motion_duration: f64,
    motion_transparent: bool,
    motion_catalog: Option<Result<Arc<[supermooo_media::motion::MotionTemplate]>, String>>,
    motion_category: String,
    motion_filter: String,
    motion_insert_position: f64,
    motion_preview: bool,
    playing_motion_preview: bool,
}

impl Default for TimelineState {
    fn default() -> Self {
        Self {
            project: TimelineProject::default(),
            file: String::new(),
            output: String::new(),
            input: String::new(),
            track: Track::Video,
            playhead: 0.0,
            selected: None,
            draft: None,
            job: None,
            confirm: None,
            dirty: false,
            undo: Vec::new(),
            redo: Vec::new(),
            preview: MediaPreview::default(),
            result: None,
            warnings: Vec::new(),
            export_filters: Default::default(),
            snap: true,
            drag: None,
            motion_job: None,
            motion_template: String::new(),
            motion_values: Default::default(),
            motion_duration: 4.0,
            motion_transparent: true,
            motion_catalog: None,
            motion_category: String::new(),
            motion_filter: String::new(),
            motion_insert_position: 0.0,
            motion_preview: false,
            playing_motion_preview: false,
        }
    }
}

const TRACKS: [(Track, &str); 5] = [
    (Track::Video, "Video"),
    (Track::Voiceover, "Lời đọc"),
    (Track::Music, "Nhạc nền"),
    (Track::Subtitle, "Phụ đề"),
    (Track::Overlay, "Lớp phủ"),
];
fn track_name(track: Track) -> &'static str {
    TRACKS[usize::from(u8::from(track))].1
}

impl NativeApp {
    pub(super) fn timeline_visible(&mut self, visible: bool) {
        if let Err(error) = self.timeline.preview.visible(visible) {
            self.report_error(error.to_string());
        }
    }

    pub(super) fn timeline_preview_closed(&self) -> bool {
        self.timeline.preview.is_closed()
    }
    pub(super) fn timeline_close_preview(&mut self) -> bool {
        self.timeline.preview.shutdown();
        self.timeline.preview.is_closed()
    }
    pub(super) fn timeline_dirty(&self) -> bool {
        self.timeline.dirty
    }

    pub(super) fn timeline_from_reup(&mut self, path: PathBuf, profile: ReupEffectProfile) {
        self.timeline_replace(
            TimelineCommand {
                action: TimelineAction::FromReup,
                inputs: vec![path],
                reup: Some(Box::new(profile)),
                ..Default::default()
            },
            "S06",
        );
    }
    pub(super) fn timeline_from_review(
        &mut self,
        path: PathBuf,
        options: supermooo_workflows::review::ReviewOptions,
        scenes: Vec<supermooo_workflows::storyboard::ReviewScene>,
    ) {
        self.timeline_replace(
            TimelineCommand {
                action: TimelineAction::FromReview,
                inputs: vec![path],
                review: Some(Box::new(options)),
                scenes,
                ..Default::default()
            },
            "S04",
        );
    }

    fn timeline_replace(&mut self, command: TimelineCommand, owner: &'static str) {
        if self.timeline.dirty {
            self.timeline.confirm = Some((command, owner));
        } else {
            self.timeline_submit(command, owner);
        }
    }

    fn timeline_submit(&mut self, command: TimelineCommand, owner: &'static str) {
        if self.timeline.job.is_some() || self.timeline.motion_job.is_some() {
            self.report_error("Đang xử lý một tác vụ Timeline.".into());
            return;
        }
        let action = command.action;
        match self
            .backend
            .submit_timeline(&self.runtime, command, owner, self.events.clone())
        {
            Ok(id) => self.timeline.job = Some((id, action)),
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn timeline_confirm(&mut self, ctx: &egui::Context) {
        if self.timeline.confirm.is_none() {
            return;
        }
        let mut go = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::new("timeline-confirm")).show(ctx, |ui| {
            ui.label("Dự án Timeline có thay đổi chưa lưu.");
            ui.horizontal(|ui| {
                go = ui.button("Bỏ thay đổi và mở dự án").clicked();
                cancel = ui.button("Quay lại").clicked();
            });
        });
        if go && let Some((command, owner)) = self.timeline.confirm.take() {
            self.timeline_submit(command, owner);
        }
        if cancel {
            self.timeline.confirm = None;
        }
    }

    pub(super) fn timeline_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if !self.timeline.job.as_ref().is_some_and(|(job, _)| job == id) {
            return;
        }
        let (_, action) = self.timeline.job.take().unwrap();
        let Ok(value) = result else {
            return;
        };
        let path = value["path"].as_str().map(PathBuf::from);
        match action {
            TimelineAction::Load
            | TimelineAction::Import
            | TimelineAction::FromReup
            | TimelineAction::FromReview => {
                match serde_json::from_value::<TimelineProject>(value["project"].clone()) {
                    Ok(project) => {
                        let previous = std::mem::replace(&mut self.timeline.project, project);
                        if action == TimelineAction::Import {
                            self.timeline_push_undo(previous);
                        } else {
                            self.timeline.undo.clear();
                            self.timeline.redo.clear();
                        }
                        self.timeline.selected = None;
                        self.timeline.draft = None;
                        if action != TimelineAction::Import {
                            self.timeline.playhead = 0.0;
                        }
                        self.timeline_changed();
                        if action == TimelineAction::Load {
                            self.timeline.dirty = false;
                            if let Some(path) = path {
                                self.timeline.file = path.to_string_lossy().into_owned();
                            }
                        }
                        if matches!(
                            action,
                            TimelineAction::FromReup | TimelineAction::FromReview
                        ) {
                            self.timeline.file.clear();
                            self.selected = "S17";
                            let message = if action == TimelineAction::FromReview {
                                "Đã chuyển cảnh và phụ đề. Lời bình nằm trong ghi chú clip."
                            } else {
                                "Đã chuyển video, mốc cắt, audio và phụ đề sang Timeline."
                            };
                            self.toast = Some((message.into(), Instant::now()));
                        }
                    }
                    Err(e) => self.report_error(e.to_string()),
                }
            }
            TimelineAction::Save => {
                self.timeline.dirty = false;
                if let Some(path) = path {
                    self.timeline.file = path.to_string_lossy().into_owned();
                }
                self.toast = Some(("Đã lưu dự án Timeline.".into(), Instant::now()));
            }
            TimelineAction::Preview => {
                self.timeline.playing_motion_preview = false;
                if let Some(path) = path
                    && let Err(e) = self.timeline.preview.open(&self.backend.paths, &path)
                {
                    self.report_error(e.to_string());
                }
            }
            TimelineAction::Render => {
                self.timeline.result = path;
                self.timeline.warnings = value["warnings"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
            }
        }
    }
    pub(super) fn motion_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if self.timeline.motion_job.as_deref() != Some(id) {
            return;
        }
        self.timeline.motion_job = None;
        let preview = std::mem::take(&mut self.timeline.motion_preview);
        let Ok(value) = result else {
            return;
        };
        if let Some(path) = value["path"].as_str() {
            if preview {
                if let Err(error) = self
                    .timeline
                    .preview
                    .open(&self.backend.paths, Path::new(path))
                {
                    self.report_error(error.to_string());
                } else {
                    self.timeline.playing_motion_preview = true;
                    self.toast = Some((
                        "Đã dựng xong bản xem trước HyperFrames.".into(),
                        Instant::now(),
                    ));
                }
                return;
            }
            let track = motion_track(self.timeline.motion_transparent);
            let position = self.timeline.motion_insert_position;
            self.timeline_add_files_at(vec![PathBuf::from(path)], track, position);
        }
    }

    fn timeline_changed(&mut self) {
        self.timeline.dirty = true;
        self.timeline.playing_motion_preview = false;
        let source = match self.timeline.project.clips.as_slice() {
            [clip]
                if clip.track == Track::Video
                    && clip.in_point == 0.0
                    && !clip.muted
                    && clip.volume == 1.0
                    && (clip.out_point - clip.source_duration).abs() < 0.001
                    && clip.path.is_file() =>
            {
                Some(clip.path.as_path())
            }
            _ => None,
        };
        if let Some(source) = source {
            if self.timeline.preview.source_path() != Some(source)
                && let Err(e) = self.timeline.preview.open(&self.backend.paths, source)
            {
                self.report_error(e.to_string());
            }
        } else if let Err(e) = self.timeline.preview.clear() {
            self.report_error(e.to_string());
        }
    }

    fn timeline_push_undo(&mut self, previous: TimelineProject) {
        if self.timeline.undo.len() == 32 {
            self.timeline.undo.remove(0);
        }
        self.timeline.undo.push(previous);
        self.timeline.redo.clear();
    }

    fn timeline_history(&mut self, redo: bool) {
        let target = if redo {
            self.timeline.redo.pop()
        } else {
            self.timeline.undo.pop()
        };
        let Some(project) = target else {
            return;
        };
        let previous = std::mem::replace(&mut self.timeline.project, project);
        if redo {
            self.timeline.undo.push(previous);
        } else {
            self.timeline.redo.push(previous);
        }
        self.timeline.selected = None;
        self.timeline.draft = None;
        self.timeline_changed();
    }

    pub(super) fn timeline_preview_panel(&mut self, ctx: &egui::Context) {
        if !self.timeline.preview.has_source() {
            return;
        }
        let occluded = self.show_help
            || self.confirm_exit
            || !self.errors.is_empty()
            || self.confirm_retry.is_some()
            || self.confirm_restart.is_some()
            || self.timeline.confirm.is_some();
        let panel = egui::SidePanel::right("timeline-preview")
            .default_width(400.0)
            .min_width(280.0)
            .resizable(true);
        let error = panel
            .show(ctx, |ui| self.timeline.preview.show(ui, occluded))
            .inner;
        if let Some(error) = error {
            self.report_error(error);
        }
    }

    pub(super) fn timeline_panel(&mut self, ui: &mut egui::Ui) {
        let busy = self.timeline.job.is_some() || self.timeline.motion_job.is_some();
        let mut load = false;
        let mut save = false;
        let mut import = None;
        let mut render = None;
        let mut changed = false;
        let mut edit = None;
        let mut history = None;
        let mut new_subtitle = false;
        let mut seek = false;
        let mut motion_request = None;
        let mut motion_error = None;
        let state = &mut self.timeline;
        if !state.playing_motion_preview
            && let Some(position) = state.preview.position()
        {
            state.playhead = position;
        }
        let previous_config = (
            state.project.name.clone(),
            state.project.aspect.clone(),
            state.project.height,
            state.project.fps,
            state.project.export.clone(),
        );
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                ui.label("Dự án .aivtimeline");
                ui.text_edit_singleline(&mut state.file);
                load = ui.button("Mở").clicked();
                save = ui.button("Lưu").clicked();
                if ui
                    .add_enabled(!state.undo.is_empty(), egui::Button::new("Hoàn tác"))
                    .clicked()
                {
                    history = Some(false);
                }
                if ui
                    .add_enabled(!state.redo.is_empty(), egui::Button::new("Làm lại"))
                    .clicked()
                {
                    history = Some(true);
                }
            });
            changed |= ui.text_edit_singleline(&mut state.project.name).changed();
            ui.horizontal_wrapped(|ui| {
                ui.label("Tỉ lệ");
                egui::ComboBox::from_id_salt("timeline-aspect")
                    .selected_text(&state.project.aspect)
                    .show_ui(ui, |ui| {
                        for ratio in ["16:9", "9:16", "1:1", "4:5", "Original"] {
                            changed |= ui
                                .selectable_value(&mut state.project.aspect, ratio.into(), ratio)
                                .changed();
                        }
                    });
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut state.project.height)
                            .range(144..=2160)
                            .suffix("p"),
                    )
                    .changed();
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut state.project.fps)
                            .range(1..=60)
                            .suffix(" fps"),
                    )
                    .changed();
                ui.label(format!(
                    "Tổng thời lượng {:.2} giây",
                    state.project.duration()
                ));
            });
            ui.collapsing("Đồ hoạ động HyperFrames", |ui| {
                let catalog = match state
                    .motion_catalog
                    .get_or_insert_with(|| {
                        supermooo_media::motion::catalog(&self.backend.paths)
                            .map(Arc::from)
                            .map_err(|error| error.to_string())
                    })
                    .clone()
                {
                    Ok(catalog) => catalog,
                    Err(error) => {
                        ui.colored_label(egui::Color32::RED, error);
                        if ui.button("Tải lại danh mục").clicked() {
                            state.motion_catalog = None;
                        }
                        return;
                    }
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label("Tìm mẫu");
                    ui.text_edit_singleline(&mut state.motion_filter);
                    ui.label("Nhóm");
                    egui::ComboBox::from_id_salt("motion-category")
                        .selected_text(if state.motion_category.is_empty() {
                            "Tất cả"
                        } else {
                            supermooo_media::motion::CATEGORIES
                                .iter()
                                .find(|(key, _)| *key == state.motion_category)
                                .map_or(state.motion_category.as_str(), |(_, label)| *label)
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut state.motion_category,
                                String::new(),
                                "Tất cả",
                            );
                            for (key, label) in supermooo_media::motion::CATEGORIES {
                                ui.selectable_value(
                                    &mut state.motion_category,
                                    (*key).into(),
                                    *label,
                                );
                            }
                        });
                });
                let needle = state.motion_filter.trim().to_lowercase();
                let matches = catalog.iter().filter(|item| {
                    (state.motion_category.is_empty() || item.category == state.motion_category)
                        && (needle.is_empty()
                            || item.id.to_lowercase().contains(&needle)
                            || item.title.to_lowercase().contains(&needle)
                            || item.description.to_lowercase().contains(&needle))
                });
                let matching: Vec<_> = matches.collect();
                if matching.is_empty() {
                    ui.label("Không tìm thấy mẫu phù hợp.");
                } else {
                    let current = state.motion_template.clone();
                    let selected = matching
                        .iter()
                        .find(|item| item.id == current)
                        .or_else(|| matching.first())
                        .map(|item| item.id.clone());
                    if state.motion_template.is_empty()
                        && let Some(id) = selected
                    {
                        select_motion_template(state, &catalog, &id);
                    }
                    egui::ComboBox::from_id_salt("motion-template")
                        .selected_text(
                            catalog
                                .iter()
                                .find(|item| item.id == state.motion_template)
                                .map_or("Chọn mẫu", |item| item.title.as_str()),
                        )
                        .show_ui(ui, |ui| {
                            for item in &matching {
                                if ui
                                    .selectable_label(item.id == state.motion_template, &item.title)
                                    .clicked()
                                {
                                    select_motion_template(state, &catalog, &item.id);
                                }
                            }
                        });
                }
                if let Some(template) = catalog.iter().find(|item| item.id == state.motion_template)
                {
                    ui.small(format!(
                        "{} · {}×{} · mặc định {:.2} giây",
                        template.description, template.width, template.height, template.duration
                    ));
                    for field in &template.fields {
                        let value = state
                            .motion_values
                            .entry(field.key.clone())
                            .or_insert_with(|| field.default.clone());
                        match field.kind.as_str() {
                            "boolean" => {
                                let mut checked = value.eq_ignore_ascii_case("true");
                                if ui.checkbox(&mut checked, &field.label).changed() {
                                    *value = checked.to_string();
                                }
                            }
                            "number" => {
                                ui.horizontal(|ui| {
                                    ui.label(&field.label);
                                    ui.text_edit_singleline(value);
                                });
                            }
                            "enum" => {
                                egui::ComboBox::from_id_salt(("motion-field", &field.key))
                                    .selected_text(format!("{}: {}", field.label, value))
                                    .show_ui(ui, |ui| {
                                        for option in &field.options {
                                            ui.selectable_value(
                                                value,
                                                option.value.clone(),
                                                &option.label,
                                            );
                                        }
                                    });
                            }
                            "color" => {
                                ui.horizontal(|ui| {
                                    ui.label(&field.label);
                                    ui.text_edit_singleline(value);
                                    let mut color = egui::Color32::from_hex(value.trim())
                                        .unwrap_or(egui::Color32::WHITE);
                                    if ui.color_edit_button_srgba(&mut color).changed() {
                                        let [r, g, b, a] = color.to_srgba_unmultiplied();
                                        if a == 255 {
                                            *value = format!("#{r:02x}{g:02x}{b:02x}");
                                        } else {
                                            *value = format!(
                                                "rgba({r},{g},{b},{:.3})",
                                                f32::from(a) / 255.0
                                            );
                                        }
                                    }
                                });
                            }
                            "image" => {
                                ui.horizontal(|ui| {
                                    ui.label(&field.label);
                                    ui.text_edit_singleline(value)
                                        .on_hover_text("Để trống để dùng ảnh mẫu");
                                    if ui.button("Chọn ảnh…").clicked() {
                                        match platform::pick_image_files() {
                                            Ok(paths) => {
                                                if let Some(path) = paths.first() {
                                                    *value = path.to_string_lossy().into_owned();
                                                }
                                            }
                                            Err(error) => motion_error = Some(error.to_string()),
                                        }
                                    }
                                });
                            }
                            "string"
                                if field.default.contains('\n')
                                    || field.default.chars().count() > 60 =>
                            {
                                ui.label(&field.label);
                                ui.add(egui::TextEdit::multiline(value).desired_rows(2));
                            }
                            _ => {
                                ui.horizontal(|ui| {
                                    ui.label(&field.label);
                                    ui.text_edit_singleline(value);
                                });
                            }
                        }
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Thời lượng");
                        ui.add(egui::DragValue::new(&mut state.motion_duration).range(0.5..=120.0));
                        ui.checkbox(&mut state.motion_transparent, "Trong suốt");
                        if ui.button("Dựng và chèn").clicked() {
                            let output = (|| -> supermooo_core::AppResult<PathBuf> {
                                if state.motion_transparent
                                    && state.project.duration() - state.playhead
                                        < supermooo_media::timeline::MIN_DURATION
                                {
                                    return Err(
                                        "Thêm video và đặt mốc trước cuối video để chèn lớp phủ."
                                            .into(),
                                    );
                                }
                                let settings = self.backend.settings.get("paths")?;
                                let root = self.backend.paths.output_root(
                                    supermooo_data::settings::field(&settings, "OutputRoot")
                                        .and_then(Value::as_str),
                                )?;
                                let extension = if state.motion_transparent {
                                    "mov"
                                } else {
                                    "mp4"
                                };
                                Ok(root.join("MotionGraphics").join(format!(
                                    "{}-{}.{extension}",
                                    template.id,
                                    platform::new_id()?
                                )))
                            })();
                            match output {
                                Ok(output) => {
                                    state.motion_insert_position = state.playhead;
                                    state.motion_preview = false;
                                    motion_request = Some(crate::backend::MotionCommand {
                                        action: crate::backend::MotionAction::Render,
                                        request: supermooo_media::motion::MotionRequest {
                                            template_id: template.id.clone(),
                                            values: state.motion_values.clone(),
                                            duration: Some(state.motion_duration),
                                            transparent: state.motion_transparent,
                                            preview: false,
                                        },
                                        output,
                                    });
                                }
                                Err(error) => motion_error = Some(error.to_string()),
                            }
                        }
                        if ui.button("Xem trước").clicked() {
                            let id = state.motion_template.clone();
                            if id.is_empty() {
                                motion_error = Some("Hãy chọn mẫu HyperFrames.".into());
                            } else if let Ok(id_suffix) = supermooo_core::platform::new_id() {
                                let output = self
                                    .backend
                                    .paths
                                    .cache("preview")
                                    .join(format!("motion-{id_suffix}.mp4"));
                                state.motion_preview = true;
                                motion_request = Some(crate::backend::MotionCommand {
                                    action: crate::backend::MotionAction::Preview,
                                    request: supermooo_media::motion::MotionRequest {
                                        template_id: id,
                                        values: state.motion_values.clone(),
                                        duration: Some(state.motion_duration),
                                        transparent: state.motion_transparent,
                                        preview: true,
                                    },
                                    output,
                                });
                            } else {
                                motion_error = Some("Không tạo được tên file xem trước.".into());
                            }
                        }
                    });
                    if state.motion_transparent {
                        ui.small(format!("Lớp phủ tại {:.2} giây", state.playhead));
                    } else {
                        ui.small("Nối vào cuối track Video");
                    }
                }
            });
            let mut preset = state.project.export.clone().unwrap_or_default();
            ui.horizontal_wrapped(|ui| {
                use super::ai_settings::select;
                ui.label("Xuất cho");
                let target_changed = select(
                    ui,
                    "timeline-export",
                    &mut preset.target,
                    supermooo_media::export::TARGETS,
                    &mut state.export_filters[0],
                );
                let quality_changed = select(
                    ui,
                    "timeline-quality",
                    &mut preset.quality,
                    &[
                        ("draft", "Nháp"),
                        ("standard", "Tiêu chuẩn"),
                        ("high", "Cao"),
                        ("4k", "4K"),
                    ],
                    &mut state.export_filters[1],
                );
                let fit_changed = select(
                    ui,
                    "timeline-fit",
                    &mut preset.fit,
                    &[
                        ("blur", "Nền mờ"),
                        ("crop", "Cắt lấp khung"),
                        ("pad", "Viền đen"),
                    ],
                    &mut state.export_filters[2],
                );
                if target_changed {
                    state.project.aspect = match preset.target.as_str() {
                        "youtube" | "facebook_landscape" => "16:9",
                        "tiktok" | "youtube_shorts" | "instagram_reels" | "facebook_reels" => {
                            "9:16"
                        }
                        "facebook_feed" | "instagram_feed" => "4:5",
                        "facebook_square" => "1:1",
                        _ => &state.project.aspect,
                    }
                    .into();
                }
                if target_changed || quality_changed || fit_changed {
                    state.project.export = (preset.target != "original").then_some(preset);
                    changed = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                for (track, name) in TRACKS {
                    ui.selectable_value(&mut state.track, track, name);
                }
                if ui.button("Chọn file…").clicked() {
                    import = Some(true);
                }
                if ui.button("Thêm phụ đề").clicked() {
                    new_subtitle = true;
                }
            });
            ui.horizontal(|ui| {
                ui.text_edit_singleline(&mut state.input)
                    .on_hover_text("Đường dẫn file clip");
                if ui.button("Thêm đường dẫn").clicked() {
                    import = Some(false);
                }
            });
            ui.checkbox(&mut state.snap, "Bắt dính");
            let (ruler_seek, drag) = ruler(ui, state);
            seek |= ruler_seek;
            if let Some(drag) = drag {
                edit = Some(drag);
            }
            seek |= ui
                .add(
                    egui::DragValue::new(&mut state.playhead)
                        .range(0.0..=14_400.0)
                        .speed(0.05)
                        .prefix("Vị trí ")
                        .suffix(" giây"),
                )
                .changed();
            if let Some(clip) = &mut state.draft {
                ui.separator();
                ui.label(format!(
                    "{} · {}",
                    track_name(clip.track),
                    clip.path.display()
                ));
                ui.horizontal_wrapped(|ui| {
                    ui.add_enabled(
                        clip.track != Track::Video,
                        egui::DragValue::new(&mut clip.start)
                            .range(0.0..=14_400.0)
                            .speed(0.05)
                            .prefix("Mốc "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut clip.in_point)
                            .speed(0.05)
                            .prefix("Từ "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut clip.out_point)
                            .speed(0.05)
                            .prefix("Đến "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut clip.volume)
                            .range(0.0..=2.0)
                            .speed(0.02)
                            .prefix("Âm lượng "),
                    );
                    ui.checkbox(&mut clip.muted, "Tắt clip");
                });
                if matches!(clip.track, Track::Subtitle | Track::Video) {
                    ui.label(if clip.track == Track::Subtitle {
                        "Nội dung phụ đề"
                    } else {
                        "Ghi chú clip"
                    });
                    ui.text_edit_multiline(&mut clip.text);
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Áp dụng clip").clicked() {
                        edit = Some(Edit::Apply);
                    }
                    if ui.button("Chia tại mốc").clicked() {
                        edit = Some(Edit::Split);
                    }
                    if clip.track == Track::Video && ui.button("Chuyển về trước").clicked() {
                        edit = Some(Edit::Move(false));
                    }
                    if clip.track == Track::Video && ui.button("Chuyển về sau").clicked() {
                        edit = Some(Edit::Move(true));
                    }
                    if ui.button("Bỏ clip").clicked() {
                        edit = Some(Edit::Remove);
                    }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("File xuất MP4");
                ui.text_edit_singleline(&mut state.output);
                if ui.button("Xem trước 360p").clicked() {
                    render = Some(TimelineAction::Preview);
                }
                if ui.button("Xuất video").clicked() {
                    render = Some(TimelineAction::Render);
                }
            });
        });
        if changed {
            let mut previous = self.timeline.project.clone();
            (
                previous.name,
                previous.aspect,
                previous.height,
                previous.fps,
                previous.export,
            ) = previous_config;
            self.timeline_push_undo(previous);
            self.timeline_changed();
        }
        if let Some(redo) = history {
            self.timeline_history(redo);
        }
        if let Some(edit) = edit {
            self.timeline_edit(edit);
        }
        if new_subtitle {
            self.timeline_add_subtitle();
        }
        if let Some(command) = motion_request {
            match self
                .backend
                .submit_motion(&self.runtime, command, self.events.clone())
            {
                Ok(job) => self.timeline.motion_job = Some(job),
                Err(e) => {
                    self.timeline.motion_preview = false;
                    self.report_error(e.to_string());
                }
            }
        }
        if let Some(error) = motion_error {
            self.report_error(error);
        }
        if seek
            && !self.timeline.playing_motion_preview
            && self.timeline.preview.has_source()
            && let Err(e) = self.timeline.preview.seek_to(self.timeline.playhead)
        {
            self.report_error(e.to_string());
        }
        if load || save {
            let path = if self.timeline.file.trim().is_empty() {
                platform::pick_timeline_file(save)
            } else {
                Ok(Some(PathBuf::from(self.timeline.file.trim())))
            };
            match path {
                Ok(Some(path)) => {
                    let command = TimelineCommand {
                        action: if load {
                            TimelineAction::Load
                        } else {
                            TimelineAction::Save
                        },
                        project_path: path,
                        project: self.timeline.project.clone(),
                        ..Default::default()
                    };
                    if load {
                        self.timeline_replace(command, "S17");
                    } else {
                        self.timeline_submit(command, "S17");
                    }
                }
                Ok(None) => {}
                Err(e) => self.report_error(e.to_string()),
            }
        }
        if let Some(pick) = import {
            let track = self.timeline.track;
            let files = if !pick {
                Ok(vec![PathBuf::from(
                    self.timeline.input.trim().trim_matches('"'),
                )])
            } else if track == Track::Video {
                platform::pick_movie_files()
            } else if track == Track::Subtitle {
                platform::pick_subtitle_file(false, false).map(|p| p.into_iter().collect())
            } else {
                platform::pick_media_file().map(|p| p.into_iter().collect())
            };
            match files {
                Ok(files) => self.timeline_add_files(files),
                Err(e) => self.report_error(e.to_string()),
            }
        }
        if let Some(action) = render {
            let output = if action == TimelineAction::Preview {
                platform::new_id().map(|id| {
                    Some(
                        self.backend
                            .paths
                            .cache("preview")
                            .join(format!("timeline-{id}.mp4")),
                    )
                })
            } else if self.timeline.output.trim().is_empty() {
                platform::save_timeline_video()
            } else {
                Ok(Some(PathBuf::from(self.timeline.output.trim())))
            };
            match output {
                Ok(Some(output)) => self.timeline_submit(
                    TimelineCommand {
                        action,
                        output,
                        project: self.timeline.project.clone(),
                        ..Default::default()
                    },
                    "S17",
                ),
                Ok(None) => {}
                Err(e) => self.report_error(e.to_string()),
            }
        }
        if let Some(path) = self.timeline.result.clone() {
            ui.horizontal(|ui| {
                ui.label(path.display().to_string());
                if ui.button("Mở thành phẩm").clicked()
                    && let Err(e) = platform::open_media_file(&path)
                {
                    self.report_error(e.to_string());
                }
            });
        }
        for warning in &self.timeline.warnings {
            ui.label(warning);
        }
        self.jobs(ui, Some("screen:S17"));
    }

    pub(super) fn timeline_add_files(&mut self, files: Vec<PathBuf>) {
        let track = self.timeline.track;
        let position = self.timeline.playhead;
        self.timeline_add_files_at(files, track, position);
    }

    fn timeline_add_files_at(&mut self, files: Vec<PathBuf>, track: Track, position: f64) {
        if files.is_empty() || self.timeline.job.is_some() || self.timeline.motion_job.is_some() {
            return;
        }
        self.timeline_submit(
            TimelineCommand {
                action: TimelineAction::Import,
                inputs: files,
                track: Some(track),
                project: self.timeline.project.clone(),
                position,
                ..Default::default()
            },
            "S17",
        );
    }

    fn timeline_edit(&mut self, edit: Edit) {
        let Some(index) = self.timeline.selected else {
            return;
        };
        let mut project = self.timeline.project.clone();
        let mut selected = Some(index);
        match edit {
            Edit::Apply => {
                let Some(clip) = self.timeline.draft.clone() else {
                    return;
                };
                project.clips[index] = clip;
            }
            Edit::Split => {
                if let Err(e) = project.split(index, self.timeline.playhead) {
                    self.report_error(e.to_string());
                    return;
                }
            }
            Edit::Drag { edge, delta, snap } => {
                let clip = &project.clips[index];
                if edge == ClipEdge::Body && clip.track == Track::Video {
                    let position = clip.start + delta;
                    let target = project
                        .clips
                        .iter()
                        .enumerate()
                        .filter(|(i, c)| *i != index && c.track == Track::Video)
                        .filter(|(_, c)| c.start + c.duration() / 2.0 < position)
                        .count();
                    let order = project.clips[..index]
                        .iter()
                        .filter(|c| c.track == Track::Video)
                        .count();
                    if target == order {
                        return;
                    }
                    let moved = project.clips.remove(index);
                    let at = project
                        .clips
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.track == Track::Video)
                        .nth(target)
                        .map_or(project.clips.len(), |(i, _)| i);
                    project.clips.insert(at, moved);
                    selected = Some(at);
                } else {
                    let origin = if edge == ClipEdge::Right {
                        clip.end()
                    } else {
                        clip.start
                    };
                    let destination = origin + delta;
                    let destination = if self.timeline.snap {
                        project
                            .clips
                            .iter()
                            .enumerate()
                            .filter(|(i, _)| *i != index)
                            .flat_map(|(_, c)| [c.start, c.end()])
                            .chain([0.0, self.timeline.playhead])
                            .filter(|at| (at - destination).abs() < snap)
                            .min_by(|a, b| {
                                (a - destination).abs().total_cmp(&(b - destination).abs())
                            })
                            .unwrap_or(destination)
                    } else {
                        destination
                    };
                    let clip = &mut project.clips[index];
                    match edge {
                        ClipEdge::Left => {
                            let min_shift = if clip.track == Track::Video {
                                -clip.in_point
                            } else {
                                -clip.in_point.min(clip.start)
                            };
                            let shift = (destination - origin)
                                .clamp(min_shift, (clip.duration() - MIN_DURATION).max(0.0));
                            clip.in_point += shift;
                            if clip.track != Track::Video {
                                clip.start += shift;
                            }
                        }
                        ClipEdge::Right => {
                            let limit = if clip.track == Track::Subtitle {
                                14_400.0 - clip.start + clip.in_point
                            } else {
                                clip.source_duration
                            };
                            let minimum = clip.in_point + MIN_DURATION;
                            clip.out_point = (clip.out_point + destination - origin)
                                .clamp(minimum, limit.max(minimum));
                        }
                        ClipEdge::Body => clip.start = destination.max(0.0),
                    }
                }
            }
            Edit::Remove => {
                project.clips.remove(index);
                selected = None;
            }
            Edit::Move(forward) => {
                let other = if forward {
                    (index + 1..project.clips.len())
                        .find(|&i| project.clips[i].track == Track::Video)
                } else {
                    (0..index)
                        .rev()
                        .find(|&i| project.clips[i].track == Track::Video)
                };
                let Some(other) = other else {
                    return;
                };
                project.clips.swap(index, other);
                selected = Some(other);
            }
        }
        project.normalize();
        if let Err(e) = project.validate(false) {
            self.report_error(e.to_string());
            return;
        }
        let previous = std::mem::replace(&mut self.timeline.project, project);
        self.timeline_push_undo(previous);
        self.timeline.selected = selected;
        self.timeline.draft = selected.map(|i| self.timeline.project.clips[i].clone());
        self.timeline_changed();
    }
    fn timeline_add_subtitle(&mut self) {
        let start = self.timeline.playhead;
        let duration = (self.timeline.project.duration() - start).min(3.0);
        if duration < supermooo_media::timeline::MIN_DURATION
            || self.timeline.project.clips.len() >= 500
        {
            self.report_error(
                "Đặt mốc trước cuối video và giữ Timeline dưới 500 clip để thêm phụ đề.".into(),
            );
            return;
        }
        match Clip::media(Track::Subtitle, PathBuf::new(), duration, start) {
            Ok(mut clip) => {
                clip.text = "Phụ đề mới".into();
                let previous = self.timeline.project.clone();
                self.timeline.selected = Some(self.timeline.project.clips.len());
                self.timeline.draft = Some(clip.clone());
                self.timeline.project.clips.push(clip);
                self.timeline_push_undo(previous);
                self.timeline_changed();
            }
            Err(e) => self.report_error(e.to_string()),
        }
    }
}

fn select_motion_template(
    state: &mut TimelineState,
    catalog: &[supermooo_media::motion::MotionTemplate],
    id: &str,
) {
    let Some(template) = catalog.iter().find(|item| item.id == id) else {
        return;
    };
    state.motion_template = template.id.clone();
    state.motion_duration = template.duration.clamp(0.5, 120.0);
    state.motion_transparent = template.transparent;
    state.motion_values = template
        .fields
        .iter()
        .map(|field| {
            let value = if field.kind == "image" {
                String::new()
            } else {
                field.default.clone()
            };
            (field.key.clone(), value)
        })
        .collect();
}

fn motion_track(transparent: bool) -> Track {
    if transparent {
        Track::Overlay
    } else {
        Track::Video
    }
}

enum Edit {
    Apply,
    Split,
    Remove,
    Move(bool),
    Drag {
        edge: ClipEdge,
        delta: f64,
        snap: f64,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipEdge {
    Left,
    Body,
    Right,
}

struct ClipDrag {
    edge: ClipEdge,
    scale: f32,
    origin_x: f32,
}

fn ruler(ui: &mut egui::Ui, state: &mut TimelineState) -> (bool, Option<Edit>) {
    let mut seek = false;
    let mut edit = None;
    let duration = state
        .project
        .clips
        .iter()
        .map(Clip::end)
        .fold(5.0_f64, f64::max);
    let width = (ui.available_width() - 75.0).max(120.0);
    let scale = width / duration as f32;
    for (track, label) in TRACKS {
        ui.horizontal(|ui| {
            ui.add_sized([65.0, 25.0], egui::Label::new(label));
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(width, 28.0), egui::Sense::click_and_drag());
            ui.painter()
                .rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
            let mut under_pointer = None;
            for (i, clip) in state
                .project
                .clips
                .iter()
                .enumerate()
                .filter(|(_, c)| c.track == track)
            {
                let left = rect.left() + scale * clip.start as f32;
                let right = (left + (scale * clip.duration() as f32).max(2.0)).min(rect.right());
                let bounds = egui::Rect::from_min_max(
                    egui::pos2(left, rect.top() + 1.0),
                    egui::pos2(right, rect.bottom() - 1.0),
                );
                let color = if Some(i) == state.selected {
                    ui.visuals().selection.bg_fill
                } else if clip.muted {
                    egui::Color32::DARK_GRAY
                } else {
                    egui::Color32::from_rgb(46, 88, 121)
                };
                let painter = ui.painter().with_clip_rect(bounds.intersect(rect));
                painter.rect_filled(bounds, 3.0, color);
                let name = if track == Track::Subtitle {
                    clip.text.as_str()
                } else {
                    Path::new(&clip.path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                };
                painter.text(
                    bounds.left_center() + egui::vec2(4.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    name,
                    egui::FontId::proportional(12.0),
                    egui::Color32::WHITE,
                );
                if response
                    .interact_pointer_pos()
                    .is_some_and(|p| bounds.contains(p))
                {
                    under_pointer = Some(i);
                }
            }
            if response.drag_started()
                && let Some(start) = ui.input(|input| input.pointer.press_origin())
            {
                let hit = state
                    .project
                    .clips
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, clip)| {
                        let left = rect.left() + scale * clip.start as f32;
                        let right = left + (scale * clip.duration() as f32).max(2.0);
                        clip.track == track && (left..=right).contains(&start.x)
                    });
                if let Some((index, clip)) = hit {
                    let left = rect.left() + scale * clip.start as f32;
                    let width = (scale * clip.duration() as f32).max(2.0);
                    let handle = (width / 4.0).min(7.0);
                    let edge = if start.x <= left + handle {
                        ClipEdge::Left
                    } else if start.x >= left + width - handle {
                        ClipEdge::Right
                    } else {
                        ClipEdge::Body
                    };
                    state.selected = Some(index);
                    state.draft = Some(clip.clone());
                    state.drag = Some(ClipDrag {
                        edge,
                        scale,
                        origin_x: start.x,
                    });
                }
            }
            if response.dragged()
                && let Some(drag) = &state.drag
                && let Some(clip) = state
                    .selected
                    .and_then(|index| state.project.clips.get(index))
                && let Some(pointer) = response.interact_pointer_pos()
            {
                let shift = pointer.x - drag.origin_x;
                let left = rect.left() + scale * clip.start as f32;
                let right = left + scale * clip.duration() as f32;
                let (left, right) = match drag.edge {
                    ClipEdge::Left => ((left + shift).min(right - 2.0), right),
                    ClipEdge::Right => (left, (right + shift).max(left + 2.0)),
                    ClipEdge::Body => (left + shift, right + shift),
                };
                let bounds = egui::Rect::from_x_y_ranges(left..=right, rect.y_range());
                ui.painter().with_clip_rect(rect).rect_stroke(
                    bounds,
                    3.0,
                    (1.0, ui.visuals().selection.stroke.color),
                    egui::StrokeKind::Inside,
                );
            }
            if response.drag_stopped()
                && let Some(drag) = state.drag.take()
                && let Some(pointer) = response.interact_pointer_pos()
            {
                edit = Some(Edit::Drag {
                    edge: drag.edge,
                    delta: f64::from((pointer.x - drag.origin_x) / drag.scale),
                    snap: f64::from(8.0 / drag.scale),
                });
            }
            if response.clicked()
                && let Some(p) = response.interact_pointer_pos()
            {
                seek = true;
                state.playhead = f64::from((p.x - rect.left()).max(0.0) / scale);
                if let Some(i) = under_pointer {
                    state.selected = Some(i);
                    state.draft = Some(state.project.clips[i].clone());
                }
            }
            let x = rect.left() + scale * state.playhead as f32;
            if x <= rect.right() {
                ui.painter()
                    .vline(x, rect.y_range(), (1.0, egui::Color32::YELLOW));
            }
        });
    }
    (seek, edit)
}
