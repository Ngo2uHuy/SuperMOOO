use super::{Backend, Events, TtsAction, TtsCommand, auto_localize_backend::Command};
use serde_json::{Value, json};
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};
use supermooo_ai::{
    asr::AsrOptions,
    translation::{TranslateOptions, TranslationBackend},
    tts::{cloud, routing},
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
    languages,
    pipelines::{PipelineDefinition, PipelineState, StepDefinition, StepOutput},
};
use supermooo_data::settings::field;
use supermooo_infrastructure::{
    cancellation::Cancellation,
    pipelines::{PipelineExecution, PipelineRunner, PipelineStep, StepContext},
};
use supermooo_media::{
    ffmpeg::Progress,
    quality::{OutputQualityChecker, QaOptions},
    slideshow::{self, SlideshowOptions},
};
use supermooo_workflows::{
    audio_process::AudioProcessRequest,
    auto::{AutoRequest, EXTRA_MODES},
    review_pipeline::is_url,
    script_library, subtitles,
    tts_studio::StudioRequest,
    youtube,
};

pub(super) const JOB: &str = "rust.auto.extra";

struct Step {
    backend: Arc<Backend>,
    kind: &'static str,
    asr: AsrOptions,
    translation: Option<TranslationBackend>,
    cloud_billed: bool,
}

fn validate(command: &Command) -> AppResult<(&'static str, &'static str)> {
    let request = &command.request;
    let (mode, label) = EXTRA_MODES
        .iter()
        .copied()
        .find(|(mode, _)| *mode == request.mode)
        .ok_or("Chọn chế độ phụ đề, giọng đọc hoặc xử lý audio.")?;
    if mode != "script" && request.delivery.is_some() {
        return Err("Lịch đăng chỉ nhận chế độ xuất video.".into());
    }
    let source = command.source.trim();
    if matches!(mode, "voice" | "script") {
        if source.is_empty() {
            if request.text.trim().is_empty() || request.text.encode_utf16().count() > 200_000 {
                return Err("Nhập từ 1 đến 200.000 ký tự hoặc chọn file TXT/DOCX.".into());
            }
        } else if !script_library::is_script(Path::new(source)) || !Path::new(source).is_file() {
            return Err("Chọn file kịch bản TXT/DOCX có thật.".into());
        }
        if request.voice_id.trim().is_empty() || !(0.5..=2.0).contains(&request.speed) {
            return Err("Chọn giọng đọc và tốc độ từ 0,5 đến 2.".into());
        }
        if mode == "script" {
            if !(360..=2160).contains(&request.resolution) {
                return Err("Độ phân giải từ 360 đến 2160.".into());
            }
            if let Some(path) = request.background_video.as_ref().or(request.slide.as_ref())
                && (!path.is_file()
                    || !(script_library::is_slide(path)
                        || supermooo_workflows::reup::is_video(path)))
            {
                return Err("Chọn ảnh hoặc video nền có thật.".into());
            }
        }
    } else if is_url(source) {
        supermooo_infrastructure::network::router::parse_web_url(source)?;
    } else if !Path::new(source).is_file() {
        return Err("Không tìm thấy tệp video hoặc audio nguồn.".into());
    }
    if mode == "audio"
        && !matches!(
            request.operation.as_str(),
            "trim_silence" | "denoise" | "vad"
        )
    {
        return Err("Chọn cắt khoảng lặng, khử nhiễu hoặc phát hiện lời nói.".into());
    }
    if mode == "subtitles"
        && let Some(path) = &request.srt_path
        && !path.is_file()
    {
        return Err("Không tìm thấy file phụ đề đã chọn.".into());
    }
    if mode != "audio" && languages::locale_code(&request.target_language)? == "auto" {
        return Err("Chọn ngôn ngữ đích cụ thể.".into());
    }
    Ok((mode, label))
}

impl Backend {
    pub(crate) fn submit_auto_extra(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        mut command: Command,
        events: Events,
    ) -> AppResult<String> {
        command.source = command.source.trim().into();
        let (_, label) = validate(&command)?;
        super::delivery_backend::validate(self, command.request.delivery.as_ref())?;
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: format!("{label}: {}", command.name),
                payload: serde_json::to_value(command)?,
                lane: JobLane::Media,
                priority: priority::NORMAL,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S07".into()),
            },
            false,
            events,
        )
    }

    pub(super) async fn execute_auto_extra(
        self: &Arc<Self>,
        command: Command,
        job_id: &str,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let (mode, label) = validate(&command)?;
        let request = &command.request;
        let paths = self.settings.get("paths")?;
        let configured = field(&paths, "OutputRoot").and_then(Value::as_str);
        let folder = match command
            .output_folder
            .as_ref()
            .or(request.output_folder.as_ref())
        {
            Some(folder) if !folder.as_os_str().is_empty() => std::path::absolute(folder)?,
            _ => self
                .paths
                .output_root(configured)?
                .join("Auto")
                .join(match mode {
                    "voice" => "Voice",
                    "script" => "Script",
                    "audio" => "Audio",
                    _ => "Subtitles",
                }),
        };
        tokio::fs::create_dir_all(&folder).await?;
        let stem = youtube::safe_name(&command.name.chars().take(80).collect::<String>(), 0);
        let prefix = folder.join(format!("{stem}_{job_id}"));
        let mut asr = AsrOptions::default();
        let mut plan = Vec::new();
        let download = is_url(&command.source);
        if matches!(mode, "subtitles" | "audio") {
            plan.push(("download", Some("download"), false));
        }
        let mut translation = None;
        match mode {
            "subtitles" => {
                asr.language = languages::locale_code(&request.source_language)?;
                let cloud_asr =
                    request.srt_path.is_none() && self.asr.configure(&mut asr)?.is_cloud();
                plan.push(("asr", None, cloud_asr));
                if request.translate {
                    let provider = self.translator.resolve(None, cancel).await?;
                    plan.push(("translate", None, provider == TranslationBackend::Llm));
                    translation = Some(provider);
                }
                plan.push(("export_subtitles", None, false));
                if request.captions {
                    plan.push(("burn_subtitles", None, false));
                }
            }
            "voice" | "script" => {
                plan.push(("script_read", None, false));
                let paid = routing::provider_for(&request.voice_id).is_some_and(cloud::is_cloud);
                plan.push(("tts", None, paid));
                if mode == "script" {
                    plan.push(("slideshow", None, false));
                    plan.push(("quality_check", None, false));
                    if request.delivery.is_some() {
                        plan.push(("deliver", None, false));
                    }
                }
            }
            "audio" => plan.push(("audio_process", None, false)),
            _ => unreachable!(),
        }
        let definition = PipelineDefinition {
            id: format!("auto-{mode}"),
            title: label.into(),
            steps: plan
                .iter()
                .map(|&(kind, when, _)| StepDefinition {
                    id: kind.into(),
                    kind: kind.into(),
                    when: when.map(str::to_owned),
                    options: Value::Null,
                })
                .collect(),
        };
        let handlers = plan
            .into_iter()
            .map(|(kind, _, cloud_billed)| -> Arc<dyn PipelineStep> {
                if kind == "deliver" {
                    return Arc::new(super::delivery_backend::DeliverStep::new(self));
                }
                Arc::new(Step {
                    backend: self.clone(),
                    kind,
                    asr: asr.clone(),
                    translation,
                    cloud_billed,
                })
            })
            .collect();
        let snapshot = PipelineRunner::new(handlers, self.jobs.clone(), self.settings.clone())?
            .run(
                PipelineExecution {
                    job_id: job_id.into(),
                    definition: Arc::new(definition),
                    input: json!({
                        "download":download,"source":command.source,"request":request,
                        "folder":self.download_folder(configured)?,"prefix":prefix,"name":command.name,
                        "stepOptions":{"deliver":request.delivery}
                    }),
                    work_folder: self.paths.cache("jobs").join(job_id),
                    progress,
                },
                cancel,
            )
            .await?;
        let mut value: Value = serde_json::from_str(required(&snapshot.state, "result")?)?;
        if mode == "script" {
            value["warnings"] = json!(supermooo_workflows::voice_steps::read_warnings(
                &snapshot.state
            )?);
            if let Some(ids) = snapshot.state.get("publicationIds") {
                value["publicationIds"] = serde_json::from_str(ids)?;
            }
        }
        Ok(value)
    }
}

impl PipelineStep for Step {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn is_cloud_billed(&self, _: &Value) -> bool {
        self.cloud_billed
    }

    fn execute<'a>(
        &'a self,
        c: StepContext<'a>,
        _: Value,
        cancel: &'a Cancellation,
    ) -> Pin<Box<dyn Future<Output = AppResult<StepOutput>> + Send + 'a>> {
        Box::pin(async move {
            let backend = &self.backend;
            let request: AutoRequest = serde_json::from_value(c.input["request"].clone())?;
            let source = Path::new(
                c.state
                    .get("source")
                    .map(String::as_str)
                    .or_else(|| c.input["source"].as_str())
                    .ok_or("Thiếu nguồn.")?,
            );
            let prefix = Path::new(c.input["prefix"].as_str().ok_or("Thiếu đường dẫn xuất.")?);
            match self.kind {
                "download" => {
                    let path = backend
                        .download_localize_source(c.input, c.progress, cancel)
                        .await?;
                    backend
                        .register_outputs(vec![path.clone()], "download", cancel)
                        .await?;
                    let path = path.to_string_lossy().into_owned();
                    Ok(StepOutput {
                        values: [("source".into(), path.clone())].into_iter().collect(),
                        files: vec![path],
                    })
                }
                "asr" => {
                    let entries = if let Some(path) = request.srt_path {
                        tokio::task::spawn_blocking(move || subtitles::read(&path)).await??
                    } else {
                        let prepared = backend.wav.prepare(source, 16000, cancel).await?;
                        let transcript = backend
                            .asr
                            .transcribe(&prepared.path, &self.asr, Some(c.progress), cancel)
                            .await?;
                        subtitles::from_transcript(&transcript)
                    };
                    let entries = entries
                        .into_iter()
                        .filter(|cue| cue.end > cue.start && !cue.text.trim().is_empty())
                        .collect::<Vec<_>>();
                    if entries.is_empty() {
                        return Err("Không tìm thấy lời thoại để xuất phụ đề.".into());
                    }
                    save_entries(c.work_folder.join("recognized.json"), entries).await
                }
                "translate" => {
                    let provider = self.translation.ok_or("Thiếu bộ dịch phụ đề.")?;
                    let entries = read_entries(c.state).await?;
                    let entries = subtitles::translate_pending_routed(
                        &backend.translator,
                        provider,
                        &entries,
                        &TranslateOptions {
                            source_language: request.source_language,
                            target_language: request.target_language,
                            context: None,
                        },
                        Some(c.progress),
                        cancel,
                    )
                    .await?;
                    save_entries(c.work_folder.join("translated.json"), entries).await
                }
                "export_subtitles" => {
                    let entries = read_entries(c.state).await?;
                    let srt = output_path(prefix, "srt");
                    let vtt = output_path(prefix, "vtt");
                    let segments = output_path(prefix, "segments.json");
                    let (save_srt, save_vtt, save_json) =
                        (srt.clone(), vtt.clone(), segments.clone());
                    let count = entries.len();
                    tokio::task::spawn_blocking(move || -> AppResult<()> {
                        subtitles::write_srt(&save_srt, &entries, request.translate)?;
                        subtitles::write_vtt(&save_vtt, &entries, request.translate)?;
                        subtitles::write_json(&save_json, &entries)
                    })
                    .await??;
                    let files = vec![srt.clone(), vtt.clone(), segments.clone()];
                    backend
                        .register_outputs(files.clone(), "subtitles", cancel)
                        .await?;
                    Ok(result(
                        json!({"path":srt,"subtitlePath":srt,"vttPath":vtt,
                        "segmentsPath":segments,"subtitleCount":count}),
                        files,
                    ))
                }
                "burn_subtitles" => {
                    let mut data: Value = serde_json::from_str(required(c.state, "result")?)?;
                    if backend.probe.probe(source, cancel).await?.video.is_none() {
                        data["warnings"] = json!(["Nguồn chỉ có audio; đã xuất phụ đề rời."]);
                        return Ok(result(data, Vec::new()));
                    }
                    let subtitle =
                        Path::new(data["subtitlePath"].as_str().ok_or("Thiếu file SRT.")?);
                    let output = output_path(prefix, "mp4");
                    backend
                        .media
                        .burn_subtitles_to(source, subtitle, &output, Some(c.progress), cancel)
                        .await?;
                    backend
                        .register_outputs(vec![output.clone()], "subtitles", cancel)
                        .await?;
                    data["path"] = json!(output);
                    data["videoPath"] = json!(output);
                    Ok(result(data, vec![output]))
                }
                "script_read" => {
                    let path = source.to_owned();
                    let token = cancel.clone();
                    let text = if path.as_os_str().is_empty() {
                        request.text
                    } else {
                        tokio::task::spawn_blocking(move || {
                            script_library::read(&path, 200_000, &token)
                        })
                        .await??
                    };
                    let path = c.work_folder.join("script.txt");
                    tokio::fs::write(&path, text).await?;
                    Ok(StepOutput {
                        values: [("script".into(), path.to_string_lossy().into_owned())]
                            .into_iter()
                            .collect(),
                        files: vec![path.to_string_lossy().into_owned()],
                    })
                }
                "tts" => {
                    let script_video = request.mode == "script";
                    let target = if script_video {
                        c.work_folder.join("narration.wav")
                    } else {
                        output_path(prefix, "wav")
                    };
                    let output = supermooo_workflows::youtube_pipeline::available_output(&target)?;
                    let voice = StudioRequest {
                        text: tokio::fs::read_to_string(required(c.state, "script")?).await?,
                        voice_id: request.voice_id,
                        language: Some(request.target_language),
                        speed: request.speed,
                        output_path: output.clone(),
                        protect_output: true,
                        ..Default::default()
                    };
                    let data = if script_video {
                        serde_json::to_value(
                            supermooo_workflows::tts_studio::synthesize_script(
                                &backend.paths,
                                &backend.tts,
                                &backend.ffmpeg,
                                &voice,
                                Some(c.progress),
                                cancel,
                            )
                            .await?,
                        )?
                    } else {
                        backend
                            .execute_tts_progress(
                                TtsCommand {
                                    action: TtsAction::Studio,
                                    studio_request: Some(voice),
                                    ..Default::default()
                                },
                                Some(c.progress),
                                cancel,
                            )
                            .await?
                    };
                    Ok(result(data, vec![output]))
                }
                "audio_process" => {
                    let output = output_path(
                        prefix,
                        if request.operation == "vad" {
                            "json"
                        } else {
                            "wav"
                        },
                    );
                    let data = backend
                        .execute_audio_process(
                            AudioProcessRequest {
                                source_path: source.into(),
                                output_path: output.clone(),
                                denoise: request.operation == "denoise",
                                denoise_mode: "Fast".into(),
                                trim_silence: request.operation == "trim_silence",
                                detect_speech: request.operation == "vad",
                                ..Default::default()
                            },
                            Some(c.progress),
                            cancel,
                        )
                        .await?;
                    let mut files = vec![output.clone()];
                    if let Some(sidecar) = data["speechRegionsPath"].as_str().map(PathBuf::from)
                        && sidecar != output
                    {
                        files.push(sidecar);
                    }
                    Ok(result(data, files))
                }
                "slideshow" => render_script(backend, &request, c, prefix, cancel).await,
                "quality_check" => check_script(backend, &request, c, cancel).await,
                _ => unreachable!(),
            }
        })
    }
}

fn required<'a>(state: &'a PipelineState, key: &str) -> AppResult<&'a str> {
    state
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| format!("Thiếu trạng thái tác vụ '{key}'.").into())
}

async fn save_entries(
    path: PathBuf,
    entries: Vec<subtitles::SubtitleEntry>,
) -> AppResult<StepOutput> {
    let saved = path.clone();
    tokio::task::spawn_blocking(move || subtitles::write_json(&saved, &entries)).await??;
    let path = path.to_string_lossy().into_owned();
    Ok(StepOutput {
        values: [("segments".into(), path.clone())].into_iter().collect(),
        files: vec![path],
    })
}

async fn read_entries(state: &PipelineState) -> AppResult<Vec<subtitles::SubtitleEntry>> {
    let path = PathBuf::from(required(state, "segments")?);
    tokio::task::spawn_blocking(move || subtitles::read(&path)).await?
}

async fn render_script(
    backend: &Backend,
    request: &AutoRequest,
    c: StepContext<'_>,
    prefix: &Path,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let voice: Value = serde_json::from_str(required(c.state, "result")?)?;
    let audio = Path::new(
        voice["path"]
            .as_str()
            .ok_or("Thiếu file giọng đọc đã dựng.")?,
    );
    let slide = if let Some(path) = request.background_video.as_ref().or(request.slide.as_ref()) {
        std::path::absolute(path)?
    } else {
        youtube::YouTubeCreator::new(
            &backend.paths,
            &backend.tts,
            &backend.ffmpeg,
            &backend.probe,
        )
        .default_slide(cancel)
        .await?
    };
    let output =
        supermooo_workflows::youtube_pipeline::available_output(&output_path(prefix, "mp4"))?;
    let mut files = vec![output.clone()];
    let captions = if request.captions {
        let file = output.with_extension("srt");
        let cues: Vec<supermooo_workflows::tts_studio::StudioCue> =
            serde_json::from_value(voice["cues"].clone())?;
        let entries = cues
            .into_iter()
            .map(|cue| subtitles::SubtitleEntry {
                start: cue.start,
                end: cue.end,
                text: cue.text,
                translation: String::new(),
                words: None,
            })
            .collect::<Vec<_>>();
        let save = file.clone();
        tokio::task::spawn_blocking(move || subtitles::write_srt(&save, &entries, false)).await??;
        files.push(file.clone());
        Some(file)
    } else {
        None
    };
    let warnings = slideshow::render(
        &backend.paths,
        &backend.ffmpeg,
        &backend.probe,
        SlideshowOptions {
            encoder: backend
                .encoders
                .select(&backend.resources.plan.encoder, cancel)
                .await?,
            slide: &slide,
            voiceover: audio,
            height: request.resolution,
            ken_burns: false,
            fade: false,
            waveform: false,
            waveform_color: "#00FFCC",
            subtitles: captions.as_deref(),
            intro: None,
            outro: None,
            fps: 30,
            export: request.export.as_ref(),
        },
        &output,
        Some(c.progress),
        cancel,
    )
    .await?;
    backend
        .register_outputs(files.clone(), "youtube", cancel)
        .await?;
    let mut saved = result(
        json!({"path":output,"videoPath":output,"subtitlePath":captions,
        "provider":voice["provider"],"durationSeconds":voice["durationSeconds"]}),
        files,
    );
    saved
        .values
        .insert("video".into(), output.to_string_lossy().into_owned());
    saved.values.insert("warnings".into(), warnings.join("\n"));
    Ok(saved)
}

async fn check_script(
    backend: &Backend,
    request: &AutoRequest,
    c: StepContext<'_>,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let video = PathBuf::from(required(c.state, "video")?);
    let mut data: Value = serde_json::from_str(required(c.state, "result")?)?;
    let report = OutputQualityChecker::new(&backend.paths, &backend.ffmpeg, &backend.probe)
        .check(
            &video,
            QaOptions {
                export: request.export.as_ref(),
                allow_still: true,
                ..Default::default()
            },
            Some(c.progress),
            cancel,
        )
        .await?;
    let report_path = video.with_extension("qa.json");
    let saved_path = report_path.clone();
    let bytes = serde_json::to_vec_pretty(&report)?;
    tokio::task::spawn_blocking(move || subtitles::atomic_write(&saved_path, &bytes)).await??;
    data["qaReport"] = json!(report_path);
    data["qaErrors"] = json!(usize::from(report.has_errors()));
    let mut warnings = supermooo_workflows::voice_steps::read_warnings(c.state)?;
    warnings.extend(report.problems());
    let mut saved = result(data, vec![report_path]);
    saved.values.insert("warnings".into(), warnings.join("\n"));
    Ok(saved)
}

fn result(value: Value, files: Vec<PathBuf>) -> StepOutput {
    StepOutput {
        values: [("result".into(), value.to_string())].into_iter().collect(),
        files: files
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
    }
}

fn output_path(prefix: &Path, extension: &str) -> PathBuf {
    let mut path = prefix.as_os_str().to_owned();
    path.push(".");
    path.push(extension);
    path.into()
}
