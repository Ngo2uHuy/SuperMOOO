use rusqlite::{Connection, OpenFlags, backup::Backup};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use supermooo_core::{AppResult, now_ms, paths::AppPaths};

include!(concat!(env!("OUT_DIR"), "/migrations.rs"));

#[derive(Clone, Debug)]
pub struct Database {
    path: PathBuf,
}

impl Database {
    pub fn new(paths: &AppPaths) -> Self {
        Self {
            path: paths.database(),
        }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn latest_version() -> i32 {
        MIGRATIONS.last().map_or(0, |(version, _)| *version)
    }

    pub fn open(&self) -> AppResult<Connection> {
        let connection = Connection::open(&self.path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;",
        )?;
        Ok(connection)
    }

    pub fn open_read_only(&self) -> AppResult<Connection> {
        let connection = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "foreign_keys", true)?;
        Ok(connection)
    }

    pub fn initialize(&self) -> AppResult<i32> {
        let mut connection = self.open()?;
        let mut current: i32 =
            connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if current > Self::latest_version() {
            return Err(
                "Cơ sở dữ liệu thuộc bản SuperMOOO mới hơn. Hãy dùng bản ứng dụng tương ứng."
                    .into(),
            );
        }
        if current > 0 && current < Self::latest_version() {
            let directory = self
                .path
                .parent()
                .ok_or("Thiếu thư mục dữ liệu.")?
                .join("backups");
            std::fs::create_dir_all(&directory)?;
            self.backup_to(&directory.join(format!(
                "before-migration-{}-{}.db",
                now_ms(),
                std::process::id()
            )))?;
        }
        for &(version, sql) in MIGRATIONS
            .iter()
            .filter(|(version, _)| *version > current)
            .collect::<Vec<_>>()
        {
            let transaction = connection.transaction()?;
            transaction.execute_batch(sql)?;
            transaction.pragma_update(None, "user_version", version)?;
            transaction.commit()?;
            current = version;
        }
        Ok(current)
    }

    pub fn backup_to(&self, target: &Path) -> AppResult<()> {
        if target.exists() {
            return Err("Tệp sao lưu đã tồn tại; hãy chọn tên khác.".into());
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let source = self.open_read_only()?;
        let mut destination = Connection::open(target)?;
        Backup::new(&source, &mut destination)?.run_to_completion(
            128,
            Duration::from_millis(10),
            None,
        )?;
        let integrity: String =
            destination.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        if integrity != "ok" {
            return Err(format!("Bản sao lưu không hợp lệ: {integrity}").into());
        }
        Ok(())
    }
}
