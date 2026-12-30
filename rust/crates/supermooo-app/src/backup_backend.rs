use super::{Backend, Event, Events};
use chrono::Timelike;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_infrastructure::disk_monitor::DiskThresholds;
use supermooo_media::ffmpeg::Progress;
use supermooo_workflows::backup::{self, BackupSchedule};

pub(super) const CREATE: &str = "backup.create";
pub(super) const STAGE: &str = "backup.stage";
pub(super) const CONTROL: &str = "rust.backup.control";
static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static SCHEDULER_GATE: Mutex<()> = Mutex::new(());

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum StorageCommand {
    List,
    Inspect {
        path: PathBuf,
    },
    Create(CreateBackup),
    Stage(StageRestore),
    Cancel,
    SaveSchedule {
        schedule: BackupSchedule,
    },
    DiskUsage,
    SaveDiskThresholds {
        thresholds: DiskThresholds,
    },
    Measure,
    CleanLogs,
    SaveLogKeepDays {
        days: u32,
    },
    ClearCache {
        #[serde(default)]
        scope: Option<String>,
    },
    SweepCache,
    RunDue,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBackup {
    #[serde(default)]
    pub include_media: bool,
    #[serde(default)]
    pub target_path: Option<PathBuf>,
    #[serde(default)]
    pub kind: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct StageRestore {
    pub path: PathBuf,
}

impl Backend {
    pub fn submit_storage(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: StorageCommand,
        events: Events,
    ) -> AppResult<String> {
        let (kind, title, payload) = match &command {
            StorageCommand::Create(request) if request.kind == "auto" => {
                (CREATE, "Sao lưu tự động", serde_json::to_value(request)?)
            }
            StorageCommand::Create(request) => {
                (CREATE, "Sao lưu dữ liệu", serde_json::to_value(request)?)
            }
            StorageCommand::Stage(request) => {
                (STAGE, "Dựng bản khôi phục", serde_json::to_value(request)?)
            }
            StorageCommand::SaveSchedule { .. } => {
                (CONTROL, "Lưu lịch sao lưu", serde_json::to_value(&command)?)
            }
            StorageCommand::DiskUsage => (
                CONTROL,
                "Đo dung lượng ổ đĩa",
                serde_json::to_value(&command)?,
            ),
            StorageCommand::SaveDiskThresholds { .. } => (
                CONTROL,
                "Lưu ngưỡng dung lượng",
                serde_json::to_value(&command)?,
            ),
            StorageCommand::Measure => (
                CONTROL,
                "Đo dung lượng thư mục",
                serde_json::to_value(&command)?,
            ),
            StorageCommand::CleanLogs => (CONTROL, "Dọn log cũ", serde_json::to_value(&command)?),
            StorageCommand::SaveLogKeepDays { .. } => (
                CONTROL,
                "Lưu thời gian giữ log",
                serde_json::to_value(&command)?,
            ),
            StorageCommand::ClearCache { .. } | StorageCommand::SweepCache => {
                (CONTROL, "Dọn cache", serde_json::to_value(&command)?)
            }
            _ => (
                CONTROL,
                "Đọc trạng thái sao lưu",
                serde_json::to_value(&command)?,
            ),
        };
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: kind.into(),
                title: title.into(),
                payload,
                lane: JobLane::Cloud,
                priority: if matches!(&command, StorageCommand::Create(request) if request.kind == "auto") {
                    priority::BACKGROUND
                } else { priority::NORMAL },
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S16".into()),
            },
            false,
            events,
        )
    }

    pub async fn execute_storage(
        self: &Arc<Self>,
        command: StorageCommand,
        progress: Option<Progress>,
        cancel: &Cancellation,
        events: Events,
    ) -> AppResult<Value> {
        if matches!(command, StorageCommand::RunDue) {
            let backend = self.clone();
            let runtime = tokio::runtime::Handle::current();
            let cancel = cancel.clone();
            let id = tokio::task::spawn_blocking(move || {
                backend.schedule_backup(&runtime, events, &cancel)
            })
            .await??;
            return Ok(json!({"storage":"scheduleChecked","queued":id}));
        }
        let _gate = tokio::select! {
            _ = cancel.cancelled() => return Err(supermooo_infrastructure::cancellation::Cancelled.into()),
            gate = GATE.lock() => gate,
        };
        let paths = self.paths.clone();
        let settings = self.settings.clone();
        let disk = self.disk.clone();
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || {
            cancel.check()?;
            match command {
                StorageCommand::List => {
                    let files = backup::list(&paths, &settings)?;
                    let pending = backup::pending(&paths)?;
                    let schedule = BackupSchedule::load(&settings)?;
                    let last_auto = backup::last_automatic(&paths, &settings)?;
                    let thresholds = disk.thresholds()?;
                    let disks = disk.read(thresholds)?;
                    Ok(json!({"storage":"list", "files":files, "pending":pending, "schedule":schedule, "lastAuto":last_auto, "thresholds":thresholds, "disks":disks, "logKeepDays":disk.log_keep_days()?, "cacheScopes":disk.cache_scopes().unwrap_or_default()}))
                }
                StorageCommand::Inspect { path } => Ok(json!({"storage":"inspect", "backup":backup::inspect(&path)?})),
                StorageCommand::Create(request) => {
                    let info = backup::create(&paths, request.target_path.as_deref(), request.include_media, &request.kind, progress.as_ref(), &cancel)?;
                    let warnings = if request.kind == "auto" && request.target_path.is_none() {
                        backup::prune_automatic(&paths, &settings, &info.path)
                            .unwrap_or_else(|error| vec![format!("Đã sao lưu. Chưa kiểm tra được bản cũ: {error}")])
                    } else { Vec::new() };
                    Ok(json!({"storage":"created","path":info.path,"sizeBytes":info.size_bytes,"kind":request.kind,"warnings":warnings}))
                }
                StorageCommand::Stage(request) => {
                    let info = backup::stage(&paths, &request.path, progress.as_ref(), &cancel)?;
                    Ok(json!({"storage":"staged","path":info.path,"warnings":info.warnings,"pending":backup::pending(&paths)?}))
                }
                StorageCommand::Cancel => {
                    backup::cancel_pending(&paths)?;
                    Ok(json!({"storage":"cancelled"}))
                }
                StorageCommand::SaveSchedule { mut schedule } => {
                    schedule.save(&settings)?;
                    Ok(json!({"storage":"scheduleSaved","schedule":schedule}))
                }
                StorageCommand::DiskUsage | StorageCommand::SaveDiskThresholds { .. } => {
                    let saved = if let StorageCommand::SaveDiskThresholds { thresholds } = command {
                        disk.save_thresholds(thresholds)?;
                        true
                    } else {
                        false
                    };
                    let thresholds = disk.thresholds()?;
                    let disks = disk.read(thresholds)?;
                    for message in disk.evaluate()? {
                        events.send(Event::DiskWarning(message));
                    }
                    Ok(json!({"storage":"diskUsage", "saved":saved, "thresholds":thresholds, "disks":disks}))
                }
                StorageCommand::Measure => {
                    Ok(json!({"storage":"usage","folders":disk.measure()?}))
                }
                StorageCommand::CleanLogs => {
                    let (deleted, bytes) = disk.clean_logs()?;
                    Ok(json!({"storage":"logsCleaned","deleted":deleted,"bytes":bytes}))
                }
                StorageCommand::SaveLogKeepDays { days } => {
                    disk.save_log_keep_days(days)?;
                    Ok(json!({"storage":"logKeepDaysSaved","days":days}))
                }
                StorageCommand::ClearCache { scope } => {
                    let (deleted, bytes) = disk.clear_cache(scope.as_deref().unwrap_or("all"), &cancel)?;
                    Ok(json!({"storage":"cacheCleared","deleted":deleted,"bytes":bytes,"folders":disk.measure()?}))
                }
                StorageCommand::SweepCache => {
                    let (deleted, bytes) = disk.sweep_cache(&cancel)?;
                    Ok(json!({"storage":"cacheSwept","deleted":deleted,"bytes":bytes}))
                }
                StorageCommand::RunDue => unreachable!(),
            }
        }).await?
    }

    fn schedule_backup(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
        cancel: &Cancellation,
    ) -> AppResult<Option<String>> {
        let _gate = SCHEDULER_GATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(schedule) = backup::automatic_due(&self.paths, &self.settings)? else {
            return Ok(None);
        };
        let busy: bool = self.database.open_read_only()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM job WHERE type IN (?1, ?2) AND status IN ('Queued','Running'))",
            [CREATE, STAGE], |row| row.get(0),
        )?;
        if busy {
            return Ok(None);
        }
        cancel.check()?;
        let id = self.submit_storage(
            runtime,
            StorageCommand::Create(CreateBackup {
                include_media: schedule.auto_backup_include_media,
                target_path: None,
                kind: "auto".into(),
            }),
            events,
        )?;
        Ok(Some(id))
    }

    pub fn start_backup_scheduler(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
    ) -> (Cancellation, tokio::task::JoinHandle<()>) {
        let backend = self.clone();
        let handle = runtime.clone();
        let cancel = Cancellation::default();
        let stop = cancel.clone();
        let task = runtime.spawn(async move {
            loop {
                let now = chrono::Local::now();
                let seconds = (20 * 60 + 3600 - (now.minute() * 60 + now.second())) % 3600;
                let delay =
                    Duration::from_secs(u64::from(if seconds == 0 { 3600 } else { seconds }));
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tokio::time::sleep(delay) => {}
                }
                let (current, handle, events, token) = (
                    backend.clone(),
                    handle.clone(),
                    events.clone(),
                    stop.clone(),
                );
                let result = tokio::task::spawn_blocking(move || {
                    current.schedule_backup(&handle, events, &token)
                })
                .await;
                if stop.is_cancelled() {
                    break;
                }
                match result {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => eprintln!("Không xếp được lịch sao lưu: {error}"),
                    Err(error) => eprintln!("Lịch sao lưu bị gián đoạn: {error}"),
                }
            }
        });
        (cancel, task)
    }

    pub fn start_disk_monitor(
        &self,
        runtime: &tokio::runtime::Handle,
        events: Events,
    ) -> (Cancellation, tokio::task::JoinHandle<()>) {
        let disk = self.disk.clone();
        let cancel = Cancellation::default();
        let stop = cancel.clone();
        let task = runtime.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(5 * 60));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut next_sweep = tokio::time::Instant::now();
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = interval.tick() => {}
                }
                let monitor = disk.clone();
                match tokio::task::spawn_blocking(move || monitor.evaluate()).await {
                    Ok(Ok(messages)) => {
                        for message in messages {
                            events.send(Event::DiskWarning(message));
                        }
                    }
                    Ok(Err(error)) => eprintln!("Không kiểm tra được ổ đĩa: {error}"),
                    Err(error) => eprintln!("Theo dõi ổ đĩa bị gián đoạn: {error}"),
                }
                if tokio::time::Instant::now() < next_sweep {
                    continue;
                }
                next_sweep = tokio::time::Instant::now() + Duration::from_secs(6 * 3600);
                let _gate = tokio::select! {
                    _ = stop.cancelled() => break,
                    gate = GATE.lock() => gate,
                };
                let monitor = disk.clone();
                let token = stop.clone();
                match tokio::task::spawn_blocking(move || monitor.sweep_cache(&token)).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) if !stop.is_cancelled() => {
                        eprintln!("Dọn cache tự động lỗi: {error}")
                    }
                    Ok(Err(_)) => break,
                    Err(error) => eprintln!("Dọn cache tự động bị gián đoạn: {error}"),
                }
            }
        });
        (cancel, task)
    }
}
