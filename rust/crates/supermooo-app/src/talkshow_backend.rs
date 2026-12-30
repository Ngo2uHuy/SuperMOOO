use super::{Backend, Event, Events, TtsAction, TtsCommand};
use serde::Deserialize;
use std::{collections::HashSet, path::PathBuf, sync::Arc};
use supermooo_core::{AppResult, platform};
use supermooo_infrastructure::cancellation::{Cancellation, Cancelled};
use supermooo_workflows::{
    subtitles,
    talkshow::{self, TalkshowRequest},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TalkshowBatchRequest {
    pub files: Vec<PathBuf>,
    #[serde(default)]
    pub template: TalkshowRequest,
    pub output_folder: Option<PathBuf>,
}
impl Backend {
    pub async fn enqueue_talkshow_scripts(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        batch: TalkshowBatchRequest,
        cancel: &Cancellation,
        events: Events,
    ) -> AppResult<Vec<String>> {
        if batch.files.is_empty() || batch.files.len() > 200 {
            return Err("Chọn từ 1 đến 200 kịch bản TXT Talkshow.".into());
        }
        let (paths, settings, token) = (self.paths.clone(), self.settings.clone(), cancel.clone());
        let requests = tokio::task::spawn_blocking(move || -> AppResult<Vec<TtsCommand>> {
            let configured = settings.get("paths")?;
            let folder = match batch.output_folder.filter(|p| !p.as_os_str().is_empty()) {
                Some(folder) => std::path::absolute(folder)?,
                None => paths
                    .output_root(
                        supermooo_data::settings::field(&configured, "OutputRoot")
                            .and_then(serde_json::Value::as_str),
                    )?
                    .join("Talkshow"),
            };
            if folder.exists() && !folder.is_dir() {
                return Err("Thư mục xuất Talkshow đang là một file.".into());
            }
            let mut template = batch.template;
            (template.stage_path, template.scenery_path) =
                talkshow::stage_paths(&paths, &template)?;
            if template.music_path.as_ref().is_some_and(|p| !p.is_file()) {
                return Err("Không tìm thấy nhạc nền.".into());
            }
            let mut reserved = HashSet::new();
            let mut requests = Vec::new();
            for source in batch.files {
                token.check()?;
                if std::fs::metadata(&source)?.len() > 8 * 1024 * 1024 {
                    return Err(format!("Kịch bản Talkshow vượt 8 MB: {}", source.display()).into());
                }
                if source
                    .extension()
                    .is_none_or(|e| !e.eq_ignore_ascii_case("txt"))
                {
                    return Err(format!("Chỉ hỗ trợ kịch bản TXT: {}", source.display()).into());
                }
                let mut request = template.clone();
                request.turns.clear();
                request.script = subtitles::read_text(&source)?;
                let stem = source.file_stem().ok_or("Thiếu tên kịch bản Talkshow.")?;
                request.title = stem.to_string_lossy().into_owned();
                let mut number = 0;
                loop {
                    let mut name = stem.to_os_string();
                    if number > 0 {
                        name.push(format!("_{number}"));
                    }
                    name.push(".mp4");
                    let output = folder.join(name);
                    let srt = output.with_extension("srt");
                    if !output.exists()
                        && !srt.exists()
                        && !supermooo_media::ffmpeg::partial_path(&output).exists()
                        && reserved.insert(output.to_string_lossy().to_lowercase())
                    {
                        request.output_path = output;
                        break;
                    }
                    number += 1;
                }
                talkshow::validate(&request)
                    .map_err(|error| format!("{}: {error}", source.display()))?;
                requests.push(TtsCommand {
                    title: Some(format!("Talkshow: {}", request.title)),
                    action: TtsAction::Talkshow,
                    talkshow_request: Some(request),
                    ..Default::default()
                });
            }
            Ok(requests)
        })
        .await??;
        let mut ids = Vec::new();
        for request in requests {
            let result = cancel
                .check()
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)
                .and_then(|()| self.submit_tts(runtime, request, "S03", events.clone()));
            match result {
                Ok(id) => ids.push(id),
                Err(error) => {
                    for id in &ids {
                        self.cancel(id);
                    }
                    return Err(error);
                }
            }
        }
        if cancel.is_cancelled() {
            for id in &ids {
                self.cancel(id);
            }
            return Err(Cancelled.into());
        }
        Ok(ids)
    }
    pub fn submit_talkshow_batch(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        batch: TalkshowBatchRequest,
        events: Events,
    ) -> AppResult<String> {
        let id = platform::new_id()?;
        let cancel = Cancellation::default();
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), cancel.clone());
        let (backend, key, handle) = (self.clone(), id.clone(), runtime.clone());
        runtime.spawn(async move {
            let result = backend
                .enqueue_talkshow_scripts(&handle, batch, &cancel, events.clone())
                .await;
            backend
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&key);
            events.send(Event::TalkshowBatchQueued(
                key,
                result.map_err(|e| e.to_string()),
            ));
            backend.refresh(&handle, events);
        });
        Ok(id)
    }
}
