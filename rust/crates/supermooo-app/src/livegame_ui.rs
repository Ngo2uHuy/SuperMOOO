use super::{NativeApp, egui, ui_style};
use crate::backend::{
    LiveGameBackgroundRequest, LiveGameCommand, LiveGameMonitor, VoiceListOwner,
    livegame_weekly_since,
};
use crate::livegame_rules::{GiftBand, LiveRule, MAX_RULES, ObservedGift, RuleSettings};
use crate::livegame_speech::SpeechOptions;
use serde_json::Value;
use std::time::{Duration, Instant};
use supermooo_ai::tts::voices::VoiceInfo;
use supermooo_core::platform;
use supermooo_data::{livegame::Donor, settings::field};

#[derive(Default)]
pub(super) struct State {
    url: String,
    idle_minutes: String,
    simulated: bool,
    nickname: String,
    user_id: String,
    coins: String,
    text: String,
    kind: String,
    weekly: Vec<Donor>,
    monitor: LiveGameMonitor,
    monitor_at: Option<Instant>,
    confirm_stop: bool,
    pending: Option<String>,
    loaded: bool,
    status: String,
    port: String,
    preview: Option<String>,
    obs: Option<String>,
    speech: SpeechOptions,
    voices: Vec<VoiceInfo>,
    voice_filter: String,
    rules: Option<RuleSettings>,
    rules_dirty: bool,
    rule_actions: Vec<(String, String)>,
    gifts: Vec<ObservedGift>,
    gift_filter: String,
    action_filter: String,
    image_filter: String,
    image_provider: String,
    background_job: Option<String>,
}

impl State {
    fn idle(&self) -> u32 {
        self.idle_minutes.trim().parse().unwrap_or(10).clamp(1, 120)
    }
    fn coin_count(&self) -> u32 {
        self.coins.trim().parse().unwrap_or(1).clamp(1, 1_000_000)
    }
}

impl NativeApp {
    pub(super) fn livegame_voices_received(&mut self, outcome: Result<Vec<VoiceInfo>, String>) {
        match outcome {
            Ok(voices) => {
                self.livegame.voices = voices
                    .into_iter()
                    .filter(|voice| voice.provider_id.starts_with("native."))
                    .collect()
            }
            Err(error) => self.report_error(error),
        }
    }
    fn livegame_submit(&mut self, command: LiveGameCommand) {
        match self
            .backend
            .submit_livegame(&self.runtime, command, self.events.clone())
        {
            Ok(id) => self.livegame.pending = Some(id),
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn livegame_finished(&mut self, id: &str, outcome: &Result<Value, String>) {
        if self.livegame.background_job.as_deref() == Some(id) {
            self.livegame.background_job = None;
            if outcome.is_ok() {
                self.toast = Some((
                    "Đã tạo ba nền. Bắt đầu lại phiên để dùng gói mới.".into(),
                    Instant::now(),
                ));
            }
            return;
        }
        if self.livegame.pending.as_deref() != Some(id) {
            return;
        }
        self.livegame.pending = None;
        if let Ok(value) = outcome {
            if let Some(rows) = value.get("liveGameTop") {
                self.livegame.weekly = serde_json::from_value(rows.clone()).unwrap_or_default();
            }
            if let Some(status) = value.get("liveGameStatus").and_then(Value::as_str) {
                self.livegame.status = status.into();
            }
            if let Some(settings) = value
                .get("ruleSettings")
                .filter(|settings| !settings.is_null())
            {
                match serde_json::from_value(settings.clone()) {
                    Ok(settings) => {
                        self.livegame.rules = Some(settings);
                        self.livegame.rules_dirty = false;
                    }
                    Err(error) => self.report_error(error.to_string()),
                }
            }
            if let Some(gifts) = value.get("observedGifts") {
                self.livegame.gifts = serde_json::from_value(gifts.clone()).unwrap_or_default();
            }
            if let Some(actions) = value.get("actions") {
                self.livegame.rule_actions =
                    serde_json::from_value(actions.clone()).unwrap_or_default();
            }
            if value["liveGame"] == "started" {
                self.livegame.preview = value["preview"].as_str().map(str::to_owned);
                self.livegame.obs = value["obs"].as_str().map(str::to_owned);
            } else if value["liveGame"] == "stopped" {
                self.livegame.preview = None;
                self.livegame.obs = None;
            } else if value["liveGame"] == "windowOpen" {
                let message = if value["alreadyOpen"] == true {
                    "Cửa sổ Live tương tác đang mở."
                } else if value["previewMode"] == true {
                    "Đã mở cửa sổ xem thử."
                } else {
                    "Đã mở cửa sổ phát Chùa Online."
                };
                self.toast = Some((message.into(), Instant::now()));
            }
            self.livegame.status = self.backend.livegame_status();
            self.livegame.monitor = self.backend.livegame_monitor();
            self.livegame.monitor_at = Some(Instant::now());
        }
    }

    pub(super) fn livegame_panel(&mut self, ui: &mut egui::Ui) {
        if !self.livegame.loaded {
            self.livegame.loaded = true;
            let settings = self.backend.settings.get("livegame").unwrap_or_default();
            let images = self.backend.settings.get("ai.images").unwrap_or_default();
            self.livegame.image_provider = field(&images, "Provider")
                .and_then(Value::as_str)
                .unwrap_or("pollinations")
                .into();
            self.livegame.speech = SpeechOptions::from_settings(&settings);
            self.livegame.url = field(&settings, "TikFinityUrl")
                .and_then(Value::as_str)
                .unwrap_or("ws://localhost:21213/")
                .into();
            self.livegame.idle_minutes = field(&settings, "IdleReconnectMinutes")
                .and_then(Value::as_u64)
                .unwrap_or(10)
                .to_string();
            self.livegame.port = field(&settings, "Port")
                .and_then(Value::as_u64)
                .unwrap_or(18121)
                .to_string();
            self.livegame.simulated = true;
            self.livegame.kind = "gift".into();
            self.livegame.coins = "1".into();
            self.livegame.status = self.backend.livegame_status();
            if let Err(error) = self.backend.load_tts_voices(
                &self.runtime,
                VoiceListOwner::LiveGame,
                0,
                None,
                None,
                self.events.clone(),
            ) {
                self.report_error(error.to_string());
            }
            self.livegame_submit(LiveGameCommand::ListRules);
        }
        let busy = self.livegame.pending.is_some();
        let running = self.livegame.preview.is_some();
        if running {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
            if self
                .livegame
                .monitor_at
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
            {
                self.livegame.status = self.backend.livegame_status();
                self.livegame.monitor = self.backend.livegame_monitor();
                self.livegame.monitor_at = Some(Instant::now());
            }
        }
        self.livegame_session_panel(ui, busy, running);
        ui.add_space(8.0);
        self.livegame_monitor_panel(ui);
        ui.add_space(8.0);
        if ui.available_width() >= 740.0 {
            ui.columns(2, |columns| {
                self.livegame_simulation_panel(&mut columns[0], busy, running);
                self.livegame_settings_panel(&mut columns[1], busy, running);
            });
        } else {
            self.livegame_simulation_panel(ui, busy, running);
            ui.add_space(8.0);
            self.livegame_settings_panel(ui, busy, running);
        }
        ui.add_space(8.0);
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("Luật, chủ đề và sổ công đức");
            ui.collapsing("Sổ công đức 7 ngày", |ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new("Làm mới"))
                    .clicked()
                {
                    self.livegame_submit(LiveGameCommand::Top {
                        since: livegame_weekly_since(),
                    });
                }
                donor_rows(ui, "livegame_weekly_top", &self.livegame.weekly);
            });
            self.livegame_rules_panel(ui, busy, running);
            self.livegame_background_panel(ui, running);
        });
        ui.add_space(8.0);
        self.jobs(ui, Some("screen:S24"));
    }

    fn livegame_settings_panel(&mut self, ui: &mut egui::Ui, busy: bool, running: bool) {
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("Kết nối và giọng đọc");
            ui.add_enabled_ui(!busy && !running, |ui| {
                let state = &mut self.livegame;
                livegame_field(ui, "WebSocket TikFinity", &mut state.url);
                ui.columns(2, |columns| {
                    livegame_field(
                        &mut columns[0],
                        "Nối lại sau (phút)",
                        &mut state.idle_minutes,
                    );
                    livegame_field(&mut columns[1], "Cổng overlay", &mut state.port);
                });
                ui.separator();
                let speech = &mut self.livegame.speech;
                ui.checkbox(&mut speech.enable_speech, "Giọng đọc local");
                ui.add_enabled_ui(speech.enable_speech, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Giọng");
                        let selected = self
                            .livegame
                            .voices
                            .iter()
                            .find(|voice| voice.id == speech.voice_id)
                            .map_or(speech.voice_id.as_str(), |voice| voice.name.as_str());
                        egui::ComboBox::from_id_salt("livegame_voice")
                            .selected_text(selected)
                            .width((ui.available_width() - 12.0).clamp(100.0, 240.0))
                            .wrap_mode(egui::TextWrapMode::Truncate)
                            .show_ui(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.livegame.voice_filter)
                                        .hint_text("Tìm giọng"),
                                );
                                let search = self.livegame.voice_filter.trim().to_lowercase();
                                for voice in self.livegame.voices.iter().filter(|voice| {
                                    voice.name.to_lowercase().contains(&search)
                                        || voice.id.to_lowercase().contains(&search)
                                }) {
                                    ui.selectable_value(
                                        &mut speech.voice_id,
                                        voice.id.clone(),
                                        &voice.name,
                                    );
                                }
                            });
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Câu mỗi phút");
                        ui.add(
                            egui::DragValue::new(&mut speech.sentences_per_minute).range(1..=30),
                        );
                    });
                    ui.checkbox(&mut speech.enable_ai, "Tạo lời cầu an bằng LLM local");
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label("Âm lượng");
                    ui.add(egui::Slider::new(&mut speech.volume, 0.0..=1.0));
                });
            });
        });
    }

    fn livegame_session_panel(&mut self, ui: &mut egui::Ui, busy: bool, running: bool) {
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(ui_style::title("Phiên Chùa Online", 23.0));
                let (status, color) = if busy {
                    ("Đang xử lý", ui.visuals().hyperlink_color)
                } else if running {
                    ("Đang chạy", ui_style::success(ui))
                } else {
                    ("Đã dừng", ui.visuals().weak_text_color())
                };
                ui_style::pill(ui, status, color);
            });
            if !self.livegame.status.is_empty() {
                ui.weak(&self.livegame.status);
            }
            if running {
                let notice = self.backend.livegame_speech_notice();
                if !notice.is_empty() {
                    ui.colored_label(ui.visuals().warn_fg_color, notice);
                }
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled(
                    !running && !busy,
                    egui::Checkbox::new(&mut self.livegame.simulated, "Chế độ mô phỏng"),
                );
                if ui
                    .add_enabled(!busy && !running, ui_style::primary("Bắt đầu phiên"))
                    .clicked()
                {
                    let Ok(port) = self.livegame.port.trim().parse::<u16>() else {
                        self.report_error("Cổng overlay không hợp lệ.".into());
                        return;
                    };
                    self.livegame_submit(LiveGameCommand::Start {
                        url: self.livegame.url.trim().into(),
                        idle_minutes: self.livegame.idle(),
                        simulated: self.livegame.simulated,
                        port: Some(port),
                        speech: Some(self.livegame.speech.clone()),
                    });
                }
                if ui
                    .add_enabled(!busy && running, egui::Button::new("Dừng phiên"))
                    .clicked()
                {
                    if self.livegame.simulated {
                        self.livegame_submit(LiveGameCommand::Stop);
                    } else {
                        self.livegame.confirm_stop = true;
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                for (preview, label) in [(false, "Mở cửa sổ phát"), (true, "Mở xem thử")]
                {
                    if ui
                        .add_enabled(running && !busy, egui::Button::new(label))
                        .clicked()
                    {
                        self.livegame_submit(LiveGameCommand::OpenWindow { preview });
                    }
                }
                if let Some(obs) = &self.livegame.obs
                    && ui.button("Sao chép URL cho OBS").clicked()
                {
                    ui.ctx().copy_text(obs.clone());
                    self.toast = Some((
                        "Đã sao chép URL. Dán vào OBS Browser Source 1080 × 1920.".into(),
                        Instant::now(),
                    ));
                }
            });
        });
        if self.livegame.confirm_stop {
            egui::Window::new("Dừng phiên Live tương tác")
                .collapsible(false)
                .resizable(false)
                .show(ui.ctx(), |ui| {
                    ui.label("Dừng nhận sự kiện, lưu thống kê và đóng các cửa sổ phát của phiên.");
                    ui.horizontal(|ui| {
                        if ui.button("Tiếp tục phiên").clicked() {
                            self.livegame.confirm_stop = false;
                        }
                        if ui.button("Dừng và lưu").clicked() {
                            self.livegame.confirm_stop = false;
                            self.livegame_submit(LiveGameCommand::Stop);
                        }
                    });
                });
        }
    }

    fn livegame_simulation_panel(&mut self, ui: &mut egui::Ui, busy: bool, running: bool) {
        let can_send = !busy && running && self.livegame.simulated;
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("Mô phỏng sự kiện");
            if !running {
                ui.weak("Bắt đầu phiên ở chế độ mô phỏng để gửi sự kiện.");
            } else if !self.livegame.simulated {
                ui.weak("Phiên hiện tại đang nhận sự kiện từ TikFinity.");
            }
            ui.horizontal_wrapped(|ui| {
                for (preset, label) in [
                    ("member", "Vào phòng"),
                    ("chat", "Cầu an"),
                    ("like", "Thả tim"),
                    ("follow", "Theo dõi"),
                    ("gift_incense", "Dâng hương"),
                    ("gift_bow", "Lễ Phật"),
                    ("gift_lotus", "Hoa sen"),
                    ("gift_big", "Đại lễ"),
                    ("storm", "Bão quà"),
                ] {
                    if ui.add_enabled(can_send, egui::Button::new(label)).clicked() {
                        self.livegame_submit(LiveGameCommand::SimulatePreset {
                            preset: preset.into(),
                        });
                    }
                }
            });
            ui.separator();
            ui.columns(2, |columns| {
                livegame_field(&mut columns[0], "Loại sự kiện", &mut self.livegame.kind);
                livegame_field(&mut columns[1], "Biệt danh", &mut self.livegame.nickname);
            });
            ui.columns(2, |columns| {
                livegame_field(&mut columns[0], "User ID", &mut self.livegame.user_id);
                livegame_field(&mut columns[1], "Số xu", &mut self.livegame.coins);
            });
            livegame_field(ui, "Nội dung chat", &mut self.livegame.text);
            if ui
                .add_enabled(can_send, ui_style::primary("Gửi sự kiện"))
                .clicked()
            {
                self.livegame_submit(LiveGameCommand::Simulate {
                    kind: self.livegame.kind.clone(),
                    nickname: self.livegame.nickname.clone(),
                    user_id: self.livegame.user_id.clone(),
                    coins: self.livegame.coin_count(),
                    text: self.livegame.text.clone(),
                });
            }
        });
    }

    fn livegame_background_panel(&mut self, ui: &mut egui::Ui, running: bool) {
        ui.collapsing("Nền Chùa Online", |ui| {
            let state = &mut self.livegame;
            let choices = [
                ("pollinations", "Pollinations"),
                ("openai", "OpenAI"),
                ("gemini", "Gemini"),
                ("sdwebui", "Stable Diffusion WebUI"),
            ];
            let label = choices
                .iter()
                .find(|(id, _)| *id == state.image_provider)
                .map_or(state.image_provider.as_str(), |(_, label)| label)
                .to_owned();
            ui.horizontal(|ui| {
                ui.label("Dịch vụ ảnh");
                egui::ComboBox::from_id_salt("livegame_background_provider")
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut state.image_filter)
                                .hint_text("Tìm dịch vụ"),
                        );
                        let query = state.image_filter.trim().to_lowercase();
                        for (id, name) in choices {
                            if name.to_lowercase().contains(&query) || id.contains(&query) {
                                ui.selectable_value(&mut state.image_provider, id.into(), name);
                            }
                        }
                    });
            });
            if ui
                .add_enabled(
                    !running && state.background_job.is_none(),
                    egui::Button::new("Tạo ba nền AI"),
                )
                .clicked()
            {
                let request = LiveGameBackgroundRequest {
                    provider: Some(state.image_provider.clone()),
                    model: None,
                };
                match self.backend.submit_livegame(
                    &self.runtime,
                    LiveGameCommand::CreateBackgrounds(request),
                    self.events.clone(),
                ) {
                    Ok(id) => self.livegame.background_job = Some(id),
                    Err(error) => self.report_error(error.to_string()),
                }
            }
        });
    }

    fn livegame_monitor_panel(&self, ui: &mut egui::Ui) {
        let monitor = &self.livegame.monitor;
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("Giám sát phiên");
            let metrics = [
                ("Người xem", monitor.viewer_count.to_string()),
                ("Nhân vật", monitor.actors.to_string()),
                ("Nén hương", monitor.incense.to_string()),
                ("Lời niệm", monitor.prayers.to_string()),
                ("Lượt thả tim", monitor.likes.to_string()),
            ];
            ui.columns(metrics.len(), |columns| {
                for (column, (label, value)) in columns.iter_mut().zip(metrics) {
                    egui::Frame::new()
                        .fill(column.visuals().faint_bg_color)
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(12, 7))
                        .show(column, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.label(ui_style::title(value, 23.0));
                            ui.label(egui::RichText::new(label).small().weak());
                        });
                }
            });
            ui.add_space(4.0);
            ui.columns(2, |columns| {
                columns[0].strong("Người ủng hộ trong phiên");
                donor_rows(&mut columns[0], "livegame_session_top", &monitor.top);
                columns[1].strong("Sự kiện gần đây");
                if monitor.events.is_empty() {
                    columns[1].weak("Chưa nhận sự kiện nào.");
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("livegame_events")
                        .max_height(150.0)
                        .show(&mut columns[1], |ui| {
                            for event in &monitor.events {
                                ui.add(egui::Label::new(event).wrap());
                            }
                        });
                }
            });
        });
    }

    fn livegame_rules_panel(&mut self, ui: &mut egui::Ui, busy: bool, running: bool) {
        ui.collapsing("Luật quà và bình luận", |ui| {
            let state = &mut self.livegame;
            let mut command = None;
            ui.add_enabled_ui(!busy, |ui| {
                if ui
                    .add_enabled(!state.rules_dirty, egui::Button::new("Làm mới quà đã thấy"))
                    .clicked()
                {
                    command = Some(LiveGameCommand::ListRules);
                }
                let Some(settings) = state.rules.as_mut() else {
                    return;
                };
                ui.horizontal(|ui| {
                    for (source, label, action) in [
                        ("gift", "Thêm luật quà", "incense"),
                        ("chat", "Thêm luật bình luận", "outfit"),
                    ] {
                        if ui
                            .add_enabled(settings.rules.len() < MAX_RULES, egui::Button::new(label))
                            .clicked()
                            && let Ok(id) = platform::new_id()
                        {
                            settings.rules.push(LiveRule {
                                id,
                                source: source.into(),
                                action: action.into(),
                                ..Default::default()
                            });
                            state.rules_dirty = true;
                        }
                    }
                    ui.label("Lệnh bình luận mỗi phút");
                    state.rules_dirty |= ui
                        .add(egui::DragValue::new(&mut settings.commands_per_minute).range(1..=120))
                        .changed();
                });
                let mut remove = None;
                let mut swap = None;
                let mut test = None;
                let count = settings.rules.len();
                for (index, rule) in settings.rules.iter_mut().enumerate() {
                    let label = if rule.label.trim().is_empty() {
                        if rule.source == "chat" {
                            "Luật bình luận"
                        } else {
                            "Luật quà"
                        }
                    } else {
                        &rule.label
                    };
                    egui::CollapsingHeader::new(label)
                        .id_salt(("livegame_rule", &rule.id))
                        .show(ui, |ui| {
                            let changed = &mut state.rules_dirty;
                            ui.horizontal(|ui| {
                                *changed |= ui.checkbox(&mut rule.enabled, "Bật luật").changed();
                                if ui
                                    .add_enabled(index > 0, egui::Button::new("Lên"))
                                    .clicked()
                                {
                                    swap = Some((index, index - 1));
                                }
                                if ui
                                    .add_enabled(index + 1 < count, egui::Button::new("Xuống"))
                                    .clicked()
                                {
                                    swap = Some((index, index + 1));
                                }
                                if ui.button("Bỏ luật").clicked() {
                                    remove = Some(index);
                                }
                            });
                            if rule.source == "gift" {
                                ui.horizontal(|ui| {
                                    ui.label("Mã quà");
                                    *changed |=
                                        ui.text_edit_singleline(&mut rule.gift_id).changed();
                                    egui::ComboBox::from_id_salt(("observed_gift", &rule.id))
                                        .selected_text("Quà đã thấy")
                                        .show_ui(ui, |ui| {
                                            ui.add(
                                                egui::TextEdit::singleline(&mut state.gift_filter)
                                                    .hint_text("Tìm tên hoặc mã quà"),
                                            );
                                            let query =
                                                crate::livegame_rules::fold(&state.gift_filter);
                                            for gift in &state.gifts {
                                                if !crate::livegame_rules::fold(&gift.gift_name)
                                                    .contains(&query)
                                                    && !gift.gift_id.contains(&query)
                                                {
                                                    continue;
                                                }
                                                let label = format!(
                                                    "{} · {} xu",
                                                    gift.gift_name, gift.coins
                                                );
                                                if ui
                                                    .selectable_label(
                                                        !rule.gift_id.is_empty()
                                                            && rule.gift_id == gift.gift_id,
                                                        label,
                                                    )
                                                    .clicked()
                                                {
                                                    rule.gift_id.clone_from(&gift.gift_id);
                                                    rule.trigger.clone_from(&gift.gift_name);
                                                    *changed = true;
                                                }
                                            }
                                        });
                                });
                            }
                            ui.horizontal(|ui| {
                                ui.label(if rule.source == "chat" {
                                    "Từ khóa"
                                } else {
                                    "Tên quà"
                                });
                                *changed |= ui
                                    .add(
                                        egui::TextEdit::singleline(&mut rule.trigger)
                                            .hint_text("Ngăn cách bằng dấu phẩy"),
                                    )
                                    .changed();
                                *changed |= ui
                                    .selectable_value(
                                        &mut rule.match_mode,
                                        "exact".into(),
                                        "Khớp nguyên",
                                    )
                                    .changed();
                                *changed |= ui
                                    .selectable_value(
                                        &mut rule.match_mode,
                                        "contains".into(),
                                        "Có chứa",
                                    )
                                    .changed();
                            });
                            ui.horizontal(|ui| {
                                ui.label("Hành động");
                                let label = state
                                    .rule_actions
                                    .iter()
                                    .find(|(id, _)| id == &rule.action)
                                    .map_or(rule.action.as_str(), |(_, label)| label);
                                egui::ComboBox::from_id_salt(("rule_action", &rule.id))
                                    .selected_text(label)
                                    .show_ui(ui, |ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut state.action_filter)
                                                .hint_text("Tìm hành động"),
                                        );
                                        let query =
                                            crate::livegame_rules::fold(&state.action_filter);
                                        for (id, label) in &state.rule_actions {
                                            if crate::livegame_rules::fold(label).contains(&query)
                                                || id.contains(&query)
                                            {
                                                *changed |= ui
                                                    .selectable_value(
                                                        &mut rule.action,
                                                        id.clone(),
                                                        label,
                                                    )
                                                    .changed();
                                            }
                                        }
                                    });
                                ui.label("Nhãn");
                                *changed |= ui.text_edit_singleline(&mut rule.label).changed();
                            });
                            ui.horizontal(|ui| {
                                if rule.source == "chat" {
                                    ui.label("Hồi (giây)");
                                    *changed |= ui
                                        .add(
                                            egui::DragValue::new(&mut rule.cooldown_seconds)
                                                .range(0..=3600),
                                        )
                                        .changed();
                                }
                                if ui
                                    .add_enabled(
                                        running && rule.enabled,
                                        egui::Button::new("Bắn thử"),
                                    )
                                    .clicked()
                                {
                                    let coins = state
                                        .gifts
                                        .iter()
                                        .find(|gift| {
                                            gift.gift_id == rule.gift_id && !gift.gift_id.is_empty()
                                        })
                                        .map_or(1, |gift| gift.coins);
                                    test = Some((rule.clone(), coins));
                                }
                            });
                        });
                }
                if let Some(index) = remove {
                    settings.rules.remove(index);
                    state.rules_dirty = true;
                }
                if let Some((left, right)) = swap {
                    settings.rules.swap(left, right);
                    state.rules_dirty = true;
                }
                ui.collapsing("Mức quà theo số xu", |ui| {
                    let mut remove = None;
                    let count = settings.gift_rules.len();
                    for (index, band) in settings.gift_rules.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            state.rules_dirty |= ui
                                .add(egui::DragValue::new(&mut band.min_coins).range(1..=1_000_000))
                                .changed();
                            for (id, label) in [
                                ("incense", "Dâng hương"),
                                ("bow", "Lễ Phật"),
                                ("lotus", "Hoa sen"),
                                ("festival", "Đại lễ"),
                            ] {
                                state.rules_dirty |= ui
                                    .selectable_value(&mut band.action, id.into(), label)
                                    .changed();
                            }
                            state.rules_dirty |= ui.text_edit_singleline(&mut band.label).changed();
                            if ui
                                .add_enabled(count > 1, egui::Button::new("Bỏ mức"))
                                .clicked()
                            {
                                remove = Some(index);
                            }
                        });
                    }
                    if let Some(index) = remove {
                        settings.gift_rules.remove(index);
                        state.rules_dirty = true;
                    }
                    if ui
                        .add_enabled(
                            settings.gift_rules.len() < 12,
                            egui::Button::new("Thêm mức"),
                        )
                        .clicked()
                        && let Some(coins) = (1..=13).find(|coins| {
                            !settings
                                .gift_rules
                                .iter()
                                .any(|band| band.min_coins == *coins)
                        })
                    {
                        settings.gift_rules.push(GiftBand {
                            min_coins: coins,
                            ..GiftBand::default()
                        });
                        state.rules_dirty = true;
                    }
                });
                if let Some((rule, coins)) = test {
                    command = Some(LiveGameCommand::TestRule {
                        rule,
                        coins,
                        settings: state.rules_dirty.then(|| settings.clone()),
                    });
                }
                if ui
                    .add_enabled(state.rules_dirty, egui::Button::new("Lưu luật"))
                    .clicked()
                {
                    command = Some(LiveGameCommand::SaveRules {
                        settings: settings.clone(),
                    });
                }
            });
            if let Some(command) = command {
                self.livegame_submit(command);
            }
        });
    }
}

fn livegame_field(ui: &mut egui::Ui, label: &str, value: &mut String) {
    ui.label(label);
    ui.add(egui::TextEdit::singleline(value).desired_width(f32::INFINITY));
}

fn donor_rows(ui: &mut egui::Ui, id: &str, donors: &[Donor]) {
    if donors.is_empty() {
        ui.weak("Chưa có người ủng hộ.");
        return;
    }
    egui::Grid::new(id)
        .max_col_width((ui.available_width() - 90.0).max(80.0))
        .striped(true)
        .show(ui, |ui| {
            ui.strong("Người ủng hộ");
            ui.strong("Tổng xu");
            ui.end_row();
            for donor in donors {
                ui.add(egui::Label::new(&donor.nickname).wrap());
                ui.label(donor.coins.to_string());
                ui.end_row();
            }
        });
}
