use crate::Database;
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use supermooo_core::{AppResult, now_ms};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MediaFileRecord {
    pub path: String,
    pub kind: String,
    pub operation: Option<String>,
    pub source_url: Option<String>,
    pub size_bytes: Option<i64>,
    pub mime: Option<String>,
    pub duration_ms: Option<i64>,
    pub sha256: Option<String>,
    pub job_id: Option<String>,
    pub id: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryFile {
    pub id: i64,
    pub path: String,
}
#[derive(Clone)]
pub struct MediaFileStore {
    database: Database,
}
const COLUMNS: &str = "path,kind,operation,source_url,size_bytes,mime,duration_ms,sha256,job_id,id";
impl MediaFileStore {
    pub fn new(database: Database) -> Self {
        Self { database }
    }
    pub fn upsert(&self, file: &MediaFileRecord) -> AppResult<i64> {
        if file.path.trim().is_empty()
            || file.kind.trim().is_empty()
            || file.size_bytes.is_some_and(|size| size < 0)
            || file.duration_ms.is_some_and(|duration| duration < 0)
        {
            return Err("Thông tin file lịch sử không hợp lệ.".into());
        }
        Ok(self.database.open()?.query_row(
            "INSERT INTO media_file(path,kind,operation,source_url,size_bytes,mime,duration_ms,sha256,job_id,created_at) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT(path) DO UPDATE SET \
             kind=excluded.kind,operation=COALESCE(excluded.operation,operation),source_url=COALESCE(excluded.source_url,source_url), \
             size_bytes=COALESCE(excluded.size_bytes,size_bytes),mime=COALESCE(excluded.mime,mime),duration_ms=COALESCE(excluded.duration_ms,duration_ms), \
             sha256=COALESCE(excluded.sha256,sha256),job_id=COALESCE(excluded.job_id,job_id) RETURNING id",
            params![file.path,file.kind,file.operation,file.source_url,file.size_bytes,file.mime,file.duration_ms,file.sha256,file.job_id,now_ms()],|row|row.get(0))?)
    }
    pub fn register_output(&self, path: &Path, operation: &str) -> AppResult<i64> {
        let path = std::path::absolute(path)?;
        let size = std::fs::metadata(&path)?.len().try_into()?;
        self.upsert(&MediaFileRecord {
            path: path.to_string_lossy().into_owned(),
            kind: "output".into(),
            operation: Some(operation.into()),
            size_bytes: Some(size),
            ..Default::default()
        })
    }
    pub fn get(&self, id: i64) -> AppResult<Option<MediaFileRecord>> {
        Ok(self
            .database
            .open_read_only()?
            .query_row(
                &format!("SELECT {COLUMNS} FROM media_file WHERE id=?1"),
                [id],
                row,
            )
            .optional()?)
    }
    pub fn by_path(&self, path: &str) -> AppResult<Option<MediaFileRecord>> {
        Ok(self
            .database
            .open_read_only()?
            .query_row(
                &format!("SELECT {COLUMNS} FROM media_file WHERE path=?1"),
                [path],
                row,
            )
            .optional()?)
    }
    pub fn remove_history_file(&self, file: &HistoryFile, roots: &[PathBuf]) -> AppResult<bool> {
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stored: Option<String> = tx
            .query_row(
                "SELECT path FROM media_file WHERE id=?1 AND kind IN ('download','output')",
                [file.id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(stored) = stored else {
            return Ok(false);
        };
        if stored != file.path {
            return Err(format!("Mục đã thay đổi trong kho file: {}", file.path).into());
        }
        let path = std::path::absolute(stored)?;
        if path
            .components()
            .any(|component| component == std::path::Component::ParentDir)
        {
            return Err("Đường dẫn trong kho file không hợp lệ.".into());
        }
        let name = path.file_name().ok_or("Thiếu tên file trong kho.")?;
        if cfg!(windows) && name.to_string_lossy().contains(':') {
            return Err("Tên file trong kho không hợp lệ.".into());
        }
        let parent = path.parent().ok_or("Thiếu thư mục chứa file.")?;
        let target = resolve_history_path(parent)?.join(name);
        let allowed = roots
            .iter()
            .any(|root| target != *root && target.starts_with(root));
        if !allowed {
            return Err(format!(
                "Chỉ được xoá file trong thư mục tải hoặc thư mục xuất: {}",
                path.display()
            )
            .into());
        }
        match fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.is_file() => match fs::remove_file(&target) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(format!("{}: {error}", path.display()).into()),
            },
            Ok(_) => {
                return Err(
                    format!("Mục trong kho phải là file thường: {}", path.display()).into(),
                );
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", path.display()).into()),
        }
        tx.execute("DELETE FROM media_file WHERE id=?1", [file.id])?;
        tx.commit()?;
        Ok(true)
    }
    pub fn query(
        &self,
        kinds: Option<&[&str]>,
        text: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> AppResult<Vec<MediaFileRecord>> {
        let kinds = kinds.map(serde_json::to_string).transpose()?;
        let like = text.filter(|text| !text.trim().is_empty()).map(|text| {
            format!(
                "%{}%",
                text.trim()
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            )
        });
        let db = self.database.open_read_only()?;
        let mut statement=db.prepare(&format!("SELECT {COLUMNS} FROM media_file \
            WHERE (?1 IS NULL OR kind IN (SELECT value FROM json_each(?1))) \
            AND (?2 IS NULL OR path LIKE ?2 ESCAPE '\\' OR operation LIKE ?2 ESCAPE '\\' OR source_url LIKE ?2 ESCAPE '\\') \
            ORDER BY created_at DESC,id DESC LIMIT ?3 OFFSET ?4"))?;
        let rows = statement.query_map(
            params![kinds, like, limit.min(1000) as i64, i64::try_from(offset)?],
            row,
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

pub fn resolve_history_path(path: &Path) -> AppResult<PathBuf> {
    let mut missing_parts = Vec::new();
    for ancestor in path.ancestors() {
        match ancestor.canonicalize() {
            Ok(mut resolved) => {
                resolved.extend(missing_parts.into_iter().rev());
                return Ok(resolved);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if let Some(name) = ancestor.file_name() {
                    missing_parts.push(name);
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(format!("Không xác định được đường dẫn: {}", path.display()).into())
}

fn row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MediaFileRecord> {
    Ok(MediaFileRecord {
        path: row.get(0)?,
        kind: row.get(1)?,
        operation: row.get(2)?,
        source_url: row.get(3)?,
        size_bytes: row.get(4)?,
        mime: row.get(5)?,
        duration_ms: row.get(6)?,
        sha256: row.get(7)?,
        job_id: row.get(8)?,
        id: row.get(9)?,
    })
}
