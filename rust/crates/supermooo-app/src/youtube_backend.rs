use super::{Backend, Event, Events};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, path::PathBuf, sync::Arc};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
    platform,
};
use supermooo_infrastructure::cancellation::{Cancellation, Cancelled};
use supermooo_workflows::{
    script_library::{self, SlideOrder},
    youtube::{self, YouTubeCreator, YouTubeRequest},
};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum YouTubeAction {
    #[default]
    Render,
    ReadScript,
    ScanScripts,
    ScanSlides,
    LoadScripts,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct YouTubeCommand {
    pub action: YouTubeAction,
    pub source_path: Option<PathBuf>,
    pub files: Vec<PathBuf>,
    #[serde(flatten)]
    pub request: YouTubeRequest,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YouTubeScript {
    #[serde(alias = "Name")]
    pub name: String,
    #[serde(default, alias = "Text")]
    pub text: Option<String>,
    #[serde(default, alias = "Path")]
    pub path: Option<PathBuf>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YouTubeBatchRequest {
    pub scripts: Vec<YouTubeScript>,
    #[serde(default)]
    pub slides: Vec<PathBuf>,
    #[serde(default)]
    pub template: YouTubeRequest,
    #[serde(default)]
    pub slide_order: SlideOrder,
    pub output_folder: Option<PathBuf>,
}

impl Backend {
    pub async fn execute_youtube(
        self: &Arc<Self>,
        request: YouTubeRequest,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let batch = serde_json::from_value(
            serde_json::json!({"requests":[{"kind":"youtube","request":request}]}),
        )?;
        let outcome = self.run_queue_batch(batch, cancel).await?;
        let job = outcome["jobs"]
            .as_array()
            .and_then(|rows| rows.first())
            .ok_or("Hàng đợi không trả kết quả YouTube.")?;
        if job["status"] != "Succeeded" {
            return Err(job["error"]
                .as_str()
                .or_else(|| job["attemptError"].as_str())
                .unwrap_or("Tác vụ YouTube chưa hoàn tất.")
                .to_owned()
                .into());
        }
        Ok(serde_json::from_str(
            job["resultJson"].as_str().ok_or("Thiếu kết quả YouTube.")?,
        )?)
    }
    pub(super) async fn execute_youtube_job(
        &self,
        mut request: YouTubeRequest,
        job_id: &str,
        progress: Option<supermooo_media::ffmpeg::Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let (repository, id) = (self.jobs.clone(), job_id.to_owned());
        let has_checkpoint = !tokio::task::spawn_blocking(move || repository.steps(&id))
            .await??
            .is_empty();
        if !has_checkpoint {
            request.output_path =
                supermooo_workflows::youtube_pipeline::available_output(&request.output_path)?;
            youtube::validate(&request)?;
        }
        let encoder = self
            .encoders
            .select(&self.resources.plan.encoder, cancel)
            .await?;
        let creator = YouTubeCreator::new(&self.paths, &self.tts, &self.ffmpeg, &self.probe);
        let result = {
            creator
                .execute_checkpointed(
                    &request,
                    encoder,
                    supermooo_workflows::youtube_pipeline::JobCheckpoint {
                        job_id,
                        repository: self.jobs.clone(),
                        settings: self.settings.clone(),
                    },
                    progress,
                    cancel,
                )
                .await?
        };
        request.output_path = result.path.clone();
        let (database, output, slide) = (
            self.database.clone(),
            result.path.clone(),
            result.slide_path.clone(),
        );
        tokio::task::spawn_blocking(move || -> AppResult<()> {
            let source = request
                .script_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "(văn bản dán)".into());
            let project = serde_json::to_value(&request)?;
            supermooo_data::projects::ProjectStore::new(database).update(
                "youtube",
                &request.title,
                &output.with_extension("").to_string_lossy(),
                |state| {
                    state.insert("script".into(), source.into());
                    state.insert("project".into(), project);
                    state.insert("slide".into(), slide.to_string_lossy().into_owned().into());
                    state.insert(
                        "outputVideo".into(),
                        output.to_string_lossy().into_owned().into(),
                    );
                    Ok(())
                },
            )
        })
        .await??;
        if let Some(audio) = &result.exported_audio {
            self.register_outputs(vec![audio.clone()], "localize", cancel)
                .await?;
        }
        self.register_outputs(vec![result.path.clone()], "youtube", cancel)
            .await?;
        Ok(serde_json::to_value(result)?)
    }
    pub async fn execute_youtube_command(
        self: &Arc<Self>,
        command: YouTubeCommand,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        if command.action == YouTubeAction::Render {
            return self.execute_youtube(command.request, cancel).await;
        }
        let token = cancel.clone();
        tokio::task::spawn_blocking(move||->AppResult<Value>{
            token.check()?;match command.action{
                YouTubeAction::ReadScript=>Ok(serde_json::json!({"text":youtube::read_script(&command.request,&token)?})),
                YouTubeAction::LoadScripts=>{
                    if command.files.len()>200{return Err("Chọn tối đa 200 kịch bản mỗi lượt.".into());}
                    let mut scripts=Vec::new();let mut warnings=Vec::new();
                    for file in command.files{token.check()?;match script_library::load(&file,&token){Ok(script)=>scripts.push(script),Err(error)=>{token.check()?;warnings.push(format!("{}: {error}",file.display()));}}}
                    Ok(serde_json::json!({"addedScripts":scripts,"warnings":warnings}))
                },
                YouTubeAction::ScanScripts=>{let (scripts,warnings)=script_library::scan(&command.source_path.ok_or("Chọn thư mục kịch bản.")?,&token)?;Ok(serde_json::json!({"scripts":scripts,"warnings":warnings}))},
                YouTubeAction::ScanSlides=>Ok(serde_json::json!({"slides":script_library::scan_slides(&command.source_path.ok_or("Chọn thư mục slide.")?)?})),
                YouTubeAction::Render=>Err("Dùng hàng đợi để dựng video.".into()),
            }
        }).await?
    }
    pub fn submit_youtube_library(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: YouTubeCommand,
        events: Events,
    ) -> AppResult<String> {
        if command.action == YouTubeAction::Render {
            return Err("Dùng hàng đợi để dựng video.".into());
        }
        let id = platform::new_id()?;
        let cancel = Cancellation::default();
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), cancel.clone());
        let (backend, key) = (self.clone(), id.clone());
        runtime.spawn(async move {
            let result = backend.execute_youtube_command(command, &cancel).await;
            backend
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&key);
            events.send(Event::YouTubeLibrary(
                key,
                result.map_err(|e| e.to_string()),
            ));
        });
        Ok(id)
    }
    pub fn submit_youtube(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        request: YouTubeRequest,
        events: Events,
    ) -> AppResult<String> {
        youtube::validate(&request)?;
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: Self::youtube_job_type().into(),
                title: format!("YouTube: {}", request.title),
                payload: serde_json::to_value(request)?,
                lane: JobLane::Media,
                priority: priority::NORMAL,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S03".into()),
            },
            false,
            events,
        )
    }
    pub async fn enqueue_youtube_scripts(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        batch: YouTubeBatchRequest,
        cancel: &Cancellation,
        events: Events,
    ) -> AppResult<Vec<String>> {
        if batch.scripts.is_empty() || batch.scripts.len() > 200 {
            return Err("Chọn từ 1 đến 200 kịch bản.".into());
        }
        let (paths, settings, token) = (self.paths.clone(), self.settings.clone(), cancel.clone());
        let requests = tokio::task::spawn_blocking(move || -> AppResult<Vec<YouTubeRequest>> {
            let configured = settings.get("paths")?;
            let folder = match batch.output_folder.filter(|p| !p.as_os_str().is_empty()) {
                Some(path) => std::path::absolute(path)?,
                None => paths
                    .output_root(
                        supermooo_data::settings::field(&configured, "OutputRoot")
                            .and_then(Value::as_str),
                    )?
                    .join("YouTube"),
            };
            if folder.exists() && !folder.is_dir() {
                return Err("Thư mục xuất video đang là một file.".into());
            }
            for slide in &batch.slides {
                if !slide.is_file() || !script_library::is_slide(slide) {
                    return Err(format!("Slide không hợp lệ: {}", slide.display()).into());
                }
            }
            let mut requests = Vec::new();
            let mut reserved = HashSet::new();
            for (i, script) in batch.scripts.into_iter().enumerate() {
                token.check()?;
                let mut request = batch.template.clone();
                request.title = youtube::safe_name(&script.name, i);
                request.text = script.text.unwrap_or_default();
                request.script_path = script.path;
                request.slide_path = if batch.slides.is_empty() {
                    None
                } else {
                    Some(script_library::pick_slide(
                        &batch.slides,
                        batch.slide_order,
                        i,
                    )?)
                };
                let mut number = 0;
                loop {
                    let name = if number == 0 {
                        format!("{}.mp4", request.title)
                    } else {
                        format!("{}_{number}.mp4", request.title)
                    };
                    let output = folder.join(name);
                    if !output.exists()
                        && !output.with_extension("qa.json").exists()
                        && !supermooo_media::ffmpeg::partial_path(&output).exists()
                        && reserved.insert(output.to_string_lossy().to_lowercase())
                    {
                        request.output_path = output;
                        break;
                    }
                    number += 1;
                }
                youtube::validate(&request)
                    .and_then(|()| youtube::read_script(&request, &token).map(|_| ()))
                    .map_err(|e| format!("{}: {e}", request.title))?;
                requests.push(request);
            }
            Ok(requests)
        })
        .await??;
        let mut ids = Vec::new();
        for request in requests {
            let result = cancel
                .check()
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)
                .and_then(|()| self.submit_youtube(runtime, request, events.clone()));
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
    pub fn submit_youtube_batch(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        batch: YouTubeBatchRequest,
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
                .enqueue_youtube_scripts(&handle, batch, &cancel, events.clone())
                .await;
            backend
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&key);
            events.send(Event::YouTubeBatchQueued(
                key,
                result.map_err(|e| e.to_string()),
            ));
            backend.refresh(&handle, events);
        });
        Ok(id)
    }
}
