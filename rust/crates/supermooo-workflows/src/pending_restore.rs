use super::*;

const APPLYING: &str = "restore-applying";
const JOURNAL: &str = "journal.json";
const COMMIT: &str = "committed";

#[derive(Serialize, Deserialize)]
struct Journal {
    suffix: String,
    originals: Vec<Asset>,
    staged: Vec<Asset>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Asset {
    Db,
    Wal,
    Shm,
    Rollback,
    Voices,
    Avatars,
}

impl Asset {
    const ALL: [Self; 6] = [
        Self::Wal,
        Self::Shm,
        Self::Rollback,
        Self::Voices,
        Self::Avatars,
        Self::Db,
    ];

    fn destination(self, paths: &AppPaths) -> PathBuf {
        paths.data_root.join(match self {
            Self::Db => DATABASE,
            Self::Wal => "aivs.db-wal",
            Self::Shm => "aivs.db-shm",
            Self::Rollback => "aivs.db-journal",
            Self::Voices => "voices",
            Self::Avatars => "lipsync/avatars",
        })
    }

    fn source(self, work: &Path) -> Option<PathBuf> {
        let name = match self {
            Self::Db => DATABASE,
            Self::Voices => "voices",
            Self::Avatars => "lipsync-avatars",
            _ => return None,
        };
        Some(work.join(name))
    }
}

pub fn cancel_pending(paths: &AppPaths) -> AppResult<()> {
    if paths.data_root.join(APPLYING).exists() {
        return Err("Hãy mở lại app để hoàn tất hoặc hoàn tác phiên khôi phục đang áp.".into());
    }
    if pending(paths)?.is_some() {
        fs::remove_dir_all(paths.data_root.join(PENDING))?;
    }
    Ok(())
}

pub fn apply_pending(paths: &AppPaths) -> AppResult<Option<String>> {
    let staged = paths.data_root.join(PENDING);
    let work = paths.data_root.join(APPLYING);
    if path_present(&work)? {
        no_link(&work)?;
        if path_present(&work.join(COMMIT))? {
            cleanup_completed(&work)?;
            return Ok(Some("Đã hoàn tất phiên khôi phục trước đó.".into()));
        }
        restore_originals(paths, &work)?;
        if path_present(&staged)? {
            return Err(
                "Có hai bản khôi phục đang chờ. Hãy kiểm tra restore-pending và restore-applying."
                    .into(),
            );
        }
        platform::publish_new(&work, &staged)?;
    }
    let Some(marker) = pending(paths)? else {
        return Ok(None);
    };
    let database = staged.join(DATABASE);
    no_link(&database)?;
    schema_version(&database, true)?;
    let mut journal = Journal {
        suffix: format!(".before-restore-{}-{}", stamp(), platform::new_id()?),
        originals: Vec::new(),
        staged: Vec::new(),
    };
    for asset in Asset::ALL {
        let target = asset.destination(paths);
        if paths.data_root.join("lipsync").exists() && asset == Asset::Avatars {
            no_link(&paths.data_root.join("lipsync"))?;
        }
        if path_present(&target)? {
            no_link(&target)?;
            journal.originals.push(asset);
        }
        if let Some(source) = asset.source(&staged)
            && path_present(&source)?
        {
            no_link(&source)?;
            let valid = if asset == Asset::Db {
                source.is_file()
            } else {
                source.is_dir()
            };
            if !valid {
                return Err("Dữ liệu khôi phục có kiểu tệp không hợp lệ.".into());
            }
            if source.is_dir() {
                walk_files(&source, &mut |_, _| Ok(()))?;
            }
            journal.staged.push(asset);
        }
    }
    if marker.includes_media && staged.join("media").exists() {
        merge_media(paths, &staged, &marker)?;
    }
    platform::publish_new(&staged, &work)?;
    if let Err(error) = install(paths, &work, &journal) {
        restore_originals(paths, &work).map_err(|rollback| {
            format!("Khôi phục lỗi ({error}) và chưa hoàn tác được ({rollback}).")
        })?;
        platform::publish_new(&work, &staged)?;
        return Err(error);
    }
    let message = format!(
        "Đã khôi phục từ {}. Bản dữ liệu cũ có hậu tố {}.",
        marker.backup_path.display(),
        journal.suffix
    );
    match cleanup_completed(&work) {
        Ok(()) => Ok(Some(message)),
        Err(error) => Ok(Some(format!(
            "{message} Chưa dọn được thư mục tạm: {error}"
        ))),
    }
}

fn cleanup_completed(work: &Path) -> AppResult<()> {
    let completed = work.with_file_name(format!("restore-completed-{}", platform::new_id()?));
    platform::publish_new(work, &completed)?;
    fs::remove_dir_all(completed)?;
    Ok(())
}

fn install(paths: &AppPaths, work: &Path, journal: &Journal) -> AppResult<()> {
    write_new_json(&work.join(JOURNAL), journal)?;
    for asset in Asset::ALL {
        let target = asset.destination(paths);
        let source = asset
            .source(work)
            .filter(|_| journal.staged.contains(&asset));
        if source.is_none() && matches!(asset, Asset::Voices | Asset::Avatars) {
            continue;
        }
        if journal.originals.contains(&asset) {
            no_link(&target)?;
            platform::publish_new(&target, &aside(&target, &journal.suffix))?;
        }
        if let Some(source) = source {
            fs::create_dir_all(target.parent().ok_or("Thiếu thư mục nhận dữ liệu.")?)?;
            platform::publish_new(&source, &target)?;
        }
    }
    write_new_json(&work.join(COMMIT), &true)
}

fn restore_originals(paths: &AppPaths, work: &Path) -> AppResult<()> {
    let file = work.join(JOURNAL);
    if !path_present(&file)? {
        return Ok(());
    }
    no_link(&file)?;
    let journal: Journal = read_json(&file)?;
    if !journal.suffix.starts_with(".before-restore-")
        || journal.suffix.len() > 96
        || !journal
            .suffix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        || !journal.staged.contains(&Asset::Db)
    {
        return Err("Nhật ký khôi phục không hợp lệ.".into());
    }
    for asset in Asset::ALL.into_iter().rev() {
        let target = asset.destination(paths);
        let old = aside(&target, &journal.suffix);
        if let Some(source) = asset.source(work)
            && journal.staged.contains(&asset)
            && !path_present(&source)?
            && path_present(&target)?
        {
            no_link(&target)?;
            platform::publish_new(&target, &source)?;
        }
        if journal.originals.contains(&asset) && path_present(&old)? {
            no_link(&old)?;
            platform::publish_new(&old, &target)?;
        }
    }
    fs::remove_file(file)?;
    Ok(())
}

fn write_new_json(path: &Path, value: &impl Serialize) -> AppResult<()> {
    let temp = path.with_file_name(format!(".restore-{}.tmp", platform::new_id()?));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        serde_json::to_writer(&mut file, value)?;
        file.sync_all()?;
        drop(file);
        platform::publish_new(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn aside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn path_present(path: &Path) -> AppResult<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn walk_files(root: &Path, visit: &mut impl FnMut(&Path, &Path) -> AppResult<()>) -> AppResult<()> {
    no_link(root)?;
    let mut stack = vec![root.to_owned()];
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            no_link(&path)?;
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                visit(&path, path.strip_prefix(root)?)?;
            }
        }
    }
    Ok(())
}

fn merge_media(paths: &AppPaths, pending: &Path, marker: &RestoreMarker) -> AppResult<()> {
    if !marker.media_root.is_absolute() {
        return Err("Thư mục nhận media trong pending.json không hợp lệ.".into());
    }
    let media_root = std::path::absolute(&marker.media_root)?;
    if media_root.starts_with(pending) || media_root.starts_with(paths.data_root.join(APPLYING)) {
        return Err("Thư mục nhận media trùng với thư mục khôi phục.".into());
    }
    for ancestor in media_root.ancestors().filter(|path| path.exists()) {
        no_link(ancestor)?;
    }
    let source = pending.join("media");
    walk_files(&source, &mut |file, relative| {
        let dest = media_root.join(relative);
        if path_present(&dest)? {
            return Ok(());
        }
        let parent = dest.parent().ok_or("Thiếu thư mục nhận media.")?;
        for ancestor in parent
            .ancestors()
            .take_while(|path| *path != media_root)
            .filter(|path| path.exists())
        {
            no_link(ancestor)?;
        }
        fs::create_dir_all(parent)?;
        let work = TemporaryDirectory::new_in(parent, "supermooo-restore-media")?;
        let copy = work.path().join("media");
        fs::copy(file, &copy)?;
        if !path_present(&dest)? {
            platform::publish_new(&copy, &dest)?;
        }
        Ok(())
    })
}
