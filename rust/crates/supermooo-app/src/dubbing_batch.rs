use super::{Backend, DubbingRequest, Events};
use serde::Deserialize;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::{AppResult, jobs::JobRequest};
use supermooo_infrastructure::network::router::parse_web_url;
use supermooo_workflows::{reup::is_video, review_pipeline::is_url};

const MAX_SOURCES: usize = 200;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DubbingBatch {
    pub sources: Vec<String>,
    #[serde(default)]
    pub recursive: bool,
    pub output_folder: Option<PathBuf>,
    pub options: DubbingRequest,
}

pub(crate) type PreparedDubbing = Vec<(JobRequest, bool)>;

impl Backend {
    pub(crate) fn prepare_dubbing_batch(
        &self,
        batch: DubbingBatch,
        reserved: &mut HashSet<String>,
    ) -> AppResult<PreparedDubbing> {
        let sources = expand_sources(&batch)?;
        let settings = self.settings.get("paths")?;
        let configured = supermooo_data::settings::field(&settings, "OutputRoot")
            .and_then(serde_json::Value::as_str);
        let folder = match batch
            .output_folder
            .filter(|path| !path.as_os_str().is_empty())
        {
            Some(path) => std::path::absolute(path)?,
            None => self.paths.output_root(configured)?.join("Localize"),
        };
        if folder.exists() && !folder.is_dir() {
            return Err(format!("Đường dẫn xuất không phải thư mục: {}", folder.display()).into());
        }
        sources
            .into_iter()
            .enumerate()
            .map(|(index, source)| {
                let mut request = batch.options.clone();
                let name = if is_url(&source) {
                    format!("link_{:03}.mp4", index + 1).into()
                } else {
                    Path::new(&source)
                        .file_name()
                        .ok_or("Thiếu tên nguồn.")?
                        .to_owned()
                };
                let output = request.output_for(&folder.join(name));
                request.source_path = PathBuf::from(source);
                request.output_path = reserve_output(&output, request.subtitles_only, reserved)?;
                request.overwrite = false;
                let label = if request.source_url().is_some() {
                    format!("Link {}", index + 1)
                } else {
                    request.source_path.display().to_string()
                };
                supermooo_workflows::dubbing::validate(&request)
                    .and_then(|()| self.prepare_dubbing(request))
                    .map_err(|error| format!("{label}: {error}").into())
            })
            .collect()
    }

    pub(crate) fn enqueue_dubbing_batch(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        jobs: PreparedDubbing,
        events: &Events,
    ) -> AppResult<Vec<String>> {
        let mut ids = Vec::with_capacity(jobs.len());
        for (job, manual) in jobs {
            match self.enqueue_native(runtime, job, manual, events.clone()) {
                Ok(id) => ids.push(id),
                Err(error) => {
                    return Err(
                        format!("Đã xếp {} tác vụ trước khi gặp lỗi: {error}", ids.len()).into(),
                    );
                }
            }
        }
        Ok(ids)
    }
}

fn supported_file(path: &Path, subtitles_only: bool) -> bool {
    is_video(path)
        || (subtitles_only
            && path.extension().is_some_and(|extension| {
                ["mp3", "wav", "m4a", "flac", "ogg"]
                    .iter()
                    .any(|kind| extension.eq_ignore_ascii_case(kind))
            }))
}

fn expand_sources(batch: &DubbingBatch) -> AppResult<Vec<String>> {
    let accept = |path: &Path| supported_file(path, batch.options.subtitles_only);
    let mut sources = Vec::new();
    let mut seen_files = HashSet::new();
    let mut seen_folders = HashSet::new();
    let mut seen_urls = HashSet::new();
    for entry in batch
        .sources
        .iter()
        .map(|source| source.trim())
        .filter(|source| !source.is_empty())
    {
        if is_url(entry) {
            let url = parse_web_url(entry)?;
            if seen_urls.insert(url.to_string()) {
                add_source(&mut sources, entry.to_owned())?;
            }
            continue;
        }
        let path = std::path::absolute(entry)?;
        if path.is_file() {
            if !accept(&path) {
                return Err(format!("Định dạng nguồn không phù hợp: {}", path.display()).into());
            }
            if seen_files.insert(path.canonicalize()?) {
                add_source(&mut sources, path.to_string_lossy().into_owned())?;
            }
            continue;
        }
        if !path.is_dir() {
            return Err(format!("Không tìm thấy nguồn: {}", path.display()).into());
        }
        let mut stack = vec![path];
        let mut found = Vec::new();
        while let Some(folder) = stack.pop() {
            if !seen_folders.insert(folder.canonicalize()?) {
                continue;
            }
            for entry in folder.read_dir()? {
                let entry = entry?;
                let path = entry.path();
                let kind = entry.file_type()?;
                if kind.is_dir() && batch.recursive {
                    stack.push(path);
                } else if kind.is_file() && accept(&path) && seen_files.insert(path.canonicalize()?)
                {
                    if sources.len() + found.len() == MAX_SOURCES {
                        return Err(format!("Chạy hàng loạt tối đa {MAX_SOURCES} nguồn.").into());
                    }
                    found.push(path.to_string_lossy().into_owned());
                }
            }
        }
        found.sort_by_key(|path| path.to_lowercase());
        sources.extend(found);
    }
    if sources.is_empty() {
        return Err("Không tìm thấy nguồn phù hợp để chạy hàng loạt.".into());
    }
    Ok(sources)
}

fn add_source(sources: &mut Vec<String>, source: String) -> AppResult<()> {
    if sources.len() == MAX_SOURCES {
        return Err(format!("Chạy hàng loạt tối đa {MAX_SOURCES} nguồn.").into());
    }
    sources.push(source);
    Ok(())
}

fn reserve_output(
    path: &Path,
    subtitles: bool,
    reserved: &mut HashSet<String>,
) -> AppResult<PathBuf> {
    let stem = path.file_stem().ok_or("Thiếu tên file xuất.")?;
    let extension = path.extension().ok_or("Thiếu định dạng file xuất.")?;
    for index in 0..=10_000 {
        let candidate = if index == 0 {
            path.to_owned()
        } else {
            let mut name = stem.to_os_string();
            name.push(format!("_{index}."));
            name.push(extension);
            path.with_file_name(name)
        };
        if candidate.exists()
            || supermooo_media::ffmpeg::partial_path(&candidate).exists()
            || (subtitles
                && ["srt", "vtt", "segments.json"]
                    .iter()
                    .any(|suffix| candidate.with_extension(suffix).exists()))
        {
            continue;
        }
        let key = if subtitles {
            candidate.with_extension("srt")
        } else {
            candidate.clone()
        };
        if reserved.insert(key.to_string_lossy().to_lowercase()) {
            return Ok(candidate);
        }
    }
    Err(format!("Không tìm được tên xuất trống cho {}.", path.display()).into())
}
