use super::{Backend, Events};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::project::{CaptionStyle, ProjectRenderer, RenderProject};
use supermooo_workflows::{
    review::{ReviewOptions, ReviewRequest},
    review_pipeline::{self, ReviewServices},
    storyboard::{self, StoryWindow},
    subtitles::{self, SubtitleEntry},
};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReviewAction {
    Run,
    GenerateScript,
    ParseScript,
    PreviewNarration,
    Models,
    Projects,
    OpenProject,
    #[default]
    Plan,
    Windows,
    ParseStoryboard,
    RenderProject,
    Transcribe,
    Frame,
    Narrate,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReviewCommand {
    pub action: ReviewAction,
    pub source_path: PathBuf,
    pub source_seconds: Option<f64>,
    pub subtitle_path: Option<PathBuf>,
    pub entries: Vec<SubtitleEntry>,
    pub windows: Vec<StoryWindow>,
    pub options: ReviewOptions,
    pub raw: String,
    pub window_count: usize,
    pub project: RenderProject,
    pub output_path: PathBuf,
    pub narration: Vec<Option<PathBuf>>,
    pub caption_color: Option<String>,
    pub card_captions: bool,
    pub scenes: Vec<supermooo_workflows::storyboard::ReviewScene>,
    pub name: String,
    pub num_scenes: usize,
    pub scene_pace: f64,
    pub project_folder: PathBuf,
}
impl Backend {
    pub fn submit_review_batch(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        sources: Vec<String>,
        mut options: ReviewOptions,
        events: Events,
    ) -> AppResult<String> {
        if sources.is_empty() {
            return Err("Chọn ít nhất một nguồn phim.".into());
        }
        options.output_folder = None;
        let id = supermooo_core::platform::new_id()?;
        let cancel = Cancellation::default();
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), cancel.clone());
        let (backend, key, handle) = (self.clone(), id.clone(), runtime.clone());
        runtime.spawn(async move {
            let mut queued = Vec::new();
            let result = async {
                let token = cancel.clone();
                let requests =
                    tokio::task::spawn_blocking(move || -> AppResult<Vec<ReviewRequest>> {
                        let mut requests = Vec::new();
                        let mut seen = std::collections::HashSet::new();
                        let mut expanded = Vec::new();
                        for source in sources {
                            token.check()?;
                            let path = Path::new(source.trim());
                            if path.is_dir() {
                                let mut paths = Vec::new();
                                for entry in std::fs::read_dir(path)? {
                                    token.check()?;
                                    let path = entry?.path();
                                    if path.is_file()
                                        && path.extension().is_some_and(|e| {
                                            [
                                                "mp4", "mkv", "mov", "avi", "ts", "webm", "m4v",
                                                "flv", "wmv",
                                            ]
                                            .iter()
                                            .any(|a| e.eq_ignore_ascii_case(a))
                                        })
                                    {
                                        paths.push(path);
                                    }
                                }
                                paths.sort();
                                expanded.extend(
                                    paths.into_iter().map(|p| p.to_string_lossy().into_owned()),
                                );
                            } else {
                                expanded.push(source);
                            }
                        }
                        if expanded.is_empty() {
                            return Err("Thư mục không có video nào.".into());
                        }
                        for source in expanded {
                            token.check()?;
                            let source = source.trim();
                            if !seen.insert(source.to_owned()) {
                                continue;
                            }
                            let request = ReviewRequest {
                                source: source.into(),
                                name: String::new(),
                                scenes: None,
                                options: options.clone(),
                            };
                            review_pipeline::validate_request(&request)?;
                            requests.push(request);
                        }
                        Ok(requests)
                    })
                    .await??;
                for request in requests {
                    cancel.check()?;
                    queued.push(backend.submit_review(&handle, request, "S04", events.clone())?);
                }
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(queued.clone())
            }
            .await;
            if result.is_err() {
                for id in &queued {
                    backend.queue.cancel(&handle, id);
                }
            }
            backend
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&key);
            events.send(super::Event::ReviewBatchQueued(
                key,
                result.map_err(|e| e.to_string()),
            ));
        });
        Ok(id)
    }
    async fn review_transcript(
        &self,
        source: &Path,
        subtitle: Option<PathBuf>,
        options: &ReviewOptions,
        cancel: &Cancellation,
    ) -> AppResult<Vec<SubtitleEntry>> {
        let entries = if let Some(path) = subtitle {
            tokio::task::spawn_blocking(move || subtitles::read(&path)).await??
        } else {
            let prepared = self.wav.prepare(source, 16000, cancel).await?;
            let transcript = self
                .asr
                .transcribe(&prepared.path, &options.asr_options(), None, cancel)
                .await?;
            subtitles::from_transcript(&transcript)
                .into_iter()
                .filter(|e| e.end > e.start && !e.text.is_empty())
                .collect()
        };
        if entries.is_empty() {
            return Err("Phim không có nội dung thoại để tóm tắt.".into());
        }
        Ok(entries)
    }
    pub fn submit_review_operation(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        mut command: ReviewCommand,
        events: Events,
    ) -> AppResult<String> {
        if matches!(
            command.action,
            ReviewAction::Run | ReviewAction::RenderProject | ReviewAction::Narrate
        ) {
            return Err("Dùng pipeline review để dựng hoặc xuất cảnh.".into());
        }
        if command.uses_asr() {
            let mut options = command.options.asr_options();
            self.asr.configure(&mut options)?;
            command.options.asr_provider = options.provider;
            command.options.asr_model = options.model;
        }
        let billed = command.possible_billed();
        let lane = if billed {
            JobLane::Cloud
        } else if command.action == ReviewAction::Transcribe {
            JobLane::AiWorker
        } else {
            JobLane::Media
        };
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: "rust.review.operation".into(),
                title: command.action.label().into(),
                payload: serde_json::to_value(command)?,
                lane,
                priority: if billed {
                    priority::NORMAL
                } else {
                    priority::INTERACTIVE
                },
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S04".into()),
            },
            billed,
            events,
        )
    }
    pub fn submit_review(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        mut request: ReviewRequest,
        owner: &'static str,
        events: Events,
    ) -> AppResult<String> {
        self.prepare_review_request(&mut request)?;
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: "rust.review".into(),
                title: format!(
                    "Review: {}",
                    if request.name.is_empty() {
                        request.source.as_str()
                    } else {
                        request.name.as_str()
                    }
                ),
                payload: {
                    let mut payload = serde_json::to_value(request)?;
                    if owner == "S07" {
                        payload["qaSpeech"] = true.into();
                    }
                    payload
                },
                lane: JobLane::Media,
                priority: priority::NORMAL,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some(format!("screen:{owner}")),
            },
            false,
            events,
        )
    }
    pub(super) fn prepare_review_request(&self, request: &mut ReviewRequest) -> AppResult<()> {
        request.source = request.source.trim().into();
        request.options.music_path = request
            .options
            .music_path
            .take()
            .filter(|p| !p.as_os_str().is_empty());
        request.options.srt_path = request
            .options
            .srt_path
            .take()
            .filter(|p| !p.as_os_str().is_empty());
        request.options.output_folder = request
            .options
            .output_folder
            .take()
            .filter(|p| !p.as_os_str().is_empty());
        review_pipeline::validate_request(request)?;
        super::delivery_backend::validate(self, request.options.delivery.as_ref())?;
        if request.scenes.is_none()
            && request.options.segment_seconds == 0.0
            && request.options.srt_path.is_none()
        {
            use supermooo_data::settings::field;
            let defaults = self.settings.get("pipeline.defaults")?;
            let defaults = field(&defaults, "asr").unwrap_or(&Value::Null);
            let mut options = request.options.asr_options();
            if options.provider.is_none() {
                options.provider = field(defaults, "provider")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            if options.model.trim().is_empty()
                && let Some(model) = field(defaults, "model").and_then(Value::as_str)
            {
                options.model = model.into();
            }
            self.asr.configure(&mut options)?;
            request.options.asr_provider = options.provider;
            request.options.asr_model = options.model;
        }
        Ok(())
    }
    pub(super) async fn execute_review_job(
        &self,
        mut request: ReviewRequest,
        job_id: &str,
        qa_speech: bool,
        progress: Option<supermooo_media::ffmpeg::Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let (repository, id) = (self.jobs.clone(), job_id.to_owned());
        let prior = tokio::task::spawn_blocking(move || repository.steps(&id)).await??;
        if prior.is_empty() {
            review_pipeline::validate_request(&request)?;
            super::delivery_backend::validate(self, request.options.delivery.as_ref())?;
        }
        if request.name.trim().is_empty() {
            request.name = if review_pipeline::is_url(&request.source) {
                format!("review_{}", &job_id[..job_id.len().min(8)])
            } else {
                Path::new(&request.source)
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            };
        }
        request.name = supermooo_workflows::youtube::safe_name(&request.name, 0);
        let (settings, paths, source, name) = (
            self.settings.clone(),
            self.paths.clone(),
            request.source.clone(),
            request.name.clone(),
        );
        let restored = prior
            .iter()
            .rev()
            .find(|s| s.status == "Succeeded")
            .and_then(|s| s.state_json.as_deref())
            .map(serde_json::from_str::<supermooo_core::pipelines::PipelineSnapshot>)
            .transpose()?
            .and_then(|s| s.state.get("outputDir").map(PathBuf::from));
        let configured = restored.or_else(|| request.options.output_folder.clone());
        let fresh = prior.is_empty();
        let database = self.database.clone();
        let (folder, download_root) = tokio::task::spawn_blocking(move || -> AppResult<_> {
            static FOLDERS: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _guard = FOLDERS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let value = settings.get("paths")?;
            let configured_root =
                supermooo_data::settings::field(&value, "OutputRoot").and_then(Value::as_str);
            let folder = match configured {
                Some(p) => std::path::absolute(p)?,
                None if !review_pipeline::is_url(&source) => {
                    supermooo_workflows::projects::ProjectIndex::new(
                        paths.clone(),
                        database.clone(),
                    )
                    .folder_for("review", Path::new(&source))?
                }
                None => paths
                    .output_root(configured_root)?
                    .join("Review")
                    .join(&name),
            };
            if folder.is_file() {
                return Err("Thư mục xuất đang là một tệp.".into());
            }
            std::fs::create_dir_all(&folder)?;
            if fresh {
                supermooo_data::projects::ProjectStore::new(database).update(
                    "review",
                    &name,
                    &folder.to_string_lossy(),
                    |state| {
                        state.insert("source".into(), source.into());
                        Ok(())
                    },
                )?;
            }
            Ok((folder, paths.download_root(configured_root)?))
        })
        .await??;
        request.options.output_folder = Some(folder.clone());
        if request.options.translate
            && request.scenes.is_none()
            && request.options.segment_seconds == 0.0
            && !prior
                .iter()
                .any(|s| s.kind == "translate" && s.status == "Succeeded")
        {
            request.options.translation_backend = Some(
                self.translator
                    .resolve(request.options.translation_backend.as_deref(), cancel)
                    .await?
                    .as_str()
                    .into(),
            );
        }
        let encoder = self
            .encoders
            .select(&self.resources.plan.encoder, cancel)
            .await?;
        let result = review_pipeline::run(
            ReviewServices {
                paths: self.paths.clone(),
                ffmpeg: self.ffmpeg.clone(),
                probe: self.probe.clone(),
                tts: self.tts.clone(),
                llm: self.llm.clone(),
                asr: self.asr.clone(),
                translator: self.translator.clone(),
                downloader: self.downloader.clone(),
                qa_speech,
                download_root,
                encoder,
                delivery: Arc::new(super::delivery_backend::DeliverStep::new(self)),
            },
            self.jobs.clone(),
            self.settings.clone(),
            job_id,
            &request,
            progress,
            cancel,
        )
        .await?;
        let (database, name, source, options, scenes, output, files) = (
            self.database.clone(),
            request.name,
            result.source_path.clone(),
            request.options,
            result.scenes.clone(),
            result.path.clone(),
            result.files.clone(),
        );
        tokio::task::spawn_blocking(move || {
            supermooo_data::projects::ProjectStore::new(database).update(
                "review",
                &name,
                &folder.to_string_lossy(),
                |state| {
                    state.insert(
                        "source".into(),
                        source.to_string_lossy().into_owned().into(),
                    );
                    state.insert("reviewOptions".into(), serde_json::to_value(options)?);
                    state.insert("reviewScenes".into(), serde_json::to_value(scenes)?);
                    state.insert(
                        "outputVideo".into(),
                        output.to_string_lossy().into_owned().into(),
                    );
                    state.insert("outputs".into(), serde_json::to_value(files)?);
                    Ok(())
                },
            )
        })
        .await??;
        if result.source_url.is_some() {
            self.register_outputs(vec![result.source_path.clone()], "download", cancel)
                .await?;
        }
        self.register_outputs(result.files.clone(), "review", cancel)
            .await?;
        Ok(serde_json::to_value(result)?)
    }
    pub async fn execute_review_command(
        self: &Arc<Self>,
        command: ReviewCommand,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        cancel.check()?;
        match command.action {
            ReviewAction::Projects => {
                let projects = supermooo_data::projects::ProjectStore::new(self.database.clone());
                tokio::task::spawn_blocking(move||->AppResult<Value>{Ok(Value::Array(projects.list("review")?.into_iter().map(|p|serde_json::json!({"id":p.id,"name":p.name,"folder":p.folder,"state":p.state})).collect()))}).await?
            }
            ReviewAction::OpenProject => {
                let projects = supermooo_data::projects::ProjectStore::new(self.database.clone());
                let folder = command.project_folder;
                tokio::task::spawn_blocking(move || -> AppResult<Value> {
                    let p = projects
                        .by_folder(&folder.to_string_lossy())?
                        .ok_or("Không tìm thấy dự án review.")?;
                    if p.kind != "review" {
                        return Err("Dự án không phải review phim.".into());
                    }
                    let mut state = p.state;
                    if !state.contains_key("reviewScenes")
                        && let Some(path) = state.get("scenesFile").and_then(Value::as_str)
                    {
                        let scenes: Vec<supermooo_workflows::storyboard::ReviewScene> =
                            serde_json::from_slice(&std::fs::read(path)?)?;
                        state.insert("reviewScenes".into(), serde_json::to_value(scenes)?);
                    }
                    Ok(serde_json::json!({"name":p.name,"folder":p.folder,"state":state}))
                })
                .await?
            }
            ReviewAction::Models => {
                let provider = match command.options.provider_id {
                    Some(p) => p,
                    None => self.llm.models_settings().await?.text_provider,
                };
                Ok(serde_json::json!({"models":self.llm.list_models(&provider,cancel).await?}))
            }
            ReviewAction::ParseScript => Ok(
                serde_json::json!({"lines":supermooo_workflows::review_script::parse_lines(&command.raw)}),
            ),
            ReviewAction::GenerateScript => {
                let info = self.probe.probe(&command.source_path, cancel).await?;
                let entries = if !command.entries.is_empty() {
                    command.entries
                } else {
                    self.review_transcript(
                        &command.source_path,
                        command.subtitle_path,
                        &command.options,
                        cancel,
                    )
                    .await?
                };
                let custom = self.settings.get("prompts.script")?;
                let custom = supermooo_data::settings::field(&custom, "Review")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let name = command
                    .source_path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy();
                let scenes = supermooo_workflows::review_script::generate(
                    &self.llm,
                    custom,
                    supermooo_workflows::review_script::ScriptRequest {
                        movie_name: &name,
                        entries: &entries,
                        style: &command.options.style,
                        num_scenes: command.num_scenes,
                        scene_seconds: command.scene_pace,
                        language: &command.options.language,
                        movie_seconds: info.duration_seconds,
                        provider: command.options.provider_id.as_deref(),
                        model: command.options.model,
                    },
                    cancel,
                )
                .await?;
                Ok(
                    serde_json::json!({"scenes":scenes,"entries":entries,"durationSeconds":info.duration_seconds}),
                )
            }
            ReviewAction::PreviewNarration => {
                if command.raw.trim().is_empty() {
                    return Err("Lời bình rỗng.".into());
                }
                if !command.options.speed.is_finite()
                    || !(0.5..=2.0).contains(&command.options.speed)
                {
                    return Err("Tốc độ đọc từ 0,5 đến 2.".into());
                }
                let language =
                    Some(command.options.language).filter(|s| !s.is_empty() && s != "auto");
                let route = self
                    .tts
                    .route(&command.options.voice_id, language.as_deref(), cancel)
                    .await?;
                let rate = self.tts.supports_rate(&route.1);
                let folder = self.paths.cache("preview");
                tokio::fs::create_dir_all(&folder).await?;
                let input = supermooo_ai::tts::native::TtsRequest {
                    text: command.raw,
                    voice_id: command.options.voice_id,
                    output_path: folder.join(format!(
                        "review-{}.wav",
                        supermooo_core::platform::new_id()?
                    )),
                    language,
                    rate: if rate { command.options.speed } else { 1.0 },
                    pitch_semitones: 0.0,
                };
                let mut audio = self
                    .tts
                    .synthesize_using_route(&input, None, Some(&route), cancel)
                    .await?;
                if !rate {
                    audio = supermooo_workflows::tts_studio::apply_speed(
                        &self.ffmpeg,
                        audio,
                        command.options.speed,
                        cancel,
                    )
                    .await?;
                }
                Ok(serde_json::json!({"path":audio.path,"durationSeconds":audio.duration_seconds}))
            }
            ReviewAction::Run => {
                let request = ReviewRequest {
                    source: command.source_path.to_string_lossy().into_owned(),
                    name: if command.name.is_empty() {
                        command.project.name
                    } else {
                        command.name
                    },
                    scenes: (!command.scenes.is_empty()).then_some(command.scenes),
                    options: command.options,
                };
                let batch = serde_json::from_value(
                    serde_json::json!({"requests":[{"kind":"review","request":request}]}),
                )?;
                let outcome = self.run_queue_batch(batch, cancel).await?;
                let job = outcome["jobs"]
                    .as_array()
                    .and_then(|j| j.first())
                    .ok_or("Hàng đợi không trả kết quả review.")?;
                if job["status"] != "Succeeded" {
                    return Err(job["error"]
                        .as_str()
                        .or_else(|| job["attemptError"].as_str())
                        .unwrap_or("Tác vụ review chưa hoàn tất.")
                        .to_owned()
                        .into());
                }
                Ok(serde_json::from_str(
                    job["resultJson"].as_str().ok_or("Thiếu kết quả review.")?,
                )?)
            }
            ReviewAction::Narrate => {
                if command.output_path.as_os_str().is_empty() || command.output_path.exists() {
                    return Err("Chọn thư mục mới để giữ các file lời bình.".into());
                }
                let folder = std::path::absolute(&command.output_path)?;
                supermooo_workflows::review::validate_scenes(
                    &command.scenes,
                    command.source_seconds.unwrap_or(f64::MAX),
                )?;
                let files = supermooo_workflows::review::narrate(
                    &self.tts,
                    &self.ffmpeg,
                    &command.scenes,
                    &command.options,
                    &folder,
                    None,
                    cancel,
                )
                .await?;
                Ok(serde_json::json!({"files":files,"narrationFile":folder.join("narration.json")}))
            }
            ReviewAction::Frame => {
                let info = self.probe.probe(&command.source_path, cancel).await?;
                let at = command.source_seconds.unwrap_or(0.0);
                if info.video.is_none()
                    || !at.is_finite()
                    || at < 0.0
                    || at >= info.duration_seconds
                    || command
                        .output_path
                        .extension()
                        .is_none_or(|e| !e.eq_ignore_ascii_case("png"))
                {
                    return Err("Chọn video, mốc hình hợp lệ và đường dẫn PNG.".into());
                }
                supermooo_media::stage::protect_output(
                    &command.output_path,
                    &[&command.source_path],
                )?;
                let mut job = supermooo_media::ffmpeg::FfmpegJob::new(
                    vec![
                        "-ss".into(),
                        supermooo_media::tools::format_number(at, 3).into(),
                        "-i".into(),
                        command.source_path.into_os_string(),
                        "-frames:v".into(),
                        "1".into(),
                        "-update".into(),
                        "1".into(),
                        "-threads:v".into(),
                        "1".into(),
                    ],
                    Some(command.output_path.clone()),
                    None,
                    "Lấy khung hình review",
                );
                job.light = true;
                job.replace_existing = false;
                self.ffmpeg.run(job, None, cancel).await?;
                Ok(serde_json::json!({"path":command.output_path}))
            }
            ReviewAction::ParseStoryboard => {
                let picks = storyboard::parse_picks(&command.raw, command.window_count)?;
                Ok(
                    serde_json::json!({"picks":picks.into_iter().map(|(id,narration)|serde_json::json!({"id":id,"narration":narration})).collect::<Vec<_>>()}),
                )
            }
            ReviewAction::RenderProject => {
                if command.output_path.as_os_str().is_empty() {
                    return Err("Chọn đường dẫn xuất dự án review.".into());
                }
                let encoder = self
                    .encoders
                    .select(&self.resources.plan.encoder, cancel)
                    .await?;
                let style = if command.caption_color.is_some() || command.card_captions {
                    Some(CaptionStyle {
                        font_size: (command.project.height / 27).max(16),
                        color: command.caption_color.unwrap_or_else(|| "#FFFFFF".into()),
                        card: command.card_captions,
                    })
                } else {
                    None
                };
                let result = ProjectRenderer::new(&self.paths, &self.ffmpeg, &self.probe, encoder)
                    .render(
                        &command.project,
                        &command.output_path,
                        &command.narration,
                        style.as_ref(),
                        None,
                        cancel,
                    )
                    .await?;
                self.register_outputs(result.files.clone(), "review", cancel)
                    .await?;
                Ok(serde_json::to_value(result)?)
            }
            ReviewAction::Transcribe => {
                let entries = if let Some(file) = command.subtitle_path {
                    tokio::task::spawn_blocking(move || subtitles::read(&file)).await??
                } else {
                    let prepared = self
                        .wav
                        .prepare(&command.source_path, 16000, cancel)
                        .await?;
                    let transcript = self
                        .asr
                        .transcribe(&prepared.path, &command.options.asr_options(), None, cancel)
                        .await?;
                    subtitles::from_transcript(&transcript)
                        .into_iter()
                        .filter(|e| e.end > e.start && !e.text.is_empty())
                        .collect::<Vec<_>>()
                };
                if entries.is_empty() {
                    return Err("Phim không có nội dung thoại để tóm tắt.".into());
                }
                Ok(serde_json::json!({"entries":entries}))
            }
            ReviewAction::Windows | ReviewAction::Plan => {
                let windows = if command.windows.is_empty() {
                    let entries = if let Some(path) = command.subtitle_path {
                        tokio::task::spawn_blocking(move || subtitles::read(&path)).await??
                    } else {
                        command.entries
                    };
                    let duration = match command.source_seconds {
                        Some(seconds) => seconds,
                        None => {
                            self.probe
                                .probe(&command.source_path, cancel)
                                .await?
                                .duration_seconds
                        }
                    };
                    storyboard::windows(&entries, duration)?
                } else {
                    command.windows
                };
                if matches!(command.action, ReviewAction::Windows) {
                    return Ok(serde_json::to_value(windows)?);
                }
                Ok(serde_json::to_value(
                    storyboard::build(&self.llm, &windows, &command.options.storyboard(), cancel)
                        .await?,
                )?)
            }
        }
    }
}
impl ReviewAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Run => "Dựng review",
            Self::GenerateScript => "AI viết kịch bản review",
            Self::PreviewNarration => "Đọc thử lời bình",
            Self::Transcribe => "Nhận diện thoại phim",
            Self::Plan => "Chọn cảnh review",
            Self::Models => "Tải danh sách model AI",
            Self::Projects => "Tải dự án review",
            Self::OpenProject => "Mở dự án review",
            Self::Frame => "Xem khung hình cảnh",
            Self::Windows => "Chia mốc thoại",
            Self::ParseScript | Self::ParseStoryboard => "Đọc kịch bản AI",
            Self::RenderProject => "Dựng các cảnh",
            Self::Narrate => "Tạo lời bình",
        }
    }
}
impl ReviewCommand {
    fn uses_asr(&self) -> bool {
        self.subtitle_path.is_none()
            && (self.action == ReviewAction::Transcribe
                || self.action == ReviewAction::GenerateScript && self.entries.is_empty())
    }

    pub(super) fn possible_billed(&self) -> bool {
        if self.uses_asr()
            && self
                .options
                .asr_provider
                .as_deref()
                .is_some_and(|provider| {
                    supermooo_ai::asr::AsrProvider::parse(provider)
                        .is_ok_and(supermooo_ai::asr::AsrProvider::is_cloud)
                })
        {
            return true;
        }
        match self.action {
            ReviewAction::GenerateScript => !matches!(
                self.options.provider_id.as_deref(),
                Some("local" | "bundled")
            ),
            ReviewAction::Plan => {
                self.options.ai
                    && !matches!(
                        self.options.provider_id.as_deref(),
                        Some("local" | "bundled")
                    )
            }
            ReviewAction::PreviewNarration | ReviewAction::Narrate => {
                supermooo_ai::tts::routing::provider_for(&self.options.voice_id)
                    .is_some_and(supermooo_ai::tts::cloud::is_cloud)
            }
            _ => false,
        }
    }
}
