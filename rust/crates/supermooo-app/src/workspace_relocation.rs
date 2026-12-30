use chrono::{Local, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use supermooo_core::{
    AppResult,
    paths::{
        AppPaths, DATA_FOLDER, DOWNLOAD_FOLDER, MODELS_FOLDER, OUTPUT_FOLDER, TOOLS_FOLDER,
        WORKER_FOLDER, WORKSPACE_FOLDERS, WorkspacePointer,
    },
    platform,
};
use supermooo_data::rusqlite::{Connection, OpenFlags, OptionalExtension, backup::Backup};

const MARKER: &str = "supermooo.workspace";
const PENDING: &str = "relocate-pending.json";
const JOURNAL: &str = "relocate-native-journal.json";
const RESULT: &str = "relocate-last.txt";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Plan {
    pub root: PathBuf,
    pub moves: Vec<Move>,
    keep: BTreeMap<String, String>,
    old_data_root: PathBuf,
    new_data_root: PathBuf,
    created_utc: chrono::DateTime<Utc>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Move {
    pub group: String,
    pub source: PathBuf,
    pub target: PathBuf,
    pub delete_source: bool,
    #[serde(skip)]
    pub estimated_bytes: u64,
    exclude: Vec<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    root: PathBuf,
    backups: Vec<BackupFile>,
}

#[derive(Serialize, Deserialize)]
struct BackupFile {
    target: PathBuf,
    copy: PathBuf,
    sqlite: bool,
}

struct CopiedFile {
    source: PathBuf,
    target: PathBuf,
    length: u64,
    modified: SystemTime,
    delete_source: bool,
}

impl Plan {
    pub(super) fn prepare(paths: &AppPaths, root: &Path) -> AppResult<Self> {
        let root = full_path(root)?;
        validate_root(paths, &root)?;
        let (output_setting, download_setting) = original_settings(paths)?;
        let output = paths.output_root(output_setting.as_deref())?;
        let download = paths.download_root(output_setting.as_deref())?;
        let local = platform::local_app_data()?;
        let default_browser = local.join("ms-playwright");
        let browser = std::env::var_os("PLAYWRIGHT_BROWSERS_PATH")
            .filter(|path| !path.is_empty() && path != "0")
            .map_or_else(|| default_browser.clone(), PathBuf::from);
        let mut plan = Self {
            root: root.clone(),
            moves: Vec::new(),
            keep: BTreeMap::new(),
            old_data_root: paths.data_root.clone(),
            new_data_root: root.join(DATA_FOLDER),
            created_utc: Utc::now(),
        };
        let mut add = |group: &str, source: &Path, folder: &Path, delete_source, exclude| {
            let source = full_path(source)?;
            let target = root.join(folder);
            if source.is_dir() && !same(&source, &target) {
                plan.moves.push(Move {
                    group: group.into(),
                    source,
                    target,
                    delete_source,
                    estimated_bytes: 0,
                    exclude,
                });
            }
            Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
        };
        add(
            "Models",
            &paths.models,
            Path::new(MODELS_FOLDER),
            true,
            vec![],
        )?;
        add(
            "Worker",
            &paths.worker_root,
            Path::new(WORKER_FOLDER),
            true,
            vec![],
        )?;
        add(
            "Data",
            &paths.data_root,
            Path::new(DATA_FOLDER),
            true,
            vec![paths.models.clone(), paths.worker_root.clone()],
        )?;
        if let Some(tools) = paths.tool_roots().into_iter().find(|path| path.is_dir()) {
            let bundled = paths.app_root.join("tools");
            let can_delete =
                !inside(&tools, &bundled) || !paths.app_root.join("SuperMOOO.slnx").is_file();
            add("Tools", &tools, Path::new(TOOLS_FOLDER), can_delete, vec![])?;
        }
        let browser_deletable = !inside(&browser, &default_browser)
            && paths
                .workspace
                .as_ref()
                .is_some_and(|old| inside(&browser, old));
        add(
            "Browser",
            &browser,
            &Path::new(TOOLS_FOLDER).join("ms-playwright"),
            browser_deletable,
            vec![],
        )?;
        add(
            "Output",
            &output,
            Path::new(OUTPUT_FOLDER),
            true,
            vec![download.clone()],
        )?;
        if download_setting.is_none() {
            add(
                "Download",
                &download,
                Path::new(DOWNLOAD_FOLDER),
                true,
                vec![],
            )?;
        }
        Ok(plan)
    }

    pub(super) fn select(&mut self, paths: &AppPaths, selected: &[String], keep_source: bool) {
        self.moves.retain_mut(|movement| {
            if selected.contains(&movement.group) {
                movement.delete_source &= !keep_source;
                return true;
            }
            let retained = match movement.group.as_str() {
                "Data" => {
                    self.new_data_root.clone_from(&paths.data_root);
                    Some(&paths.data_root)
                }
                "Worker" => Some(&paths.worker_root),
                "Models" => Some(&paths.models),
                _ => None,
            };
            if let Some(path) = retained {
                self.keep
                    .insert(movement.group.clone(), path.to_string_lossy().into());
            }
            false
        });
    }

    pub(super) fn schedule(&self, pointer: &Path) -> AppResult<()> {
        let pending = pointer.with_file_name(PENDING);
        write_new(&pending, &serde_json::to_vec_pretty(self)?)
    }

    pub(super) fn estimate(&mut self) -> AppResult<u64> {
        for movement in &mut self.moves {
            let entries = move_entries(movement, &self.root, &self.old_data_root)?;
            movement.estimated_bytes =
                entries
                    .into_iter()
                    .try_fold(0_u64, |total, (source, target)| {
                        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(
                            total.saturating_add(copy_bytes(&source, &target)?),
                        )
                    })?;
        }
        platform::disk_free_bytes(&self.root)
    }
}

pub(super) fn status(pointer: &Path) -> AppResult<(Option<Plan>, Option<String>)> {
    let plan = read_json(&pointer.with_file_name(PENDING))?;
    let last = match fs::read_to_string(pointer.with_file_name(RESULT)) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    Ok((plan, last))
}

pub(super) fn cancel(pointer: &Path) -> AppResult<()> {
    remove_if_present(&pointer.with_file_name(PENDING))
}

pub(super) fn apply_pending(pointer: &Path, paths: &AppPaths) -> AppResult<Option<String>> {
    let journal_path = pointer.with_file_name(JOURNAL);
    let recovered = recover(&journal_path, paths.workspace.as_deref())?;
    let pending = pointer.with_file_name(PENDING);
    let plan = match read_json::<Plan>(&pending) {
        Ok(Some(plan)) => plan,
        Ok(None) => return Ok(None),
        Err(error) if error.is::<serde_json::Error>() => {
            let archived =
                pointer.with_file_name(format!("relocate-invalid-{}.json", platform::new_id()?));
            platform::publish_new(&pending, &archived)?;
            let message = format!(
                "Kế hoạch chuyển thư mục bị lỗi. Đã giữ bản lỗi tại {}.",
                archived.display()
            );
            write_replace(&pointer.with_file_name(RESULT), message.as_bytes())?;
            return Ok(Some(message));
        }
        Err(error) => return Err(error),
    };
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(pointer.with_file_name("relocate.log"))?;
    let mut note = |message: &str| {
        let _ = writeln!(
            log,
            "{} {message}",
            Local::now().format("%Y-%m-%d %H:%M:%S")
        );
    };
    let message = if recovered
        && paths
            .workspace
            .as_deref()
            .is_some_and(|root| same(root, &plan.root))
    {
        format!(
            "Đã chuyển dữ liệu sang {}. Có thể còn bản cũ sau khi app đóng giữa chừng.",
            plan.root.display()
        )
    } else {
        match run_plan(pointer, paths, &plan, &journal_path, &mut note) {
            Ok(failures) => {
                let mut message = format!("Đã chuyển dữ liệu sang {}.", plan.root.display());
                if failures > 0 {
                    message.push_str(&format!(" Giữ lại {failures} tệp cũ, xem relocate.log."));
                }
                message
            }
            Err(error) => {
                recover(&journal_path, paths.workspace.as_deref()).map_err(|recovery| {
                    format!("Chuyển thư mục lỗi ({error}) và chưa thể hoàn tác ({recovery}).")
                })?;
                format!("Chưa chuyển dữ liệu, app dùng tiếp vị trí cũ. {error}")
            }
        }
    };
    note(&message);
    write_replace(&pointer.with_file_name(RESULT), message.as_bytes())?;
    remove_if_present(&pending)?;
    recover(&journal_path, Some(&plan.root))?;
    Ok(Some(message))
}

fn run_plan(
    pointer: &Path,
    paths: &AppPaths,
    plan: &Plan,
    journal_path: &Path,
    note: &mut impl FnMut(&str),
) -> AppResult<usize> {
    validate_plan(paths, plan)?;
    for (pid, executable) in platform::running_executables()? {
        if plan
            .moves
            .iter()
            .any(|movement| inside(&executable, &movement.source))
        {
            return Err(format!(
                "Còn tiến trình {} (PID {pid}) chạy từ vị trí cũ.",
                executable.display()
            )
            .into());
        }
    }
    let original_db = paths.database();
    let database = plan.new_data_root.join("aivs.db");
    if original_db.is_file() {
        checkpoint(&original_db)?;
    }
    let mut pairs = Vec::new();
    let mut copied = Vec::new();
    let mut directories = Vec::new();
    ensure_directory(&plan.root)?;
    for movement in &plan.moves {
        if !movement.source.exists() {
            continue;
        }
        ensure_directory(&movement.target)?;
        note(&format!(
            "Chép {} → {}",
            movement.source.display(),
            movement.target.display()
        ));
        for (source, target) in move_entries(movement, &plan.root, &paths.data_root)? {
            copy_tree(
                &source,
                &target,
                movement.delete_source,
                &mut copied,
                &mut directories,
            )?;
            pairs.push((source, target));
        }
    }
    let rewrite = PathRewrite::new(pairs);
    let worker = keep_path(plan, "Worker").unwrap_or_else(|| plan.root.join(WORKER_FOLDER));
    let configs = [
        worker.join("venv/pyvenv.cfg"),
        plan.new_data_root.join("lipsync/musetalk/venv/pyvenv.cfg"),
    ];
    let mut edits = Vec::new();
    for cfg in configs {
        if cfg.is_file() {
            reject_link_ancestors(&cfg)?;
            let current = fs::read_to_string(&cfg)?;
            let updated = rewrite.apply(&current);
            if current != updated {
                edits.push((cfg, updated));
            }
        }
    }
    let edit_db = database.is_file() && !rewrite.0.is_empty();
    let mut journal = Journal {
        root: plan.root.clone(),
        backups: Vec::new(),
    };
    for (file, sqlite) in edits
        .iter()
        .map(|(path, _)| (path, false))
        .chain(edit_db.then_some((&database, true)))
    {
        reject_link_ancestors(file)?;
        let copy = journal_path.with_file_name(format!("relocate-{}.backup", platform::new_id()?));
        copy_to_new(file, &copy)?;
        journal.backups.push(BackupFile {
            target: file.clone(),
            copy,
            sqlite,
        });
    }
    write_new(journal_path, &serde_json::to_vec(&journal)?)?;
    for (path, contents) in edits {
        write_replace(&path, contents.as_bytes())?;
    }
    if edit_db {
        let changed = rewrite_database(&database, &rewrite)?;
        note(&format!(
            "Đã cập nhật {changed} giá trị đường dẫn trong SQLite."
        ));
    }
    let marker = plan.root.join(MARKER);
    if !marker.exists() {
        write_new(
            &marker,
            "Thư mục làm việc của SuperMOOO. Đổi ở Cài đặt > Đường dẫn & công cụ.".as_bytes(),
        )?;
    }
    let config = WorkspacePointer {
        root: plan.root.to_string_lossy().into(),
        keep: plan.keep.clone(),
    };
    write_replace(pointer, &serde_json::to_vec_pretty(&config)?)?;
    let failures = copied
        .into_iter()
        .filter(|file| file.delete_source)
        .filter(|file| {
            if let Err(error) = delete_copied(file) {
                note(&format!("Giữ tệp cũ {}: {error}", file.source.display()));
                true
            } else {
                false
            }
        })
        .count();
    for directory in directories.into_iter().rev() {
        let _ = fs::remove_dir(directory);
    }
    Ok(failures)
}

fn move_entries(
    movement: &Move,
    root: &Path,
    data_root: &Path,
) -> AppResult<Vec<(PathBuf, PathBuf)>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(&movement.source)? {
        let entry = entry?;
        let source = entry.path();
        if is_link(&source)?
            || movement.exclude.iter().any(|path| inside(path, &source))
            || inside(root, &source)
            || inside(&movement.target, &source)
            || WORKSPACE_FOLDERS
                .iter()
                .any(|folder| inside(&source, &root.join(folder)))
            || entry.file_name().eq_ignore_ascii_case(MARKER)
            || (same(&movement.source, data_root)
                && ["aivs.db-wal", "aivs.db-shm", "aivs.db-journal"]
                    .iter()
                    .any(|name| entry.file_name().eq_ignore_ascii_case(name)))
        {
            continue;
        }
        let target = movement.target.join(entry.file_name());
        entries.push((source, target));
    }
    Ok(entries)
}

fn copy_bytes(source: &Path, target: &Path) -> AppResult<u64> {
    if skip_copy(source)? {
        return Ok(0);
    }
    if source.is_dir() {
        let mut bytes = 0_u64;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            bytes =
                bytes.saturating_add(copy_bytes(&entry.path(), &target.join(entry.file_name()))?);
        }
        Ok(bytes)
    } else if target.is_file() && fs::metadata(target)?.len() == fs::metadata(source)?.len() {
        Ok(0)
    } else {
        Ok(fs::metadata(source)?.len())
    }
}

fn skip_copy(source: &Path) -> AppResult<bool> {
    Ok(is_link(source)?
        || source
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("relocating")))
}

fn recover(journal_path: &Path, current_root: Option<&Path>) -> AppResult<bool> {
    let Some(journal) = read_json::<Journal>(journal_path)? else {
        return Ok(false);
    };
    let committed = current_root.is_some_and(|root| same(root, &journal.root));
    for entry in &journal.backups {
        if !committed {
            reject_link_ancestors(&entry.target)?;
            if entry.sqlite {
                let backup = open_db(&entry.copy, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                let mut target = open_db(&entry.target, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
                Backup::new(&backup, &mut target)?.run_to_completion(
                    128,
                    Duration::from_millis(10),
                    None,
                )?;
                checkpoint(&entry.target)?;
            } else {
                write_replace(&entry.target, &fs::read(&entry.copy)?)?;
            }
        }
    }
    remove_if_present(journal_path)?;
    for entry in journal.backups {
        let _ = remove_if_present(&entry.copy);
    }
    Ok(committed)
}

fn copy_tree(
    source: &Path,
    target: &Path,
    delete_source: bool,
    copied: &mut Vec<CopiedFile>,
    directories: &mut Vec<PathBuf>,
) -> AppResult<()> {
    if skip_copy(source)? {
        return Ok(());
    }
    if source.is_dir() {
        ensure_directory(target)?;
        if delete_source {
            directories.push(source.to_owned());
        }
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_tree(
                &entry.path(),
                &target.join(entry.file_name()),
                delete_source,
                copied,
                directories,
            )?;
        }
        return Ok(());
    }
    let original = fs::metadata(source)?;
    if !original.is_file() {
        return Err(format!("Không hỗ trợ kiểu tệp {}", source.display()).into());
    }
    if target.exists() || fs::symlink_metadata(target).is_ok() {
        if is_link(target)? || !target.is_file() || !equal_files(source, target)? {
            return Err(format!("Đích đã có tệp khác cùng tên: {}", target.display()).into());
        }
    } else {
        copy_to_new(source, target)?;
    }
    let updated = fs::metadata(source)?;
    if original.len() != updated.len() || original.modified()? != updated.modified()? {
        return Err(format!("Tệp nguồn thay đổi trong khi chép: {}", source.display()).into());
    }
    copied.push(CopiedFile {
        source: source.to_owned(),
        target: target.to_owned(),
        length: original.len(),
        modified: original.modified()?,
        delete_source,
    });
    Ok(())
}

fn delete_copied(file: &CopiedFile) -> AppResult<()> {
    reject_link_ancestors(&file.source)?;
    reject_link_ancestors(&file.target)?;
    let source = fs::metadata(&file.source)?;
    if !file.target.is_file() || source.len() != file.length || source.modified()? != file.modified
    {
        return Err("Nguồn hoặc bản sao đã thay đổi.".into());
    }
    fs::remove_file(&file.source)?;
    Ok(())
}

fn equal_files(source: &Path, target: &Path) -> io::Result<bool> {
    if fs::metadata(source)?.len() != fs::metadata(target)?.len() {
        return Ok(false);
    }
    let mut a = BufReader::with_capacity(128 * 1024, File::open(source)?);
    let mut b = BufReader::with_capacity(128 * 1024, File::open(target)?);
    loop {
        let a_bytes = a.fill_buf()?;
        let b_bytes = b.fill_buf()?;
        let count = a_bytes.len().min(b_bytes.len());
        if count == 0 {
            return Ok(a_bytes.is_empty() && b_bytes.is_empty());
        }
        if a_bytes[..count] != b_bytes[..count] {
            return Ok(false);
        }
        a.consume(count);
        b.consume(count);
    }
}

fn validate_root(paths: &AppPaths, root: &Path) -> AppResult<()> {
    let display = root.to_str().unwrap_or_default();
    if !root.is_absolute()
        || root.parent().is_none()
        || display.is_empty()
        || display.starts_with(r"\\")
        || !display.is_ascii()
        || display.contains(' ')
    {
        return Err("Chọn thư mục con trên ổ trong máy, dùng đường dẫn tuyệt đối, không dấu và không có khoảng trắng.".into());
    }
    reject_link_ancestors(root)?;
    if paths
        .workspace
        .as_deref()
        .is_some_and(|path| same(root, path))
    {
        return Err("App đang dùng đúng thư mục này.".into());
    }
    for key in [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
    ] {
        if std::env::var_os(key).is_some_and(|path| inside(root, Path::new(&path))) {
            return Err("Không dùng thư mục hệ thống.".into());
        }
    }
    for key in ["USERPROFILE", "LOCALAPPDATA", "APPDATA"] {
        if std::env::var_os(key).is_some_and(|path| same(root, Path::new(&path))) {
            return Err("Hãy chọn thư mục con riêng trong hồ sơ người dùng.".into());
        }
    }
    let source_roots = [
        &paths.data_root,
        &paths.models,
        &paths.worker_root,
        &paths.app_root,
    ];
    if source_roots.into_iter().any(|path| inside(root, path)) {
        return Err("Không đặt thư mục làm việc trong thư mục cài app hoặc dữ liệu cũ.".into());
    }
    Ok(())
}

fn validate_plan(paths: &AppPaths, plan: &Plan) -> AppResult<()> {
    let expected = Plan::prepare(paths, &plan.root)?;
    if !same(&expected.root, &plan.root) || !same(&plan.old_data_root, &paths.data_root) {
        return Err("Vị trí dữ liệu cũ đã đổi từ khi hẹn chuyển.".into());
    }
    let mut groups = Vec::new();
    for movement in &plan.moves {
        let original = expected
            .moves
            .iter()
            .find(|entry| entry.group == movement.group)
            .ok_or_else(|| format!("Nhóm chuyển không hợp lệ: {}", movement.group))?;
        if groups.contains(&movement.group)
            || !same(&original.source, &movement.source)
            || !same(&original.target, &movement.target)
            || (movement.delete_source && !original.delete_source)
            || original
                .exclude
                .iter()
                .any(|path| !movement.exclude.iter().any(|other| same(path, other)))
        {
            return Err(format!(
                "Đường dẫn chuyển nhóm {} đã đổi hoặc không hợp lệ.",
                movement.group
            )
            .into());
        }
        reject_link_ancestors(&movement.source)?;
        reject_link_ancestors(&movement.target)?;
        if inside(&movement.source, &movement.target)
            || (inside(&movement.target, &movement.source)
                && movement.group != "Output"
                && movement.group != "Download")
        {
            return Err("Thư mục nguồn và đích bị lồng vào nhau.".into());
        }
        groups.push(movement.group.clone());
    }
    for (group, path) in &plan.keep {
        let original = match group.to_ascii_lowercase().as_str() {
            "data" => &paths.data_root,
            "models" => &paths.models,
            "worker" => &paths.worker_root,
            _ => return Err(format!("Nhóm giữ lại không hợp lệ: {group}.").into()),
        };
        if groups
            .iter()
            .any(|selected| selected.eq_ignore_ascii_case(group))
            || !same(original, Path::new(path))
        {
            return Err(format!("Đường dẫn giữ lại nhóm {group} đã đổi.").into());
        }
    }
    for (group, source, folder) in [
        ("Data", &paths.data_root, DATA_FOLDER),
        ("Models", &paths.models, MODELS_FOLDER),
        ("Worker", &paths.worker_root, WORKER_FOLDER),
    ] {
        if source.is_dir()
            && !same(source, &plan.root.join(folder))
            && !groups.iter().any(|selected| selected == group)
            && keep_path(plan, group).is_none()
        {
            return Err(format!("Kế hoạch thiếu nhóm {group} hoặc vị trí giữ lại.").into());
        }
    }
    let data = keep_path(plan, "Data").unwrap_or_else(|| plan.root.join(DATA_FOLDER));
    if !same(&data, &plan.new_data_root) {
        return Err("Đường dẫn dữ liệu mới không khớp kế hoạch.".into());
    }
    Ok(())
}

fn keep_path(plan: &Plan, group: &str) -> Option<PathBuf> {
    plan.keep
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(group))
        .map(|(_, path)| PathBuf::from(path))
}

fn original_settings(paths: &AppPaths) -> AppResult<(Option<String>, Option<String>)> {
    let db = paths.database();
    if !db.is_file() {
        return Ok((None, None));
    }
    let db = open_db(&db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='app_setting')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok((None, None));
    }
    let get = |key: &str, field: &str| -> AppResult<Option<String>> {
        let json: Option<String> = db
            .query_row(
                "SELECT value_json FROM app_setting WHERE key=?1",
                [key],
                |row| row.get(0),
            )
            .optional()?;
        let Some(json) = json else { return Ok(None) };
        let json: serde_json::Value = serde_json::from_str(&json)?;
        Ok(json
            .as_object()
            .and_then(|map| {
                map.iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(field))
            })
            .and_then(|(_, value)| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned))
    };
    Ok((get("paths", "OutputRoot")?, get("download", "DownloadDir")?))
}

fn full_path(path: &Path) -> AppResult<PathBuf> {
    if !path.is_absolute() {
        return Err(format!("Đường dẫn phải là tuyệt đối: {}", path.display()).into());
    }
    Ok(std::path::absolute(path)?.components().collect())
}

fn same(left: &Path, right: &Path) -> bool {
    left.components().count() == right.components().count() && inside(left, right)
}

fn inside(path: &Path, parent: &Path) -> bool {
    let mut components = path.components();
    parent.components().all(|part| {
        components.next().is_some_and(|candidate| {
            candidate
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&part.as_os_str().to_string_lossy())
        })
    })
}

fn reject_link_ancestors(path: &Path) -> AppResult<()> {
    for entry in path.ancestors() {
        match is_link(entry) {
            Ok(true) => {
                return Err(format!(
                    "Không chuyển qua liên kết thư mục hoặc tệp: {}",
                    entry.display()
                )
                .into());
            }
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn is_link(path: &Path) -> io::Result<bool> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        Ok(metadata.file_attributes() & 0x400 != 0)
    }
    #[cfg(not(windows))]
    Ok(metadata.is_symlink())
}

fn ensure_directory(path: &Path) -> AppResult<()> {
    reject_link_ancestors(path)?;
    fs::create_dir_all(path)?;
    Ok(())
}

fn open_db(path: &Path, flags: OpenFlags) -> AppResult<Connection> {
    let connection = Connection::open_with_flags(path, flags)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    Ok(connection)
}

fn checkpoint(path: &Path) -> AppResult<()> {
    reject_link_ancestors(path)?;
    let conn = open_db(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    if busy != 0 {
        return Err("Cơ sở dữ liệu đang được chương trình khác mở.".into());
    }
    Ok(())
}

fn remove_if_present(path: &Path) -> AppResult<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> AppResult<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(
            bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes),
        )?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn copy_to_new(source: &Path, target: &Path) -> AppResult<()> {
    write_staged(target, false, |staged| {
        let input = File::open(source)?;
        let metadata = input.metadata()?;
        let mut input = BufReader::with_capacity(1024 * 1024, input);
        let mut output = OpenOptions::new().write(true).open(staged)?;
        let copied = io::copy(&mut input, &mut output)?;
        if copied != metadata.len() {
            return Err(format!("Chép thiếu dữ liệu vào {}.", target.display()).into());
        }
        output.set_modified(metadata.modified()?)?;
        Ok(())
    })
}

fn write_new(path: &Path, bytes: &[u8]) -> AppResult<()> {
    write_staged(path, false, |staged| Ok(fs::write(staged, bytes)?))
}

fn write_replace(path: &Path, bytes: &[u8]) -> AppResult<()> {
    write_staged(path, true, |staged| Ok(fs::write(staged, bytes)?))
}

fn write_staged(
    path: &Path,
    replace: bool,
    write: impl FnOnce(&Path) -> AppResult<()>,
) -> AppResult<()> {
    ensure_directory(path.parent().ok_or("Thiếu thư mục đích.")?)?;
    let staged = path.with_file_name(format!("{}.relocating", platform::new_id()?));
    let result = (|| {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)?;
        write(&staged)?;
        OpenOptions::new().write(true).open(&staged)?.sync_all()?;
        if replace {
            fs::rename(&staged, path)?;
        } else {
            platform::publish_new(&staged, path)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = remove_if_present(&staged);
    }
    result
}

struct PathRewrite(Vec<(String, String)>);

impl PathRewrite {
    fn new(pairs: Vec<(PathBuf, PathBuf)>) -> Self {
        let mut entries = BTreeMap::new();
        for (old, new) in &pairs {
            let old = old
                .to_string_lossy()
                .replace('/', "\\")
                .to_ascii_lowercase();
            let new = new.to_string_lossy().replace('/', "\\");
            entries
                .entry(old.replace('\\', r"\\"))
                .or_insert_with(|| new.replace('\\', r"\\"));
            entries
                .entry(old.replace('\\', "/"))
                .or_insert_with(|| new.replace('\\', "/"));
            entries.entry(old).or_insert(new);
        }
        let mut entries: Vec<_> = entries.into_iter().collect();
        entries.sort_by_key(|(old, _)| std::cmp::Reverse(old.len()));
        Self(entries)
    }

    fn apply(&self, input: &str) -> String {
        let lower = input.to_ascii_lowercase();
        if self.0.iter().all(|(old, _)| !lower.contains(old)) {
            return input.to_owned();
        }
        let mut result = String::with_capacity(input.len());
        let mut start = 0;
        while start < input.len() {
            let remaining = &lower[start..];
            if let Some((old, new)) = self.0.iter().find(|(old, _)| {
                remaining.strip_prefix(old).is_some_and(|suffix| {
                    suffix.is_empty()
                        || suffix.starts_with(['\\', '/', '"', '\'', '\r', '\n', '|', ';', ','])
                })
            }) {
                result.push_str(new);
                start += old.len();
            } else {
                let current = input[start..].chars().next().expect("non-empty");
                result.push(current);
                start += current.len_utf8();
            }
        }
        result
    }
}

fn rewrite_database(path: &Path, rewrite: &PathRewrite) -> AppResult<usize> {
    let mut db = open_db(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let tx = db.transaction()?;
    let tables = tx.prepare("SELECT name FROM pragma_table_list WHERE schema='main' AND type='table' AND wr=0 AND name NOT LIKE 'sqlite_%'")?
        .query_map([], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
    let mut changed = 0;
    for table in tables {
        let columns = tx
            .prepare("SELECT name FROM pragma_table_info(?1)")?
            .query_map([&table], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        let Some(row_id) = ["rowid", "_rowid_", "oid"].into_iter().find(|name| {
            !columns
                .iter()
                .any(|column| column.eq_ignore_ascii_case(name))
        }) else {
            continue;
        };
        let table = quote_identifier(&table);
        for column in columns {
            let column = quote_identifier(&column);
            let mut read = tx.prepare(&format!(
                "SELECT {row_id}, {column} FROM {table} WHERE typeof({column})='text'"
            ))?;
            let mut updates = Vec::new();
            for row in read.query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })? {
                let (id, value) = row?;
                let updated = rewrite.apply(&value);
                if value != updated {
                    updates.push((id, updated));
                }
            }
            if updates.is_empty() {
                continue;
            }
            let mut write =
                tx.prepare(&format!("UPDATE {table} SET {column}=?2 WHERE {row_id}=?1"))?;
            for (id, value) in updates {
                changed += write.execute(supermooo_data::rusqlite::params![id, value])?;
            }
        }
    }
    tx.commit()?;
    checkpoint(path)?;
    Ok(changed)
}

fn quote_identifier(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}
