use super::*;
use crate::backend::{
    SubtitleDestination, SubtitleSource, SubtitleTranslation, SubtitleTranslationResult,
};
use std::collections::BTreeSet;
use supermooo_workflows::subtitles::{self, SubtitleEntry};

#[derive(Default)]
struct Draft {
    start: String,
    end: String,
    text: String,
    translation: String,
    caret: Option<usize>,
}
struct TranslationJob {
    id: String,
    all: bool,
    progress: f64,
    message: String,
}
#[derive(Default)]
pub(super) struct SubtitleEditorState {
    entries: Vec<SubtitleEntry>,
    selected: BTreeSet<usize>,
    primary: Option<usize>,
    anchor: Option<usize>,
    draft: Draft,
    dirty: bool,
    revision: u64,
    request: u64,
    busy: bool,
    asr_job: Option<String>,
    translation_job: Option<TranslationJob>,
    target_language: String,
    translation_backend: String,
    pending_document: Option<Vec<SubtitleEntry>>,
    delete_prompt: bool,
    shift_open: bool,
    delta: String,
    from_number: usize,
    only_selected: bool,
    replace_open: bool,
    replace_recount: bool,
    replace_count: (usize, usize),
    find: String,
    replacement: String,
    in_text: bool,
    in_translation: bool,
    match_case: bool,
    status: String,
}
impl SubtitleEditorState {
    fn changed(&mut self) {
        self.dirty = true;
        self.revision = self.revision.wrapping_add(1);
    }
    fn refresh_draft(&mut self) {
        self.draft = self
            .primary
            .and_then(|at| self.entries.get(at))
            .map_or_else(Draft::default, |entry| Draft {
                start: subtitles::format_time(entry.start),
                end: subtitles::format_time(entry.end),
                text: entry.text.clone(),
                translation: entry.translation.clone(),
                caret: None,
            });
    }
    fn has_pending(&self) -> bool {
        self.primary
            .and_then(|at| self.entries.get(at))
            .is_some_and(|entry| {
                self.draft.start != subtitles::format_time(entry.start)
                    || self.draft.end != subtitles::format_time(entry.end)
                    || self.draft.text.trim() != entry.text
                    || self.draft.translation.trim() != entry.translation
            })
    }
    fn flush(&mut self) -> supermooo_core::AppResult<()> {
        if !self.has_pending() {
            return Ok(());
        }
        let at = self.primary.ok_or("Chọn câu cần sửa.")?;
        let mut entry = self.entries[at].clone();
        entry.start = subtitles::parse_time(&self.draft.start)?;
        entry.end = subtitles::parse_time(&self.draft.end)?;
        entry.text = self.draft.text.trim().into();
        entry.translation = self.draft.translation.trim().into();
        subtitles::update(&mut self.entries, at, entry)?;
        self.changed();
        self.refresh_draft();
        Ok(())
    }
    fn select(&mut self, at: usize, modifiers: egui::Modifiers) -> supermooo_core::AppResult<()> {
        self.flush()?;
        if modifiers.shift {
            let anchor = self
                .anchor
                .unwrap_or(at)
                .min(self.entries.len().saturating_sub(1));
            if !modifiers.ctrl && !modifiers.command {
                self.selected.clear();
            }
            self.selected.extend(anchor.min(at)..=anchor.max(at));
        } else if modifiers.ctrl || modifiers.command {
            if !self.selected.remove(&at) {
                self.selected.insert(at);
            }
            self.anchor = Some(at);
        } else {
            self.selected.clear();
            self.selected.insert(at);
            self.anchor = Some(at);
        }
        self.primary = self.selected.first().copied();
        self.refresh_draft();
        Ok(())
    }
    fn accept_document(&mut self, entries: Vec<SubtitleEntry>) {
        self.entries = entries;
        self.selected.clear();
        self.primary = None;
        self.anchor = None;
        self.draft = Draft::default();
        self.dirty = false;
        self.revision = self.revision.wrapping_add(1);
        self.status = format!("Đã nạp {} câu.", self.entries.len());
    }
    fn receive_document(&mut self, entries: Vec<SubtitleEntry>) {
        if self.dirty {
            self.pending_document = Some(entries);
        } else {
            self.accept_document(entries);
        }
    }
    fn remove_selected(&mut self) {
        let mut at = 0;
        self.entries.retain(|_| {
            let keep = !self.selected.contains(&at);
            at += 1;
            keep
        });
        self.selected.clear();
        self.primary = None;
        self.anchor = None;
        self.draft = Draft::default();
        self.changed();
        self.status = "Đã xoá các câu đã chọn.".into();
    }
}

impl NativeApp {
    pub(super) fn subtitle_translation_progress(&mut self, id: &str, fraction: f64, message: &str) {
        if let Some(job) = &mut self.editor.translation_job
            && job.id == id
        {
            if fraction.is_finite() && fraction >= 0.0 {
                job.progress = fraction.clamp(0.0, 1.0);
            }
            job.message = message.into();
        }
    }
    pub(super) fn subtitle_translated(
        &mut self,
        id: &str,
        revision: u64,
        result: Result<SubtitleTranslationResult, String>,
    ) {
        if self
            .editor
            .translation_job
            .as_ref()
            .is_none_or(|job| job.id != id)
        {
            return;
        }
        self.editor.translation_job = None;
        match result {
            Err(error) => self.report_error(error),
            Ok(SubtitleTranslationResult::Cancelled) => {
                self.editor.status = "Đã huỷ dịch; giữ bản đang sửa.".into();
            }
            Ok(result) => {
                if self.editor.revision != revision {
                    self.editor.status =
                        "Bản đang sửa đã đổi; chưa gán kết quả dịch đến muộn.".into();
                    return;
                }
                match result {
                    SubtitleTranslationResult::Cancelled => {
                        unreachable!("Huỷ đã xử lý trước khi kiểm tra bản sửa")
                    }
                    SubtitleTranslationResult::Line {
                        index,
                        original,
                        translated,
                    } => {
                        if self.editor.primary != Some(index) || self.editor.draft.text != original
                        {
                            self.editor.status =
                                "Đã đổi câu đang chọn; chưa gán kết quả dịch đến muộn.".into();
                            return;
                        }
                        self.editor.draft.translation = translated;
                        self.editor.changed();
                        self.editor.status = "Đã dịch câu đang chọn.".into();
                    }
                    SubtitleTranslationResult::All(entries) => {
                        self.editor.entries = entries;
                        self.editor.changed();
                        self.editor.refresh_draft();
                        self.editor.status = format!("Đã dịch {} câu.", self.editor.entries.len());
                    }
                }
                self.toast = Some((
                    "Đã dịch phụ đề; xuất hoặc áp dụng để lưu bản sửa.".into(),
                    Instant::now(),
                ));
            }
        }
    }
    fn start_subtitle_translation(&mut self, all: bool) {
        if self.editor.translation_job.is_some() || self.editor.busy || !self.flush_subtitle_draft()
        {
            return;
        }
        let operation = if all {
            if self.editor.entries.is_empty() {
                self.report_error("Chưa có phụ đề để dịch.".into());
                return;
            }
            SubtitleTranslation::All(self.editor.entries.clone())
        } else {
            let Some(index) = self.editor.primary else {
                self.report_error("Chọn câu cần dịch.".into());
                return;
            };
            if self.editor.draft.text.trim().is_empty() {
                self.report_error("Nhập lời thoại gốc cần dịch.".into());
                return;
            }
            SubtitleTranslation::Line {
                index,
                original: self.editor.draft.text.clone(),
            }
        };
        match self.backend.translate_subtitles(
            &self.runtime,
            operation,
            if self.editor.translation_backend.is_empty() {
                None
            } else {
                Some(self.editor.translation_backend.clone())
            },
            self.editor.target_language.clone(),
            self.editor.revision,
            self.events.clone(),
        ) {
            Ok(id) => {
                self.editor.translation_job = Some(TranslationJob {
                    id,
                    all,
                    progress: 0.0,
                    message: "Đang xếp tác vụ dịch…".into(),
                })
            }
            Err(error) => self.report_error(error.to_string()),
        }
    }
    pub(super) fn subtitle_busy(&self) -> bool {
        self.editor.busy
    }
    pub(super) fn subtitle_dirty(&self) -> bool {
        self.editor.dirty
    }
    pub(super) fn register_subtitle_asr(&mut self, id: &str) {
        self.editor.asr_job = Some(id.into());
    }
    pub(super) fn subtitle_asr_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if self.editor.asr_job.as_deref() != Some(id) {
            return;
        }
        self.editor.asr_job = None;
        if let Ok(value) = result
            && let Some(file) = value.get("segmentsFile").and_then(Value::as_str)
        {
            self.open_subtitle_path(file.into());
        }
    }
    pub(super) fn open_subtitle_path(&mut self, path: PathBuf) {
        if self.editor.busy {
            return;
        }
        self.editor.busy = true;
        self.editor.request = self.editor.request.wrapping_add(1);
        self.backend.load_subtitles(
            &self.runtime,
            self.editor.request,
            SubtitleSource::File(path),
            self.events.clone(),
        );
    }
    pub(super) fn subtitle_loaded(
        &mut self,
        request: u64,
        result: Result<Vec<SubtitleEntry>, String>,
    ) {
        if request != self.editor.request {
            return;
        }
        self.editor.busy = false;
        match result {
            Ok(entries) => self.editor.receive_document(entries),
            Err(error) => self.report_error(error),
        }
    }
    pub(super) fn subtitle_saved(&mut self, revision: u64, result: Result<PathBuf, String>) {
        self.editor.busy = false;
        match result {
            Ok(path) => {
                if self.editor.revision == revision && !self.editor.has_pending() {
                    self.editor.dirty = false;
                }
                self.editor.status = format!("Đã lưu: {}", path.display());
                self.toast = Some(("Đã lưu phụ đề.".into(), Instant::now()));
                self.refresh();
            }
            Err(error) => self.report_error(error),
        }
    }
    fn flush_subtitle_draft(&mut self) -> bool {
        match self.editor.flush() {
            Ok(()) => true,
            Err(error) => {
                self.report_error(error.to_string());
                false
            }
        }
    }
    fn save_subtitle_document(&mut self, destination: SubtitleDestination) {
        if self.editor.busy || !self.flush_subtitle_draft() {
            return;
        }
        if self.editor.entries.is_empty() {
            self.report_error("Chưa có phụ đề nào để lưu.".into());
            return;
        }
        self.editor.busy = true;
        self.backend.save_subtitles(
            &self.runtime,
            self.editor.revision,
            self.editor.entries.clone(),
            destination,
            self.events.clone(),
        );
    }
    pub(super) fn subtitle_panel(&mut self, ui: &mut egui::Ui) {
        if self.editor.target_language.is_empty() {
            self.editor.target_language = "vi".into();
        }
        ui.add_enabled_ui(
            !self.editor.busy && self.editor.translation_job.is_none(),
            |ui| {
                egui::CollapsingHeader::new("Bóc phụ đề từ video / âm thanh")
                    .default_open(true)
                    .show(ui, |ui| self.media(ui, Some(Action::Transcribe)));
            },
        );
        ui.separator();
        ui.heading("Biên tập câu phụ đề");
        let enabled = !self.editor.busy
            && self.editor.asr_job.is_none()
            && self.editor.pending_document.is_none()
            && self
                .editor
                .translation_job
                .as_ref()
                .is_none_or(|job| !job.all);
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Mở SRT / JSON…").clicked() {
                    match platform::pick_subtitle_file(false, false) {
                        Ok(Some(path)) => self.open_subtitle_path(path),
                        Ok(None) => {}
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
                if ui.button("Mở phụ đề đã lưu của video").clicked() {
                    if self.input.trim().is_empty() {
                        self.report_error("Chọn video nguồn trước khi mở phụ đề đã lưu.".into());
                    } else {
                        self.editor.busy = true;
                        self.editor.request = self.editor.request.wrapping_add(1);
                        self.backend.load_subtitles(
                            &self.runtime,
                            self.editor.request,
                            SubtitleSource::Project(self.input.trim().into()),
                            self.events.clone(),
                        );
                    }
                }
                if ui.button("Tạo mới").clicked() {
                    self.editor.receive_document(Vec::new());
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Xuất SRT…").clicked() {
                    match platform::pick_subtitle_file(true, false) {
                        Ok(Some(path)) => self.save_subtitle_document(SubtitleDestination::File {
                            path,
                            json: false,
                            use_translation: true,
                        }),
                        Ok(None) => {}
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
                if ui.button("Lưu JSON dự án…").clicked() {
                    match platform::pick_subtitle_file(true, true) {
                        Ok(Some(path)) => self.save_subtitle_document(SubtitleDestination::File {
                            path,
                            json: true,
                            use_translation: true,
                        }),
                        Ok(None) => {}
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
                if ui.button("Áp dụng vào dự án lồng tiếng").clicked() {
                    self.save_subtitle_document(SubtitleDestination::Project(
                        self.input.trim().into(),
                    ));
                }
            });
        });
        ui.horizontal(|ui| {
            ui.label(format!(
                "Tổng số câu: {} · Đã chọn: {}{}",
                self.editor.entries.len(),
                self.editor.selected.len(),
                if self.editor.dirty {
                    " · Chưa lưu"
                } else {
                    ""
                }
            ));
            if self.editor.busy {
                ui.spinner();
                ui.label("Đang đọc/lưu phụ đề…");
            }
        });
        let mut click = None;
        ui.add_enabled_ui(enabled, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("subtitle_rows")
                .max_height(280.0)
                .show_rows(ui, 24.0, self.editor.entries.len(), |ui, range| {
                    for at in range {
                        let entry = &self.editor.entries[at];
                        let label = format!(
                            "{:>4}  {} → {}   {}",
                            at + 1,
                            subtitles::format_time(entry.start),
                            subtitles::format_time(entry.end),
                            entry.text.replace(['\r', '\n'], " ")
                        );
                        if ui
                            .add_sized(
                                [ui.available_width(), 24.0],
                                egui::Button::selectable(self.editor.selected.contains(&at), label)
                                    .wrap_mode(egui::TextWrapMode::Truncate),
                            )
                            .on_hover_text(format!("{}\n{}", entry.text, entry.translation))
                            .clicked()
                        {
                            click = Some((at, ui.input(|input| input.modifiers)));
                        }
                    }
                });
        });
        if let Some((at, modifiers)) = click
            && let Err(error) = self.editor.select(at, modifiers)
        {
            self.report_error(error.to_string());
        }
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Thêm câu sau câu đang chọn").clicked() && self.flush_subtitle_draft()
                {
                    let at = subtitles::add(&mut self.editor.entries, self.editor.primary);
                    self.editor.selected = BTreeSet::from([at]);
                    self.editor.primary = Some(at);
                    self.editor.anchor = Some(at);
                    self.editor.changed();
                    self.editor.refresh_draft();
                }
                if ui
                    .add_enabled(
                        !self.editor.selected.is_empty(),
                        egui::Button::new("Xoá câu đã chọn"),
                    )
                    .clicked()
                    && self.flush_subtitle_draft()
                {
                    if self.editor.selected.len() > 1 {
                        self.editor.delete_prompt = true;
                    } else {
                        self.editor.remove_selected();
                    }
                }
                if ui.button("Gộp với câu sau").clicked() && self.flush_subtitle_draft() {
                    match self
                        .editor
                        .primary
                        .ok_or_else(|| "Chưa chọn câu cần gộp.".to_string())
                        .and_then(|at| {
                            subtitles::merge(&mut self.editor.entries, at)
                                .map_err(|error| error.to_string())
                        }) {
                        Ok(()) => {
                            self.editor.selected = self.editor.primary.into_iter().collect();
                            self.editor.changed();
                            self.editor.refresh_draft();
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                if ui.button("Tách câu").clicked() {
                    let caret = self.editor.draft.caret;
                    if self.flush_subtitle_draft() {
                        match self
                            .editor
                            .primary
                            .ok_or_else(|| "Chưa chọn câu cần tách.".to_string())
                            .and_then(|at| {
                                subtitles::split(&mut self.editor.entries, at, caret)
                                    .map_err(|error| error.to_string())
                            }) {
                            Ok(()) => {
                                self.editor.selected = self.editor.primary.into_iter().collect();
                                self.editor.changed();
                                self.editor.refresh_draft();
                            }
                            Err(error) => self.report_error(error),
                        }
                    }
                }
                if ui
                    .add_enabled(
                        !self.editor.entries.is_empty(),
                        egui::Button::new("Dời thời gian…"),
                    )
                    .clicked()
                    && self.flush_subtitle_draft()
                {
                    self.editor.shift_open = true;
                    self.editor.delta = "0".into();
                    self.editor.from_number = self.editor.primary.map_or(1, |at| at + 1);
                    self.editor.only_selected = self.editor.selected.len() > 1;
                }
                if ui
                    .add_enabled(
                        !self.editor.entries.is_empty(),
                        egui::Button::new("Tìm và thay thế…"),
                    )
                    .clicked()
                    && self.flush_subtitle_draft()
                {
                    self.editor.replace_open = true;
                    self.editor.replace_recount = true;
                    self.editor.in_text = true;
                    self.editor.in_translation = true;
                }
            });
            ui.add_enabled_ui(self.editor.primary.is_some(), |ui| {
                let mut changed = false;
                ui.horizontal(|ui| {
                    ui.label("Bắt đầu");
                    changed |= ui
                        .text_edit_singleline(&mut self.editor.draft.start)
                        .changed();
                    ui.label("Kết thúc");
                    changed |= ui
                        .text_edit_singleline(&mut self.editor.draft.end)
                        .changed();
                });
                ui.label("Lời gốc");
                let text = egui::TextEdit::multiline(&mut self.editor.draft.text)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .id_salt("subtitle_original")
                    .show(ui);
                changed |= text.response.changed();
                if text.response.has_focus()
                    && let Some(cursor) = text.cursor_range
                {
                    self.editor.draft.caret = Some(cursor.primary.index);
                }
                ui.label("Bản dịch");
                changed |= ui
                    .add(
                        egui::TextEdit::multiline(&mut self.editor.draft.translation)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    )
                    .changed();
                if changed {
                    self.editor.changed();
                }
                if ui.button("Lưu câu này · Ctrl+S").clicked() && self.flush_subtitle_draft() {
                    self.editor.status = "Đã cập nhật câu đang chọn.".into();
                }
            });
        });
        if enabled
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::S))
            && self.flush_subtitle_draft()
        {
            self.editor.status = "Đã cập nhật câu đang chọn.".into();
        }
        ui.separator();
        ui.strong("Dịch phụ đề");
        ui.add_enabled_ui(enabled && self.editor.translation_job.is_none(), |ui| {
            let mut backend = self.editor.translation_backend.as_str();
            if combo(
                ui,
                "subtitle_translator",
                &mut backend,
                &[
                    ("", "Theo Cài đặt → Model AI"),
                    ("local-mt", "Offline · Hy-MT2"),
                    ("llm", "LLM"),
                    ("google-free", "Google miễn phí"),
                ],
                self.filters.entry("subtitle_translator").or_default(),
            ) {
                self.editor.translation_backend = backend.into();
            }
            let mut language = self.editor.target_language.as_str();
            if combo(
                ui,
                "subtitle_target_language",
                &mut language,
                supermooo_core::languages::ALL,
                self.filters.entry("subtitle_target_language").or_default(),
            ) {
                self.editor.target_language = language.into();
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        self.editor.primary.is_some(),
                        egui::Button::new("Dịch câu này"),
                    )
                    .clicked()
                {
                    self.start_subtitle_translation(false);
                }
                if ui
                    .add_enabled(
                        !self.editor.entries.is_empty(),
                        egui::Button::new("Dịch cả file"),
                    )
                    .clicked()
                {
                    self.start_subtitle_translation(true);
                }
            });
        });
        if let Some(job) = &self.editor.translation_job {
            ui.label(&job.message);
            ui.add(egui::ProgressBar::new(job.progress as f32).show_percentage());
            if ui.button("Huỷ dịch").clicked() {
                self.backend.cancel(&job.id);
            }
        }
        ui.label(&self.editor.status);
        ui.small("Ctrl/Shift để chọn nhiều câu. Xuất SRT dùng bản dịch nếu có; JSON giữ cả lời gốc, bản dịch và mốc từ. Nghe thử và xem trước video đang được chuyển tiếp.");
        self.jobs(ui, Some("screen:S02"));
    }

    pub(super) fn subtitle_dialogs(&mut self, context: &egui::Context) {
        if self.editor.pending_document.is_some() {
            let mut choice = None;
            egui::Modal::new(egui::Id::new("subtitle_unsaved")).show(context,|ui| {
                ui.heading("Phụ đề có chỉnh sửa chưa lưu");ui.label("Nạp danh sách mới sẽ bỏ bản sửa đang mở. Xuất SRT hoặc lưu JSON trước nếu muốn giữ.");
                ui.horizontal(|ui| {
                    if ui.button("Bỏ bản sửa, nạp danh sách mới").clicked() {choice=Some(true);}
                    if ui.button("Giữ bản đang sửa").clicked() {choice=Some(false);}
                });
            });
            if let Some(discard) = choice
                && let Some(entries) = self.editor.pending_document.take()
                && discard
            {
                self.editor.accept_document(entries);
            }
        }
        if self.editor.delete_prompt {
            let mut choice = None;
            egui::Modal::new(egui::Id::new("subtitle_delete")).show(context, |ui| {
                ui.heading("Xoá câu");
                ui.label(format!("Xoá {} câu đang chọn?", self.editor.selected.len()));
                if ui.button("Xoá").clicked() {
                    choice = Some(true);
                }
                if ui.button("Bỏ qua").clicked() {
                    choice = Some(false);
                }
            });
            if let Some(delete) = choice {
                self.editor.delete_prompt = false;
                if delete {
                    self.editor.remove_selected();
                }
            }
        }
        if self.editor.shift_open {
            let mut apply = false;
            let mut close = false;
            egui::Modal::new(egui::Id::new("subtitle_shift")).show(context, |ui| {
                ui.heading("Dời thời gian");
                ui.label("Số giây (âm = sớm hơn)");
                ui.text_edit_singleline(&mut self.editor.delta);
                if self.editor.selected.len() > 1 {
                    ui.checkbox(&mut self.editor.only_selected, "Chỉ các câu đã chọn");
                }
                if !self.editor.only_selected {
                    ui.horizontal(|ui| {
                        ui.label("Từ câu số");
                        ui.add(
                            egui::DragValue::new(&mut self.editor.from_number)
                                .range(1..=self.editor.entries.len().max(1)),
                        );
                        ui.label("đến hết");
                    });
                }
                if ui.button("Dời").clicked() {
                    apply = true;
                }
                if ui.button("Bỏ qua").clicked() {
                    close = true;
                }
            });
            if apply {
                let indices: Vec<_> = if self.editor.only_selected {
                    self.editor.selected.iter().copied().collect()
                } else {
                    (self.editor.from_number.saturating_sub(1)..self.editor.entries.len()).collect()
                };
                let result = self
                    .editor
                    .delta
                    .trim()
                    .replace(',', ".")
                    .parse::<f64>()
                    .map_err(|_| "Số giây không hợp lệ.".to_string())
                    .and_then(|delta| {
                        subtitles::shift(&mut self.editor.entries, &indices, delta)
                            .map_err(|error| error.to_string())
                    });
                match result {
                    Ok(applied) => {
                        self.editor.changed();
                        self.editor.refresh_draft();
                        self.editor.status =
                            format!("Đã dời {} câu {applied:+.3} giây.", indices.len());
                        close = true;
                    }
                    Err(error) => self.report_error(error),
                }
            }
            if close {
                self.editor.shift_open = false;
            }
        }
        if self.editor.replace_open {
            let mut close = false;
            let mut apply = false;
            egui::Modal::new(egui::Id::new("subtitle_replace")).show(context, |ui| {
                ui.heading("Tìm và thay thế");
                ui.label("Tìm");
                self.editor.replace_recount |=
                    ui.text_edit_singleline(&mut self.editor.find).changed();
                ui.label("Thay bằng");
                self.editor.replace_recount |= ui
                    .text_edit_singleline(&mut self.editor.replacement)
                    .changed();
                ui.horizontal(|ui| {
                    self.editor.replace_recount |=
                        ui.checkbox(&mut self.editor.in_text, "Lời gốc").changed();
                    self.editor.replace_recount |= ui
                        .checkbox(&mut self.editor.in_translation, "Bản dịch")
                        .changed();
                    self.editor.replace_recount |= ui
                        .checkbox(&mut self.editor.match_case, "Phân biệt hoa thường")
                        .changed();
                });
                if self.editor.replace_recount {
                    self.editor.replace_count = subtitles::replace(
                        &mut self.editor.entries.clone(),
                        &self.editor.find,
                        &self.editor.replacement,
                        self.editor.in_text,
                        self.editor.in_translation,
                        self.editor.match_case,
                    );
                    self.editor.replace_recount = false;
                }
                let (total, lines) = self.editor.replace_count;
                ui.label(format!("{total} chỗ khớp trong {lines} câu."));
                if ui
                    .add_enabled(total > 0, egui::Button::new("Thay tất cả"))
                    .clicked()
                {
                    apply = true;
                }
                if ui.button("Bỏ qua").clicked() {
                    close = true;
                }
            });
            if apply {
                let (total, lines) = subtitles::replace(
                    &mut self.editor.entries,
                    &self.editor.find,
                    &self.editor.replacement,
                    self.editor.in_text,
                    self.editor.in_translation,
                    self.editor.match_case,
                );
                self.editor.changed();
                self.editor.refresh_draft();
                self.editor.status = format!("Đã thay {total} chỗ trong {lines} câu.");
                close = true;
            }
            if close {
                self.editor.replace_open = false;
            }
        }
    }
}
