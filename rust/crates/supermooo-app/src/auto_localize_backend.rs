use super::Backend;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
    pipelines::{PipelineDefinition, StepDefinition, StepOutput},
};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    pipelines::{PipelineExecution, PipelineRunner, PipelineStep, StepContext},
};
use supermooo_media::{
    download::DownloadRequest,
    ffmpeg::Progress,
    quality::{OutputQualityChecker, QaOptions},
};
use supermooo_workflows::{auto::AutoRequest, dubbing::DubbingRequest, review_pipeline::is_url};

pub(super) const JOB: &str = "rust.auto.localize";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Command {
    pub source: String,
    pub name: String,
    pub output_folder: Option<PathBuf>,
    pub request: AutoRequest,
}

struct Step {
    backend: Arc<Backend>,
    kind: &'static str,
    cloud_billed: bool,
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
            match self.kind {
                "download" => {
                    let result = backend
                        .download_localize_source(c.input, c.progress, cancel)
                        .await?;
                    backend
                        .register_outputs(vec![result.clone()], "download", cancel)
                        .await?;
                    let path = result.to_string_lossy().into_owned();
                    Ok(StepOutput {
                        values: [("source".into(), path.clone())].into_iter().collect(),
                        files: vec![path],
                    })
                }
                "localize" => {
                    let mut request: DubbingRequest =
                        serde_json::from_value(c.input["request"].clone())?;
                    if let Some(path) = c.state.get("source") {
                        request.source_path = path.into();
                    }
                    request.output_path = supermooo_workflows::youtube_pipeline::available_output(
                        &request.output_path,
                    )?;
                    let result = backend
                        .execute_dubbing(request, Some(c.progress), cancel)
                        .await?;
                    let path = result["path"]
                        .as_str()
                        .ok_or("Tác vụ lồng tiếng thiếu video kết quả.")?
                        .to_owned();
                    Ok(StepOutput {
                        values: [
                            ("video".into(), path.clone()),
                            ("result".into(), result.to_string()),
                        ]
                        .into_iter()
                        .collect(),
                        files: vec![path],
                    })
                }
                "quality_check" => backend.complete_localize_quality(c, cancel).await,
                _ => unreachable!(),
            }
        })
    }
}

impl Backend {
    pub(crate) fn submit_auto_localize(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: Command,
        events: super::Events,
    ) -> AppResult<String> {
        command.request.validate_video()?;
        super::delivery_backend::validate(self, command.request.delivery.as_ref())?;
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: format!("Lồng tiếng: {}", command.name),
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

    pub(crate) async fn execute_auto_localize(
        self: &Arc<Self>,
        command: Command,
        job_id: &str,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        command.request.validate_video()?;
        if command.request.mode != "localize" {
            return Err("Tác vụ yêu cầu chế độ Lồng tiếng video.".into());
        }
        let source = command.source.trim().to_owned();
        let download = is_url(&source);
        if download {
            supermooo_infrastructure::network::router::parse_web_url(&source)?;
        } else if !Path::new(&source).is_file() {
            return Err("Không tìm thấy video nguồn.".into());
        }
        let name = supermooo_workflows::youtube::safe_name(
            &command.name.chars().take(120).collect::<String>(),
            0,
        );
        let paths = self.settings.get("paths")?;
        let root = supermooo_data::settings::field(&paths, "OutputRoot").and_then(Value::as_str);
        let folder = match command.output_folder.filter(|p| !p.as_os_str().is_empty()) {
            Some(folder) => folder,
            None => self.paths.output_root(root)?.join("Auto").join("Localize"),
        };
        tokio::fs::create_dir_all(&folder).await?;
        let folder = folder.canonicalize()?;
        let output = folder.join(format!("{name}_localize.mp4"));
        let mut request = command.request.localize(
            if download {
                PathBuf::new()
            } else {
                PathBuf::from(&source)
            },
            output,
        );
        let asr_billed = if request.use_asr {
            let mut options = request.asr_options();
            let provider = self.asr.configure(&mut options)?;
            request.asr_provider = options.provider;
            request.asr_model = options.model;
            provider.is_cloud()
        } else {
            false
        };
        let voice = supermooo_ai::tts::routing::provider_for(&request.voice_id).unwrap_or_default();
        let translation_billed = if request.translate {
            let resolved = self.translator.resolve(None, cancel).await?;
            request.translation_backend = Some(resolved.as_str().into());
            !matches!(resolved.as_str(), "local-mt" | "google-free")
        } else {
            false
        };
        let steps = [
            ("download", Some("download".to_owned()), false),
            (
                "localize",
                None,
                asr_billed || supermooo_ai::tts::cloud::is_cloud(voice) || translation_billed,
            ),
            ("quality_check", None, false),
        ];
        let mut definition = PipelineDefinition {
            id: "auto-localize".into(),
            title: "Lồng tiếng video tự động".into(),
            steps: steps
                .iter()
                .map(|(kind, when, _)| StepDefinition {
                    id: (*kind).into(),
                    kind: (*kind).into(),
                    when: when.clone(),
                    options: Value::Null,
                })
                .collect(),
        };
        let mut handlers: Vec<_> = steps
            .into_iter()
            .map(|(kind, _, cloud_billed)| {
                Arc::new(Step {
                    backend: self.clone(),
                    kind,
                    cloud_billed,
                }) as Arc<dyn PipelineStep>
            })
            .collect();
        if command.request.delivery.is_some() {
            definition.steps.push(StepDefinition {
                id: "deliver".into(),
                kind: "deliver".into(),
                when: None,
                options: Value::Null,
            });
            handlers.push(Arc::new(super::delivery_backend::DeliverStep::new(self)));
        }
        let pipeline = PipelineRunner::new(handlers, self.jobs.clone(), self.settings.clone())?;
        let snapshot=pipeline.run(PipelineExecution {
            job_id:job_id.into(),definition:Arc::new(definition),
            input:json!({"source":source,"name":name,"download":download,"folder":self.paths.download_root(root)?,"request":request,"stepOptions":{"deliver":command.request.delivery}}),
            work_folder:folder,progress,
        },cancel).await?;
        let result = snapshot
            .state
            .get("result")
            .ok_or("Tác vụ lồng tiếng thiếu kết quả.")?;
        let mut result: Value = serde_json::from_str(result)?;
        if let Some(ids) = snapshot.state.get("publicationIds") {
            result["publicationIds"] = serde_json::from_str(ids)?;
            let mut warnings: Vec<String> = serde_json::from_value(result["warnings"].clone())?;
            warnings.extend(supermooo_workflows::voice_steps::read_warnings(
                &snapshot.state,
            )?);
            result["warnings"] = json!(warnings);
        }
        Ok(result)
    }

    pub(super) async fn download_localize_source(
        &self,
        input: &Value,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<PathBuf> {
        let source = input["source"]
            .as_str()
            .ok_or("Thiếu liên kết video nguồn.")?;
        let folder: PathBuf = serde_json::from_value(input["folder"].clone())?;
        let request = DownloadRequest {
            url: source.into(),
            output_folder: folder,
            ..Default::default()
        };
        let result = self
            .downloader
            .download(request, Some(progress), cancel)
            .await?;
        Ok(result.file_path)
    }

    async fn complete_localize_quality(
        &self,
        c: StepContext<'_>,
        cancel: &Cancellation,
    ) -> AppResult<StepOutput> {
        let path = PathBuf::from(
            c.state
                .get("video")
                .ok_or("Không tìm thấy video thành phẩm.")?,
        );
        let mut result: Value =
            serde_json::from_str(c.state.get("result").ok_or("Thiếu kết quả lồng tiếng.")?)?;
        let request: DubbingRequest = serde_json::from_value(c.input["request"].clone())?;
        let mut warnings: Vec<String> = serde_json::from_value(result["warnings"].clone())?;
        let mut files = Vec::new();
        let check = OutputQualityChecker::new(&self.paths, &self.ffmpeg, &self.probe)
            .check(
                &path,
                QaOptions {
                    export: request.layout.as_ref().and_then(|l| l.export.as_ref()),
                    expected_seconds: result["durationSeconds"].as_f64(),
                    ..Default::default()
                },
                Some(c.progress.clone()),
                cancel,
            )
            .await;
        match check {
            Ok(report) => {
                let mut report = report;
                let subtitle = result["subtitlePath"]
                    .as_str()
                    .map(PathBuf::from)
                    .filter(|path| path.is_file());
                if let Some(subtitle) = subtitle {
                    let comparison = async {
                        let entries = supermooo_workflows::subtitles::read(&subtitle)?;
                        let expected = entries
                            .iter()
                            .map(|entry| {
                                Ok((
                                    entry.start,
                                    supermooo_ai::tts::tags::strip(entry.display())?,
                                ))
                            })
                            .collect::<AppResult<Vec<_>>>()?;
                        let temp = supermooo_media::overlay::TemporaryDirectory::new(
                            &self.paths,
                            "aivs-speech-qa",
                        )?;
                        supermooo_workflows::speech_quality::SpeechQuality {
                            ffmpeg: &self.ffmpeg,
                            asr: &self.asr,
                            language: request.language.as_deref().unwrap_or("auto"),
                            temp: temp.path(),
                        }
                        .compare(&mut report, &expected, c.progress, cancel)
                        .await
                    }
                    .await;
                    if let Err(error) = comparison {
                        cancel.check()?;
                        supermooo_workflows::speech_quality::warn(&mut report, &error.to_string());
                    }
                }
                warnings.extend(report.problems());
                let file = path.with_extension("qa.json");
                match supermooo_workflows::subtitles::atomic_write(
                    &file,
                    &serde_json::to_vec_pretty(&report)?,
                ) {
                    Ok(()) => {
                        files.push(file.to_string_lossy().into_owned());
                        result["qaReport"] = json!(file);
                    }
                    Err(error) => {
                        warnings.push(format!("Không lưu được kiểm tra thành phẩm: {error}"))
                    }
                }
            }
            Err(error) => {
                cancel.check()?;
                warnings.push(format!("Không kiểm tra được thành phẩm: {error}"));
            }
        }
        result["warnings"] = json!(warnings);
        Ok(StepOutput {
            values: [("result".into(), result.to_string())]
                .into_iter()
                .collect(),
            files,
        })
    }
}
