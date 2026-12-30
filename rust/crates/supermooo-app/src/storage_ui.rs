use super::{NativeApp, egui};
use crate::backend::{CreateBackup, StageRestore, StorageCommand};
use serde_json::Value;
use std::{path::PathBuf, time::Instant};
use supermooo_core::platform;
use supermooo_infrastructure::disk_monitor::{DiskStatus, DiskThresholds, FolderUsage, GIB};
use supermooo_workflows::backup::{BackupInfo, BackupSchedule, RestoreMarker};

#[derive(Default)]
pub(super) struct State {
    loaded: bool,
    job: Option<String>,
    files: Vec<PathBuf>,
    pending: Option<RestoreMarker>,
    inspected: Option<BackupInfo>,
    media: bool,
    confirm_cancel: bool,
    notice: Option<String>,
    schedule: BackupSchedule,
    schedule_dirty: bool,
    last_auto: Option<PathBuf>,
    reload_backups: bool,
    disks: Vec<DiskStatus>,
    thresholds: DiskThresholds,
    thresholds_dirty: bool,
    folders: Vec<FolderUsage>,
    log_keep_days: u32,
    log_keep_days_dirty: bool,
    cache_scopes: Vec<String>,
    cache_scope: Option<String>,
    cache_scope_search: String,
    confirm_cache_clear: bool,
}

impl NativeApp {
    pub(crate) fn storage_startup_notice(&mut self, notice: Option<String>) {
        if let Some(message) = &notice {
            self.toast = Some((message.clone(), Instant::now()));
        }
        self.storage.notice = notice;
    }

    fn submit_storage(&mut self, command: StorageCommand) {
        match self
            .backend
            .submit_storage(&self.runtime, command, self.events.clone())
        {
            Ok(id) => self.storage.job = Some(id),
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn storage_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if self.storage.job.as_deref() != Some(id) {
            if let Ok(value) = result
                && value["storage"] == "created"
                && value["kind"] == "auto"
                && self.storage.loaded
            {
                self.storage_backup_warnings(value);
                self.storage.reload_backups = true;
            }
            return;
        }
        self.storage.job = None;
        let Ok(result) = result else { return };
        match result["storage"].as_str() {
            Some("list") => {
                self.storage.files =
                    serde_json::from_value(result["files"].clone()).unwrap_or_default();
                self.storage.pending =
                    serde_json::from_value(result["pending"].clone()).unwrap_or_default();
                self.storage.last_auto =
                    serde_json::from_value(result["lastAuto"].clone()).unwrap_or_default();
                if !self.storage.schedule_dirty {
                    self.storage.schedule =
                        serde_json::from_value(result["schedule"].clone()).unwrap_or_default();
                }
                self.set_disk_usage(result);
                if !self.storage.log_keep_days_dirty {
                    self.storage.log_keep_days =
                        result["logKeepDays"].as_u64().unwrap_or(14) as u32;
                }
                self.storage.cache_scopes =
                    serde_json::from_value(result["cacheScopes"].clone()).unwrap_or_default();
            }
            Some("diskUsage") => {
                if result["saved"] == true {
                    self.storage.thresholds_dirty = false;
                    self.toast = Some(("Đã lưu ngưỡng dung lượng.".into(), Instant::now()));
                }
                self.set_disk_usage(result);
            }
            Some("usage") => {
                self.storage.folders =
                    serde_json::from_value(result["folders"].clone()).unwrap_or_default();
                self.toast = Some(("Đã đo dung lượng thư mục.".into(), Instant::now()));
            }
            Some("logsCleaned") => {
                self.toast = Some((
                    format!(
                        "Đã dọn {} file log, giải phóng {:.1} MB.",
                        result["deleted"].as_u64().unwrap_or_default(),
                        result["bytes"].as_u64().unwrap_or_default() as f64 / 1048576.0
                    ),
                    Instant::now(),
                ));
            }
            Some("logKeepDaysSaved") => {
                self.storage.log_keep_days_dirty = false;
                self.storage.log_keep_days = result["days"].as_u64().unwrap_or(14) as u32;
                self.toast = Some(("Đã lưu thời gian giữ log.".into(), Instant::now()));
            }
            Some("cacheCleared") => {
                self.storage.folders =
                    serde_json::from_value(result["folders"].clone()).unwrap_or_default();
                self.toast = Some((
                    format!(
                        "Đã dọn {} file cache, giải phóng {:.1} MB.",
                        result["deleted"].as_u64().unwrap_or_default(),
                        result["bytes"].as_u64().unwrap_or_default() as f64 / 1048576.0
                    ),
                    Instant::now(),
                ));
            }
            Some("inspect") => match serde_json::from_value(result["backup"].clone()) {
                Ok(info) => self.storage.inspected = Some(info),
                Err(error) => self.report_error(error.to_string()),
            },
            Some("created") => {
                self.toast = Some(("Đã tạo bản sao lưu.".into(), Instant::now()));
                self.storage_backup_warnings(result);
                self.submit_storage(StorageCommand::List);
            }
            Some("scheduleSaved") => {
                self.storage.schedule =
                    serde_json::from_value(result["schedule"].clone()).unwrap_or_default();
                self.storage.schedule_dirty = false;
                self.toast = Some(("Đã lưu cài đặt sao lưu.".into(), Instant::now()));
                self.submit_storage(StorageCommand::List);
            }
            Some("scheduleChecked") => {
                if result["queued"].is_null() {
                    self.toast = Some(("Chưa có lịch sao lưu đến hạn.".into(), Instant::now()));
                } else {
                    self.toast = Some(("Đã xếp tác vụ sao lưu tự động.".into(), Instant::now()));
                }
            }
            Some("staged") => {
                self.storage.pending =
                    serde_json::from_value(result["pending"].clone()).unwrap_or_default();
                self.toast = Some((
                    "Đã dựng bản chờ. Thoát hẳn rồi mở lại SuperMOOO để áp dụng.".into(),
                    Instant::now(),
                ));
                self.submit_storage(StorageCommand::List);
            }
            Some("cancelled") => {
                self.storage.pending = None;
                self.toast = Some(("Đã hủy bản khôi phục chờ.".into(), Instant::now()));
            }
            _ => {}
        }
    }

    fn set_disk_usage(&mut self, result: &Value) {
        self.storage.disks = serde_json::from_value(result["disks"].clone()).unwrap_or_default();
        if !self.storage.thresholds_dirty {
            self.storage.thresholds =
                serde_json::from_value(result["thresholds"].clone()).unwrap_or_default();
        }
    }

    fn storage_backup_warnings(&mut self, result: &Value) {
        if let Some(warnings) = result["warnings"].as_array()
            && !warnings.is_empty()
        {
            self.storage.notice = Some(
                warnings
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
    }

    pub(super) fn storage_panel(&mut self, ui: &mut egui::Ui) {
        ui.collapsing("Sao lưu & khôi phục", |ui| {
            if !self.storage.loaded || (self.storage.reload_backups && self.storage.job.is_none()) {
                self.storage.loaded = true;
                self.storage.reload_backups = false;
                self.submit_storage(StorageCommand::List);
            }
            if let Some(notice) = &self.storage.notice {
                ui.label(notice);
            }
            if let Some(pending) = &self.storage.pending {
                ui.label(format!(
                    "Đang chờ khôi phục từ {}. Thoát hẳn rồi mở lại app.",
                    pending.backup_path.display()
                ));
            }
            let mut command = None;
            let mut file_error = None;
            let state = &mut self.storage;
            ui.add_enabled_ui(state.job.is_none(), |ui| {
                ui.checkbox(&mut state.media, "Kèm media đã xuất");
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Sao lưu ngay").clicked() {
                        command = Some(StorageCommand::Create(CreateBackup {
                            include_media: state.media,
                            target_path: None,
                            kind: "manual".into(),
                        }));
                    }
                    for (save, text) in [(true, "Sao lưu vào…"), (false, "Chọn tệp ZIP…")]
                    {
                        if ui
                            .add_enabled(save || state.pending.is_none(), egui::Button::new(text))
                            .clicked()
                        {
                            match platform::pick_backup_file(save) {
                                Ok(Some(path)) => {
                                    command = Some(if save {
                                        StorageCommand::Create(CreateBackup {
                                            include_media: state.media,
                                            target_path: Some(path),
                                            kind: "manual".into(),
                                        })
                                    } else {
                                        StorageCommand::Inspect { path }
                                    });
                                }
                                Ok(None) => {}
                                Err(error) => file_error = Some(error.to_string()),
                            }
                        }
                    }
                    if ui.button("Làm mới").clicked() {
                        command = Some(StorageCommand::List);
                    }
                    if state.pending.is_some() && ui.button("Hủy khôi phục đang chờ").clicked()
                    {
                        state.confirm_cancel = true;
                    }
                });
                if state.pending.is_none() {
                    for path in &state.files {
                        let label = path.file_name().map_or_else(
                            || path.display().to_string(),
                            |name| name.to_string_lossy().into_owned(),
                        );
                        if ui
                            .button(label)
                            .on_hover_text(path.display().to_string())
                            .clicked()
                        {
                            command = Some(StorageCommand::Inspect { path: path.clone() });
                        }
                    }
                }
            });
            if let Some(info) = state.inspected.clone() {
                egui::Window::new("Khôi phục dữ liệu")
                    .collapsible(false)
                    .resizable(false)
                    .show(ui.ctx(), |ui| {
                        ui.label(info.path.display().to_string());
                        for warning in &info.warnings {
                            ui.label(warning);
                        }
                        ui.label("App tạo bản dự phòng và áp dụng khi khởi động lại.");
                        ui.horizontal(|ui| {
                            if ui.button("Quay lại").clicked() {
                                state.inspected = None;
                            }
                            if ui.button("Dựng bản khôi phục").clicked() {
                                state.inspected = None;
                                command = Some(StorageCommand::Stage(StageRestore {
                                    path: info.path.clone(),
                                }));
                            }
                        });
                    });
            }
            if state.confirm_cancel {
                egui::Window::new("Hủy khôi phục đang chờ")
                    .collapsible(false)
                    .resizable(false)
                    .show(ui.ctx(), |ui| {
                        ui.label("Bỏ bản đã giải nén khỏi hàng chờ khôi phục.");
                        ui.horizontal(|ui| {
                            if ui.button("Giữ bản chờ").clicked() {
                                state.confirm_cancel = false;
                            }
                            if ui.button("Hủy bản chờ").clicked() {
                                state.confirm_cancel = false;
                                command = Some(StorageCommand::Cancel);
                            }
                        });
                    });
            }
            if let Some(error) = file_error {
                self.report_error(error);
            }
            if let Some(command) = command {
                self.submit_storage(command);
            }
            self.storage_schedule_panel(ui);
            self.disk_usage_panel(ui);
            self.jobs(ui, Some("screen:S16"));
        });
    }

    fn disk_usage_panel(&mut self, ui: &mut egui::Ui) {
        ui.collapsing("Dung lượng", |ui| {
            let state = &mut self.storage;
            for disk in &state.disks {
                let text = format!(
                    "{} ({}) · trống {:.1} / {:.1} GB",
                    disk.root,
                    disk.label,
                    disk.free as f64 / GIB as f64,
                    disk.total as f64 / GIB as f64
                );
                if disk.low {
                    ui.colored_label(
                        egui::Color32::from_rgb(235, 160, 75),
                        format!("{text} · Sắp đầy"),
                    );
                } else {
                    ui.label(text);
                }
            }
            let mut command = None;
            ui.add_enabled_ui(state.job.is_none(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Cảnh báo khi còn dưới (GB)");
                    state.thresholds_dirty |= ui
                        .add(
                            egui::DragValue::new(&mut state.thresholds.warn_free_gb)
                                .range(0..=i32::MAX as u32),
                        )
                        .changed();
                    ui.label("Tạm dừng tác vụ khi còn dưới (MB)");
                    state.thresholds_dirty |= ui
                        .add(
                            egui::DragValue::new(&mut state.thresholds.min_free_mb)
                                .range(0..=i32::MAX as u64),
                        )
                        .changed();
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Đo lại").clicked() {
                        command = Some(StorageCommand::DiskUsage);
                    }
                    if ui.button("Đo thư mục").clicked() {
                        command = Some(StorageCommand::Measure);
                    }
                    if ui.button("Dọn log cũ").clicked() {
                        command = Some(StorageCommand::CleanLogs);
                    }
                    ui.label("Giữ log (ngày)");
                    state.log_keep_days_dirty |= ui
                        .add(
                            egui::DragValue::new(&mut state.log_keep_days)
                                .range(0..=i32::MAX as u32),
                        )
                        .changed();
                    if ui
                        .add_enabled(state.log_keep_days_dirty, egui::Button::new("Lưu giữ log"))
                        .clicked()
                    {
                        command = Some(StorageCommand::SaveLogKeepDays {
                            days: state.log_keep_days,
                        });
                    }
                    if ui
                        .add_enabled(
                            state.thresholds_dirty,
                            egui::Button::new("Lưu ngưỡng dung lượng"),
                        )
                        .clicked()
                    {
                        command = Some(StorageCommand::SaveDiskThresholds {
                            thresholds: state.thresholds,
                        });
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label("Nhóm cache");
                    egui::ComboBox::from_id_salt("storage_cache_scope")
                        .selected_text(state.cache_scope.as_deref().unwrap_or("Tất cả"))
                        .show_ui(ui, |ui| {
                            ui.text_edit_singleline(&mut state.cache_scope_search);
                            let query = state.cache_scope_search.trim().to_lowercase();
                            ui.selectable_value(&mut state.cache_scope, None, "Tất cả");
                            for scope in &state.cache_scopes {
                                if scope.to_lowercase().contains(&query) {
                                    ui.selectable_value(&mut state.cache_scope, Some(scope.clone()), scope);
                                }
                            }
                        });
                    if ui.button("Dọn cache").clicked() {
                        state.confirm_cache_clear = true;
                    }
                });
            });
            if state.confirm_cache_clear {
                egui::Modal::new(egui::Id::new("storage_confirm_cache_clear"))
                    .show(ui.ctx(), |ui| {
                        ui.heading("Dọn cache");
                        ui.label(format!(
                            "Xóa file cache trong nhóm {}? File của bài chờ đăng và thư mục tác vụ đang chờ hoặc chạy sẽ được giữ.",
                            state.cache_scope.as_deref().unwrap_or("Tất cả")
                        ));
                        ui.horizontal(|ui| {
                            if ui.button("Hủy").clicked() {
                                state.confirm_cache_clear = false;
                            }
                            if ui.button("Dọn").clicked() {
                                state.confirm_cache_clear = false;
                                command = Some(StorageCommand::ClearCache { scope: state.cache_scope.clone() });
                            }
                        });
                    });
            }
            for folder in &state.folders {
                ui.label(format!(
                    "{} · {:.1} MB · {}",
                    folder.name,
                    folder.bytes as f64 / 1048576.0,
                    folder.path
                ));
            }
            if let Some(command) = command {
                self.submit_storage(command);
            }
        });
    }

    fn storage_schedule_panel(&mut self, ui: &mut egui::Ui) {
        ui.collapsing("Sao lưu tự động", |ui| {
            let state = &mut self.storage;
            let mut command = None;
            let mut error = None;
            ui.add_enabled_ui(state.job.is_none(), |ui| {
                ui.horizontal(|ui| {
                    ui.label("Thư mục sao lưu");
                    state.schedule_dirty |= ui
                        .add(
                            egui::TextEdit::singleline(&mut state.schedule.backup_dir)
                                .hint_text("Để trống để dùng thư mục backups"),
                        )
                        .changed();
                    if ui.button("Chọn thư mục…").clicked() {
                        match platform::pick_folder("Chọn thư mục chứa bản sao lưu") {
                            Ok(Some(path)) => {
                                state.schedule.backup_dir = path.to_string_lossy().into_owned();
                                state.schedule_dirty = true;
                            }
                            Ok(None) => {}
                            Err(reason) => error = Some(reason.to_string()),
                        }
                    }
                });
                state.schedule_dirty |= ui
                    .checkbox(&mut state.schedule.auto_backup, "Bật sao lưu tự động")
                    .changed();
                ui.add_enabled_ui(state.schedule.auto_backup, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Chu kỳ (giờ)");
                        state.schedule_dirty |= ui
                            .add(
                                egui::DragValue::new(&mut state.schedule.auto_backup_every_hours)
                                    .range(1..=u32::MAX),
                            )
                            .changed();
                        ui.label("Giữ số bản tự động");
                        state.schedule_dirty |= ui
                            .add(
                                egui::DragValue::new(&mut state.schedule.auto_backup_keep)
                                    .range(1..=u32::MAX),
                            )
                            .changed();
                    });
                    state.schedule_dirty |= ui
                        .checkbox(
                            &mut state.schedule.auto_backup_include_media,
                            "Kèm media khi sao lưu tự động",
                        )
                        .changed();
                });
                if let Some(path) = &state.last_auto {
                    ui.label(format!("Bản tự động gần nhất · {}", path.display()))
                        .on_hover_text(path.display().to_string());
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(state.schedule_dirty, egui::Button::new("Lưu lịch sao lưu"))
                        .clicked()
                    {
                        command = Some(StorageCommand::SaveSchedule {
                            schedule: state.schedule.clone(),
                        });
                    }
                    if ui
                        .add_enabled(
                            !state.schedule_dirty && state.schedule.auto_backup,
                            egui::Button::new("Kiểm tra lịch ngay"),
                        )
                        .clicked()
                    {
                        command = Some(StorageCommand::RunDue);
                    }
                });
            });
            if let Some(error) = error {
                self.report_error(error);
            }
            if let Some(command) = command {
                self.submit_storage(command);
            }
        });
    }
}
