use super::{AppPaths, AppResult, SettingsStore, directory, field, inspect, is_link};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BackupSchedule {
    pub backup_dir: String,
    pub auto_backup: bool,
    pub auto_backup_every_hours: u32,
    pub auto_backup_keep: u32,
    pub auto_backup_include_media: bool,
}

impl Default for BackupSchedule {
    fn default() -> Self {
        Self {
            backup_dir: String::new(),
            auto_backup: false,
            auto_backup_every_hours: 24,
            auto_backup_keep: 7,
            auto_backup_include_media: false,
        }
    }
}

impl BackupSchedule {
    pub fn load(settings: &SettingsStore) -> AppResult<Self> {
        let value = settings.get("storage")?;
        let defaults = Self::default();
        let number = |name, fallback| {
            field(&value, name)
                .and_then(serde_json::Value::as_i64)
                .map_or(fallback, |number| {
                    number.clamp(1, i64::from(u32::MAX)) as u32
                })
        };
        Ok(Self {
            backup_dir: field(&value, "BackupDir")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .into(),
            auto_backup: field(&value, "AutoBackup")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or_default(),
            auto_backup_every_hours: number(
                "AutoBackupEveryHours",
                defaults.auto_backup_every_hours,
            ),
            auto_backup_keep: number("AutoBackupKeep", defaults.auto_backup_keep),
            auto_backup_include_media: field(&value, "AutoBackupIncludeMedia")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or_default(),
        })
    }

    pub fn save(&mut self, store: &SettingsStore) -> AppResult<()> {
        self.backup_dir = self.backup_dir.trim().into();
        if !self.backup_dir.is_empty() && !Path::new(&self.backup_dir).is_absolute() {
            return Err("Thư mục sao lưu phải dùng đường dẫn tuyệt đối.".into());
        }
        self.auto_backup_every_hours = self.auto_backup_every_hours.max(1);
        self.auto_backup_keep = self.auto_backup_keep.max(1);
        store.update_object("storage", |config| {
            for (name, value) in [
                (
                    "BackupDir",
                    if self.backup_dir.is_empty() {
                        serde_json::Value::Null
                    } else {
                        serde_json::json!(self.backup_dir)
                    },
                ),
                ("AutoBackup", serde_json::json!(self.auto_backup)),
                (
                    "AutoBackupEveryHours",
                    serde_json::json!(self.auto_backup_every_hours),
                ),
                ("AutoBackupKeep", serde_json::json!(self.auto_backup_keep)),
                (
                    "AutoBackupIncludeMedia",
                    serde_json::json!(self.auto_backup_include_media),
                ),
            ] {
                let key = config
                    .keys()
                    .find(|key| key.eq_ignore_ascii_case(name))
                    .cloned()
                    .unwrap_or_else(|| name.into());
                config.insert(key, value);
            }
            Ok(())
        })
    }
}

struct AutomaticBackup {
    stamp: String,
    path: PathBuf,
    modified: SystemTime,
}

fn automatic_files(root: &Path) -> AppResult<Vec<AutomaticBackup>> {
    let files = match fs::read_dir(root) {
        Ok(files) => files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut backups = Vec::new();
    for entry in files {
        let entry = entry?;
        let name = entry.file_name();
        let Some(stamp) = name
            .to_str()
            .and_then(|name| name.strip_prefix("supermooo-auto-"))
            .and_then(|name| name.strip_suffix(".zip"))
        else {
            continue;
        };
        if !matches!(stamp.len(), 15 | 19)
            || !stamp.bytes().enumerate().all(|(index, byte)| {
                if matches!(index, 8 | 15) {
                    byte == b'-'
                } else {
                    byte.is_ascii_digit()
                }
            })
        {
            continue;
        }
        let path = entry.path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if metadata.is_file() && !is_link(&metadata) {
            backups.push(AutomaticBackup {
                stamp: stamp.into(),
                path,
                modified: metadata.modified()?,
            });
        }
    }
    backups.sort_unstable_by(|left, right| right.stamp.cmp(&left.stamp));
    Ok(backups)
}

pub fn last_automatic(paths: &AppPaths, settings: &SettingsStore) -> AppResult<Option<PathBuf>> {
    let dir = directory(paths, settings)?;
    Ok(automatic_files(&dir)?
        .into_iter()
        .find(|file| inspect(&file.path).is_ok())
        .map(|file| file.path))
}

pub fn automatic_due(
    paths: &AppPaths,
    settings: &SettingsStore,
) -> AppResult<Option<BackupSchedule>> {
    let schedule = BackupSchedule::load(settings)?;
    if !schedule.auto_backup {
        return Ok(None);
    }
    let files = automatic_files(&directory(paths, settings)?)?;
    let elapsed = files
        .into_iter()
        .find(|file| inspect(&file.path).is_ok())
        .map(|file| file.modified.elapsed().unwrap_or_default());
    let interval = Duration::from_secs(u64::from(schedule.auto_backup_every_hours) * 3600);
    Ok(elapsed
        .is_none_or(|elapsed| elapsed >= interval)
        .then_some(schedule))
}

pub fn prune_automatic(
    paths: &AppPaths,
    settings: &SettingsStore,
    created: &Path,
) -> AppResult<Vec<String>> {
    let schedule = BackupSchedule::load(settings)?;
    if !schedule.auto_backup {
        return Ok(Vec::new());
    }
    let parent = created
        .parent()
        .ok_or("Thiếu thư mục bản sao lưu tự động.")?;
    let current = fs::canonicalize(created)?;
    let configured = fs::canonicalize(directory(paths, settings)?)?;
    if !current.parent().is_some_and(|folder| folder == configured) {
        return Ok(Vec::new());
    }
    let mut keep = schedule.auto_backup_keep.saturating_sub(1);
    let mut warnings = Vec::new();
    for file in automatic_files(parent)? {
        if file.path == created || inspect(&file.path).is_err() {
            continue;
        }
        if keep > 0 {
            keep -= 1;
            continue;
        }
        if let Err(error) = fs::remove_file(&file.path)
            && error.kind() != io::ErrorKind::NotFound
        {
            warnings.push(format!("Chưa dọn được {}: {error}", file.path.display()));
        }
    }
    Ok(warnings)
}
