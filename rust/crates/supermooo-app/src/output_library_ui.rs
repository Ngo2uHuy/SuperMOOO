use super::{Instant, NativeApp, egui};
use crate::backend::CampaignCommand;
use serde_json::Value;
use std::{path::PathBuf, time::Duration};
use supermooo_core::platform;
use supermooo_publishing::drafts::LibraryEntry;

#[derive(Default)]
pub(super) struct State {
    outputs_tab: bool,
    rows: Vec<LibraryEntry>,
    selected: Option<LibraryEntry>,
    filter: String,
    language_filter: String,
    tags: String,
    offset: i64,
    dirty: bool,
    loaded: bool,
    changed_at: Option<Instant>,
    pending: Option<String>,
    errors: Vec<String>,
}

impl NativeApp {
    fn output_library_submit(&mut self, command: CampaignCommand) {
        match self
            .backend
            .submit_campaign(&self.runtime, command, self.events.clone())
        {
            Ok(id) => self.output_library.pending = Some(id),
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn output_library_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if self.output_library.pending.as_deref() != Some(id) {
            if result.as_ref().is_ok_and(|_| {
                self.snapshot.jobs.iter().any(|job| {
                    job.id == id
                        && matches!(
                            job.job_type.as_str(),
                            "rust.avatar"
                                | "rust.dubbing"
                                | "rust.karaoke"
                                | "rust.timeline"
                                | "rust.youtube"
                                | "rust.reup"
                                | "rust.review"
                                | "rust.tts"
                        )
                })
            }) {
                self.output_library.dirty = true;
            }
            return;
        }
        let state = &mut self.output_library;
        state.pending = None;
        let Ok(value) = result else {
            return;
        };
        if let Some(rows) = value.get("publishingLibrary") {
            match serde_json::from_value::<Vec<LibraryEntry>>(rows.clone()) {
                Ok(rows) => state.rows = rows,
                Err(error) => self.report_error(error.to_string()),
            }
        } else if let Some(rows) = value["libraryImported"].as_array() {
            state.errors = serde_json::from_value(value["errors"].clone()).unwrap_or_default();
            state.dirty = true;
            state.offset = 0;
            self.toast = Some((
                format!("Đã đưa {} file vào kho đăng bài.", rows.len()),
                Instant::now(),
            ));
        } else if value.get("publishingLibrarySaved").is_some() {
            state.dirty = true;
            self.toast = Some(("Đã lưu thông tin video.".into(), Instant::now()));
        }
    }

    pub(super) fn output_library_panel(&mut self, ui: &mut egui::Ui) -> bool {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.output_library.outputs_tab, false, "Kho đăng bài");
            ui.selectable_value(
                &mut self.output_library.outputs_tab,
                true,
                "File thành phẩm",
            );
        });
        if self.output_library.outputs_tab {
            return false;
        }
        if self.output_library.pending.is_none()
            && (!self.output_library.loaded
                || self.output_library.dirty
                || self
                    .output_library
                    .changed_at
                    .is_some_and(|last| last.elapsed() >= Duration::from_millis(400)))
        {
            self.output_library.loaded = true;
            self.output_library.dirty = false;
            self.output_library.changed_at = None;
            self.output_library_submit(CampaignCommand::LibraryList {
                filter: self.output_library.filter.clone(),
                offset: self.output_library.offset,
            });
        }
        let state = &mut self.output_library;
        let mut error = None;
        let mut command = None;
        let mut compose = None;
        ui.add_enabled_ui(state.pending.is_none(), |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Thêm file").clicked() {
                    match platform::pick_movie_files() {
                        Ok(paths) if !paths.is_empty() => {
                            command = Some(CampaignCommand::LibraryImport { paths })
                        }
                        Ok(_) => {}
                        Err(err) => error = Some(err.to_string()),
                    }
                }
                if ui.button("Làm mới").clicked() {
                    state.dirty = true;
                }
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut state.filter)
                            .hint_text("Tìm video hoặc nhãn"),
                    )
                    .changed()
                {
                    state.offset = 0;
                    state.changed_at = Some(Instant::now());
                }
                if state.changed_at.is_some() {
                    ui.ctx().request_repaint_after(Duration::from_millis(400));
                }
            });
            let drops: Vec<_> = ui.ctx().input(|input| {
                input
                    .raw
                    .dropped_files
                    .iter()
                    .filter_map(|file| file.path.clone())
                    .collect()
            });
            if !drops.is_empty() {
                command = Some(CampaignCommand::LibraryImport { paths: drops });
            }
            for message in &state.errors {
                ui.colored_label(egui::Color32::LIGHT_RED, message);
            }
            egui::ScrollArea::vertical()
                .id_salt("publishing-library")
                .max_height(280.0)
                .show(ui, |ui| {
                    for row in &state.rows {
                        let selected = state
                            .selected
                            .as_ref()
                            .is_some_and(|selected| selected.id == row.id);
                        let label = if row.archived {
                            format!("{} · Lưu trữ", row.title)
                        } else {
                            row.title.clone()
                        };
                        if ui
                            .selectable_label(selected, label)
                            .on_hover_text(&row.path)
                            .clicked()
                        {
                            state.tags = row.tags.join(", ");
                            state.selected = Some(row.clone());
                        }
                    }
                });
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(state.offset > 0, egui::Button::new("Trang trước"))
                    .clicked()
                {
                    state.offset = (state.offset - 50).max(0);
                    state.dirty = true;
                }
                ui.label(format!("Trang {}", state.offset / 50 + 1));
                if ui
                    .add_enabled(state.rows.len() == 50, egui::Button::new("Trang sau"))
                    .clicked()
                {
                    state.offset += 50;
                    state.dirty = true;
                }
            });
            if let Some(row) = &mut state.selected {
                ui.separator();
                ui.weak(&row.source);
                ui.add(
                    egui::TextEdit::singleline(&mut row.title)
                        .hint_text("Tiêu đề")
                        .desired_width(f32::INFINITY),
                );
                ui.add(
                    egui::TextEdit::multiline(&mut row.caption)
                        .hint_text("Mô tả")
                        .desired_width(f32::INFINITY)
                        .desired_rows(2),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut state.tags)
                        .hint_text("Nhãn, cách nhau bằng dấu phẩy")
                        .desired_width(f32::INFINITY),
                );
                let languages: Vec<_> = std::iter::once(("", "Không đặt ngôn ngữ"))
                    .chain(supermooo_core::languages::ALL.iter().copied())
                    .collect();
                super::select(
                    ui,
                    "output-language",
                    &mut row.language,
                    &languages,
                    &mut state.language_filter,
                );
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut row.ai, "Nội dung AI");
                    ui.checkbox(&mut row.reupload, "Đăng lại");
                    ui.checkbox(&mut row.archived, "Lưu trữ");
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Lưu").clicked() {
                        row.tags = state
                            .tags
                            .split(',')
                            .map(str::trim)
                            .filter(|tag| !tag.is_empty())
                            .map(str::to_owned)
                            .collect();
                        command = Some(CampaignCommand::LibrarySave {
                            entry: Box::new(row.clone()),
                        });
                    }
                    let path = PathBuf::from(&row.path);
                    if ui.button("Mở file").clicked()
                        && let Err(err) = platform::open_media_file(&path)
                    {
                        error = Some(err.to_string());
                    }
                    if ui.button("Soạn bài").clicked() {
                        compose = Some((row.path.clone(), row.title.clone(), row.caption.clone()));
                    }
                });
            } else if state.rows.is_empty() {
                ui.label("Chưa có video phù hợp.");
            }
        });
        if let Some((path, title, caption)) = compose {
            self.publish_video = path;
            self.publish_title = title;
            self.publish_description = caption;
            self.selected = "S14";
        }
        if let Some(command) = command {
            self.output_library_submit(command);
        }
        if let Some(error) = error {
            self.report_error(error);
        }
        if self.output_library.pending.is_some() {
            ui.spinner();
        }
        self.jobs(ui, Some("screen:S21"));
        true
    }
}
