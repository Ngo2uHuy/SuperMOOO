use crate::{
    review::{self, ReviewOptions, ReviewRequest, ReviewResult},
    speech_quality,
    storyboard::{self, ReviewScene, StoryWindow},
    subtitles, voice_steps, youtube, youtube_pipeline,
};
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
    asr::{AsrOptions, AsrProvider, AsrService},
    llm::LlmRegistry,
    translation::{TranslateOptions, TranslatorRouter},
    tts::{cloud, routing, service::TtsService},
};
use supermooo_core::{
    AppResult,
    paths::AppPaths,
    pipelines::{PipelineDefinition, StepDefinition, StepOutput},
    platform,
};
use supermooo_data::{jobs::JobRepository, settings::SettingsStore};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    pipelines::{
        PipelineExecution, PipelineRunner, PipelineStep, StepContext, bind_options, decode_options,
    },
};
use supermooo_media::{
    download::{DownloadRequest, YtDlpDownloader},
    encoder::EncoderProfile,
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    overlay::TemporaryDirectory,
    probe::MediaProbe,
    project::{self, CaptionStyle, ExportMode, ProjectRenderer, RenderClip, RenderProject},
    quality::{OutputQualityChecker, QaOptions},
    tools::format_number,
};

pub struct ReviewServices {
    pub paths: AppPaths,
    pub ffmpeg: Arc<FfmpegRunner>,
    pub probe: Arc<MediaProbe>,
    pub tts: Arc<TtsService>,
    pub llm: Arc<LlmRegistry>,
    pub asr: AsrService,
    pub translator: Arc<TranslatorRouter>,
    pub downloader: Arc<YtDlpDownloader>,
    pub qa_speech: bool,
    pub download_root: PathBuf,
    pub encoder: EncoderProfile,
    pub delivery: Arc<dyn PipelineStep>,
}
struct Step {
    kind: &'static str,
    services: Arc<ReviewServices>,
    manual: bool,
}
impl PipelineStep for Step {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn is_cloud_billed(&self, options: &Value) -> bool {
        let text = |key| {
            options
                .as_object()
                .and_then(|o| o.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)))
                .and_then(|(_, v)| v.as_str())
        };
        match self.kind {
            "asr" => text("provider")
                .is_some_and(|id| AsrProvider::parse(id).is_ok_and(AsrProvider::is_cloud)),
            "storyboard" => {
                !self.manual
                    && options
                        .as_object()
                        .and_then(|o| o.iter().find(|(k, _)| k.eq_ignore_ascii_case("ai")))
                        .and_then(|(_, v)| v.as_bool())
                        == Some(true)
            }
            "translate" => !matches!(text("backend"), Some("local-mt" | "google-free")),
            "narration" => [text("voiceId"), text("dialogVoiceId")]
                .into_iter()
                .flatten()
                .filter_map(routing::provider_for)
                .any(cloud::is_cloud),
            _ => false,
        }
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
                "download" => download(s, c, options, cancel).await,
                "probe" => probe(s, c, cancel).await,
                "segment_source" => segment(s, c, options, cancel).await,
                "extract_audio" => extract(s, c, options, cancel).await,
                "asr" => asr(s, c, options, cancel).await,
                "translate" => translate(s, c, options, cancel).await,
                "storyboard" => story(s, c, options, cancel).await,
                "narration" => narration(s, c, options, cancel).await,
                "render_project" => render(s, c, options, cancel).await,
                "quality_check" => quality(s, c, options, cancel).await,
                _ => Err("Bước review chưa được hỗ trợ.".into()),
            }
        })
    }
}
pub async fn run(
    services: ReviewServices,
    repository: JobRepository,
    settings: SettingsStore,
    job_id: &str,
    request: &ReviewRequest,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<ReviewResult> {
    if job_id.is_empty()
        || job_id.len() > 128
        || !job_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("Mã tác vụ không hợp lệ.".into());
    }
    request.options.validate()?;
    let mut definition: PipelineDefinition =
        serde_json::from_str(if request.options.mode == "summary" {
            include_str!("../../../../src/SuperMOOO.Workflows/Definitions/summary.json")
        } else {
            include_str!("../../../../src/SuperMOOO.Workflows/Definitions/review.json")
        })?;
    let summary_qa = services.qa_speech && request.options.mode == "summary";
    let after_qa = summary_qa && request.options.delivery.is_some();
    if summary_qa {
        // Giữ chỉ mục checkpoint tóm tắt đã lưu khi bổ sung bước kiểm tra.
        definition.steps.push(StepDefinition {
            id: "qa".into(),
            kind: "quality_check".into(),
            when: None,
            options: Value::Null,
        });
    }
    if after_qa {
        definition
            .steps
            .iter_mut()
            .find(|step| step.id == "deliver")
            .ok_or("Pipeline thiếu bước xếp lịch.")?
            .when = Some("deliverBeforeQa".into());
        definition.steps.push(StepDefinition {
            id: "deliverChecked".into(),
            kind: "deliver".into(),
            when: Some("deliver".into()),
            options: Value::Null,
        });
    }
    let services = Arc::new(services);
    let mut steps: Vec<_> = [
        "download",
        "probe",
        "segment_source",
        "extract_audio",
        "asr",
        "translate",
        "storyboard",
        "narration",
        "render_project",
        "quality_check",
    ]
    .into_iter()
    .map(|kind| {
        Arc::new(Step {
            kind,
            services: services.clone(),
            manual: request.scenes.is_some(),
        }) as Arc<dyn PipelineStep>
    })
    .collect();
    steps.push(services.delivery.clone());
    let o = &request.options;
    let transcribe = request.scenes.is_none() && o.segment_seconds == 0.0;
    let mut input = json!({"source":request.source,"name":request.name,"outputDir":o.output_folder,"scenes":request.scenes,"srtPath":o.srt_path,"download":is_url(&request.source),"transcribe":transcribe,"segment":request.scenes.is_none()&&o.segment_seconds>0.0,"translate":transcribe&&o.translate,"narrate":o.narration,"deliver":o.delivery.is_some(),"stepOptions":{
        "segment":{"seconds":if o.segment_seconds>0.0{o.segment_seconds}else{60.0}},
        "asr":{"language":o.source_language,"wordTimestamps":false},
        "translate":{"sourceLanguage":o.source_language,"targetLanguage":o.language,"backend":o.translation_backend},
        "storyboard":{"mode":o.mode,"targetSeconds":o.target_seconds,"ai":o.ai,"style":o.style,"language":o.language,"narration":o.narration,"providerId":o.provider_id,"model":o.model,"lessons":o.lessons},
        "narration":{"voiceId":o.voice_id,"dialogVoiceId":o.dialog_voice_id,"language":o.language,"speed":o.speed},
        "render":{"aspect":o.aspect,"fit":o.fit,"height":o.height,"fps":o.fps,"export":o.export,"fade":o.fade,"captions":o.captions,"captionColor":o.caption_color,"cardCaptions":o.card_captions,"volume":o.volume,"musicPath":o.music_path,"musicVolume":o.music_volume,"exportMode":o.export_mode,"thumbnail":o.thumbnail},
        "deliver":o.delivery
    }});
    if after_qa {
        input["stepOptions"]["deliverChecked"] = input["stepOptions"]["deliver"].clone();
    }
    if transcribe && o.srt_path.is_none() {
        let step = definition
            .steps
            .iter()
            .find(|step| step.id == "asr")
            .ok_or("Pipeline thiếu bước nhận diện.")?;
        if let Some(provider) = &o.asr_provider {
            input["stepOptions"]["asr"]["provider"] = provider.clone().into();
        }
        if !o.asr_model.trim().is_empty() {
            input["stepOptions"]["asr"]["model"] = o.asr_model.clone().into();
        }
        let current = settings.clone();
        let service = services.clone();
        let bound = bind_options(
            step,
            &tokio::task::spawn_blocking(move || current.get("pipeline.defaults")).await??,
            &input,
        )?;
        let resolved = tokio::task::spawn_blocking(move || -> AppResult<_> {
            let mut resolved: ReviewAsrOptions = decode_options(bound)?;
            service.asr.configure(&mut resolved.options)?;
            Ok(resolved)
        })
        .await??;
        input["stepOptions"]["asr"] = serde_json::to_value(resolved)?;
    }
    let snapshot = PipelineRunner::new(steps, repository, settings)?
        .run(
            PipelineExecution {
                job_id: job_id.into(),
                definition: Arc::new(definition),
                input,
                work_folder: services.paths.cache("jobs").join(job_id),
                progress: progress.unwrap_or_else(|| Arc::new(|_, _| {})),
            },
            cancel,
        )
        .await?;
    let state = snapshot.state;
    let files = required(&state, "videos")?
        .lines()
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    let path = files
        .first()
        .ok_or("Pipeline không có video thành phẩm.")?
        .clone();
    let mut seconds = 0.0;
    for file in &files {
        seconds += services.probe.probe(file, cancel).await?.duration_seconds;
    }
    let scenes = read_scenes(required(&state, "scenesFile")?).await?;
    let qa_reports = state
        .get("qaReport")
        .map(|s| s.lines().map(PathBuf::from).collect())
        .unwrap_or_default();
    let mut files = files;
    if let Some(cover) = state.get("thumbnail") {
        files.push(cover.into());
    }
    Ok(ReviewResult {
        path,
        files,
        duration_seconds: seconds,
        scenes,
        qa_reports,
        publication_ids: state
            .get("publicationIds")
            .map(|ids| serde_json::from_str(ids))
            .transpose()?
            .unwrap_or_default(),
        warnings: voice_steps::read_warnings(&state)?,
        source_path: required(&state, "source")?.into(),
        source_url: state.get("sourceUrl").cloned(),
    })
}
pub fn is_url(source: &str) -> bool {
    source.starts_with("https://") || source.starts_with("http://")
}
pub fn validate_request(request: &ReviewRequest) -> AppResult<()> {
    request.options.validate_inputs()?;
    if request.source.trim().is_empty()
        || (!is_url(&request.source) && !Path::new(&request.source).is_file())
    {
        return Err("Chọn video phim hoặc nhập liên kết http(s).".into());
    }
    if let Some(scenes) = &request.scenes {
        review::validate_scenes(scenes, f64::MAX)?;
    }
    Ok(())
}
async fn download(
    s: &ReviewServices,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let mut o: DownloadRequest = decode_options(options)?;
    o.url = input_str(c.input, "source")?.into();
    if !is_url(&o.url) {
        return Err("Bước tải chỉ nhận liên kết http(s).".into());
    }
    if o.output_folder.as_os_str().is_empty() {
        o.output_folder = s.download_root.clone();
    }
    let result = s.downloader.download(o, Some(c.progress), cancel).await?;
    Ok(out(
        [
            ("source", result.file_path.to_string_lossy().into_owned()),
            ("sourceUrl", input_str(c.input, "source")?.into()),
            ("sourceTitle", result.info.title.unwrap_or_default()),
            ("sourceUploader", result.info.author.unwrap_or_default()),
        ],
        vec![result.file_path],
    ))
}
async fn probe(
    s: &ReviewServices,
    c: StepContext<'_>,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let source = c
        .state
        .get("source")
        .map(String::as_str)
        .unwrap_or(input_str(c.input, "source")?);
    let source = std::path::absolute(source)?;
    let info = s.probe.probe(&source, cancel).await?;
    if info.video.is_none() || !info.duration_seconds.is_finite() || info.duration_seconds <= 0.08 {
        return Err("Phim không có video hoặc thời lượng hợp lệ.".into());
    }
    if let Some(given) = c.input.get("scenes").filter(|v| !v.is_null()) {
        let scenes: Vec<ReviewScene> = serde_json::from_value(given.clone())?;
        review::validate_scenes(&scenes, info.duration_seconds)?;
    }
    let mut result = out(
        [
            ("source", source.to_string_lossy().into_owned()),
            ("duration", info.duration_seconds.to_string()),
            ("outputDir", input_str(c.input, "outputDir")?.into()),
            (
                "hasAudio",
                if info.audio.is_some() {
                    "True"
                } else {
                    "False"
                }
                .into(),
            ),
        ],
        Vec::new(),
    );
    if let Some(path) = c.input.get("srtPath").and_then(Value::as_str) {
        let file = PathBuf::from(path);
        let entries = tokio::task::spawn_blocking(move || subtitles::read(&file)).await??;
        subtitles::validate(&entries, Some(info.duration_seconds))?;
        let file = c.work_folder.join("segments.provided.json");
        subtitles::write_json(&file, &entries)?;
        result.values.insert(
            "providedSegmentsFile".into(),
            file.to_string_lossy().into_owned(),
        );
        result.files.push(file.to_string_lossy().into_owned());
    }
    Ok(result)
}
#[derive(Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SegmentOptions {
    seconds: f64,
}
impl Default for SegmentOptions {
    fn default() -> Self {
        Self { seconds: 60.0 }
    }
}
async fn segment(
    s: &ReviewServices,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let o: SegmentOptions = decode_options(options)?;
    let info = s
        .probe
        .probe(Path::new(required(c.state, "source")?), cancel)
        .await?;
    let clips = project::segment_source(&info, o.seconds)?;
    let file = c.work_folder.join("clips.json");
    subtitles::atomic_write(&file, &serde_json::to_vec(&clips)?)?;
    Ok(out(
        [("clipsFile", file.to_string_lossy().into_owned())],
        vec![file],
    ))
}
#[derive(Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ExtractOptions {
    sample_rate: u32,
    mono: bool,
}
impl Default for ExtractOptions {
    fn default() -> Self {
        Self {
            sample_rate: 16000,
            mono: true,
        }
    }
}
async fn extract(
    s: &ReviewServices,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let o: ExtractOptions = decode_options(options)?;
    if !(8000..=96000).contains(&o.sample_rate) {
        return Err("Tần số WAV từ 8.000 đến 96.000 Hz.".into());
    }
    let duration = required(c.state, "duration")?.parse::<f64>()?;
    let mut args = if required(c.state, "hasAudio")? == "True" {
        let mut a = vec![
            "-i".into(),
            required(c.state, "source")?.into(),
            "-vn".into(),
            "-map".into(),
            "0:a:0".into(),
        ];
        if o.mono {
            a.extend(["-ac".into(), "1".into()]);
        }
        a.extend(["-ar".into(), o.sample_rate.to_string().into()]);
        a
    } else if c.state.contains_key("providedSegmentsFile") {
        vec![
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!("anullsrc=r={}:cl=mono", o.sample_rate).into(),
            "-t".into(),
            format_number(duration, 3).into(),
        ]
    } else {
        return Err("Phim không có âm thanh; nạp SRT để tiếp tục.".into());
    };
    args.extend(["-c:a".into(), "pcm_s16le".into()]);
    let file = c.work_folder.join("audio.wav");
    s.ffmpeg
        .run(
            FfmpegJob::new(
                args,
                Some(file.clone()),
                Some(duration),
                "Tách âm thanh phim",
            ),
            Some(c.progress),
            cancel,
        )
        .await?;
    Ok(out(
        [("audio", file.to_string_lossy().into_owned())],
        vec![file],
    ))
}
#[derive(Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ReviewAsrOptions {
    #[serde(flatten)]
    options: AsrOptions,
    reuse_cache: bool,
}
impl Default for ReviewAsrOptions {
    fn default() -> Self {
        Self {
            options: AsrOptions::default(),
            reuse_cache: true,
        }
    }
}
async fn asr(
    s: &ReviewServices,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let configured: ReviewAsrOptions = decode_options(options)?;
    let reuse = configured.reuse_cache;
    let o = configured.options;
    let duration = required(c.state, "duration")?.parse::<f64>()?;
    let file = c.work_folder.join("segments.json");
    let mut source_language = None;
    let mut cached = false;
    let entries = if let Some(path) = c.state.get("providedSegmentsFile") {
        let path = PathBuf::from(path);
        tokio::task::spawn_blocking(move || subtitles::read(&path)).await??
    } else {
        let source = PathBuf::from(required(c.state, "source")?);
        let meta = tokio::fs::metadata(&source).await?;
        let modified = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let key = platform::sha256(
            format!(
                "{}|{}|{modified}|{}",
                source.display(),
                meta.len(),
                serde_json::to_string(&o)?
            )
            .as_bytes(),
        )?;
        let cache = s.paths.cache("asr").join(format!("review_{key}.json"));
        let previous = if reuse && cache.is_file() {
            let p = cache.clone();
            tokio::task::spawn_blocking(move || subtitles::read(&p))
                .await?
                .ok()
                .filter(|entries| {
                    !entries.is_empty() && subtitles::validate(entries, Some(duration)).is_ok()
                })
        } else {
            None
        };
        if let Some(entries) = previous {
            cached = true;
            entries
        } else {
            let transcript = s
                .asr
                .transcribe(
                    Path::new(required(c.state, "audio")?),
                    &o,
                    Some(c.progress),
                    cancel,
                )
                .await?;
            source_language = Some(transcript.language.clone());
            let entries = subtitles::from_transcript(&transcript)
                .into_iter()
                .filter(|e| e.end > e.start && !e.text.is_empty())
                .collect::<Vec<_>>();
            if entries.is_empty() {
                return Err("Không nhận diện được lời thoại nào trong file này.".into());
            }
            subtitles::validate(&entries, Some(duration))?;
            if reuse {
                subtitles::write_json(&cache, &entries)?;
            }
            entries
        }
    };
    subtitles::validate(&entries, Some(duration))?;
    subtitles::write_json(&file, &entries)?;
    let mut result = out(
        [("segmentsFile", file.to_string_lossy().into_owned())],
        vec![file],
    );
    if cached {
        result.values.insert("asrCached".into(), "true".into());
    }
    if let Some(language) = source_language {
        result.values.insert("sourceLanguage".into(), language);
    }
    Ok(result)
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct TranslationOptions {
    #[serde(flatten)]
    options: TranslateOptions,
    backend: Option<String>,
}
async fn translate(
    s: &ReviewServices,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let o: TranslationOptions = decode_options(options)?;
    let file = PathBuf::from(required(c.state, "segmentsFile")?);
    let entries = tokio::task::spawn_blocking(move || subtitles::read(&file)).await??;
    let backend = s.translator.resolve(o.backend.as_deref(), cancel).await?;
    let translated = subtitles::translate_pending_routed(
        &s.translator,
        backend,
        &entries,
        &o.options,
        Some(c.progress),
        cancel,
    )
    .await?;
    let file = c.work_folder.join("segments.translated.json");
    subtitles::write_json(&file, &translated)?;
    Ok(out(
        [("segmentsFile", file.to_string_lossy().into_owned())],
        vec![file],
    ))
}
async fn story(
    s: &ReviewServices,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let o: ReviewOptions = decode_options(options)?;
    let duration = required(c.state, "duration")?.parse::<f64>()?;
    let (scenes, method) = if let Some(given) = c.input.get("scenes").filter(|v| !v.is_null()) {
        (
            serde_json::from_value::<Vec<ReviewScene>>(given.clone())?,
            "manual".into(),
        )
    } else {
        let windows = if let Some(path) = c.state.get("clipsFile") {
            let clips: Vec<RenderClip> = serde_json::from_slice(&tokio::fs::read(path).await?)?;
            clips
                .into_iter()
                .map(|c| StoryWindow {
                    start: c.start,
                    end: c.end,
                    text: String::new(),
                })
                .collect()
        } else {
            let path = PathBuf::from(required(c.state, "segmentsFile")?);
            let entries = tokio::task::spawn_blocking(move || subtitles::read(&path)).await??;
            storyboard::windows(&entries, duration)?
        };
        let result = storyboard::build(&s.llm, &windows, &o.storyboard(), cancel).await?;
        let scenes = result
            .scenes
            .into_iter()
            .map(|mut scene| {
                scene.narration = if !o.narration {
                    String::new()
                } else if !scene.narration.is_empty() {
                    scene.narration
                } else if o.ai {
                    String::new()
                } else {
                    storyboard::take_utf16(&scene.caption, 2000)
                };
                scene
            })
            .collect();
        (scenes, result.method)
    };
    review::validate_scenes(&scenes, duration)?;
    let file = c.work_folder.join("scenes.json");
    subtitles::atomic_write(&file, &serde_json::to_vec(&scenes)?)?;
    Ok(out(
        [
            ("scenesFile", file.to_string_lossy().into_owned()),
            ("storyboardMethod", method),
        ],
        vec![file],
    ))
}
async fn narration(
    s: &ReviewServices,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let o: ReviewOptions = decode_options(options)?;
    let scenes = read_scenes(required(c.state, "scenesFile")?).await?;
    let files = review::narrate(
        &s.tts,
        &s.ffmpeg,
        &scenes,
        &o,
        c.work_folder,
        Some(c.progress),
        cancel,
    )
    .await?;
    let file = c.work_folder.join("narration.json");
    let mut outputs = files.into_iter().flatten().collect::<Vec<_>>();
    outputs.push(file.clone());
    Ok(out(
        [("narrationFile", file.to_string_lossy().into_owned())],
        outputs,
    ))
}
async fn render(
    s: &ReviewServices,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let o: ReviewOptions = decode_options(options)?;
    let scenes = read_scenes(required(c.state, "scenesFile")?).await?;
    let narration: Vec<Option<PathBuf>> = match c.state.get("narrationFile") {
        Some(path) => serde_json::from_slice(&tokio::fs::read(path).await?)?,
        None => Vec::new(),
    };
    let source = PathBuf::from(required(c.state, "source")?);
    let name = youtube::safe_name(input_str(c.input, "name")?, 0);
    let dir = PathBuf::from(required(c.state, "outputDir")?);
    let target = if o.export_mode == ExportMode::Individual {
        available_folder(&dir.join(format!("{name}_parts")))?
    } else {
        youtube_pipeline::available_output(&dir.join(format!("{name}_review.mp4")))?
    };
    let project = RenderProject {
        name,
        clips: scenes
            .iter()
            .map(|scene| RenderClip {
                path: source.clone(),
                start: scene.start,
                end: scene.end,
                caption: if !scene.narration.is_empty() {
                    scene.narration.clone()
                } else {
                    scene.caption.clone()
                },
                narration: scene.narration.clone(),
                volume: o.volume,
                ..Default::default()
            })
            .collect(),
        aspect: o.aspect,
        fit: o.fit,
        height: o.height,
        fps: o.fps,
        fade_seconds: o.fade,
        captions: o.captions,
        music_path: o.music_path,
        music_volume: o.music_volume,
        export_mode: o.export_mode,
        export: o.export,
        ..Default::default()
    };
    let style = CaptionStyle {
        font_size: (o.height / 27).max(16),
        color: o.caption_color,
        card: o.card_captions,
    };
    let result = ProjectRenderer::new(&s.paths, &s.ffmpeg, &s.probe, s.encoder)
        .render(
            &project,
            &target,
            &narration,
            Some(&style),
            Some(c.progress),
            cancel,
        )
        .await?;
    let mut output = out(
        [
            ("video", result.files[0].to_string_lossy().into_owned()),
            (
                "videos",
                result
                    .files
                    .iter()
                    .map(|p| p.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            ("scenes", scenes.len().to_string()),
        ],
        result.files.clone(),
    );
    if o.thumbnail && o.export_mode != ExportMode::Individual {
        let video = &result.files[0];
        let cover = video.with_extension("jpg");
        let info = s.probe.probe(video, cancel).await?;
        let title = input_str(c.input, "name")?;
        let opening = scenes
            .iter()
            .map(|s| {
                if s.narration.is_empty() {
                    &s.caption
                } else {
                    &s.narration
                }
            })
            .find(|t| !t.is_empty())
            .map_or("", String::as_str);
        let text = format!("{} {}", short(title), short(opening));
        let text_file = c.work_folder.join("cover.txt");
        tokio::fs::write(&text_file, text.trim()).await?;
        let mut job=FfmpegJob::new(vec!["-ss".into(),format_number(1.0_f64.min(info.duration_seconds/4.0),3).into(),"-i".into(),video.as_os_str().to_owned(),"-vf".into(),format!("drawtext=font=Arial:textfile=cover.txt:expansion=none:fontsize={}:fontcolor=white:borderw=3:bordercolor=black:x=(w-tw)/2:y=h*0.1:box=1:boxcolor=black@0.35:boxborderw=16",info.video.as_ref().map_or(60,|v|(v.height/12).max(16))).into(),"-frames:v".into(),"1".into(),"-threads:v".into(),"1".into()],Some(cover.clone()),None,"Ảnh bìa review");
        job.light = true;
        job.replace_existing = false;
        job.working_directory = Some(c.work_folder.to_owned());
        match s.ffmpeg.run(job, None, cancel).await {
            Ok(_) => {
                output
                    .values
                    .insert("thumbnail".into(), cover.to_string_lossy().into_owned());
                output.files.push(cover.to_string_lossy().into_owned());
            }
            Err(error) => {
                cancel.check()?;
                let mut warnings = voice_steps::read_warnings(c.state)?;
                warnings.push(format!("Không tạo được ảnh bìa: {error}"));
                output.values.insert("warnings".into(), warnings.join("\n"));
            }
        }
    }
    Ok(output)
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct QualityOptions {
    speech: Option<bool>,
    allow_still: bool,
}
async fn quality(
    s: &ReviewServices,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let options: QualityOptions = decode_options(options)?;
    let export = c
        .input
        .get("stepOptions")
        .and_then(|v| v.get("render"))
        .and_then(|v| v.get("export"))
        .filter(|v| !v.is_null())
        .map(|v| serde_json::from_value::<supermooo_media::export::ExportSettings>(v.clone()))
        .transpose()?;
    let mut warnings = voice_steps::read_warnings(c.state)?;
    let mut reports = Vec::new();
    let mut errors = 0;
    let videos = required(c.state, "videos")?
        .lines()
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    let speech = if s.qa_speech && c.state.contains_key("narrationFile") {
        let scenes = read_scenes(required(c.state, "scenesFile")?).await?;
        let mut start = 0.0;
        let expected = scenes
            .iter()
            .map(|scene| {
                let mut lines = Vec::new();
                for text in [&scene.narration, &scene.dialog] {
                    if !text.trim().is_empty() {
                        lines.push((start, supermooo_ai::tts::tags::strip(text)?));
                    }
                }
                start += scene.end - scene.start;
                Ok(lines)
            })
            .collect::<AppResult<Vec<_>>>()?;
        if videos.len() > 1 && videos.len() == expected.len() {
            expected
        } else {
            vec![expected.into_iter().flatten().collect()]
        }
    } else {
        Vec::new()
    };
    let language = c.input["stepOptions"]["narration"]["language"]
        .as_str()
        .unwrap_or("auto");
    for (i, video) in videos.iter().enumerate() {
        let progress = c.progress.clone();
        let count = videos.len();
        let progress: Progress =
            Arc::new(move |f, m| progress((i as f64 + f.clamp(0.0, 1.0)) / count as f64, m));
        match OutputQualityChecker::new(&s.paths, &s.ffmpeg, &s.probe)
            .check(
                video,
                QaOptions {
                    export: export.as_ref(),
                    allow_still: options.allow_still,
                    ..Default::default()
                },
                Some(progress.clone()),
                cancel,
            )
            .await
        {
            Ok(mut report) => {
                if let Some(expected) = speech.get(i)
                    && !expected.is_empty()
                {
                    let comparison = async {
                        let temp = TemporaryDirectory::new(&s.paths, "aivs-review-speech-qa")?;
                        speech_quality::SpeechQuality {
                            ffmpeg: &s.ffmpeg,
                            asr: &s.asr,
                            language,
                            temp: temp.path(),
                        }
                        .compare(&mut report, expected, progress, cancel)
                        .await
                    }
                    .await;
                    if let Err(error) = comparison {
                        cancel.check()?;
                        speech_quality::warn(&mut report, &error.to_string());
                    }
                }
                errors += usize::from(report.has_errors());
                warnings.extend(report.problems());
                let path = video.with_extension("qa.json");
                match subtitles::atomic_write(&path, &serde_json::to_vec_pretty(&report)?) {
                    Ok(()) => reports.push(path),
                    Err(error) => warnings.push(format!(
                        "Không lưu được báo cáo kiểm tra thành phẩm: {error}"
                    )),
                }
            }
            Err(error) => {
                cancel.check()?;
                warnings.push(format!(
                    "Không kiểm tra được thành phẩm {}: {error}",
                    video.display()
                ));
            }
        }
    }
    Ok(out(
        [
            (
                "qaReport",
                reports
                    .iter()
                    .map(|p| p.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            ("warnings", warnings.join("\n")),
            ("qaErrors", errors.to_string()),
        ],
        reports,
    ))
}
fn short(text: &str) -> String {
    text.split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}
fn available_folder(path: &Path) -> AppResult<PathBuf> {
    if !path.exists() {
        return Ok(path.into());
    }
    let parent = path.parent().ok_or("Thiếu thư mục xuất.")?;
    let name = path
        .file_name()
        .ok_or("Thiếu tên thư mục xuất.")?
        .to_string_lossy();
    for i in 1..=10000 {
        let candidate = parent.join(format!("{name}_{i}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err("Không tìm được tên thư mục xuất trống.".into())
}
async fn read_scenes(path: &str) -> AppResult<Vec<ReviewScene>> {
    Ok(serde_json::from_slice(&tokio::fs::read(path).await?)?)
}
fn required<'a>(state: &'a BTreeMap<String, String>, key: &str) -> AppResult<&'a str> {
    state
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| format!("Thiếu trạng thái pipeline '{key}'.").into())
}
fn input_str<'a>(input: &'a Value, key: &str) -> AppResult<&'a str> {
    input
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("Thiếu đầu vào '{key}'.").into())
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
