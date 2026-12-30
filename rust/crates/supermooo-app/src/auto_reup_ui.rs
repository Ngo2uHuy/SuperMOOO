use super::NativeApp;
use crate::backend::auto_reup_backend::{Command, Config, PLATFORMS};
use chrono::{DateTime, Local, NaiveDate};
use eframe::egui;
use serde_json::{Value, json};
use std::{path::PathBuf, time::Instant};
use supermooo_media::export::ExportSettings;
use supermooo_publishing::{drafts::DraftDestination, reup_delivery::Destination};
use supermooo_workflows::auto::AutoRequest;

const STATUS: [(&str, &str); 7] = [
    ("", "Tất cả"),
    ("pending", "Chờ xử lý"),
    ("processing", "Đang xử lý"),
    ("ready", "Đã xử lý"),
    ("failed", "Lỗi"),
    ("ignored", "Bỏ qua"),
    ("duplicate", "Đã có ở luồng khác"),
];

#[derive(Default)]
pub(super) struct State {
    revision: u64,
    pending: bool,
    refresh_rules: bool,
    refresh_items: bool,
    initialized: bool,
    rules: Vec<Value>,
    items: Vec<Value>,
    offset: usize,
    selected: Option<String>,
    draft: Config,
    dirty: bool,
    pending_selection: Option<Option<String>>,
    output_folder: String,
    published_from: String,
    published_to: String,
    status: String,
    query: String,
    preview: Vec<Value>,
    preview_posts: Vec<Value>,
    preview_notes: Vec<String>,
    destinations: Vec<DraftDestination>,
    markets: Vec<Value>,
    source_routes: Vec<(String, String)>,
    destination_search: String,
    approval: Option<String>,
}

fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn choose(ui: &mut egui::Ui, id: &str, value: &mut String, choices: &[(&str, &str)]) {
    let label = choices
        .iter()
        .find(|(key, _)| key == value)
        .map_or(value.as_str(), |(_, label)| label);
    egui::ComboBox::from_id_salt(id)
        .selected_text(label)
        .show_ui(ui, |ui| {
            let search_id = ui.make_persistent_id("search");
            let mut search = ui
                .data(|data| data.get_temp::<String>(search_id))
                .unwrap_or_default();
            if ui
                .add(egui::TextEdit::singleline(&mut search).hint_text("Tìm lựa chọn"))
                .changed()
            {
                ui.data_mut(|data| data.insert_temp(search_id, search.clone()));
            }
            let search = search.trim().to_lowercase();
            for (key, label) in choices {
                if search.is_empty() || label.to_lowercase().contains(&search) {
                    ui.selectable_value(value, (*key).to_owned(), *label);
                }
            }
        });
}

fn preset_picker(ui: &mut egui::Ui, preset: &mut String) {
    if let Ok(presets) = supermooo_media::reup::presets() {
        let options = presets
            .iter()
            .map(|p| (p.id.as_str(), p.name.as_str()))
            .collect::<Vec<_>>();
        ui.horizontal(|ui| {
            ui.label("Mẫu Reup");
            choose(ui, "reup-preset", preset, &options);
        });
    }
}

pub(super) fn export_picker(ui: &mut egui::Ui, value: &mut Option<ExportSettings>) {
    let mut export = value.clone().unwrap_or_default();
    ui.horizontal_wrapped(|ui| {
        ui.label("Xuất cho");
        choose(
            ui,
            "auto-export-target",
            &mut export.target,
            supermooo_media::export::TARGETS,
        );
        if export.target != "original" {
            let qualities = [
                ("draft", "Nháp (720p)"),
                ("standard", "Chuẩn (1080p)"),
                ("high", "Cao (1080p)"),
                ("4k", "4K"),
            ];
            let available = if export.target == "youtube" {
                &qualities[..]
            } else {
                if export.quality == "4k" {
                    export.quality = "high".into();
                }
                &qualities[..3]
            };
            choose(ui, "auto-export-quality", &mut export.quality, available);
            choose(
                ui,
                "auto-export-fit",
                &mut export.fit,
                &[
                    ("blur", "Nền mờ"),
                    ("pad", "Viền đen"),
                    ("crop", "Cắt đầy khung"),
                ],
            );
        }
    });
    *value = (export.target != "original").then_some(export);
}

pub(super) fn processing_options(ui: &mut egui::Ui, request: &mut AutoRequest) {
    fn optional_text(ui: &mut egui::Ui, label: &str, value: &mut Option<String>) {
        ui.label(label);
        let mut text = value.clone().unwrap_or_default();
        if ui.text_edit_singleline(&mut text).changed() {
            *value = (!text.trim().is_empty()).then(|| text.trim().to_owned());
        }
    }
    fn path_edit(ui: &mut egui::Ui, label: &str, value: &mut Option<PathBuf>) {
        let mut text = value.as_ref().map(|p| p.to_string_lossy().into_owned());
        let previous = text.clone();
        optional_text(ui, label, &mut text);
        if text != previous {
            *value = text.map(PathBuf::from);
        }
    }
    let review = matches!(request.mode.as_str(), "review" | "summary" | "highlights");
    let localize = request.mode == "localize";
    if request.mode == "reup" {
        preset_picker(ui, &mut request.reup_preset);
    }
    if localize || review {
        ui.horizontal_wrapped(|ui| {
            ui.label("Ngôn ngữ nguồn");
            ui.add(egui::TextEdit::singleline(&mut request.source_language).desired_width(60.0));
            ui.label("Ngôn ngữ đích");
            ui.add(egui::TextEdit::singleline(&mut request.target_language).desired_width(60.0));
            ui.checkbox(&mut request.translate, "Dịch phụ đề");
            ui.checkbox(&mut request.captions, "Gắn phụ đề");
        });
        ui.horizontal(|ui| path_edit(ui, "Phụ đề SRT (tuỳ chọn)", &mut request.srt_path));
        if review {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut request.ai, "AI viết lời bình");
                ui.checkbox(&mut request.narration, "Đọc lời bình");
                ui.add(
                    egui::DragValue::new(&mut request.target_seconds)
                        .range(5.0..=3600.0)
                        .suffix(" giây mục tiêu"),
                );
                ui.label("Phong cách");
                ui.text_edit_singleline(&mut request.style);
            });
            if request.ai {
                ui.horizontal_wrapped(|ui| {
                    optional_text(ui, "Provider (tuỳ chọn)", &mut request.provider_id);
                    optional_text(ui, "Model (tuỳ chọn)", &mut request.model);
                });
            }
        }
        if localize || request.narration {
            ui.horizontal(|ui| {
                ui.label("Mã giọng đọc");
                ui.text_edit_singleline(&mut request.voice_id);
            });
        }
    }
    ui.horizontal_wrapped(|ui| {
        ui.add(
            egui::DragValue::new(&mut request.speed)
                .range(0.5..=2.0)
                .speed(0.05)
                .prefix("Tốc độ ")
                .suffix("×"),
        );
        ui.add(
            egui::DragValue::new(&mut request.volume)
                .range(0.0..=1.0)
                .speed(0.05)
                .prefix("Âm gốc "),
        );
    });
    ui.horizontal_wrapped(|ui| {
        path_edit(ui, "Nhạc nền (tuỳ chọn)", &mut request.music_path);
        if request.music_path.is_some() {
            ui.add(
                egui::DragValue::new(&mut request.music_volume)
                    .range(0.0..=1.0)
                    .speed(0.05)
                    .prefix("Âm nhạc "),
            );
        }
    });
    export_picker(ui, &mut request.export);
    if request.export.is_none() {
        ui.horizontal_wrapped(|ui| {
            ui.label("Khung");
            ui.add(egui::TextEdit::singleline(&mut request.aspect).desired_width(68.0));
            ui.add(
                egui::DragValue::new(&mut request.resolution)
                    .range(360..=2160)
                    .suffix(" px"),
            );
            choose(
                ui,
                "auto-layout-fit",
                &mut request.fit,
                &[
                    ("contain", "Vừa khung"),
                    ("cover", "Cắt đầy khung"),
                    ("blur", "Nền mờ"),
                ],
            );
        });
    }
}

impl State {
    fn select(&mut self, selection: Option<String>) -> Result<(), String> {
        self.draft = if let Some(id) = &selection {
            let rule = self
                .rules
                .iter()
                .find(|row| row["id"] == *id)
                .ok_or("Luồng đã thay đổi. Hãy tải lại danh sách.")?;
            let mut draft: Config = serde_json::from_value(rule["config"].clone())
                .map_err(|error| error.to_string())?;
            if rule["config"].get("publishMode").is_none() {
                draft.publish_mode = "review".into();
            }
            if rule["config"].get("telegramNotify").is_none() {
                draft.telegram_notify = true;
            }
            draft
        } else {
            Config::default()
        };
        self.selected = selection;
        self.output_folder = self
            .draft
            .output_folder
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.published_from = self
            .draft
            .published_from
            .map(|d| d.to_string())
            .unwrap_or_default();
        self.published_to = self
            .draft
            .published_to
            .map(|d| d.to_string())
            .unwrap_or_default();
        self.items.clear();
        self.preview.clear();
        self.preview_posts.clear();
        self.preview_notes.clear();
        self.offset = 0;
        self.refresh_items = self.selected.is_some();
        self.dirty = false;
        Ok(())
    }

    fn form(&self) -> Result<Config, String> {
        fn date(value: &str) -> Result<Option<NaiveDate>, String> {
            let value = value.trim();
            if value.is_empty() {
                return Ok(None);
            }
            NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .map(Some)
                .map_err(|_| "Nhập ngày theo dạng YYYY-MM-DD.".into())
        }
        let mut config = self.draft.clone();
        config.published_from = date(&self.published_from)?;
        config.published_to = date(&self.published_to)?;
        config.output_folder = (!self.output_folder.trim().is_empty())
            .then(|| PathBuf::from(self.output_folder.trim()));
        Ok(config)
    }

    fn fetch_items(&self) -> Option<Command> {
        Some(Command::Items {
            id: self.selected.clone()?,
            status: (!self.status.is_empty()).then(|| self.status.clone()),
            query: self.query.trim().to_owned(),
            offset: self.offset,
        })
    }
}

impl NativeApp {
    pub(super) fn auto_reup_routes_changed(&mut self) {
        self.auto_reup.refresh_rules = true;
    }

    fn auto_reup_request(&mut self, command: Command) {
        self.auto_reup.pending = true;
        self.auto_reup.revision = self.auto_reup.revision.wrapping_add(1);
        self.backend.submit_auto_reup(
            &self.runtime,
            self.auto_reup.revision,
            command,
            self.events.clone(),
        );
    }

    pub(super) fn auto_reup_changed(&mut self) {
        self.auto_reup.refresh_rules = true;
        self.auto_reup.refresh_items = self.auto_reup.selected.is_some();
        self.publishing_loaded = false;
    }

    pub(super) fn auto_reup_result(&mut self, revision: u64, result: Result<Value, String>) {
        let state = &mut self.auto_reup;
        if state.revision != revision {
            return;
        }
        state.pending = false;
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                self.report_error(error);
                return;
            }
        };
        if let Some(rows) = value["rules"].as_array() {
            state.rules.clone_from(rows);
        }
        if let Some(rows) = value["items"].as_array() {
            state.items.clone_from(rows);
        }
        if let Some(rows) = value["preview"].as_array() {
            state.preview.clone_from(rows);
        }
        if let Some(rows) = value["previewPosts"].as_array() {
            state.preview_posts.clone_from(rows);
        }
        if let Some(rows) = value["previewNotes"].as_array() {
            state.preview_notes = rows
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        if let Some(rows) = value["markets"].as_array() {
            state.markets.clone_from(rows);
        }
        if let Some(rows) = value.get("sourceRoutes") {
            match serde_json::from_value(rows.clone()) {
                Ok(routes) => state.source_routes = routes,
                Err(error) => {
                    self.report_error(error.to_string());
                    return;
                }
            }
        }
        if let Some(rows) = value.get("destinations") {
            match serde_json::from_value::<Vec<DraftDestination>>(rows.clone()) {
                Ok(destinations) => state.destinations = destinations,
                Err(error) => {
                    self.report_error(error.to_string());
                    return;
                }
            }
        }
        if value["refreshItems"] == true {
            state.refresh_items = true;
        }
        if value["publishingChanged"] == true {
            self.publishing_loaded = false;
        }
        if let Some(id) = value["saved"].as_str() {
            if let Err(error) = state.select(Some(id.into())) {
                self.report_error(error);
                return;
            }
            self.toast = Some(("Đã lưu luồng Auto Reup.".into(), Instant::now()));
        } else if let Some(message) = value["message"].as_str() {
            self.toast = Some((message.into(), Instant::now()));
        }
    }

    pub(super) fn auto_reup_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Reup tự động");
        let state = &mut self.auto_reup;
        if !state.initialized {
            state.initialized = true;
            state.refresh_rules = true;
        }
        let mut action = None;
        let mut selection = None;
        ui.add_enabled_ui(!state.pending, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Luồng mới").clicked() {
                    selection = Some(None);
                }
                if ui.button("Tải lại danh sách").clicked() {
                    state.refresh_rules = true;
                    state.refresh_items = state.selected.is_some();
                }
                for rule in &state.rules {
                    let id = string(rule, "id");
                    let label = if rule["enabled"] == true {
                        format!("{} · Bật", string(rule, "name"))
                    } else {
                        string(rule, "name").into()
                    };
                    if ui
                        .selectable_label(state.selected.as_deref() == Some(id), label)
                        .clicked()
                        && state.selected.as_deref() != Some(id)
                    {
                        selection = Some(Some(id.into()));
                    }
                }
            });
            if let Some(id) = state.selected.as_deref()
                && let Some(rule) = state.rules.iter().find(|row| row["id"] == id)
            {
                let enabled = rule["enabled"] == true;
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button(if enabled {
                            "Tắt luồng"
                        } else {
                            "Bật luồng"
                        })
                        .clicked()
                    {
                        action = Some(Command::Enable {
                            id: id.into(),
                            enabled: !enabled,
                        });
                    }
                    if ui
                        .add_enabled(enabled, egui::Button::new("Quét ngay"))
                        .clicked()
                    {
                        action = Some(Command::Check { id: id.into() });
                    }
                    for (key, label) in
                        [("lastCheckAt", "Lần quét"), ("nextCheckAt", "Lịch kế tiếp")]
                    {
                        if let Some(date) =
                            rule[key].as_i64().and_then(DateTime::from_timestamp_millis)
                        {
                            ui.label(format!(
                                "{label} {}",
                                date.with_timezone(&Local).format("%d/%m %H:%M")
                            ));
                        }
                    }
                });
                if let Some(message) = rule["message"].as_str() {
                    ui.label(message);
                }
            }
            let before = serde_json::to_value(&state.draft).ok();
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Tên luồng");
                ui.text_edit_singleline(&mut state.draft.name);
            });
            ui.add_enabled_ui(state.selected.is_none(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Nền tảng nguồn");
                    choose(
                        ui,
                        "reup-source",
                        &mut state.draft.source_platform,
                        &PLATFORMS,
                    );
                    ui.label("Video cũ");
                    choose(
                        ui,
                        "reup-history",
                        &mut state.draft.history,
                        &[
                            ("all", "Lấy tất cả"),
                            ("new", "Chỉ video mới"),
                            ("limit", "Giới hạn số video"),
                        ],
                    );
                    if state.draft.history == "limit" {
                        ui.add(
                            egui::DragValue::new(&mut state.draft.history_limit).range(1..=10000),
                        );
                    }
                });
                ui.add(
                    egui::TextEdit::multiline(&mut state.draft.source_url)
                        .desired_rows(3)
                        .hint_text("Mỗi dòng một URL kênh")
                        .desired_width(f32::INFINITY),
                );
            });
            ui.collapsing("Bộ lọc và lịch quét", |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Mạng khi quét nguồn");
                    let mut route = state.draft.source_route_id.clone().unwrap_or_default();
                    let mut choices = vec![("", "Tuyến chung của ứng dụng")];
                    choices.extend(
                        state
                            .source_routes
                            .iter()
                            .map(|(id, name)| (id.as_str(), name.as_str())),
                    );
                    choose(ui, "reup-source-route", &mut route, &choices);
                    state.draft.source_route_id = (!route.is_empty()).then_some(route);
                    ui.label("Chu kỳ");
                    ui.add(
                        egui::DragValue::new(&mut state.draft.interval_minutes)
                            .range(1..=10080)
                            .suffix(" phút"),
                    );
                    let types: &[(&str, &str)] = match state.draft.source_platform.as_str() {
                        "instagram" => {
                            &[("all", "Tất cả"), ("videos", "Video"), ("stories", "Story")]
                        }
                        "youtube" => &[
                            ("all", "Tất cả"),
                            ("videos", "Video"),
                            ("shorts", "Shorts"),
                            ("streams", "Live"),
                        ],
                        _ => &[("all", "Tất cả"), ("videos", "Video")],
                    };
                    choose(ui, "reup-type", &mut state.draft.content_type, types);
                    ui.checkbox(&mut state.draft.newest_first, "Xử lý video mới trước");
                });
                egui::Grid::new("reup-filter").show(ui, |ui| {
                    ui.label("Chứa từ khoá");
                    ui.text_edit_singleline(&mut state.draft.include);
                    ui.end_row();
                    ui.label("Loại từ khoá");
                    ui.text_edit_singleline(&mut state.draft.exclude);
                    ui.end_row();
                    ui.label("Thời lượng (giây)");
                    ui.add(
                        egui::DragValue::new(&mut state.draft.min_seconds)
                            .range(0.0..=14400.0)
                            .prefix("Từ "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut state.draft.max_seconds)
                            .range(0.0..=14400.0)
                            .prefix("Đến "),
                    );
                    ui.end_row();
                    ui.label("Lượt xem");
                    ui.add(
                        egui::DragValue::new(&mut state.draft.min_views)
                            .range(0..=i64::MAX)
                            .prefix("Từ "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut state.draft.max_views)
                            .range(0..=i64::MAX)
                            .prefix("Đến "),
                    );
                    ui.end_row();
                    ui.label("Ngày đăng");
                    state.dirty |= ui
                        .add(
                            egui::TextEdit::singleline(&mut state.published_from)
                                .hint_text("Từ YYYY-MM-DD"),
                        )
                        .changed();
                    state.dirty |= ui
                        .add(
                            egui::TextEdit::singleline(&mut state.published_to)
                                .hint_text("Đến YYYY-MM-DD"),
                        )
                        .changed();
                });
            });
            ui.collapsing("Xử lý và đầu ra", |ui| {
                let mut mode = state
                    .draft
                    .processing
                    .as_ref()
                    .map(|p| p.mode.clone())
                    .unwrap_or_else(|| {
                        if state.draft.transform {
                            "preset"
                        } else {
                            "download"
                        }
                        .into()
                    });
                let previous = mode.clone();
                let mut options = vec![("download", "Tải gốc"), ("preset", "Biến đổi bằng preset")];
                options.extend_from_slice(supermooo_workflows::auto::VIDEO_MODES);
                ui.horizontal_wrapped(|ui| {
                    ui.label("Xử lý video");
                    choose(ui, "reup-processing", &mut mode, &options);
                    ui.label("Số lần thử lại");
                    ui.add(egui::DragValue::new(&mut state.draft.retries).range(0..=5));
                });
                if mode != previous {
                    if matches!(mode.as_str(), "preset" | "download") {
                        state.draft.processing = None;
                        state.draft.transform = mode == "preset";
                    } else {
                        let processing = state.draft.processing.get_or_insert_with(Box::default);
                        processing.mode = mode.clone();
                        if processing.export.is_none() {
                            processing.export = state.draft.export.clone();
                        }
                        state.draft.transform = false;
                    }
                }
                if let Some(processing) = &mut state.draft.processing {
                    processing_options(ui, processing);
                } else if state.draft.transform {
                    preset_picker(ui, &mut state.draft.reup_preset);
                    export_picker(ui, &mut state.draft.export);
                }
                ui.horizontal(|ui| {
                    ui.label("Thư mục xuất");
                    state.dirty |= ui
                        .add(
                            egui::TextEdit::singleline(&mut state.output_folder)
                                .hint_text("Mặc định AutoReup"),
                        )
                        .changed();
                });
                ui.horizontal(|ui| {
                    ui.label("Mẫu tên tệp");
                    ui.text_edit_singleline(&mut state.draft.file_name_template);
                });
                ui.checkbox(
                    &mut state.draft.telegram_notify,
                    "Thông báo Telegram khi xử lý xong",
                );
                if state.draft.telegram_notify {
                    ui.checkbox(
                        &mut state.draft.telegram_send_media,
                        "Gửi kèm video dưới 48 MB",
                    );
                    ui.small("Dùng Bot Token và Chat ID trong phần Telegram của S26.");
                }
            });
            ui.collapsing("Đăng bài và kênh đích", |ui| {
                delivery_panel(state, ui)
            });
            state.dirty |= before != serde_json::to_value(&state.draft).ok();
            ui.horizontal(|ui| {
                if ui.button("Lưu luồng").clicked() {
                    action = Some(Command::Save {
                        id: state.selected.clone(),
                        config: Box::default(),
                    });
                }
                if ui.button("Xem trước nguồn").clicked() {
                    action = Some(Command::Preview {
                        config: Box::default(),
                    });
                }
            });
            if !state.preview.is_empty() {
                ui.collapsing(
                    format!("Xem trước · {} video", state.preview.len()),
                    |ui| {
                        for row in &state.preview {
                            ui.hyperlink_to(string(row, "title"), string(row, "url"));
                        }
                        for post in &state.preview_posts {
                            ui.separator();
                            ui.strong(format!(
                                "{} · {}",
                                string(post, "destination"),
                                string(post, "profile")
                            ));
                            ui.label(string(post, "title"));
                            ui.label(string(post, "caption"));
                            ui.small(format!(
                                "Giờ thị trường {} · Giờ máy {}",
                                string(post, "market"),
                                string(post, "local")
                            ));
                        }
                        for note in &state.preview_notes {
                            ui.small(note);
                        }
                    },
                );
            }
            if state.selected.is_some() {
                ui.separator();
                ui.heading("Video của luồng");
                ui.horizontal_wrapped(|ui| {
                    let before = state.status.clone();
                    choose(ui, "reup-item-status", &mut state.status, &STATUS);
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut state.query)
                                .hint_text("Tìm tiêu đề hoặc lỗi"),
                        )
                        .changed()
                        || state.status != before
                    {
                        state.offset = 0;
                        state.refresh_items = true;
                    }
                    if ui
                        .add_enabled(state.offset > 0, egui::Button::new("Trang trước"))
                        .clicked()
                    {
                        state.offset = state.offset.saturating_sub(200);
                        state.refresh_items = true;
                    }
                    if ui
                        .add_enabled(state.items.len() == 200, egui::Button::new("Trang sau"))
                        .clicked()
                    {
                        state.offset = state.offset.saturating_add(200);
                        state.refresh_items = true;
                    }
                });
                for row in &state.items {
                    ui.horizontal_wrapped(|ui| {
                        let status = string(row, "status");
                        ui.strong(
                            STATUS
                                .iter()
                                .find(|(key, _)| *key == status)
                                .map_or(status, |(_, label)| label),
                        );
                        let video = &row["video"];
                        ui.label(string(video, "title"));
                        if status == "failed" && ui.small_button("Thử lại").clicked() {
                            action = Some(Command::Retry {
                                id: string(row, "id").into(),
                            });
                        }
                        if row["publications"]
                            .as_array()
                            .is_some_and(|posts| posts.iter().any(|post| post["status"] == "Draft"))
                            && ui.small_button("Duyệt đăng").clicked()
                        {
                            state.approval = Some(string(row, "id").into());
                        }
                    });
                    if let Some(path) = row["video"]["outputPath"].as_str() {
                        ui.label(path);
                    }
                    if let Some(error) = row["error"].as_str() {
                        ui.label(error);
                    }
                    for post in row["publications"].as_array().into_iter().flatten() {
                        let status = match string(post, "status") {
                            "Draft" => "Chờ duyệt",
                            "Scheduled" => "Đã hẹn giờ",
                            "AwaitingUser" => "Chờ đăng thủ công",
                            "Published" => "Đã đăng",
                            "Failed" => "Đăng lỗi",
                            "Cancelled" => "Đã huỷ",
                            status => status,
                        };
                        let date = post["scheduledAt"]
                            .as_i64()
                            .and_then(DateTime::from_timestamp_millis)
                            .map(|d| d.with_timezone(&Local).format("%d/%m %H:%M").to_string())
                            .unwrap_or_default();
                        ui.small(format!("{} · {status} {date}", string(post, "destination")));
                        if let Some(error) = post["error"].as_str() {
                            ui.small(error);
                        }
                    }
                }
            }
        });
        if let Some(id) = state.approval.clone() {
            egui::Window::new("Duyệt bài Auto Reup")
                .collapsible(false)
                .resizable(false)
                .show(ui.ctx(), |ui| {
                    ui.label("Xác nhận bạn có quyền sử dụng video và muốn duyệt các bài chờ đăng.");
                    ui.horizontal(|ui| {
                        if ui.button("Huỷ").clicked() {
                            state.approval = None;
                        }
                        if ui.button("Xác nhận và duyệt").clicked() {
                            state.approval = None;
                            action = Some(Command::Approve {
                                id,
                                acknowledged: true,
                            });
                        }
                    });
                });
        }
        if let Some(selection) = selection.take() {
            if state.dirty {
                state.pending_selection = Some(selection);
            } else if let Err(error) = state.select(selection) {
                self.report_error(error);
                return;
            }
        }
        if state.pending_selection.is_some() {
            egui::Window::new("Thay đổi chưa lưu")
                .collapsible(false)
                .resizable(false)
                .show(ui.ctx(), |ui| {
                    ui.label("Bỏ phần đang sửa để chuyển luồng?");
                    ui.horizontal(|ui| {
                        if ui.button("Giữ lại").clicked() {
                            state.pending_selection = None;
                        }
                        if ui.button("Bỏ thay đổi").clicked() {
                            selection = state.pending_selection.take();
                        }
                    });
                });
            if let Some(selection) = selection
                && let Err(error) = state.select(selection)
            {
                self.report_error(error);
                return;
            }
        }
        if state.pending {
            ui.spinner();
        } else if let Some(mut command) = action {
            match &mut command {
                Command::Save { config, .. } | Command::Preview { config } => match state.form() {
                    Ok(form) => **config = form,
                    Err(error) => {
                        self.report_error(error);
                        return;
                    }
                },
                _ => {}
            }
            self.auto_reup_request(command);
        } else if state.refresh_rules {
            state.refresh_rules = false;
            self.auto_reup_request(Command::List);
        } else if state.refresh_items {
            state.refresh_items = false;
            if let Some(command) = state.fetch_items() {
                self.auto_reup_request(command);
            }
        }
        ui.add_space(12.0);
        self.jobs(ui, Some("screen:S08"));
    }
}

fn delivery_panel(state: &mut State, ui: &mut egui::Ui) {
    choose(
        ui,
        "reup-mode",
        &mut state.draft.publish_mode,
        &[
            ("download", "Chỉ tải/xử lý"),
            ("review", "Chờ tôi duyệt"),
            ("automatic", "Tự đăng"),
        ],
    );
    if state.draft.publish_mode == "download" {
        return;
    }
    let settings = &mut state.draft.delivery;
    ui.horizontal_wrapped(|ui| {
        choose(
            ui,
            "reup-privacy",
            &mut settings.privacy,
            &[
                ("private", "Riêng tư"),
                ("unlisted", "Không công khai"),
                ("public", "Công khai"),
            ],
        );
        ui.add(
            egui::DragValue::new(&mut settings.delay_minutes)
                .range(0..=10080)
                .prefix("Trễ ")
                .suffix(" phút"),
        );
        ui.add(
            egui::DragValue::new(&mut settings.spacing_minutes)
                .range(1..=10080)
                .prefix("Cách ")
                .suffix(" phút"),
        );
        ui.add(
            egui::DragValue::new(&mut settings.daily_limit)
                .range(1..=1000)
                .suffix(" bài/ngày"),
        );
    });
    ui.horizontal(|ui| {
        ui.label("Mẫu tiêu đề");
        ui.text_edit_singleline(&mut settings.title_template);
    });
    ui.label("Mẫu mô tả");
    ui.add(
        egui::TextEdit::multiline(&mut settings.caption_template)
            .desired_rows(2)
            .desired_width(f32::INFINITY),
    );
    ui.add(egui::TextEdit::singleline(&mut state.destination_search).hint_text("Tìm kênh đích"));
    let query = state.destination_search.trim().to_lowercase();
    for channel in &state.destinations {
        let selected = settings.destination_ids.contains(&channel.id);
        let label = format!("{} · {}", channel.title, channel.platform);
        if !selected && !label.to_lowercase().contains(&query) {
            continue;
        }
        ui.push_id(&channel.id, |ui| {
            let mut enabled = selected;
            if ui
                .add_enabled(
                    channel.enabled || selected,
                    egui::Checkbox::new(&mut enabled, &label),
                )
                .changed()
            {
                if enabled {
                    settings.destination_ids.push(channel.id.clone());
                    if let Some(option) = settings
                        .destinations
                        .iter_mut()
                        .find(|o| o.destination_id == channel.id)
                    {
                        option.enabled = true;
                    }
                } else {
                    settings.destination_ids.retain(|id| id != &channel.id);
                }
            }
            if !enabled {
                return;
            }
            let index = settings
                .destinations
                .iter()
                .position(|o| o.destination_id == channel.id);
            let mut selected_profile = index.map_or_else(
                || "none".to_owned(),
                |i| {
                    settings.destinations[i]
                        .market_profile_id
                        .clone()
                        .unwrap_or_default()
                },
            );
            let previous = selected_profile.clone();
            let mut options = vec![("none", "Cài đặt chung"), ("", "Theo tài khoản")];
            options.extend(
                state
                    .markets
                    .iter()
                    .map(|p| (string(p, "id"), string(p, "name"))),
            );
            ui.horizontal_wrapped(|ui| {
                ui.label("Hồ sơ");
                choose(ui, "market", &mut selected_profile, &options);
            });
            if previous != selected_profile {
                let assigned = (!selected_profile.is_empty()).then_some(selected_profile);
                let option = destination_options(settings, &channel.id);
                option.market_profile_id = assigned;
            }
            ui.collapsing("Tuỳ chỉnh kênh", |ui| {
                let mut overrides = settings
                    .destinations
                    .iter()
                    .find(|o| o.destination_id == channel.id)
                    .and_then(|o| o.overrides.as_object())
                    .cloned()
                    .unwrap_or_default();
                let before = overrides.clone();
                for (key, label) in [
                    ("titleTemplate", "Mẫu tiêu đề"),
                    ("captionTemplate", "Mẫu mô tả"),
                    ("hashtags", "Hashtag"),
                    ("language", "Ngôn ngữ"),
                    ("timeZoneId", "Múi giờ"),
                ] {
                    ui.horizontal(|ui| {
                        let mut enabled = overrides.get(key).is_some_and(Value::is_string);
                        if ui.checkbox(&mut enabled, label).changed() {
                            if enabled {
                                overrides.insert(key.into(), json!(""));
                            } else {
                                overrides.remove(key);
                            }
                        }
                        if enabled {
                            let mut text = overrides[key].as_str().unwrap_or_default().to_owned();
                            if ui.text_edit_singleline(&mut text).changed() {
                                overrides.insert(key.into(), json!(text));
                            }
                        }
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    let mut mode = match overrides.get("translateText").and_then(Value::as_bool) {
                        Some(true) => "yes",
                        Some(false) => "no",
                        None => "",
                    }
                    .to_owned();
                    let before = mode.clone();
                    choose(
                        ui,
                        "translate",
                        &mut mode,
                        &[
                            ("", "Dịch theo hồ sơ"),
                            ("yes", "Dịch tiêu đề"),
                            ("no", "Giữ nguyên tiêu đề"),
                        ],
                    );
                    if before != mode {
                        if mode.is_empty() {
                            overrides.remove("translateText");
                        } else {
                            overrides.insert("translateText".into(), json!(mode == "yes"));
                        }
                    }
                    let mut privacy = overrides
                        .get("privacy")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let before = privacy.clone();
                    choose(
                        ui,
                        "privacy",
                        &mut privacy,
                        &[
                            ("", "Riêng tư theo hồ sơ"),
                            ("private", "Riêng tư"),
                            ("unlisted", "Không công khai"),
                            ("public", "Công khai"),
                        ],
                    );
                    if before != privacy {
                        if privacy.is_empty() {
                            overrides.remove("privacy");
                        } else {
                            overrides.insert("privacy".into(), json!(privacy));
                        }
                    }
                });
                let mut changed = overrides != before;
                changed |= posting_window_ui(ui, &mut overrides);
                if changed {
                    destination_options(settings, &channel.id).overrides = Value::Object(overrides);
                }
            });
        });
    }
    for id in settings.destination_ids.clone() {
        if !state.destinations.iter().any(|channel| channel.id == id) {
            ui.horizontal(|ui| {
                ui.label(format!("Kênh không còn khả dụng ({id})"));
                if ui.small_button("Bỏ chọn").clicked() {
                    settings.destination_ids.retain(|selected| selected != &id);
                }
            });
        }
    }
}

fn destination_options<'a>(
    settings: &'a mut supermooo_publishing::reup_delivery::Settings,
    id: &str,
) -> &'a mut Destination {
    let index = settings
        .destinations
        .iter()
        .position(|o| o.destination_id == id)
        .unwrap_or_else(|| {
            settings.destinations.push(Destination {
                destination_id: id.into(),
                market_profile_id: Some("none".into()),
                ..Default::default()
            });
            settings.destinations.len() - 1
        });
    &mut settings.destinations[index]
}

fn posting_window_ui(ui: &mut egui::Ui, overrides: &mut serde_json::Map<String, Value>) -> bool {
    let original = overrides.clone();
    ui.horizontal_wrapped(|ui| {
        let mut limit = overrides.get("dailyLimit").and_then(Value::as_u64);
        let mut enabled = limit.is_some();
        if ui.checkbox(&mut enabled, "Giới hạn bài/ngày").changed() {
            limit = enabled.then_some(20);
        }
        if let Some(mut count) = limit {
            ui.add(egui::DragValue::new(&mut count).range(1..=1000));
            overrides.insert("dailyLimit".into(), json!(count));
        } else {
            overrides.remove("dailyLimit");
        }
        let mut days = overrides.get("days").and_then(Value::as_array).cloned();
        let mut enabled = days.is_some();
        if ui.checkbox(&mut enabled, "Ngày đăng").changed() {
            days = enabled.then(Vec::new);
        }
        if let Some(mut values) = days {
            for (index, label) in ["CN", "T2", "T3", "T4", "T5", "T6", "T7"]
                .into_iter()
                .enumerate()
            {
                let mut day = values.iter().any(|v| v.as_u64() == Some(index as u64));
                if ui.checkbox(&mut day, label).changed() {
                    if day {
                        values.push(json!(index));
                    } else {
                        values.retain(|v| v.as_u64() != Some(index as u64));
                    }
                }
            }
            overrides.insert("days".into(), json!(values));
        } else {
            overrides.remove("days");
        }
    });
    let mut windows = overrides.get("windows").and_then(Value::as_array).cloned();
    let mut enabled = windows.is_some();
    if ui.checkbox(&mut enabled, "Khung giờ riêng").changed() {
        windows = enabled.then(Vec::new);
    }
    if let Some(mut rows) = windows {
        let mut remove = None;
        for (index, row) in rows.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                ui.horizontal(|ui| {
                    for key in ["start", "end"] {
                        let mut text = supermooo_data::settings::field(row, key)
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut text)
                                    .desired_width(60.0)
                                    .hint_text("HH:mm"),
                            )
                            .changed()
                            && let Some(fields) = row.as_object_mut()
                        {
                            fields.retain(|name, _| !name.eq_ignore_ascii_case(key));
                            fields.insert(key.into(), json!(text));
                        }
                    }
                    if ui.small_button("Bỏ khung").clicked() {
                        remove = Some(index);
                    }
                })
            });
        }
        if let Some(index) = remove {
            rows.remove(index);
        }
        if ui.small_button("Thêm khung giờ").clicked() {
            rows.push(json!({"start":"18:00","end":"22:00"}));
        }
        overrides.insert("windows".into(), json!(rows));
    } else {
        overrides.remove("windows");
    }
    *overrides != original
}
