use crate::subtitles::{self, SubtitleEntry};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_data::{
    Database,
    projects::ProjectStore,
    settings::{SettingsStore, field},
};
use supermooo_infrastructure::cancellation::Cancellation;

#[derive(Clone)]
pub struct ProjectIndex {
    paths: AppPaths,
    store: ProjectStore,
    settings: SettingsStore,
}
impl ProjectIndex {
    pub fn new(paths: AppPaths, database: Database) -> Self {
        Self {
            paths,
            store: ProjectStore::new(database.clone()),
            settings: SettingsStore::new(database),
        }
    }
    pub fn folder_for(&self, kind: &str, source: &Path) -> AppResult<PathBuf> {
        if kind.is_empty() || !kind.bytes().all(|byte| byte.is_ascii_lowercase()) {
            return Err("Loại dự án không hợp lệ.".into());
        }
        let settings = self.settings.get("paths")?;
        let root = self
            .paths
            .output_root(field(&settings, "OutputRoot").and_then(serde_json::Value::as_str))?;
        let stem = source.file_stem().unwrap_or_default().to_string_lossy();
        let mut stem: String = stem
            .chars()
            .map(|ch| {
                if ch < ' ' || "<>:\"/\\|?*".contains(ch) {
                    '_'
                } else {
                    ch
                }
            })
            .collect::<String>()
            .trim()
            .trim_end_matches('.')
            .chars()
            .take(80)
            .collect();
        if stem.is_empty() {
            stem = "project".into();
        }
        let mut directory = kind.to_owned();
        directory[..1].make_ascii_uppercase();
        let mut folder = root.join(directory).join(stem);
        if let Some(project) = self.store.by_folder(&folder.to_string_lossy())?
            && let Some(other) = project
                .state
                .get("source")
                .and_then(serde_json::Value::as_str)
            && std::path::absolute(other)?.to_string_lossy().to_lowercase()
                != std::path::absolute(source)?
                    .to_string_lossy()
                    .to_lowercase()
        {
            let source = std::path::absolute(source)?
                .to_string_lossy()
                .to_lowercase();
            let suffix: String = Sha256::digest(source.as_bytes())[..3]
                .iter()
                .map(|byte| format!("{byte:02X}"))
                .collect();
            let mut name = folder.file_name().unwrap_or_default().to_os_string();
            name.push(format!("_{suffix}"));
            folder.set_file_name(name);
        }
        Ok(folder)
    }
    pub fn saved_subtitles(&self, source: &Path) -> AppResult<Option<Vec<SubtitleEntry>>> {
        let folder = self.folder_for("localize", source)?;
        let Some(project) = self.store.by_folder(&folder.to_string_lossy())? else {
            return Ok(None);
        };
        let Some(file) = project
            .state
            .get("segmentsFile")
            .and_then(serde_json::Value::as_str)
            .map(PathBuf::from)
            .filter(|file| file.is_file())
        else {
            return Ok(None);
        };
        Ok(Some(subtitles::read(&file)?))
    }
    pub fn apply_subtitles(
        &self,
        source: &Path,
        entries: &[SubtitleEntry],
        cancel: &Cancellation,
    ) -> AppResult<PathBuf> {
        cancel.check()?;
        if !source.is_file() {
            return Err("Chọn video nguồn có thật trước khi áp dụng phụ đề.".into());
        }
        if entries.is_empty() {
            return Err("Chưa có phụ đề nào để áp dụng.".into());
        }
        subtitles::validate(entries, None)?;
        let source = std::path::absolute(source)?;
        let folder = self.folder_for("localize", &source)?;
        std::fs::create_dir_all(&folder)?;
        let file = folder.join("subtitles.json");
        subtitles::write_json(&file, entries)?;
        self.store.update(
            "localize",
            &source.file_stem().unwrap_or_default().to_string_lossy(),
            &folder.to_string_lossy(),
            |state| {
                state.insert(
                    "source".into(),
                    source.to_string_lossy().into_owned().into(),
                );
                state.insert(
                    "segmentsFile".into(),
                    file.to_string_lossy().into_owned().into(),
                );
                Ok(())
            },
        )?;
        Ok(file)
    }
    pub fn record_localize(
        &self,
        source: &Path,
        result: &mut super::dubbing::DubbingResult,
    ) -> AppResult<PathBuf> {
        let source = std::path::absolute(source)?;
        let folder = self.folder_for("localize", &source)?;
        std::fs::create_dir_all(&folder)?;
        let id = supermooo_core::platform::new_id()?;
        let segments = folder.join(format!("segments-{id}.json"));
        let voice = folder.join(format!("dub-{id}.wav"));
        std::fs::copy(&result.subtitle_path, &segments)?;
        std::fs::copy(&result.voice_path, &voice)?;
        self.store.update(
            "localize",
            &source.file_stem().unwrap_or_default().to_string_lossy(),
            &folder.to_string_lossy(),
            |state| {
                state.insert(
                    "source".into(),
                    source.to_string_lossy().into_owned().into(),
                );
                if !state
                    .get("segmentsFile")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|file| Path::new(file).is_file())
                {
                    state.insert(
                        "segmentsFile".into(),
                        segments.to_string_lossy().into_owned().into(),
                    );
                }
                state.insert(
                    "outputVideo".into(),
                    result.path.to_string_lossy().into_owned().into(),
                );
                state.insert(
                    "dubAudio".into(),
                    voice.to_string_lossy().into_owned().into(),
                );
                Ok(())
            },
        )?;
        result.subtitle_path = segments;
        result.voice_path = voice;
        Ok(folder)
    }
}
