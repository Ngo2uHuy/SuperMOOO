use super::{NativeApp, combo, egui};
use crate::backend::{telegram_backend, viral_backend::Period};
use serde_json::Value;
use std::time::Instant;

#[derive(Default)]
pub(super) struct State {
    config: telegram_backend::Settings,
    chat_id: String,
    token: String,
    token_present: bool,
    loaded: bool,
    load_failed: bool,
    pending: bool,
    test_job: Option<String>,
    period: Period,
}

impl NativeApp {
    pub(super) fn telegram_panel(&mut self, ui: &mut egui::Ui) {
        if !self.telegram.loaded
            && !self.telegram.pending
            && (!self.telegram.load_failed || ui.button("Thử đọc lại cấu hình Telegram").clicked())
        {
            self.telegram.pending = true;
            telegram_backend::load_form(&self.backend, &self.runtime, self.events.clone());
        }
        if !self.telegram.loaded {
            if self.telegram.pending {
                ui.spinner();
            }
            return;
        }
        let state = &mut self.telegram;
        let mut save = false;
        let mut test = false;
        ui.add_enabled_ui(!state.pending && state.test_job.is_none(), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut state.config.daily, "Hằng ngày");
                ui.checkbox(&mut state.config.weekly, "Thứ Hai");
                ui.checkbox(&mut state.config.monthly, "Ngày 1");
                ui.label("Giờ");
                ui.add(egui::TextEdit::singleline(&mut state.config.time).desired_width(70.0));
                ui.label("Top");
                ui.add(egui::DragValue::new(&mut state.config.top).range(1..=30));
            });
            ui.horizontal_wrapped(|ui| {
                let regions = crate::backend::keyword_backend::REGIONS
                    .map(|(id, label)| (id.to_owned(), label));
                combo(
                    ui,
                    "telegram_region",
                    &mut state.config.region,
                    &regions,
                    self.filters.entry("telegram_region").or_default(),
                );
                ui.checkbox(&mut state.config.include_music, "Bảng nhạc");
                ui.checkbox(&mut state.config.include_searches, "Top tìm kiếm");
            });
            ui.horizontal_wrapped(|ui| {
                for (source, label) in telegram_backend::PLATFORMS {
                    let mut selected = state.config.platforms.contains(&source);
                    if ui.checkbox(&mut selected, label).changed() {
                        if selected {
                            state.config.platforms.push(source);
                        } else {
                            state.config.platforms.retain(|item| *item != source);
                        }
                    }
                }
            });
            ui.add(
                egui::TextEdit::singleline(&mut state.chat_id)
                    .hint_text("Chat ID Telegram")
                    .desired_width(260.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut state.token)
                    .password(true)
                    .hint_text(if state.token_present {
                        "Đã lưu Bot Token · để trống để giữ"
                    } else {
                        "Bot Token Telegram"
                    })
                    .desired_width(360.0),
            );
            ui.horizontal_wrapped(|ui| {
                ui.label("Kỳ gửi thử");
                combo(
                    ui,
                    "telegram_period",
                    &mut state.period,
                    &[
                        (Period::Today, "Hôm nay"),
                        (Period::Week, "Tuần"),
                        (Period::Month, "Tháng"),
                    ],
                    self.filters.entry("telegram_period").or_default(),
                );
                save = ui.button("Lưu cấu hình Telegram").clicked();
                test = ui.button("Gửi thử ngay").clicked();
            });
            ui.label("Lịch gửi dùng giờ máy và chạy khi ứng dụng đang mở.");
        });
        if state.pending {
            ui.spinner();
        }
        if let Some(id) = &state.test_job {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Đang lấy dữ liệu và gửi báo cáo Telegram…");
                if ui.button("Dừng").clicked() {
                    self.backend.cancel(id);
                }
            });
        }
        if save || test {
            let period = test.then_some(state.period);
            state.pending = true;
            telegram_backend::submit_save(
                &self.backend,
                &self.runtime,
                state.config.clone(),
                state.chat_id.clone(),
                std::mem::take(&mut state.token),
                period,
                self.events.clone(),
            );
        }
    }

    pub(super) fn telegram_loaded(
        &mut self,
        result: Result<(telegram_backend::Settings, String, bool), String>,
    ) {
        self.telegram.pending = false;
        match result {
            Ok((config, chat_id, token_present)) => {
                self.telegram.loaded = true;
                self.telegram.load_failed = false;
                self.telegram.config = config;
                self.telegram.chat_id = chat_id;
                self.telegram.token_present = token_present;
            }
            Err(error) => {
                self.telegram.load_failed = true;
                self.report_error(error);
            }
        }
    }

    pub(super) fn telegram_saved(
        &mut self,
        test_period: Option<Period>,
        result: Result<bool, String>,
    ) {
        self.telegram.pending = false;
        match result {
            Ok(has_new_token) => {
                self.telegram.token_present |= has_new_token;
                self.toast = Some(("Đã lưu cấu hình Telegram.".into(), Instant::now()));
                if let Some(period) = test_period {
                    match self.backend.submit_telegram_report(
                        &self.runtime,
                        period,
                        self.events.clone(),
                    ) {
                        Ok(id) => self.telegram.test_job = Some(id),
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
            }
            Err(error) => self.report_error(error),
        }
    }

    pub(super) fn telegram_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if self.telegram.test_job.as_deref() != Some(id) {
            return;
        }
        self.telegram.test_job = None;
        if let Ok(value) = result {
            self.toast = Some((
                value["message"]
                    .as_str()
                    .unwrap_or("Đã gửi báo cáo Telegram.")
                    .into(),
                Instant::now(),
            ));
        }
    }
}
