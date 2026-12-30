use crate::{separation, subtitles, voice_steps, youtube_pipeline};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};
use supermooo_ai::{
    audio::AudioCleanup,
    tts::{cloud, routing, service::TtsService},
};
use supermooo_core::{
    AppResult,
    paths::AppPaths,
    pipelines::{PipelineDefinition, StepOutput},
};
use supermooo_data::{jobs::JobRepository, settings::SettingsStore};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    pipelines::{PipelineExecution, PipelineRunner, PipelineStep, StepContext},
};
use supermooo_media::{
    download::{DownloadRequest, YtDlpDownloader},
    encoder::EncoderProfile,
    ffmpeg::{FfmpegRunner, Progress},
    probe::MediaProbe,
    quality::{OutputQualityChecker, QaOptions},
    reup::{ReupEffectProfile, ReupRenderer, SubtitleBurn},
    subtitles::{Cue, Document, Style},
};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReupVoiceover {
    pub script: String,
    #[serde(flatten)]
    pub options: voice_steps::TtsOptions,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReupRequest {
    pub source: String,
    pub profile: ReupEffectProfile,
    pub output_folder: Option<PathBuf>,
    pub output_name: String,
    pub name: String,
    pub voiceover: Option<ReupVoiceover>,
    pub burn_subtitles: Option<bool>,
    #[serde(alias = "Delivery", skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Value>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReupResult {
    pub path: PathBuf,
    pub duration_seconds: f64,
    pub width: i32,
    pub height: i32,
    pub warnings: Vec<String>,
    pub qa_report: Option<PathBuf>,
    pub source: PathBuf,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub publication_ids: Vec<String>,
}
pub fn is_video(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        [
            "mp4", "mkv", "mov", "avi", "webm", "flv", "ts", "m4v", "wmv",
        ]
        .iter()
        .any(|s| e.eq_ignore_ascii_case(s))
    })
}
pub fn validate(request: &ReupRequest) -> AppResult<()> {
    request.profile.validate()?;
    if !request.output_name.is_empty()
        && (Path::new(&request.output_name)
            .file_name()
            .is_none_or(|n| n != request.output_name.as_str())
            || !request.output_name.ends_with(".mp4"))
    {
        return Err("Tên file Reup phải là tên MP4 trong thư mục xuất.".into());
    }
    if request.output_folder.as_ref().is_some_and(|p| p.is_file()) {
        return Err("Thư mục xuất đang là một tệp.".into());
    }
    if request.source.trim().is_empty()
        || (!crate::review_pipeline::is_url(&request.source)
            && !Path::new(&request.source).is_file())
    {
        return Err("Chọn video nguồn hoặc nhập liên kết http(s).".into());
    }
    for path in [
        &request.profile.audio.voiceover_path,
        &request.profile.audio.bgm_path,
        &request.profile.audio.background_path,
        &request.profile.logo.as_ref().map(|l| l.path.clone()),
    ]
    .into_iter()
    .flatten()
    {
        if !path.is_file() {
            return Err(format!("Không tìm thấy tài nguyên: {}", path.display()).into());
        }
    }
    if let Some(v) = &request.voiceover {
        let o = &v.options;
        if v.script.trim().is_empty()
            || v.script.encode_utf16().count() > 200_000
            || o.voice_id.trim().is_empty()
            || !o.speed.is_finite()
            || !(0.5..=2.0).contains(&o.speed)
            || !o.pitch_semitones.is_finite()
            || o.pitch_semitones.abs() > 12.0
            || o.retries > 5
            || o.retry_delay_ms > 60_000
            || o.defer_speed
        {
            return Err("Kịch bản hoặc tuỳ chọn giọng đọc Reup không hợp lệ.".into());
        }
    }
    Ok(())
}
pub struct ReupServices {
    pub paths: AppPaths,
    pub ffmpeg: Arc<FfmpegRunner>,
    pub probe: Arc<MediaProbe>,
    pub tts: Arc<TtsService>,
    pub cleanup: Arc<AudioCleanup>,
    pub downloader: Arc<YtDlpDownloader>,
    pub download_root: PathBuf,
    pub encoder: EncoderProfile,
    pub delivery: Arc<dyn PipelineStep>,
}
struct Step {
    kind: &'static str,
    services: Arc<ReupServices>,
}
impl PipelineStep for Step {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn is_cloud_billed(&self, options: &Value) -> bool {
        self.kind == "tts"
            && supermooo_data::settings::field(options, "voiceId")
                .and_then(Value::as_str)
                .and_then(routing::provider_for)
                .is_some_and(cloud::is_cloud)
    }
    fn execute<'a>(
        &'a self,
        c: StepContext<'a>,
        options: Value,
        cancel: &'a Cancellation,
    ) -> Pin<Box<dyn Future<Output = AppResult<StepOutput>> + Send + 'a>> {
        Box::pin(async move {
            let s = &self.services;
            match self.kind {
                "download" => {
                    let source = c.input["source"].as_str().ok_or("Thiếu nguồn Reup.")?;
                    let request = DownloadRequest {
                        url: source.into(),
                        output_folder: s.download_root.clone(),
                        ..Default::default()
                    };
                    let result = s
                        .downloader
                        .download(request, Some(c.progress), cancel)
                        .await?;
                    Ok(out(
                        [
                            ("source", result.file_path.to_string_lossy().into_owned()),
                            ("sourceUrl", source.into()),
                            ("sourceTitle", result.info.title.unwrap_or_default()),
                        ],
                        vec![result.file_path],
                    ))
                }
                "probe" => {
                    let source = c
                        .state
                        .get("source")
                        .map(String::as_str)
                        .or_else(|| c.input["source"].as_str())
                        .ok_or("Thiếu video nguồn.")?;
                    let source = std::path::absolute(source)?;
                    let info = s.probe.probe(&source, cancel).await?;
                    let profile: ReupEffectProfile =
                        serde_json::from_value(c.input["profile"].clone())?;
                    supermooo_media::reup::build(
                        &info,
                        &profile,
                        profile.audio.voiceover_path.as_ref().map(|_| 1.0),
                        true,
                    )?;
                    Ok(out(
                        [
                            ("source", source.to_string_lossy().into_owned()),
                            ("duration", info.duration_seconds.to_string()),
                            (
                                "outputDir",
                                c.input["outputDir"]
                                    .as_str()
                                    .ok_or("Thiếu thư mục xuất.")?
                                    .into(),
                            ),
                        ],
                        Vec::new(),
                    ))
                }
                "tts" => voice_steps::synthesize(&s.tts, &s.ffmpeg, c, options, cancel).await,
                "assemble_dub" => {
                    voice_steps::assemble(&s.paths, &s.ffmpeg, c, options, cancel).await
                }
                "separate_vocals" => {
                    let profile: ReupEffectProfile =
                        serde_json::from_value(c.input["profile"].clone())?;
                    let result = separation::execute(
                        &s.paths,
                        &s.cleanup,
                        &s.ffmpeg,
                        &s.probe,
                        Path::new(required(c.state, "source")?),
                        &profile.audio.separation_quality,
                        Some(c.progress),
                        cancel,
                    )
                    .await?;
                    let mut warnings = voice_steps::read_warnings(c.state)?;
                    warnings.extend(result.warnings);
                    let mut result_out = out([("warnings", warnings.join("\n"))], Vec::new());
                    if let Some(path) = result.background_path {
                        result_out.values.insert(
                            "backgroundAudio".into(),
                            path.to_string_lossy().into_owned(),
                        );
                        result_out.files.push(path.to_string_lossy().into_owned());
                    }
                    Ok(result_out)
                }
                "reup_render" => render(s, c, cancel).await,
                "intro_outro" => {
                    let file = PathBuf::from(required(c.state, "video")?);
                    Ok(out(
                        [("video", file.to_string_lossy().into_owned())],
                        vec![file],
                    ))
                }
                "quality_check" => quality(s, c, cancel).await,
                _ => Err("Bước Reup không hợp lệ.".into()),
            }
        })
    }
}
pub async fn run(
    s: ReupServices,
    repository: JobRepository,
    settings: SettingsStore,
    job_id: &str,
    request: &ReupRequest,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<ReupResult> {
    if job_id.is_empty()
        || job_id.len() > 128
        || !job_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("Mã tác vụ không hợp lệ.".into());
    }
    request.profile.validate()?;
    let s = Arc::new(s);
    let definition: PipelineDefinition = serde_json::from_str(include_str!(
        "../../../../src/SuperMOOO.Workflows/Definitions/reup.json"
    ))?;
    let mut steps: Vec<_> = [
        "download",
        "probe",
        "tts",
        "assemble_dub",
        "separate_vocals",
        "reup_render",
        "intro_outro",
        "quality_check",
    ]
    .into_iter()
    .map(|kind| {
        Arc::new(Step {
            kind,
            services: s.clone(),
        }) as Arc<dyn PipelineStep>
    })
    .collect();
    steps.push(s.delivery.clone());
    let io = request.profile.intro_outro.as_ref();
    let a = &request.profile.audio;
    let input = json!({"source":request.source,"name":request.name,"profile":request.profile,"outputName":request.output_name,"outputDir":request.output_folder,"download":crate::review_pipeline::is_url(&request.source),"voiceover":request.voiceover.is_some(),"burnCues":request.burn_subtitles.unwrap_or(true),"script":request.voiceover.as_ref().map(|v|&v.script),"separate":a.separate_vocals&&!a.mute_original,"introOutro":io.is_some_and(|i|i.intro_path.is_some()||i.outro_path.is_some()),"deliver":request.delivery.is_some(),"stepOptions":{"tts":request.voiceover.as_ref().map(|v|&v.options),"dub":voice_steps::AssembleOptions::default(),"deliver":request.delivery}});
    let snapshot = PipelineRunner::new(steps, repository, settings)?
        .run(
            PipelineExecution {
                job_id: job_id.into(),
                definition: Arc::new(definition),
                input,
                work_folder: s.paths.cache("jobs").join(job_id),
                progress: progress.unwrap_or_else(|| Arc::new(|_, _| {})),
            },
            cancel,
        )
        .await?;
    let state = snapshot.state;
    let path = PathBuf::from(required(&state, "video")?);
    let info = s.probe.probe(&path, cancel).await?;
    let (width, height) = info.display_size();
    Ok(ReupResult {
        path,
        duration_seconds: info.duration_seconds,
        width,
        height,
        warnings: voice_steps::read_warnings(&state)?,
        qa_report: state
            .get("qaReport")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
        source: required(&state, "source")?.into(),
        publication_ids: state
            .get("publicationIds")
            .map(|ids| serde_json::from_str(ids))
            .transpose()?
            .unwrap_or_default(),
    })
}
async fn render(
    s: &ReupServices,
    c: StepContext<'_>,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let mut p: ReupEffectProfile = serde_json::from_value(c.input["profile"].clone())?;
    if let Some(path) = c.state.get("dubAudio") {
        p.audio.voiceover_path = Some(path.into());
    }
    if let Some(path) = c.state.get("backgroundAudio") {
        p.audio.background_path = Some(path.into());
    }
    if c.input["voiceover"].as_bool() == Some(true)
        && c.input["burnCues"].as_bool() != Some(false)
        && let Some(path) = c.state.get("cuesFile")
    {
        let path = PathBuf::from(path);
        let entries = tokio::task::spawn_blocking(move || subtitles::read(&path)).await??;
        p.subtitles = Some(SubtitleBurn {
            document: Document {
                cues: entries
                    .into_iter()
                    .enumerate()
                    .map(|(index, e)| Cue {
                        index: index + 1,
                        start: e.start + p.audio.voiceover_offset,
                        end: e.end + p.audio.voiceover_offset,
                        text: e.text,
                        ..Default::default()
                    })
                    .collect(),
            },
            style: p
                .subtitles
                .as_ref()
                .map(|s| s.style.clone())
                .unwrap_or(Style {
                    position_y: Some(82.0),
                    bold: true,
                    ..Default::default()
                }),
            time_base: "Output".into(),
        });
    }
    let folder = Path::new(required(c.state, "outputDir")?);
    let name = c.input["outputName"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("Thiếu tên file Reup.")?;
    if Path::new(name).file_name().is_none_or(|n| n != name) || !name.ends_with(".mp4") {
        return Err("Tên file Reup không hợp lệ.".into());
    }
    let output = youtube_pipeline::available_output(&folder.join(name))?;
    let result = ReupRenderer {
        paths: &s.paths,
        ffmpeg: &s.ffmpeg,
        probe: &s.probe,
        encoder: s.encoder,
    }
    .render(
        Path::new(required(c.state, "source")?),
        &p,
        &output,
        Some(c.progress),
        cancel,
    )
    .await?;
    let mut warnings = voice_steps::read_warnings(c.state)?;
    warnings.extend(result.warnings);
    if let Some(plan) = supermooo_media::export::ExportPlan::resolve_for(
        p.output.export.as_ref(),
        (result.width, result.height),
        f64::from(p.output.fps),
        Some((result.width, result.height)),
    ) {
        warnings.extend(plan.warnings.clone());
        warnings.extend(plan.limit_warnings(
            result.duration_seconds,
            std::fs::metadata(&result.path)?.len(),
        ));
    }
    Ok(out(
        [
            ("video", result.path.to_string_lossy().into_owned()),
            ("finalPath", result.path.to_string_lossy().into_owned()),
            ("warnings", warnings.join("\n")),
        ],
        vec![result.path],
    ))
}
async fn quality(
    s: &ReupServices,
    c: StepContext<'_>,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let path = Path::new(required(c.state, "video")?);
    let p: ReupEffectProfile = serde_json::from_value(c.input["profile"].clone())?;
    let mut warnings = voice_steps::read_warnings(c.state)?;
    let mut result = StepOutput::default();
    match OutputQualityChecker::new(&s.paths, &s.ffmpeg, &s.probe)
        .check(
            path,
            QaOptions {
                export: p.output.export.as_ref(),
                ..Default::default()
            },
            Some(c.progress),
            cancel,
        )
        .await
    {
        Ok(report) => {
            warnings.extend(report.problems());
            result.values.insert(
                "qaErrors".into(),
                usize::from(report.has_errors()).to_string(),
            );
            let file = path.with_extension("qa.json");
            match subtitles::atomic_write(&file, &serde_json::to_vec_pretty(&report)?) {
                Ok(()) => {
                    result
                        .values
                        .insert("qaReport".into(), file.to_string_lossy().into_owned());
                    result.files.push(file.to_string_lossy().into_owned());
                }
                Err(e) => warnings.push(format!("Không lưu được báo cáo kiểm tra thành phẩm: {e}")),
            }
        }
        Err(e) => {
            cancel.check()?;
            warnings.push(format!("Không kiểm tra được thành phẩm: {e}"));
        }
    }
    result.values.insert("warnings".into(), warnings.join("\n"));
    Ok(result)
}
fn required<'a>(state: &'a BTreeMap<String, String>, key: &str) -> AppResult<&'a str> {
    state
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| format!("Thiếu trạng thái Reup '{key}'.").into())
}
fn out<const N: usize>(values: [(&str, String); N], files: Vec<PathBuf>) -> StepOutput {
    StepOutput {
        values: values.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        files: files
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    }
}
