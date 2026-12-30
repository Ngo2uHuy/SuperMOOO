use crate::{AppResult, platform};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub const OUTPUT_FOLDER: &str = "ThanhPham";
pub const DOWNLOAD_FOLDER: &str = "TaiVe";
pub const MODELS_FOLDER: &str = "Models";
pub const TOOLS_FOLDER: &str = "Tools";
pub const WORKER_FOLDER: &str = "Worker";
pub const DATA_FOLDER: &str = "Data";
pub const TEMP_FOLDER: &str = "Temp";
pub const WORKSPACE_FOLDERS: [&str; 7] = [
    OUTPUT_FOLDER,
    DOWNLOAD_FOLDER,
    MODELS_FOLDER,
    TOOLS_FOLDER,
    WORKER_FOLDER,
    DATA_FOLDER,
    TEMP_FOLDER,
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct WorkspacePointer {
    #[serde(alias = "root")]
    pub root: String,
    #[serde(alias = "keep")]
    pub keep: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub app_root: PathBuf,
    pub data_root: PathBuf,
    pub workspace: Option<PathBuf>,
    pub models: PathBuf,
    pub worker_root: PathBuf,
    pub diagnostics: Vec<String>,
}

impl AppPaths {
    pub fn pointer_file() -> AppResult<PathBuf> {
        Ok(platform::local_app_data()?.join("SuperMOOO.Setup/workspace/workspace.json"))
    }

    pub fn discover(data_root: Option<&Path>, app_root: Option<&Path>) -> AppResult<Self> {
        Self::discover_from(data_root, app_root, &Self::pointer_file()?)
    }

    pub fn discover_from(
        data_root: Option<&Path>,
        app_root: Option<&Path>,
        pointer_file: &Path,
    ) -> AppResult<Self> {
        let app_root = match app_root {
            Some(root) => std::path::absolute(root)?,
            None => Self::resolve_app_root()?,
        };
        let mut diagnostics = Vec::new();
        if data_root.is_none() {
            match std::fs::read(pointer_file) {
                Ok(content) => match serde_json::from_slice::<WorkspacePointer>(&content) {
                    Ok(pointer) if Path::new(&pointer.root).is_absolute() => {
                        let root = PathBuf::from(&pointer.root);
                        let kept = |group: &str, folder: &str| -> AppResult<PathBuf> {
                            match pointer.keep.iter().find(|(key, value)| {
                                key.eq_ignore_ascii_case(group) && !value.trim().is_empty()
                            }) {
                                Some((_, value)) => Ok(std::path::absolute(value)?),
                                None => Ok(root.join(folder)),
                            }
                        };
                        return Ok(Self {
                            app_root,
                            data_root: kept("Data", DATA_FOLDER)?,
                            models: kept("Models", MODELS_FOLDER)?,
                            worker_root: kept("Worker", WORKER_FOLDER)?,
                            workspace: Some(root),
                            diagnostics,
                        });
                    }
                    Ok(_) => diagnostics.push(
                        "Con trỏ workspace không có đường dẫn tuyệt đối; dùng bố cục cũ.".into(),
                    ),
                    Err(error) => {
                        diagnostics.push(format!("Không đọc được con trỏ workspace: {error}"))
                    }
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    diagnostics.push(format!("Không đọc được con trỏ workspace: {error}"))
                }
            }
        }
        let data_root = match data_root {
            Some(root) => std::path::absolute(root)?,
            None => {
                let local = platform::local_app_data()?;
                let current = local.join("SuperMOOO.Data");
                let legacy = local.join("AIVideoStudio.Data");
                if !current.is_dir() && legacy.is_dir() {
                    legacy
                } else {
                    current
                }
            }
        };
        Ok(Self {
            models: data_root.join("models"),
            worker_root: data_root.join("worker"),
            app_root,
            data_root,
            workspace: None,
            diagnostics,
        })
    }

    fn resolve_app_root() -> AppResult<PathBuf> {
        let exe = std::env::current_exe()?;
        let base = exe.parent().ok_or("Không tìm thấy thư mục ứng dụng.")?;
        if base.join("tools").is_dir() {
            return Ok(base.into());
        }
        for directory in base.ancestors() {
            if directory.join("SuperMOOO.slnx").is_file() {
                return Ok(directory.into());
            }
        }
        Ok(base.into())
    }

    pub fn database(&self) -> PathBuf {
        self.data_root.join("aivs.db")
    }
    pub fn cache(&self, name: &str) -> PathBuf {
        self.data_root.join("cache").join(name)
    }
    pub fn voices(&self) -> PathBuf {
        self.data_root.join("voices")
    }
    pub fn worker_venv(&self) -> PathBuf {
        self.worker_root.join("venv")
    }

    pub fn tool_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(workspace) = &self.workspace {
            roots.push(workspace.join(TOOLS_FOLDER));
        }
        roots.push(self.app_root.join("tools"));
        roots
    }

    pub fn tool(&self, relative: impl AsRef<Path>) -> PathBuf {
        for root in self.tool_roots() {
            let candidate = root.join(relative.as_ref());
            if candidate.exists() {
                return candidate;
            }
        }
        self.app_root.join("tools").join(relative)
    }

    pub fn output_root(&self, configured: Option<&str>) -> AppResult<PathBuf> {
        if let Some(workspace) = &self.workspace {
            return Ok(workspace.join(OUTPUT_FOLDER));
        }
        if let Some(path) = configured.filter(|path| !path.trim().is_empty()) {
            return Ok(PathBuf::from(path.trim()));
        }
        Ok(platform::videos()?.join("SuperMOOO"))
    }

    pub fn download_root(&self, configured_output: Option<&str>) -> AppResult<PathBuf> {
        match &self.workspace {
            Some(workspace) => Ok(workspace.join(DOWNLOAD_FOLDER)),
            None => Ok(self.output_root(configured_output)?.join("download")),
        }
    }

    pub fn child_environment(&self) -> BTreeMap<String, String> {
        let mut environment = BTreeMap::new();
        if let Some(workspace) = &self.workspace {
            let cache = self.worker_root.join("cache");
            for (key, path) in [
                ("TMP", workspace.join(TEMP_FOLDER)),
                ("TEMP", workspace.join(TEMP_FOLDER)),
                ("HF_HOME", self.worker_root.join("huggingface")),
                ("TORCH_HOME", cache.join("torch")),
                ("XDG_CACHE_HOME", cache.clone()),
                ("PIP_CACHE_DIR", cache.join("pip")),
            ] {
                environment.insert(key.into(), path.to_string_lossy().into_owned());
            }
            let browsers = workspace.join(TOOLS_FOLDER).join("ms-playwright");
            let old_browsers = platform::local_app_data()
                .ok()
                .map(|path| path.join("ms-playwright"));
            if std::env::var_os("PLAYWRIGHT_BROWSERS_PATH").is_none()
                && (browsers.is_dir() || old_browsers.is_none_or(|path| !path.is_dir()))
            {
                environment.insert(
                    "PLAYWRIGHT_BROWSERS_PATH".into(),
                    browsers.to_string_lossy().into_owned(),
                );
            }
        }
        environment
    }

    pub fn ensure_created(&self) -> AppResult<()> {
        for directory in [
            self.data_root.clone(),
            self.data_root.join("logs"),
            self.cache("tts"),
            self.cache("preview"),
            self.cache("frames"),
            self.cache("dl-tmp"),
            self.voices(),
            self.models.join("asr"),
            self.models.join("native_tts"),
            self.models.join("denoise"),
            self.models.join("rvc"),
            self.data_root.join("pipelines"),
            self.data_root.join("legacy"),
        ] {
            std::fs::create_dir_all(directory)?;
        }
        if let Some(workspace) = &self.workspace {
            for folder in WORKSPACE_FOLDERS {
                std::fs::create_dir_all(workspace.join(folder))?;
            }
            let marker = workspace.join("supermooo.workspace");
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(marker)
            {
                Ok(mut file) => {
                    use std::io::Write;
                    file.write_all(
                        "Thư mục làm việc của SuperMOOO. Đổi ở Cài đặt > Đường dẫn & công cụ."
                            .as_bytes(),
                    )?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}
