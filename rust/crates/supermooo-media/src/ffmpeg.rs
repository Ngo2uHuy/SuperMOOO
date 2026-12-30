use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    process::{self, ProcessSpec},
    resources::RuntimeResources,
    tools::{ToolKind, ToolLocator},
};

pub type Progress = Arc<dyn Fn(f64, &str) + Send + Sync>;
#[derive(Clone, Copy)]
pub enum LogLevel {
    Error,
    Info,
}
impl LogLevel {
    fn code(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Info => "info",
        }
    }
}

#[derive(Debug)]
pub struct FfmpegError {
    pub exit_code: i32,
    pub log: Vec<String>,
}

impl std::fmt::Display for FfmpegError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "FFmpeg lỗi (mã {}): {}",
            self.exit_code,
            self.log[..self.log.len().saturating_sub(6).min(4)]
                .iter()
                .chain(self.log[self.log.len().saturating_sub(6)..].iter())
                .cloned()
                .collect::<Vec<_>>()
                .join(" | ")
        )
    }
}
impl std::error::Error for FfmpegError {}

#[derive(Clone)]
pub struct FfmpegJob {
    pub log_level: LogLevel,
    pub args: Vec<OsString>,
    pub output: Option<PathBuf>,
    pub expected_duration: Option<f64>,
    pub label: String,
    pub light: bool,
    pub working_directory: Option<PathBuf>,
    pub replace_existing: bool,
}

impl FfmpegJob {
    pub fn new(
        args: Vec<OsString>,
        output: Option<PathBuf>,
        duration: Option<f64>,
        label: &str,
    ) -> Self {
        Self {
            log_level: LogLevel::Error,
            args,
            output,
            expected_duration: duration,
            label: label.into(),
            light: false,
            working_directory: None,
            replace_existing: true,
        }
    }
}

pub struct FfmpegRunner {
    paths: AppPaths,
    tools: ToolLocator,
    resources: Arc<RuntimeResources>,
}
impl FfmpegRunner {
    pub fn new(paths: AppPaths, tools: ToolLocator, resources: Arc<RuntimeResources>) -> Arc<Self> {
        Arc::new(Self {
            paths,
            tools,
            resources,
        })
    }

    pub async fn run(
        &self,
        job: FfmpegJob,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<String>> {
        self.run_with_stdin(job, progress, cancel, None).await
    }

    pub async fn run_with_stdin(
        &self,
        job: FfmpegJob,
        progress: Option<Progress>,
        cancel: &Cancellation,
        input: Option<process::StdinWriter>,
    ) -> AppResult<Vec<String>> {
        let _lease = if job.light {
            None
        } else {
            Some(self.resources.acquire_media(cancel).await?)
        };
        let mut args: Vec<OsString> = [
            "-nostdin",
            "-hide_banner",
            "-y",
            "-loglevel",
            job.log_level.code(),
            "-nostats",
            "-progress",
            "pipe:1",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        let has = |key: &str| job.args.iter().any(|arg| arg == key);
        let threads = self.resources.media_threads().to_string();
        if !has("-filter_threads") {
            args.extend(["-filter_threads".into(), threads.clone().into()]);
        }
        if !has("-filter_complex_threads") {
            args.extend(["-filter_complex_threads".into(), threads.clone().into()]);
        }
        for arg in &job.args {
            if arg == "-i" && !has("-threads") {
                args.extend(["-threads".into(), threads.clone().into()]);
            }
            args.push(arg.clone());
        }
        if !has("-threads") && !has("-threads:v") {
            args.extend(["-threads:v".into(), threads.into()]);
        }
        let mut partial = None;
        if let Some(output) = &job.output {
            let output = std::path::absolute(output)?;
            std::fs::create_dir_all(output.parent().ok_or("Thiếu thư mục xuất.")?)?;
            let path = if job.replace_existing {
                partial_path(&output)
            } else {
                let mut name = output.file_stem().unwrap_or_default().to_os_string();
                name.push(format!(".{}.partial", supermooo_core::platform::new_id()?));
                if let Some(extension) = output.extension() {
                    name.push(".");
                    name.push(extension);
                }
                output.with_file_name(name)
            };
            args.push(path.as_os_str().into());
            partial = Some(PartialFile {
                path,
                committed: false,
            });
        }
        let log = Arc::new(Mutex::new(std::collections::VecDeque::new()));
        let log_sink = log.clone();
        let reported = progress.clone();
        let duration = job.expected_duration;
        let label = job.label.clone();
        let sink = Arc::new(move |line: &str| {
            if let Some(time) = line.strip_prefix("out_time_us=") {
                if let (Some(progress), Some(total), Ok(us)) =
                    (&reported, duration, time.parse::<i64>())
                    && total > 0.0
                    && us >= 0
                {
                    progress((us as f64 / 1e6 / total).min(0.99), &label);
                }
                return;
            }
            if let Some((key, _)) = line.split_once('=')
                && (matches!(
                    key,
                    "frame"
                        | "fps"
                        | "bitrate"
                        | "total_size"
                        | "out_time"
                        | "out_time_ms"
                        | "dup_frames"
                        | "drop_frames"
                        | "speed"
                        | "progress"
                ) || key.starts_with("stream_"))
            {
                return;
            }
            let mut log = log_sink
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if log.len() == 200 {
                log.pop_front();
            }
            log.push_back(line.to_owned());
        });
        let mut spec = ProcessSpec::new(self.tools.resolve(ToolKind::Ffmpeg)?, args);
        spec.working_directory = job.working_directory;
        spec.environment = self.paths.child_environment();
        spec.heavy = true;
        let result =
            process::run_with_stdin(spec, Some(sink), cancel, Some(&self.resources), input).await?;
        let lines: Vec<_> = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect();
        if result.exit_code != 0 {
            return Err(FfmpegError {
                exit_code: result.exit_code,
                log: lines,
            }
            .into());
        }
        if let (Some(partial), Some(output)) = (&mut partial, &job.output) {
            let metadata = std::fs::metadata(&partial.path);
            if metadata
                .as_ref()
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                || metadata.as_ref().is_ok_and(|metadata| metadata.len() == 0)
            {
                let mut lines = lines;
                lines.push("FFmpeg không tạo ra file đầu ra.".into());
                return Err(FfmpegError {
                    exit_code: 0,
                    log: lines,
                }
                .into());
            }
            metadata?;
            if job.replace_existing {
                std::fs::rename(&partial.path, output)?;
            } else {
                supermooo_core::platform::publish_new(&partial.path, output)?;
            }
            partial.committed = true;
        }
        if let Some(progress) = progress {
            progress(1.0, &job.label);
        }
        Ok(lines)
    }
}

pub fn concat_list(inputs: &[PathBuf]) -> AppResult<String> {
    let mut manifest = String::new();
    for input in inputs {
        let input = std::path::absolute(input)?;
        let text = input.to_str().ok_or("Đường dẫn clip không hợp lệ.")?;
        if text.contains(['\n', '\r']) {
            return Err("Đường dẫn clip chứa ký tự xuống dòng.".into());
        }
        manifest.push_str("file '");
        manifest.push_str(&text.replace('\\', "/").replace('\'', "'\\''"));
        manifest.push_str("'\n");
    }
    Ok(manifest)
}

pub fn partial_path(output: &Path) -> PathBuf {
    let mut stem = output.file_stem().unwrap_or_default().to_os_string();
    stem.push(".partial");
    if let Some(extension) = output.extension() {
        stem.push(".");
        stem.push(extension);
    }
    output.with_file_name(stem)
}

struct PartialFile {
    path: PathBuf,
    committed: bool,
}
impl Drop for PartialFile {
    fn drop(&mut self) {
        if !self.committed
            && let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("Không dọn được file media tạm: {error}");
        }
    }
}
