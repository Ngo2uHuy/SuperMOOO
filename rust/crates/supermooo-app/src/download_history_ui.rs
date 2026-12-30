use super::{NativeApp, egui};
use crate::backend::LibraryCommand;
use serde_json::Value;
use std::{collections::HashSet, path::PathBuf, time::Instant};
use supermooo_core::platform;
use supermooo_data::{
    library::PAGE,
    media_files::{HistoryFile, MediaFileRecord},
};

#[derive(Default)]
pub(super) struct State {
    visible: bool,
    rows: Vec<MediaFileRecord>,
    selected: HashSet<i64>,
    current: Option<i64>,
    loaded: bool,
    dirty: bool,
    loading: bool,
    pending: Option<String>,
    confirm_delete: Option<Vec<HistoryFile>>,
    closing_preview: bool,
    offset: usize,
    has_next: bool,
}

impl NativeApp {
    pub(super) fn download_preview_visible(&mut self) {
        let visible = self.selected == "S09"
            && self.download_history.visible
            && self.download_preview.has_source();
        if let Err(error) = self.download_preview.visible(visible) {
            self.report_error(error.to_string());
        }
    }

    pub(super) fn download_preview_panel(&mut self, context: &egui::Context) {
        if !self.download_history.visible || !self.download_preview.has_source() {
            return;
        }
        let occluded = self.show_help
            || self.confirm_exit
            || !self.errors.is_empty()
            || self.confirm_retry.is_some()
            || self.confirm_restart.is_some()
            || self.download_history.confirm_delete.is_some();
        let error = egui::SidePanel::right("download-native-preview")
            .min_width(280.0)
            .default_width(400.0)
            .resizable(true)
            .show(context, |ui| {
                if ui.button("Đóng xem trước").clicked() {
                    return self.download_preview.clear().err().map(|e| e.to_string());
                }
                self.download_preview.show(ui, occluded)
            })
            .inner;
        if let Some(error) = error {
            self.report_error(error);
        }
    }

    pub(super) fn download_history_received(
        &mut self,
        result: Result<Vec<MediaFileRecord>, String>,
    ) {
        let state = &mut self.download_history;
        state.loading = false;
        match result {
            Ok(mut rows) => {
                if rows.is_empty() && state.offset > 0 {
                    state.offset = state.offset.saturating_sub(PAGE);
                    state.dirty = true;
                }
                state.has_next = rows.len() > PAGE;
                rows.truncate(PAGE);
                state
                    .selected
                    .retain(|id| rows.iter().any(|row| row.id == *id));
                state.current = state
                    .current
                    .filter(|id| rows.iter().any(|row| row.id == *id));
                state.rows = rows;
            }
            Err(error) => self.report_error(error),
        }
    }

    fn refresh_download_history(&mut self) {
        let state = &mut self.download_history;
        state.loaded = true;
        state.dirty = false;
        state.loading = true;
        self.backend
            .load_download_history(&self.runtime, state.offset, self.events.clone());
    }

    fn delete_download_history(&mut self, files: Vec<HistoryFile>) {
        if files.is_empty() || self.download_history.pending.is_some() {
            return;
        }
        match self.backend.submit_library_for(
            &self.runtime,
            LibraryCommand::DeleteHistory { files },
            "screen:S09",
            self.events.clone(),
        ) {
            Ok(id) => self.download_history.pending = Some(id),
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn download_history_finished(&mut self, id: &str, result: &Result<Value, String>) {
        let state = &mut self.download_history;
        if result.is_ok() || state.pending.as_deref() == Some(id) {
            state.dirty = true;
        }
        if state.pending.as_deref() != Some(id) {
            return;
        }
        state.pending = None;
        if let Ok(value) = result {
            let count = value["historyRemoved"].as_array().map_or(0, Vec::len);
            if count > 0 {
                self.toast = Some((format!("Đã xoá {count} file khỏi kho."), Instant::now()));
                self.library_changed();
            }
            if let Some(errors) = value["errors"]
                .as_array()
                .filter(|errors| !errors.is_empty())
            {
                self.report_error(
                    errors
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
            }
        }
    }

    pub(super) fn download_history_panel(&mut self, ui: &mut egui::Ui) -> bool {
        let state = &mut self.download_history;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut state.visible, false, "Quét và tải video");
            ui.selectable_value(&mut state.visible, true, "Kho file đã tải");
        });
        if !state.visible {
            return false;
        }
        let busy = state.loading || state.pending.is_some();
        let mut refresh = !busy && (!state.loaded || state.dirty);
        let mut open = None;
        let mut preview = None;
        let mut reveal = None;
        let mut copy = None;
        let mut delete = None;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("Làm mới"))
                .clicked()
            {
                refresh = true;
            }
            if ui.button("Chọn tất cả").clicked() {
                state.selected.extend(state.rows.iter().map(|row| row.id));
            }
            if ui.button("Bỏ chọn").clicked() {
                state.selected.clear();
                state.current = None;
            }
            let current = state.rows.iter().find(|row| Some(row.id) == state.current);
            let selected: Vec<_> = if state.selected.is_empty() {
                current.into_iter().collect()
            } else {
                state
                    .rows
                    .iter()
                    .filter(|row| state.selected.contains(&row.id))
                    .collect()
            };
            if ui
                .add_enabled(current.is_some(), egui::Button::new("Mở file"))
                .clicked()
            {
                open = current.map(|row| PathBuf::from(&row.path));
            }
            if ui
                .add_enabled(current.is_some(), egui::Button::new("Xem trước"))
                .clicked()
            {
                preview = current.map(|row| PathBuf::from(&row.path));
            }
            if ui
                .add_enabled(
                    !selected.is_empty(),
                    egui::Button::new("Sao chép đường dẫn"),
                )
                .clicked()
            {
                copy = Some(
                    selected
                        .iter()
                        .map(|row| row.path.as_str())
                        .collect::<Vec<_>>()
                        .join("\r\n"),
                );
            }
            let pressed_delete = state.confirm_delete.is_none()
                && ui.input(|input| input.key_pressed(egui::Key::Delete));
            if ui
                .add_enabled(!busy && !selected.is_empty(), egui::Button::new("Xoá file"))
                .clicked()
                || pressed_delete && !busy && !selected.is_empty()
            {
                delete = Some(selected.iter().map(|row| row.id).collect());
            }
            if busy {
                ui.spinner();
            }
        });
        if state.rows.is_empty() && !busy {
            ui.weak("Chưa có file tải hoặc thành phẩm.");
        }
        egui::ScrollArea::horizontal().show(ui, |ui| {
            egui::Grid::new("download_history")
                .striped(true)
                .show(ui, |ui| {
                    for caption in [
                        "Chọn",
                        "Tên file",
                        "Loại",
                        "Định dạng",
                        "Dung lượng",
                        "Nguồn",
                    ] {
                        ui.strong(caption);
                    }
                    ui.end_row();
                    for row in &state.rows {
                        let path = PathBuf::from(&row.path);
                        let mut checked = state.selected.contains(&row.id);
                        if ui
                            .push_id(row.id, |ui| ui.checkbox(&mut checked, ""))
                            .inner
                            .changed()
                        {
                            if checked {
                                state.selected.insert(row.id);
                            } else {
                                state.selected.remove(&row.id);
                            }
                        }
                        let name = path
                            .file_name()
                            .map_or(row.path.as_str().into(), |name| name.to_string_lossy());
                        let item = ui
                            .selectable_label(state.current == Some(row.id), name.as_ref())
                            .on_hover_text(&row.path);
                        if item.clicked() {
                            state.current = Some(row.id);
                        }
                        if item.double_clicked() {
                            open = Some(path.clone());
                        }
                        item.context_menu(|ui| {
                            if ui.button("Mở file").clicked() {
                                open = Some(path.clone());
                                ui.close();
                            }
                            if ui.button("Xem trước").clicked() {
                                preview = Some(path.clone());
                                ui.close();
                            }
                            if ui.button("Mở thư mục chứa file").clicked() {
                                reveal = Some(path.clone());
                                ui.close();
                            }
                            if ui.button("Sao chép đường dẫn").clicked() {
                                copy = Some(row.path.clone());
                                ui.close();
                            }
                            if ui
                                .add_enabled(!busy, egui::Button::new("Xoá file"))
                                .clicked()
                            {
                                delete = Some(vec![row.id]);
                                ui.close();
                            }
                        });
                        ui.label(if row.kind == "download" {
                            "Tải về"
                        } else {
                            "Thành phẩm"
                        });
                        ui.label(row.operation.as_deref().unwrap_or(""));
                        ui.label(format_size(row.size_bytes));
                        let source = row.source_url.as_deref().unwrap_or("");
                        ui.add_sized([260.0, 0.0], egui::Label::new(source).truncate())
                            .on_hover_text(source);
                        ui.end_row();
                    }
                });
        });
        if state.offset > 0 || state.has_next {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!busy && state.offset > 0, egui::Button::new("Trang trước"))
                    .clicked()
                {
                    state.offset -= PAGE;
                    refresh = true;
                }
                ui.label(format!("Trang {}", state.offset / PAGE + 1));
                if ui
                    .add_enabled(!busy && state.has_next, egui::Button::new("Trang sau"))
                    .clicked()
                {
                    state.offset += PAGE;
                    refresh = true;
                }
            });
        }
        let mut preview_error = None;
        if let Some(ids) = delete {
            if state.rows.iter().any(|row| {
                ids.contains(&row.id)
                    && self.download_preview.source_path() == Some(std::path::Path::new(&row.path))
            }) {
                preview_error = self.download_preview.clear().err();
                self.download_preview.shutdown();
                state.closing_preview = !self.download_preview.is_closed();
            }
            state.confirm_delete = Some(
                state
                    .rows
                    .iter()
                    .filter(|row| ids.contains(&row.id))
                    .map(|row| HistoryFile {
                        id: row.id,
                        path: row.path.clone(),
                    })
                    .collect(),
            );
        }
        let mut confirmed = None;
        if let Some(files) = &state.confirm_delete {
            state.closing_preview &= !self.download_preview.is_closed();
            if state.closing_preview {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(30));
            }
            egui::Modal::new(egui::Id::new("download-history-delete")).show(ui.ctx(), |ui| {
                ui.heading("Xoá file");
                ui.label(format!(
                    "Xoá {} file khỏi ổ đĩa? Không thể hoàn tác.",
                    files.len()
                ));
                for file in files.iter().take(10) {
                    ui.label(
                        PathBuf::from(&file.path)
                            .file_name()
                            .map_or(file.path.as_str().into(), |name| name.to_string_lossy())
                            .as_ref(),
                    );
                }
                if files.len() > 10 {
                    ui.label(format!("Và {} file khác", files.len() - 10));
                }
                ui.horizontal(|ui| {
                    if ui.button("Huỷ").clicked() {
                        confirmed = Some(false);
                    }
                    if ui
                        .add_enabled(!busy && !state.closing_preview, egui::Button::new("Xoá"))
                        .clicked()
                    {
                        confirmed = Some(true);
                    }
                });
            });
        }
        let files = confirmed.and_then(|confirm| state.confirm_delete.take().filter(|_| confirm));
        if let Some(error) = preview_error {
            self.report_error(error.to_string());
        }
        if let Some(files) = files {
            self.delete_download_history(files);
        } else if refresh {
            self.refresh_download_history();
        }
        if let Some(path) = open
            && let Err(error) = platform::open_media_file(&path)
        {
            self.report_error(error.to_string());
        }
        if let Some(path) = preview {
            let result = self
                .download_preview
                .open(&self.backend.paths, &path)
                .and_then(|()| self.download_preview.visible(true));
            if let Err(error) = result {
                self.report_error(error.to_string());
            }
        }
        if let Some(path) = reveal
            && let Err(error) = platform::reveal_file(&path)
        {
            self.report_error(error.to_string());
        }
        if let Some(path) = copy {
            ui.ctx().copy_text(path);
            self.toast = Some(("Đã sao chép đường dẫn.".into(), Instant::now()));
        }
        true
    }
}

fn format_size(value: Option<i64>) -> String {
    let Some(value) = value.filter(|value| *value >= 0) else {
        return "—".into();
    };
    let value = value as f64;
    for (unit, divisor) in [("GB", 1e9), ("MB", 1e6), ("KB", 1e3)] {
        if value >= divisor {
            return format!("{:.1} {unit}", value / divisor);
        }
    }
    format!("{} B", value as i64)
}
