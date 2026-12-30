use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Component, Path, PathBuf},
};
use supermooo_core::{AppResult, paths::AppPaths, platform};
use supermooo_data::{
    Database,
    rusqlite::{Connection, OpenFlags},
    settings::{SettingsStore, field},
};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{ffmpeg::Progress, overlay::TemporaryDirectory};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};
#[path = "pending_restore.rs"]
mod restore;
pub use restore::{apply_pending, cancel_pending};
#[path = "backup_schedule.rs"]
mod schedule;
pub use schedule::{BackupSchedule, automatic_due, last_automatic, prune_automatic};

const DATABASE: &str = "aivs.db";
const METADATA: &str = "backup.json";
const MARKER: &str = "pending.json";
const PENDING: &str = "restore-pending";
const MAX_METADATA: u64 = 64 * 1024;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Metadata {
    pub format_version: u32,
    pub schema_version: i32,
    pub app_version: String,
    pub created_utc: String,
    pub machine: String,
    pub user: String,
    pub data_root: PathBuf,
    pub includes_media: bool,
    pub media_files: usize,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RestoreMarker {
    pub backup_path: PathBuf,
    pub source_data_root: PathBuf,
    pub includes_media: bool,
    pub media_root: PathBuf,
    pub staged_utc: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupInfo {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub metadata: Metadata,
    pub warnings: Vec<String>,
}

fn identity() -> (String, String) {
    (
        std::env::var("COMPUTERNAME").unwrap_or_default(),
        std::env::var("USERNAME").unwrap_or_default(),
    )
}

fn warning(meta: &Metadata) -> Vec<String> {
    let mut warnings = Vec::new();
    let (machine, user) = identity();
    if !meta.machine.eq_ignore_ascii_case(&machine) || !meta.user.eq_ignore_ascii_case(&user) {
        warnings.push(format!("Sao lưu tạo trên {}\\{}. Có thể cần nhập lại API key và kết nối lại tài khoản do DPAPI gắn với tài khoản Windows.", meta.machine, meta.user));
    }
    if !meta.includes_media {
        warnings.push("Bản sao lưu không kèm media đã xuất.".into());
    }
    if meta.schema_version < Database::latest_version() {
        warnings.push(format!(
            "SQLite sẽ nâng schema {} lên {} khi mở lại.",
            meta.schema_version,
            Database::latest_version()
        ));
    }
    warnings
}

fn open_archive(path: &Path) -> AppResult<ZipArchive<BufReader<File>>> {
    Ok(ZipArchive::new(BufReader::new(File::open(path)?))?)
}

fn metadata(archive: &mut ZipArchive<BufReader<File>>) -> AppResult<Metadata> {
    archive.by_name(DATABASE)?;
    let mut entry = archive.by_name(METADATA)?;
    if entry.size() > MAX_METADATA {
        return Err("backup.json vượt 64 KiB.".into());
    }
    let mut bytes = Vec::new();
    (&mut entry)
        .take(MAX_METADATA + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_METADATA {
        return Err("backup.json vượt 64 KiB.".into());
    }
    let meta: Metadata =
        serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))?;
    if meta.format_version != 1 || !(0..=Database::latest_version()).contains(&meta.schema_version)
    {
        return Err("Định dạng sao lưu hoặc phiên bản SQLite chưa được hỗ trợ.".into());
    }
    Ok(meta)
}

pub fn inspect(path: &Path) -> AppResult<BackupInfo> {
    let path = std::path::absolute(path)?;
    let meta = metadata(&mut open_archive(&path)?)?;
    Ok(BackupInfo {
        size_bytes: fs::metadata(&path)?.len(),
        path,
        warnings: warning(&meta),
        metadata: meta,
    })
}

pub fn directory(paths: &AppPaths, settings: &SettingsStore) -> AppResult<PathBuf> {
    let settings = settings.get("storage")?;
    Ok(field(&settings, "BackupDir")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map_or_else(|| paths.data_root.join("backups"), PathBuf::from))
}

pub fn list(paths: &AppPaths, settings: &SettingsStore) -> AppResult<Vec<PathBuf>> {
    let dir = directory(paths, settings)?;
    let files = match fs::read_dir(dir) {
        Ok(files) => files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut rows: Vec<_> = files
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            name.starts_with("supermooo-") && name.ends_with(".zip") && entry.path().is_file()
        })
        .map(|entry| entry.path())
        .collect();
    rows.sort_unstable_by(|left, right| right.cmp(left));
    rows.truncate(30);
    Ok(rows)
}

fn output_root(paths: &AppPaths, settings: &SettingsStore) -> AppResult<PathBuf> {
    let output = settings.get("paths")?;
    Ok(std::path::absolute(paths.output_root(
        field(&output, "OutputRoot").and_then(serde_json::Value::as_str),
    )?)?)
}

fn assets(paths: &AppPaths) -> [(&'static str, PathBuf); 2] {
    [
        ("voices", paths.voices()),
        ("lipsync-avatars", paths.data_root.join("lipsync/avatars")),
    ]
}

pub fn create(
    paths: &AppPaths,
    target: Option<&Path>,
    include_media: bool,
    kind: &str,
    progress: Option<&Progress>,
    cancel: &Cancellation,
) -> AppResult<BackupInfo> {
    let database = Database::new(paths);
    let settings = SettingsStore::new(database.clone());
    let dest = if let Some(target) = target {
        std::path::absolute(target)?
    } else {
        let prefix = match kind {
            "auto" => "auto",
            "prerestore" => "prerestore",
            _ => "backup",
        };
        directory(paths, &settings)?.join(format!("supermooo-{prefix}-{}.zip", stamp()))
    };
    if !dest
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        || dest.exists()
    {
        return Err("Chọn tệp .zip mới cho bản sao lưu.".into());
    }
    let dest = std::path::absolute(dest)?;
    let parent = dest.parent().ok_or("Thiếu thư mục chứa bản sao lưu.")?;
    let work = TemporaryDirectory::new_in(parent, "supermooo-backup")?;
    cancel.check()?;
    report(progress, 0.05, "Chụp cơ sở dữ liệu SQLite");
    let db = work.path().join(DATABASE);
    database.backup_to(&db)?;
    let schema = schema_version(&db, false)?;
    let staged = work.path().join("backup.zip");
    let mut zip = ZipWriter::new(BufWriter::new(File::create(&staged)?));
    add_file(&mut zip, DATABASE, &db, CompressionMethod::Deflated, cancel)?;
    report(progress, 0.25, "Nén giọng và avatar");
    for (prefix, root) in assets(paths) {
        add_tree(
            &mut zip,
            &root,
            prefix,
            CompressionMethod::Deflated,
            &work,
            cancel,
        )?;
    }
    let mut media_files = 0;
    if include_media {
        report(progress, 0.55, "Nén media");
        media_files = add_tree(
            &mut zip,
            &output_root(paths, &settings)?,
            "media",
            CompressionMethod::Stored,
            &work,
            cancel,
        )?;
    }
    let (machine, user) = identity();
    let meta = Metadata {
        format_version: 1,
        schema_version: schema,
        app_version: env!("CARGO_PKG_VERSION").into(),
        created_utc: platform::utc_now_iso(),
        machine,
        user,
        data_root: paths.data_root.clone(),
        includes_media: include_media,
        media_files,
    };
    zip.start_file(
        METADATA,
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
    )?;
    serde_json::to_writer(&mut zip, &meta)?;
    let mut file = zip.finish()?;
    file.flush()?;
    file.get_ref().sync_all()?;
    drop(file);
    cancel.check()?;
    platform::publish_new(&staged, &dest)?;
    report(progress, 1., "Đã tạo bản sao lưu");
    inspect(&dest)
}

fn add_tree(
    zip: &mut ZipWriter<BufWriter<File>>,
    root: &Path,
    prefix: &str,
    method: CompressionMethod,
    work: &TemporaryDirectory,
    cancel: &Cancellation,
) -> AppResult<usize> {
    if !root.is_dir() || is_link(&fs::symlink_metadata(root)?) {
        return Ok(0);
    }
    let mut stack = vec![root.to_owned()];
    let mut count = 0;
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(directory)? {
            cancel.check()?;
            let entry = entry?;
            let path = entry.path();
            if path == work.path() || is_link(&fs::symlink_metadata(&path)?) {
                continue;
            }
            if entry.file_type()?.is_dir() {
                stack.push(path);
            } else if entry.file_type()?.is_file() {
                let relative = path
                    .strip_prefix(root)?
                    .to_str()
                    .ok_or("Tên tệp sao lưu không phải Unicode.")?
                    .replace('\\', "/");
                relative_path(&relative)?;
                add_file(zip, &format!("{prefix}/{relative}"), &path, method, cancel)?;
                count += 1;
            }
        }
    }
    Ok(count)
}

fn add_file(
    zip: &mut ZipWriter<BufWriter<File>>,
    name: &str,
    path: &Path,
    method: CompressionMethod,
    cancel: &Cancellation,
) -> AppResult<()> {
    let mut reader = File::open(path)?;
    zip.start_file(
        name,
        SimpleFileOptions::default()
            .compression_method(method)
            .large_file(reader.metadata()?.len() > u64::from(u32::MAX)),
    )?;
    io_copy(&mut reader, zip, cancel)?;
    Ok(())
}

fn io_copy(
    reader: &mut impl Read,
    writer: &mut impl Write,
    cancel: &Cancellation,
) -> AppResult<u64> {
    let mut buffer = vec![0_u8; 128 * 1024];
    let mut count = 0;
    loop {
        cancel.check()?;
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok(count);
        }
        writer.write_all(&buffer[..read])?;
        count += read as u64;
    }
}

pub fn pending(paths: &AppPaths) -> AppResult<Option<RestoreMarker>> {
    let root = paths.data_root.join(PENDING);
    if !root.exists() {
        return Ok(None);
    }
    no_link(&root)?;
    let marker = root.join(MARKER);
    if !marker.exists() {
        return Err("Thiếu pending.json trong thư mục khôi phục.".into());
    }
    no_link(&marker)?;
    Ok(Some(read_json(&marker)?))
}

pub fn stage(
    paths: &AppPaths,
    backup: &Path,
    progress: Option<&Progress>,
    cancel: &Cancellation,
) -> AppResult<BackupInfo> {
    if pending(paths)?.is_some() {
        return Err("Đã có bản khôi phục chờ. Hủy bản chờ trước khi chọn bản khác.".into());
    }
    let backup = std::path::absolute(backup)?;
    let mut archive = open_archive(&backup)?;
    let meta = metadata(&mut archive)?;
    let info = BackupInfo {
        size_bytes: fs::metadata(&backup)?.len(),
        path: backup.clone(),
        warnings: warning(&meta),
        metadata: meta,
    };
    let work = TemporaryDirectory::new_in(&paths.data_root, "supermooo-restore")?;
    report(progress, 0.1, "Giải nén và kiểm tra bản sao lưu");
    extract(
        &mut archive,
        work.path(),
        info.metadata.includes_media,
        cancel,
    )?;
    let version = schema_version(&work.path().join(DATABASE), true)?;
    if version != info.metadata.schema_version {
        return Err("Schema của aivs.db không trùng với backup.json.".into());
    }
    cancel.check()?;
    report(progress, 0.6, "Tạo bản dự phòng trước khi khôi phục");
    create(paths, None, false, "prerestore", None, cancel)?;
    let settings = SettingsStore::new(Database::new(paths));
    let marker = RestoreMarker {
        backup_path: backup,
        source_data_root: info.metadata.data_root.clone(),
        includes_media: info.metadata.includes_media,
        media_root: output_root(paths, &settings)?,
        staged_utc: platform::utc_now_iso(),
    };
    let mut marker_file = File::create(work.path().join(MARKER))?;
    serde_json::to_writer(&mut marker_file, &marker)?;
    marker_file.sync_all()?;
    drop(marker_file);
    cancel.check()?;
    platform::publish_new(work.path(), &paths.data_root.join(PENDING))?;
    report(
        progress,
        1.,
        "Đã dựng bản chờ. Thoát hẳn rồi mở lại SuperMOOO để khôi phục.",
    );
    Ok(info)
}

fn extract(
    archive: &mut ZipArchive<BufReader<File>>,
    target: &Path,
    media: bool,
    cancel: &Cancellation,
) -> AppResult<()> {
    let mut remaining = platform::disk_free_bytes(target)?.saturating_sub(64 * 1024 * 1024);
    let mut seen = HashSet::new();
    for index in 0..archive.len() {
        cancel.check()?;
        let mut entry = archive.by_index(index)?;
        let name = entry.name();
        let relevant = name == DATABASE
            || name.starts_with("voices/")
            || name.starts_with("lipsync-avatars/")
            || media && name.starts_with("media/");
        if !relevant {
            continue;
        }
        let path = relative_path(name.trim_end_matches('/'))?;
        if entry.is_symlink() {
            return Err("Bản sao lưu chứa liên kết tượng trưng.".into());
        }
        if entry.is_dir() {
            continue;
        }
        if !seen.insert(name.to_lowercase()) {
            return Err("Bản sao lưu chứa tên tệp trùng.".into());
        }
        let expected = entry.size();
        if expected > remaining {
            return Err("Không đủ dung lượng giải nén bản sao lưu.".into());
        }
        let dest = target.join(path);
        fs::create_dir_all(dest.parent().ok_or("Thiếu thư mục giải nén.")?)?;
        let mut file = OpenOptions::new().write(true).create_new(true).open(dest)?;
        let size = io_copy(
            &mut (&mut entry).take(expected.saturating_add(1)),
            &mut file,
            cancel,
        )?;
        if size != expected {
            return Err("Kích thước tệp trong ZIP không hợp lệ.".into());
        }
        file.sync_all()?;
        remaining -= size;
    }
    if !target.join(DATABASE).is_file() {
        return Err("Thiếu aivs.db trong bản sao lưu.".into());
    }
    Ok(())
}

fn relative_path(name: &str) -> AppResult<PathBuf> {
    let bad = name.is_empty()
        || name.split('/').any(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase();
            let reserved = matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) || ["COM", "LPT"].iter().any(|prefix| {
                stem.strip_prefix(prefix).is_some_and(|end| {
                    matches!(
                        end,
                        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
            });
            part.is_empty()
                || part.ends_with(['.', ' '])
                || reserved
                || part.chars().any(|ch| {
                    ch.is_control() || matches!(ch, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                })
        });
    let path = Path::new(name);
    if bad
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("Bản sao lưu chứa đường dẫn không hợp lệ.".into());
    }
    Ok(path.to_owned())
}

fn schema_version(path: &Path, full: bool) -> AppResult<i32> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    if full {
        let integrity: String =
            connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        if integrity != "ok" {
            return Err("Cơ sở dữ liệu sao lưu không qua integrity_check.".into());
        }
    }
    let schema = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if !(0..=Database::latest_version()).contains(&schema) {
        return Err("Schema của cơ sở dữ liệu không được hỗ trợ.".into());
    }
    Ok(schema)
}

pub(super) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> AppResult<T> {
    let mut data = Vec::new();
    File::open(path)?
        .take(MAX_METADATA + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > MAX_METADATA {
        return Err("Tệp trạng thái sao lưu vượt 64 KiB.".into());
    }
    Ok(serde_json::from_slice(
        data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&data),
    )?)
}

pub(super) fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

pub(super) fn no_link(path: &Path) -> AppResult<()> {
    if is_link(&fs::symlink_metadata(path)?) {
        return Err(format!(
            "Không dùng liên kết cho dữ liệu khôi phục: {}",
            path.display()
        )
        .into());
    }
    Ok(())
}

fn report(progress: Option<&Progress>, fraction: f64, message: &str) {
    if let Some(progress) = progress {
        progress(fraction, message);
    }
}

fn stamp() -> String {
    platform::utc_now_iso()
        .replace(['-', ':'], "")
        .replace(['T', '.'], "-")
        .trim_end_matches('Z')
        .into()
}
