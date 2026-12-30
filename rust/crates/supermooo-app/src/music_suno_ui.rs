use super::{NativeApp, egui};
use crate::backend::MusicCommand;
use serde_json::Value;
use std::{path::PathBuf, time::Instant};
use supermooo_publishing::suno::{self, Action, Outcome, Tool};

#[path = "music_suno_form.rs"]
mod form;

#[derive(Default)]
pub(super) struct State {
    requested_status: bool,
    connected: bool,
    tools: Vec<Tool>,
    selected: usize,
    search: String,
    url_search: String,
    arguments: Value,
    raw: Option<String>,
    result: String,
    urls: Vec<String>,
    audio_url: String,
    pending: Option<(String, bool)>,
    confirmation: Option<Action>,
}

impl NativeApp {
    pub(super) fn suno_panel(&mut self, ui: &mut egui::Ui, busy: bool) {
        let state = &mut self.music.suno;
        let mut action = (!state.requested_status).then_some(Action::Status);
        state.requested_status = true;
        let enabled = !busy && state.pending.is_none();
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Kết nối Suno").clicked() {
                    action = Some(Action::Connect);
                }
                if ui
                    .add_enabled(state.connected, egui::Button::new("Ngắt kết nối Suno"))
                    .clicked()
                {
                    state.confirmation = Some(Action::Disconnect);
                }
                if ui
                    .add_enabled(state.connected, egui::Button::new("Tải công cụ Suno"))
                    .clicked()
                {
                    action = Some(Action::List);
                }
                ui.weak(if state.connected {
                    "Đã kết nối"
                } else {
                    "Chưa kết nối"
                });
            });
        });

        let mut input_error = None;
        ui.add_enabled_ui(enabled && state.connected, |ui| {
            if state.tools.is_empty() {
                return;
            }
            let choices = state
                .tools
                .iter()
                .enumerate()
                .map(|(index, tool)| (index, tool.title.as_str()))
                .collect::<Vec<_>>();
            if super::combo(
                ui,
                "suno_tool",
                &mut state.selected,
                &choices,
                &mut state.search,
            ) {
                state.arguments = serde_json::json!({});
                state.raw = None;
            }
            let Some(tool) = state.tools.get(state.selected) else {
                return;
            };
            if !tool.description.is_empty() {
                ui.label(&tool.description);
            }
            if state.raw.is_none() {
                form::edit(ui, &tool.schema, &tool.schema, &mut state.arguments, 0);
            }
            let mut raw = state.raw.is_some();
            if ui.checkbox(&mut raw, "Nhập tham số JSON").changed() {
                state.raw = raw.then(|| {
                    serde_json::to_string_pretty(&state.arguments).unwrap_or_else(|_| "{}".into())
                });
            }
            if let Some(raw) = &mut state.raw {
                ui.add(
                    egui::TextEdit::multiline(raw)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY)
                        .hint_text("{}")
                        .char_limit(262144),
                );
            }
            if ui.button("Chạy công cụ đã chọn").clicked() {
                let arguments = match &state.raw {
                    Some(raw) => {
                        serde_json::from_str(raw).map_err(|_| "Tham số Suno phải là JSON hợp lệ.")
                    }
                    None => Ok(state.arguments.clone()),
                };
                match arguments {
                    Ok(arguments) => {
                        let call = Action::Call {
                            name: tool.name.clone(),
                            arguments,
                            confirmed: true,
                        };
                        if tool.read_only {
                            action = Some(call);
                        } else {
                            state.confirmation = Some(call);
                        }
                    }
                    Err(error) => input_error = Some(error),
                }
            }
        });

        if !state.urls.is_empty() {
            let items = state
                .urls
                .iter()
                .map(|url| (url.clone(), url.split('?').next().unwrap_or(url)))
                .collect::<Vec<_>>();
            super::combo(
                ui,
                "suno_audio",
                &mut state.audio_url,
                &items,
                &mut state.url_search,
            );
        }
        ui.label("URL audio Suno");
        ui.add(
            egui::TextEdit::singleline(&mut state.audio_url)
                .hint_text("https://…")
                .desired_width(f32::INFINITY)
                .char_limit(2048),
        );
        let import = ui
            .add_enabled(
                enabled && self.music.project.is_some() && !state.audio_url.trim().is_empty(),
                egui::Button::new("Nhập audio Suno"),
            )
            .clicked();
        let audio_url = import.then(|| state.audio_url.clone());
        if !state.result.is_empty() {
            ui.collapsing("Kết quả Suno", |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("suno_result")
                    .max_height(180.0)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(&state.result).wrap());
                    });
            });
        }
        if let Some((id, _)) = &state.pending {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Đang xử lý Suno…");
                if ui.button("Hủy").clicked() {
                    self.backend.cancel(id);
                }
            });
        }

        if state.confirmation.is_some() {
            let mut confirm = false;
            let mut close = false;
            egui::Modal::new(egui::Id::new("suno_confirmation")).show(ui.ctx(), |ui| {
                let disconnect = matches!(state.confirmation, Some(Action::Disconnect));
                ui.heading(if disconnect {
                    "Ngắt kết nối Suno?"
                } else {
                    "Chạy công cụ Suno?"
                });
                ui.label(if disconnect {
                    "SuperMOOO sẽ thu hồi phiên đăng nhập Suno."
                } else {
                    "Công cụ này có thể dùng credit hoặc thay đổi thư viện Suno."
                });
                ui.horizontal(|ui| {
                    confirm = ui.button("Xác nhận").clicked();
                    close = ui.button("Hủy").clicked();
                });
            });
            if confirm {
                action = state.confirmation.take();
            }
            if close {
                state.confirmation = None;
            }
        }
        if let Some(error) = input_error {
            self.report_error(error.into());
        } else if let Some(url) = audio_url {
            self.music_submit(MusicCommand::ImportUrl {
                path: PathBuf::from(self.music.path.trim()),
                url,
                draft: self.music_draft(),
            });
        } else if let Some(action) = action {
            let status_only = matches!(action, Action::Status);
            match self
                .backend
                .submit_suno(&self.runtime, action, self.events.clone())
            {
                Ok(id) => self.music.suno.pending = Some((id, status_only)),
                Err(error) => self.report_error(error.to_string()),
            }
        }
    }

    pub(in crate::ui) fn suno_finished(&mut self, id: String, result: Result<Outcome, String>) {
        let state = &mut self.music.suno;
        let Some((pending, status_only)) = &state.pending else {
            return;
        };
        if pending != &id {
            return;
        }
        let status_only = *status_only;
        state.pending = None;
        let notice = match result {
            Ok(Outcome::Connected(connected)) => {
                state.connected = connected;
                state.tools.clear();
                state.confirmation = None;
                state.result.clear();
                state.urls.clear();
                if !status_only {
                    state.audio_url.clear();
                }
                if status_only {
                    return;
                }
                if connected {
                    "Đã kết nối Suno.".into()
                } else {
                    "Đã ngắt kết nối Suno.".into()
                }
            }
            Ok(Outcome::Tools(tools)) => {
                state.tools = tools;
                state.selected = 0;
                state.arguments = serde_json::json!({});
                state.raw = None;
                format!("Đã tải {} công cụ Suno.", state.tools.len())
            }
            Ok(Outcome::Result(value)) => {
                state.result = serde_json::to_string_pretty(&value)
                    .unwrap_or_default()
                    .chars()
                    .take(32_000)
                    .collect();
                state.urls.clear();
                collect_audio_urls(&value, "", 0, &mut state.urls);
                if let Some(url) = state.urls.first() {
                    state.audio_url.clone_from(url);
                }
                "Đã chạy công cụ Suno.".into()
            }
            Err(error) => {
                self.report_error(error);
                return;
            }
        };
        self.toast = Some((notice, Instant::now()));
    }
}

fn collect_audio_urls(value: &Value, label: &str, depth: usize, output: &mut Vec<String>) {
    if depth >= 20 || output.len() >= 50 {
        return;
    }
    match value {
        Value::String(text) => {
            if text.trim_start().starts_with(['{', '['])
                && let Ok(nested) = serde_json::from_str::<Value>(text)
            {
                collect_audio_urls(&nested, label, depth + 1, output);
            } else if let Ok(url) = suno::audio_url(text) {
                let path = url.path().to_ascii_lowercase();
                if (label.to_ascii_lowercase().contains("audio")
                    || path.ends_with(".mp3")
                    || path.ends_with(".wav"))
                    && !output.iter().any(|item| item == url.as_str())
                {
                    output.push(url.to_string());
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_audio_urls(item, label, depth + 1, output);
            }
        }
        Value::Object(items) => {
            for (key, item) in items {
                collect_audio_urls(item, key, depth + 1, output);
            }
        }
        _ => {}
    }
}
