use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use supermooo_core::{AppResult, now_ms, paths::AppPaths, platform};
use supermooo_data::{
    Database,
    settings::{SettingsStore, field},
};

mod cache;

const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;
const MIN_FREE_KEY: &str = "disk_min_free_mb";

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskThresholds {
    pub warn_free_gb: u32,
    pub min_free_mb: u64,
}

impl Default for DiskThresholds {
    fn default() -> Self {
        Self {
            warn_free_gb: 5,
            min_free_mb: 1024,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskStatus {
    pub root: String,
    pub label: String,
    pub free: u64,
    pub total: u64,
    pub low: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderUsage {
    pub name: String,
    pub path: String,
    pub bytes: u64,
}

#[derive(Clone)]
pub struct DiskMonitor {
    paths: AppPaths,
    database: Database,
    settings: SettingsStore,
}

impl DiskMonitor {
    pub fn new(paths: AppPaths, database: Database, settings: SettingsStore) -> Self {
        Self {
            paths,
            database,
            settings,
        }
    }

    pub fn thresholds(&self) -> AppResult<DiskThresholds> {
        let defaults = DiskThresholds::default();
        let storage = self.settings.get("storage")?;
        let publishing = self.settings.get("publishing")?;
        Ok(DiskThresholds {
            warn_free_gb: field(&storage, "WarnFreeGb")
                .and_then(Value::as_i64)
                .map_or(defaults.warn_free_gb, |n| {
                    n.clamp(0, i64::from(i32::MAX)) as u32
                }),
            min_free_mb: field(&publishing, "Values")
                .and_then(|values| field(values, MIN_FREE_KEY))
                .and_then(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()))
                .unwrap_or(defaults.min_free_mb),
        })
    }

    pub fn save_thresholds(&self, thresholds: DiskThresholds) -> AppResult<()> {
        if thresholds.warn_free_gb > i32::MAX as u32 || thresholds.min_free_mb > i32::MAX as u64 {
            return Err("Ngưỡng dung lượng vượt giá trị cài đặt tối đa.".into());
        }
        self.settings
            .update_objects(&["storage", "publishing"], |section, settings| {
                if section == "storage" {
                    let key = settings
                        .keys()
                        .find(|key| key.eq_ignore_ascii_case("WarnFreeGb"))
                        .cloned()
                        .unwrap_or_else(|| "WarnFreeGb".into());
                    settings.insert(key, thresholds.warn_free_gb.into());
                    return Ok(());
                }
                let key = settings
                    .keys()
                    .find(|key| key.eq_ignore_ascii_case("Values"))
                    .cloned()
                    .unwrap_or_else(|| "Values".into());
                let values = settings
                    .entry(key)
                    .or_insert_with(|| Value::Object(Map::new()));
                let values = values
                    .as_object_mut()
                    .ok_or("Cài đặt đăng bài không hợp lệ.")?;
                let key = values
                    .keys()
                    .find(|key| key.eq_ignore_ascii_case(MIN_FREE_KEY))
                    .cloned()
                    .unwrap_or_else(|| MIN_FREE_KEY.into());
                values.insert(key, Value::String(thresholds.min_free_mb.to_string()));
                Ok(())
            })
    }

    pub fn read(&self, thresholds: DiskThresholds) -> AppResult<Vec<DiskStatus>> {
        let paths = self.settings.get("paths")?;
        let output = self
            .paths
            .output_root(field(&paths, "OutputRoot").and_then(Value::as_str))?;
        let mut disks: Vec<DiskStatus> = Vec::new();
        for (path, label) in [
            (&self.paths.data_root, "Dữ liệu app"),
            (&output, "Thư mục xuất"),
        ] {
            let absolute = std::path::absolute(path)?;
            let Some(root) = absolute.ancestors().last().filter(|root| root.has_root()) else {
                continue;
            };
            let key = root.to_string_lossy().to_uppercase();
            if let Some(disk) = disks.iter_mut().find(|disk| disk.root == key) {
                disk.label.push_str(" + thư mục xuất");
                continue;
            }
            if let Ok((free, total)) = platform::disk_space_bytes(root) {
                disks.push(DiskStatus {
                    root: key,
                    label: label.into(),
                    free,
                    total,
                    low: free < u64::from(thresholds.warn_free_gb) * GIB,
                });
            }
        }
        Ok(disks)
    }

    pub fn measure(&self) -> AppResult<Vec<FolderUsage>> {
        let mut result = Vec::new();
        let database = self.paths.database();
        let database_bytes = [
            database.clone(),
            database.with_extension("db-wal"),
            database.with_extension("db-shm"),
        ]
        .into_iter()
        .filter_map(|path| std::fs::metadata(path).ok())
        .map(|metadata| metadata.len())
        .sum();
        result.push(FolderUsage {
            name: "aivs.db".into(),
            path: database.display().to_string(),
            bytes: database_bytes,
        });
        if let Ok(entries) = std::fs::read_dir(&self.paths.data_root) {
            for entry in entries.flatten().filter(|entry| entry.path().is_dir()) {
                result.push(FolderUsage {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    path: entry.path().display().to_string(),
                    bytes: directory_size(&entry.path()),
                });
            }
        }
        for (name, path) in [
            ("models", &self.paths.models),
            ("worker", &self.paths.worker_root),
        ] {
            if !path.starts_with(&self.paths.data_root) && path.is_dir() {
                result.push(FolderUsage {
                    name: name.into(),
                    path: path.display().to_string(),
                    bytes: directory_size(path),
                });
            }
        }
        result.sort_by_key(|left| std::cmp::Reverse(left.bytes));
        Ok(result)
    }

    pub fn clean_logs(&self) -> AppResult<(u64, u64)> {
        let settings = self.settings.get("storage")?;
        let days = field(&settings, "LogKeepDays")
            .and_then(Value::as_i64)
            .unwrap_or(14)
            .max(0);
        if days == 0 {
            return Ok((0, 0));
        }
        let logs = self.paths.data_root.join("logs");
        let cutoff = std::time::SystemTime::now()
            .checked_sub(std::time::Duration::from_secs(days as u64 * 86_400))
            .ok_or("Mốc dọn log không hợp lệ.")?;
        let mut deleted = 0;
        let mut freed = 0;
        if let Ok(entries) = std::fs::read_dir(logs) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|value| value.to_str()) != Some("log") {
                    continue;
                }
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                if metadata.modified().is_ok_and(|modified| modified < cutoff) {
                    let size = metadata.len();
                    if std::fs::remove_file(path).is_ok() {
                        deleted += 1;
                        freed += size;
                    }
                }
            }
        }
        Ok((deleted, freed))
    }

    pub fn log_keep_days(&self) -> AppResult<u32> {
        Ok(field(&self.settings.get("storage")?, "LogKeepDays")
            .and_then(Value::as_i64)
            .unwrap_or(14)
            .clamp(0, i64::from(i32::MAX)) as u32)
    }

    pub fn save_log_keep_days(&self, days: u32) -> AppResult<()> {
        self.settings
            .set_field("storage", "LogKeepDays", days.into())
    }

    pub fn below_minimum(&self) -> AppResult<Option<String>> {
        let thresholds = self.thresholds()?;
        let minimum = thresholds.min_free_mb.saturating_mul(MIB);
        if minimum == 0 {
            return Ok(None);
        }
        Ok(self
            .read(thresholds)?
            .into_iter()
            .find(|disk| disk.free < minimum)
            .map(|disk| {
                format!(
                    "Ổ {} còn {} MB (tối thiểu {} MB). Tác vụ được dời 10 phút.",
                    disk.root,
                    disk.free / MIB,
                    thresholds.min_free_mb
                )
            }))
    }

    pub fn evaluate(&self) -> AppResult<Vec<String>> {
        let thresholds = self.thresholds()?;
        let disks = self.read(thresholds)?;
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = now_ms();
        let mut alerts = Vec::new();
        for disk in disks {
            if disk.low {
                let title = format!("Ổ {} sắp đầy", disk.root);
                let detail = format!(
                    "{} còn {} MB trống (ngưỡng cảnh báo {} MB). Dọn dung lượng ở Cài đặt.",
                    disk.label,
                    disk.free / MIB,
                    u64::from(thresholds.warn_free_gb) * 1024
                );
                let inserted = tx.execute(
                    "INSERT INTO action_item(id,kind,ref_id,title,detail,created_at)
                    VALUES(?1,'DiskLow',?2,?3,?4,?5)
                    ON CONFLICT(kind,ref_id) WHERE resolved_at IS NULL DO NOTHING",
                    params![platform::new_id()?, disk.root, title, detail, now],
                )?;
                if inserted == 1 {
                    alerts.push(format!("{title}. {detail}"));
                } else {
                    tx.execute(
                        "UPDATE action_item SET title=?2,detail=?3
                        WHERE kind='DiskLow' AND ref_id=?1 AND resolved_at IS NULL",
                        params![disk.root, title, detail],
                    )?;
                }
            } else {
                tx.execute(
                    "UPDATE action_item SET resolved_at=?2
                    WHERE kind='DiskLow' AND ref_id=?1 AND resolved_at IS NULL",
                    params![disk.root, now],
                )?;
            }
        }
        tx.commit()?;
        Ok(alerts)
    }
}

fn directory_size(path: &std::path::Path) -> u64 {
    if !std::fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && !cache::reparse_point(&metadata))
    {
        return 0;
    }
    let mut total: u64 = 0;
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(metadata) = entry.metadata()
            && !cache::reparse_point(&metadata)
        {
            total = total.saturating_add(if metadata.is_dir() {
                directory_size(&path)
            } else {
                metadata.len()
            });
        }
    }
    total
}
