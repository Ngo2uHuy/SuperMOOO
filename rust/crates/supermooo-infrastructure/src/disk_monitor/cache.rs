use super::{DiskMonitor, MIB};
use crate::cancellation::Cancellation;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, Metadata},
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use supermooo_core::AppResult;
use supermooo_data::settings::field;

const JOBS: &str = "jobs";
const MIN_AGE: Duration = Duration::from_secs(3600);

struct CacheFile {
    path: PathBuf,
    bytes: u64,
    modified: SystemTime,
}

impl DiskMonitor {
    pub fn cache_scopes(&self) -> AppResult<Vec<String>> {
        Ok(self
            .cache_folders()?
            .into_iter()
            .filter_map(|path| path.file_name()?.to_str().map(str::to_owned))
            .collect())
    }

    pub fn clear_cache(&self, scope: &str, cancel: &Cancellation) -> AppResult<(u64, u64)> {
        let folders = self.cache_folders()?;
        let all = scope.eq_ignore_ascii_case("all");
        let folders: Vec<_> = folders
            .into_iter()
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        if all {
                            !name.eq_ignore_ascii_case(JOBS)
                        } else {
                            name.eq_ignore_ascii_case(scope)
                        }
                    })
            })
            .collect();
        if folders.is_empty() && !all {
            return Err("Nhóm cache không tồn tại.".into());
        }
        let (pending, statuses) = self.cache_protections()?;
        let mut deleted = 0;
        let mut freed = 0;
        for folder in folders {
            let (files, _) = cache_entries(&folder, cancel)?;
            let jobs = is_jobs_folder(&folder);
            for file in files {
                cancel.check()?;
                if pending.contains(&path_key(&file.path))
                    || jobs && active(job_status(&folder, &file.path, &statuses))
                {
                    continue;
                }
                if remove_cache_file(&file) {
                    deleted += 1;
                    freed += file.bytes;
                }
            }
        }
        Ok((deleted, freed))
    }

    pub fn sweep_cache(&self, cancel: &Cancellation) -> AppResult<(u64, u64)> {
        let Some(root) = self.cache_root()? else {
            return Ok((0, 0));
        };
        let (pending, statuses) = self.cache_protections()?;
        let cfg = self.settings.get("cache")?;
        let ttl = Duration::from_secs(cache_setting(&cfg, "TtlDays", 7) * 86_400);
        let capacity = cache_setting(&cfg, "MaxMb", 2048) * MIB;
        let (mut files, folders) = cache_entries(&root, cancel)?;
        let jobs = folders
            .iter()
            .find(|path| path.parent() == Some(root.as_path()) && is_jobs_folder(path));
        let status = |path: &Path| jobs.and_then(|jobs| job_status(jobs, path, &statuses));
        let total: u64 = files.iter().map(|file| file.bytes).sum();
        let now = SystemTime::now();
        files.sort_by_key(|file| file.modified);
        let mut deleted = 0;
        let mut freed = 0;
        for file in files {
            cancel.check()?;
            let age = now.duration_since(file.modified).unwrap_or_default();
            let expired = age > ttl;
            if !expired && total - freed <= capacity {
                break;
            }
            let job = status(&file.path);
            if age <= MIN_AGE || pending.contains(&path_key(&file.path)) || active(job) {
                continue;
            }
            if !expired && matches!(job, Some("Failed" | "Cancelled" | "WaitingManualRetry")) {
                continue;
            }
            if remove_cache_file(&file) {
                deleted += 1;
                freed += file.bytes;
            }
        }
        for folder in folders.iter().rev() {
            cancel.check()?;
            if folder.parent() != Some(root.as_path()) && !active(status(folder)) {
                let _ = fs::remove_dir(folder);
            }
        }
        Ok((deleted, freed))
    }

    fn cache_root(&self) -> AppResult<Option<PathBuf>> {
        let path = self.paths.data_root.join("cache");
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() && !reparse_point(&metadata) => {
                Ok(Some(fs::canonicalize(path)?))
            }
            Ok(_) => Err("Thư mục cache không hợp lệ hoặc là đường dẫn liên kết.".into()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn cache_folders(&self) -> AppResult<Vec<PathBuf>> {
        let Some(root) = self.cache_root()? else {
            return Ok(Vec::new());
        };
        let mut folders = Vec::new();
        for entry in fs::read_dir(root)? {
            let path = entry?.path();
            if let Some(metadata) = entry_metadata(&path)?
                && metadata.is_dir()
            {
                folders.push(path);
            }
        }
        folders.sort();
        Ok(folders)
    }

    fn cache_protections(&self) -> AppResult<(HashSet<String>, HashMap<String, String>)> {
        // Nếu đọc kho thất bại, không thể biết file nào đang dùng và phải bỏ lượt dọn.
        let db = self.database.open_read_only()?;
        let mut query = db.prepare(
            "SELECT DISTINCT m.stored_path FROM pub_media_assets m
             WHERE m.content_item_id IN (SELECT content_item_id FROM pub_publications
                WHERE status IN ('Draft','Validating','AwaitingApproval','Scheduled','Uploading',
                    'Processing','RetryScheduled','NeedsAction','Unknown','AwaitingUser'))",
        )?;
        let mut pending = HashSet::new();
        for path in query.query_map([], |row| row.get::<_, String>(0))? {
            let path = path?;
            match fs::canonicalize(&path) {
                Ok(path) => {
                    pending.insert(path_key(&path));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        let mut query = db.prepare("SELECT id, status FROM job")?;
        let statuses = query
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?.to_ascii_lowercase(), row.get(1)?))
            })?
            .collect::<Result<_, _>>()?;
        Ok((pending, statuses))
    }
}

fn cache_setting(config: &Value, name: &str, default: i64) -> u64 {
    field(config, name)
        .and_then(Value::as_i64)
        .unwrap_or(default)
        .clamp(0, i64::from(i32::MAX)) as u64
}

fn path_key(path: &Path) -> String {
    if cfg!(windows) {
        path.to_string_lossy().to_lowercase()
    } else {
        path.to_string_lossy().into_owned()
    }
}

fn is_jobs_folder(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(JOBS))
}

fn job_status<'a>(
    jobs: &Path,
    path: &Path,
    statuses: &'a HashMap<String, String>,
) -> Option<&'a str> {
    let id = path.strip_prefix(jobs).ok()?.iter().next()?.to_str()?;
    statuses.get(&id.to_ascii_lowercase()).map(String::as_str)
}

fn active(status: Option<&str>) -> bool {
    matches!(status, Some("Queued" | "Running"))
}

fn cache_entries(root: &Path, cancel: &Cancellation) -> AppResult<(Vec<CacheFile>, Vec<PathBuf>)> {
    let mut files = Vec::new();
    let mut folders = Vec::new();
    let mut remaining = vec![root.to_path_buf()];
    while let Some(folder) = remaining.pop() {
        cancel.check()?;
        if !entry_metadata(&folder)?.is_some_and(|metadata| metadata.is_dir()) {
            continue;
        }
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            cancel.check()?;
            let path = entry?.path();
            let Some(metadata) = entry_metadata(&path)? else {
                continue;
            };
            if metadata.is_dir() {
                folders.push(path.clone());
                remaining.push(path);
            } else if metadata.is_file() {
                files.push(CacheFile {
                    path,
                    bytes: metadata.len(),
                    modified: metadata.modified()?,
                });
            }
        }
    }
    Ok((files, folders))
}

fn entry_metadata(path: &Path) -> AppResult<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok((!reparse_point(&metadata)).then_some(metadata)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn reparse_point(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

fn remove_cache_file(file: &CacheFile) -> bool {
    // File có thể đã được ghi lại từ lúc quét.
    entry_metadata(&file.path).is_ok_and(|metadata| {
        metadata.is_some_and(|metadata| {
            metadata.is_file()
                && metadata.len() == file.bytes
                && metadata.modified().ok() == Some(file.modified)
        })
    }) && fs::remove_file(&file.path).is_ok()
}
