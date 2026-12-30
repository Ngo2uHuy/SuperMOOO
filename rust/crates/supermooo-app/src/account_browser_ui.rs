use super::{NativeApp, combo, egui};
use crate::backend::{Event, account_browser_backend::WindowState};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};
use supermooo_core::AppResult;
use supermooo_data::settings::{SettingsStore, field};

const SECTION: &str = "account.browser";
const VERIFICATION: &str = "NeedsVerification";
const REFRESH: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct State {
    search: String,
    platform: String,
    selected: HashSet<String>,
    windows: HashMap<String, WindowState>,
    refreshed_at: Option<Instant>,
    columns: usize,
    auto_arrange: Option<bool>,
    operation: Option<String>,
    status: String,
    verification: Option<HashSet<String>>,
    verification_requested: bool,
    verification_pending: bool,
}

impl NativeApp {
    pub(super) fn account_browser_panel(&mut self, ui: &mut egui::Ui) {
        let state = &mut self.account_browser;
        let refresh = ui.button("Làm mới trạng thái cửa sổ").clicked()
            || state
                .refreshed_at
                .is_none_or(|time| time.elapsed() >= REFRESH);
        if refresh {
            state.refreshed_at = Some(Instant::now());
            match self.backend.browser_states() {
                Ok(states) => state.windows = states,
                Err(error) => state.status = error.to_string(),
            }
        }
        ui.ctx().request_repaint_after(REFRESH);
        let load_verification = !state.verification_requested
            || state.verification.is_none()
                && !state.verification_pending
                && ui.button("Đọc lại dấu xác minh").clicked();
        let mut platforms = self
            .connections
            .iter()
            .map(|row| row.platform.as_str())
            .collect::<Vec<_>>();
        platforms.sort_unstable();
        platforms.dedup();
        let platforms = std::iter::once((String::new(), "Tất cả nền tảng"))
            .chain(platforms.into_iter().map(|name| (name.to_owned(), name)))
            .collect::<Vec<_>>();
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut state.search).hint_text("Tìm tài khoản"));
            combo(
                ui,
                "s23_browser_platform",
                &mut state.platform,
                &platforms,
                self.filters.entry("s23_browser_platform").or_default(),
            );
        });
        let search = state.search.trim().to_lowercase();
        let visible = self
            .connections
            .iter()
            .filter(|row| {
                row.mode != "web_session"
                    && (state.platform.is_empty() || state.platform == row.platform)
                    && row.display_name.to_lowercase().contains(&search)
            })
            .collect::<Vec<_>>();
        for row in &self.connections {
            if row.mode == "web_session" {
                state.selected.remove(&row.id);
            }
        }
        let busy = state.operation.is_some();
        let mut open = false;
        let mut arrange = false;
        let mut focus = None;
        let mut mark = None;
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Chọn tất cả đang lọc").clicked() {
                    state
                        .selected
                        .extend(visible.iter().map(|row| row.id.clone()));
                }
                if ui.button("Bỏ chọn").clicked() {
                    state.selected.clear();
                }
                let choices = [
                    (0, "Tự động"),
                    (1, "1 cột"),
                    (2, "2 cột"),
                    (3, "3 cột"),
                    (4, "4 cột"),
                    (5, "5 cột"),
                    (6, "6 cột"),
                ];
                combo(
                    ui,
                    "s23_browser_columns",
                    &mut state.columns,
                    &choices,
                    self.filters.entry("s23_browser_columns").or_default(),
                );
                ui.checkbox(state.auto_arrange.get_or_insert(true), "Tự xếp sau khi mở");
            });
            if visible.is_empty() {
                ui.label("Không có tài khoản phù hợp.");
            }
            for row in &visible {
                ui.push_id(&row.id, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let mut checked = state.selected.contains(&row.id);
                        if ui
                            .add(egui::Checkbox::new(&mut checked, &row.display_name))
                            .changed()
                        {
                            if checked {
                                state.selected.insert(row.id.clone());
                            } else {
                                state.selected.remove(&row.id);
                            }
                        }
                        ui.label(&row.platform);
                        let window = state.windows.get(&row.id);
                        ui.label(window.map_or("Chưa mở trong phiên này", |window| window.status));
                        let count = window.map_or(0, |window| window.count);
                        if count > 0 {
                            ui.label(format!("{count} cửa sổ"));
                            if ui.button("Đưa lên trước").clicked() {
                                focus = Some(row.id.clone());
                            }
                        }
                        if let Some(verification) = &state.verification {
                            let marked = verification.contains(&row.id);
                            let label = if marked {
                                "Đã xác minh"
                            } else {
                                "Đánh dấu cần xác minh"
                            };
                            if marked {
                                ui.label("Cần xác minh");
                            }
                            if ui
                                .add_enabled(!state.verification_pending, egui::Button::new(label))
                                .clicked()
                            {
                                mark = Some((row.id.clone(), !marked));
                            }
                        }
                    });
                });
            }
            let selected = visible.iter().any(|row| state.selected.contains(&row.id));
            ui.horizontal_wrapped(|ui| {
                open = ui
                    .add_enabled(selected, egui::Button::new("Mở tài khoản đã chọn"))
                    .clicked();
                arrange = ui
                    .add_enabled(selected, egui::Button::new("Xếp lưới đã chọn"))
                    .clicked();
            });
        });
        if let Some(operation) = &state.operation {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button("Dừng mở").clicked() {
                    self.backend.cancel(operation);
                }
            });
        }
        if !state.status.is_empty() {
            ui.label(&state.status);
        }
        let ids = visible
            .iter()
            .filter(|row| state.selected.contains(&row.id))
            .map(|row| row.id.clone())
            .collect::<Vec<_>>();
        if open {
            let columns = state.auto_arrange.unwrap_or(true).then_some(state.columns);
            match self.backend.open_account_browsers(
                &self.runtime,
                ids,
                columns,
                self.events.clone(),
            ) {
                Ok(id) => {
                    state.operation = Some(id);
                    state.status = "Đang chuẩn bị mở trình duyệt…".into();
                }
                Err(error) => self.report_error(error.to_string()),
            }
        } else if arrange {
            match self.backend.arrange_account_browsers(&ids, state.columns) {
                Ok(message) => {
                    state.status = message.clone();
                    self.toast = Some((message, Instant::now()));
                }
                Err(error) => self.report_error(error.to_string()),
            }
        } else if let Some(id) = focus
            && let Err(error) = self.backend.focus_account_browser(&id)
        {
            self.report_error(error.to_string());
        }
        if load_verification || mark.is_some() {
            self.account_browser.verification_requested = true;
            self.account_browser.verification_pending = true;
            let settings = self.backend.settings.clone();
            let events = self.events.clone();
            self.runtime.spawn_blocking(move || {
                let result = verification(&settings, mark);
                events.send(Event::BrowserVerification(
                    result.map_err(|error| error.to_string()),
                ));
            });
        }
    }

    pub(super) fn browser_batch_progress(
        &mut self,
        id: &str,
        index: usize,
        total: usize,
        name: &str,
    ) {
        if self.account_browser.operation.as_deref() == Some(id) {
            self.account_browser.status = format!("Đang mở {index}/{total} · {name}");
        }
    }

    pub(super) fn browser_batch_finished(
        &mut self,
        id: &str,
        message: String,
        errors: Vec<String>,
    ) {
        if self.account_browser.operation.as_deref() != Some(id) {
            return;
        }
        self.account_browser.operation = None;
        self.account_browser.refreshed_at = None;
        self.account_browser.status = message.clone();
        self.toast = Some((message, Instant::now()));
        if !errors.is_empty() {
            self.report_error(errors.join("\n"));
        }
    }

    pub(super) fn browser_verification_received(
        &mut self,
        result: Result<HashSet<String>, String>,
    ) {
        self.account_browser.verification_pending = false;
        match result {
            Ok(marked) => self.account_browser.verification = Some(marked),
            Err(error) => self.report_error(error),
        }
    }
}

fn verification(
    settings: &SettingsStore,
    mark: Option<(String, bool)>,
) -> AppResult<HashSet<String>> {
    let parse = |value: &Value| -> AppResult<HashSet<String>> {
        Ok(field(value, VERIFICATION)
            .cloned()
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default())
    };
    if let Some((id, marked)) = mark {
        settings.update_object(SECTION, |values| {
            let key = values
                .keys()
                .find(|key| key.eq_ignore_ascii_case(VERIFICATION))
                .cloned()
                .unwrap_or_else(|| VERIFICATION.into());
            let mut ids: HashSet<String> = values
                .get(&key)
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default();
            if marked {
                ids.insert(id);
            } else {
                ids.remove(&id);
            }
            values.insert(key, serde_json::to_value(ids)?);
            Ok(())
        })?;
    }
    parse(&settings.get(SECTION)?)
}
