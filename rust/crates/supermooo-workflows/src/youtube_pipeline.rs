use crate::{
    script_library, subtitles,
    tts_studio::StudioCue,
    voice_steps,
    youtube::{YouTubeCreator, YouTubeRequest, YouTubeResult},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};
use supermooo_ai::tts::{cloud, routing, service::TtsService};
use supermooo_core::{
    AppResult,
    paths::AppPaths,
    pipelines::{PipelineDefinition, PipelineSnapshot, StepOutput},
};
use supermooo_data::{jobs::JobRepository, settings::SettingsStore};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    pipelines::{PipelineExecution, PipelineRunner, PipelineStep, StepContext, decode_options},
};
use supermooo_media::{
    concat::{self, ConcatOptions},
    encoder::EncoderProfile,
    export::ExportSettings,
    ffmpeg::{FfmpegRunner, Progress},
    probe::MediaProbe,
    quality::{OutputQualityChecker, QaOptions},
    slideshow::{self, SlideshowOptions},
};

const DEFINITION: &str = r#"{"id":"youtube_creator","title":"Video YouTube từ kịch bản","steps":[{"id":"script","kind":"script_read"},{"id":"tts","kind":"tts"},{"id":"dub","kind":"assemble_dub"},{"id":"slides","kind":"slideshow"},{"id":"introOutro","kind":"intro_outro","when":"introOutro"},{"id":"qa","kind":"quality_check","options":{"allowStill":true}}]}"#;

#[derive(Clone)]
struct Services {
    paths: AppPaths,
    tts: Arc<TtsService>,
    ffmpeg: Arc<FfmpegRunner>,
    probe: Arc<MediaProbe>,
    encoder: EncoderProfile,
}
struct Step {
    kind: &'static str,
    services: Services,
}
pub struct JobCheckpoint<'a> {
    pub job_id: &'a str,
    pub repository: JobRepository,
    pub settings: SettingsStore,
}
impl PipelineStep for Step {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn is_cloud_billed(&self, options: &Value) -> bool {
        self.kind == "tts"
            && options
                .as_object()
                .and_then(|o| o.iter().find(|(k, _)| k.eq_ignore_ascii_case("voiceId")))
                .and_then(|(_, v)| v.as_str())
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
                "script_read" => read_script(c, options, cancel).await,
                "tts" => voice_steps::synthesize(&s.tts, &s.ffmpeg, c, options, cancel).await,
                "assemble_dub" => {
                    voice_steps::assemble(&s.paths, &s.ffmpeg, c, options, cancel).await
                }
                "slideshow" => slides(s, c, options, cancel).await,
                "intro_outro" => intro_outro(s, c, options, cancel).await,
                "quality_check" => quality(s, c, options, cancel).await,
                _ => Err("Bước YouTube chưa được hỗ trợ.".into()),
            }
        })
    }
}
impl YouTubeCreator<'_> {
    pub async fn execute_checkpointed(
        &self,
        request: &YouTubeRequest,
        encoder: EncoderProfile,
        checkpoint: JobCheckpoint<'_>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<YouTubeResult> {
        let JobCheckpoint {
            job_id,
            repository,
            settings,
        } = checkpoint;
        if job_id.is_empty()
            || job_id.len() > 128
            || !job_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err("Mã tác vụ không hợp lệ.".into());
        }
        let services = Services {
            paths: self.paths.clone(),
            tts: self.tts.clone(),
            ffmpeg: self.ffmpeg.clone(),
            probe: self.probe.clone(),
            encoder,
        };
        let definition: PipelineDefinition = serde_json::from_str(DEFINITION)?;
        let steps = definition
            .steps
            .iter()
            .map(|d| Step {
                kind: match d.kind.as_str() {
                    "script_read" => "script_read",
                    "tts" => "tts",
                    "assemble_dub" => "assemble_dub",
                    "slideshow" => "slideshow",
                    "intro_outro" => "intro_outro",
                    _ => "quality_check",
                },
                services: services.clone(),
            })
            .map(|s| Arc::new(s) as Arc<dyn PipelineStep>)
            .collect();
        let input = json!({"script":request.text,"source":request.script_path,"slide":request.slide_path,"outputPath":std::path::absolute(&request.output_path)?,"introOutro":request.intro_path.is_some()||request.outro_path.is_some(),"stepOptions":{
            "tts":{"voiceId":request.voice_id,"language":request.language,"speed":request.speed},
            "slides":{"height":request.height,"kenBurns":request.ken_burns,"fade":request.fade,"waveform":request.waveform,"waveformColor":request.waveform_color,"export":request.export},
            "introOutro":{"introPath":request.intro_path,"outroPath":request.outro_path,"export":request.export},
            "qa":{"export":request.export}
        }});
        let snapshot = PipelineRunner::new(steps, repository, settings)?
            .run(
                PipelineExecution {
                    job_id: job_id.into(),
                    definition: Arc::new(definition),
                    input,
                    work_folder: self.paths.cache("jobs").join(job_id),
                    progress: progress.unwrap_or_else(|| Arc::new(|_, _| {})),
                },
                cancel,
            )
            .await?;
        result(&snapshot, self.probe, cancel).await
    }
}
#[derive(Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ReadOptions {
    max_chars: usize,
}
impl Default for ReadOptions {
    fn default() -> Self {
        Self { max_chars: 20_000 }
    }
}
async fn read_script(
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let o: ReadOptions = decode_options(options)?;
    if !(1..=200_000).contains(&o.max_chars) {
        return Err("Giới hạn kịch bản từ 1–200.000 ký tự.".into());
    }
    let (input, token) = (c.input.clone(), cancel.clone());
    let text = tokio::task::spawn_blocking(move || -> AppResult<String> {
        token.check()?;
        let text = match input
            .get("script")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty())
        {
            Some(text) => text.trim().to_owned(),
            None => script_library::read(
                Path::new(
                    input
                        .get("source")
                        .and_then(Value::as_str)
                        .ok_or("Thiếu kịch bản TXT/DOCX.")?,
                ),
                o.max_chars,
                &token,
            )?,
        };
        if text.is_empty() || text.encode_utf16().count() > o.max_chars {
            return Err(format!("Kịch bản phải có từ 1–{} ký tự.", o.max_chars).into());
        }
        Ok(text)
    })
    .await??;
    let target = c
        .input
        .get("outputPath")
        .and_then(Value::as_str)
        .ok_or("Thiếu đường dẫn xuất video.")?;
    Ok(output(
        [("script", text), ("outputTarget", target.into())],
        Vec::new(),
    ))
}
#[derive(Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SlideOptions {
    height: i32,
    ken_burns: bool,
    fade: bool,
    waveform: bool,
    waveform_color: String,
    fps: i32,
    export: Option<ExportSettings>,
}
impl Default for SlideOptions {
    fn default() -> Self {
        Self {
            height: 1080,
            ken_burns: true,
            fade: true,
            waveform: true,
            waveform_color: "#00FFCC".into(),
            fps: 30,
            export: None,
        }
    }
}
async fn slides(
    s: &Services,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let o: SlideOptions = decode_options(options)?;
    if !(360..=2160).contains(&o.height) || !(15..=60).contains(&o.fps) {
        return Err("Độ cao slide 360–2160; fps 15–60.".into());
    }
    let slide = match c.input.get("slide").and_then(Value::as_str) {
        Some(p) => std::path::absolute(p)?,
        None => {
            YouTubeCreator::new(&s.paths, &s.tts, &s.ffmpeg, &s.probe)
                .default_slide(cancel)
                .await?
        }
    };
    let final_path = PathBuf::from(required(c.state, "outputTarget")?);
    let target = if c.input.get("introOutro").and_then(Value::as_bool) == Some(true) {
        available_output(&c.work_folder.join("slides.mp4"))?
    } else {
        final_path.clone()
    };
    if target.exists() {
        return Err(format!(
            "File video đã tồn tại; kiểm tra thành phẩm trước khi chạy lại: {}",
            target.display()
        )
        .into());
    }
    let audio = PathBuf::from(required(c.state, "dubAudio")?);
    let warnings = slideshow::render(
        &s.paths,
        &s.ffmpeg,
        &s.probe,
        SlideshowOptions {
            encoder: s.encoder,
            slide: &slide,
            voiceover: &audio,
            subtitles: None,
            height: o.height,
            ken_burns: o.ken_burns,
            fade: o.fade,
            waveform: o.waveform,
            waveform_color: &o.waveform_color,
            intro: None,
            outro: None,
            fps: o.fps,
            export: o.export.as_ref(),
        },
        &target,
        Some(c.progress),
        cancel,
    )
    .await?;
    let mut all = voice_steps::read_warnings(c.state)?;
    all.extend(warnings);
    Ok(output(
        [
            ("video", target.to_string_lossy().into_owned()),
            ("finalPath", final_path.to_string_lossy().into_owned()),
            ("slide", slide.to_string_lossy().into_owned()),
            ("warnings", all.join("\n")),
        ],
        vec![target],
    ))
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct IntroOptions {
    intro_path: Option<PathBuf>,
    outro_path: Option<PathBuf>,
    export: Option<ExportSettings>,
}
async fn intro_outro(
    s: &Services,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let o: IntroOptions = decode_options(options)?;
    let main = PathBuf::from(required(c.state, "video")?);
    let final_path = PathBuf::from(required(c.state, "finalPath")?);
    if final_path.exists() {
        return Err(format!(
            "Thành phẩm đã tồn tại; kiểm tra trước khi nối lại: {}",
            final_path.display()
        )
        .into());
    }
    let files = [o.intro_path, Some(main.clone()), o.outro_path]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    if files.len() == 1 {
        copy_new(&main, &final_path, cancel).await?;
    } else {
        let info = s.probe.probe(&main, cancel).await?;
        let (width, height) = info.display_size();
        let fps = info.video.as_ref().map_or(30, |v| v.fps.round() as i32);
        concat::intro_outro(
            &s.ffmpeg,
            &s.probe,
            &files,
            &final_path,
            ConcatOptions {
                width,
                height,
                fps,
                encoder: s.encoder,
                preset: "faster",
                export: o.export.as_ref(),
                strip_metadata: false,
            },
            Some(c.progress),
            cancel,
        )
        .await?;
    }
    Ok(output(
        [("video", final_path.to_string_lossy().into_owned())],
        vec![final_path],
    ))
}
#[derive(Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct QualityOptions {
    allow_still: bool,
    expected_seconds: Option<f64>,
    min_seconds: Option<f64>,
    target_lufs: f64,
    export: Option<ExportSettings>,
}
impl Default for QualityOptions {
    fn default() -> Self {
        Self {
            allow_still: false,
            expected_seconds: None,
            min_seconds: None,
            target_lufs: -14.0,
            export: None,
        }
    }
}
async fn quality(
    s: &Services,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let o: QualityOptions = decode_options(options)?;
    let video = PathBuf::from(required(c.state, "video")?);
    let mut warnings = voice_steps::read_warnings(c.state)?;
    let mut values = std::collections::BTreeMap::new();
    let mut files = Vec::new();
    match OutputQualityChecker::new(&s.paths, &s.ffmpeg, &s.probe)
        .check(
            &video,
            QaOptions {
                expected_seconds: o.expected_seconds,
                min_seconds: o.min_seconds,
                export: o.export.as_ref(),
                allow_still: o.allow_still,
                target_lufs: o.target_lufs,
            },
            Some(c.progress),
            cancel,
        )
        .await
    {
        Ok(report) => {
            values.insert(
                "qaErrors".into(),
                usize::from(report.has_errors()).to_string(),
            );
            warnings.extend(report.problems());
            let file = video.with_extension("qa.json");
            match serde_json::to_vec_pretty(&report)
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)
                .and_then(|bytes| subtitles::atomic_write(&file, &bytes))
            {
                Ok(()) => {
                    values.insert("qaReport".into(), file.to_string_lossy().into_owned());
                    files.push(file.to_string_lossy().into_owned());
                }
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
    values.insert("warnings".into(), warnings.join("\n"));
    Ok(StepOutput { values, files })
}
async fn result(
    snapshot: &PipelineSnapshot,
    probe: &MediaProbe,
    cancel: &Cancellation,
) -> AppResult<YouTubeResult> {
    let state = &snapshot.state;
    let path = PathBuf::from(required(state, "video")?);
    let duration_seconds = probe.probe(&path, cancel).await?.duration_seconds;
    let cues = if let Some(file) = state.get("cuesFile") {
        let file = PathBuf::from(file);
        tokio::task::spawn_blocking(move || -> AppResult<Vec<StudioCue>> {
            Ok(subtitles::read(&file)?
                .into_iter()
                .map(|c| StudioCue {
                    start: c.start,
                    end: c.end,
                    text: c.text,
                    ends_paragraph: false,
                    pause_after: None,
                })
                .collect())
        })
        .await??
    } else {
        Vec::new()
    };
    Ok(YouTubeResult {
        path,
        duration_seconds,
        slide_path: PathBuf::from(required(state, "slide")?),
        provider: required(state, "ttsProvider")?.into(),
        voice_id: required(state, "ttsRoutedVoice")?.into(),
        block_count: required(state, "ttsCount")?.parse()?,
        cues,
        qa_report: state.get("qaReport").map(PathBuf::from),
        qa_errors: state
            .get("qaErrors")
            .map(|v| v.parse())
            .transpose()?
            .unwrap_or(0),
        exported_audio: state.get("exportedDub").map(PathBuf::from),
        warnings: voice_steps::read_warnings(state)?,
    })
}
fn required<'a>(
    state: &'a supermooo_core::pipelines::PipelineState,
    key: &str,
) -> AppResult<&'a str> {
    state
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| format!("Thiếu trạng thái pipeline '{key}'.").into())
}
fn output<const N: usize>(values: [(&str, String); N], files: Vec<PathBuf>) -> StepOutput {
    StepOutput {
        values: values.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        files: files
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    }
}
pub(crate) async fn copy_new(source: &Path, target: &Path, cancel: &Cancellation) -> AppResult<()> {
    cancel.check()?;
    if target.exists() {
        return Err(format!("File đã tồn tại: {}", target.display()).into());
    }
    tokio::fs::create_dir_all(target.parent().ok_or("Thiếu thư mục xuất.")?).await?;
    let temporary =
        target.with_extension(format!("{}.partial", supermooo_core::platform::new_id()?));
    let result=async {
        let mut source = tokio::fs::File::open(source).await?;
        let mut file = tokio::fs::OpenOptions::new().write(true).create_new(true).open(&temporary).await?;
        tokio::select! {result=tokio::io::copy(&mut source,&mut file)=>{result?;},_=cancel.cancelled()=>{cancel.check()?;}}
        file.sync_all().await?;drop(file);cancel.check()?;
        supermooo_core::platform::publish_new(&temporary,target)?;
        Ok::<_,Box<dyn std::error::Error+Send+Sync>>(())
    }.await;
    supermooo_ai::tts::native::cleanup(&temporary).await;
    result
}
pub fn available_output(path: &Path) -> AppResult<PathBuf> {
    let available = |p: &Path| {
        !p.exists()
            && !p.with_extension("qa.json").exists()
            && !supermooo_media::ffmpeg::partial_path(p).exists()
    };
    if available(path) {
        return Ok(path.to_owned());
    }
    let parent = path.parent().ok_or("Thiếu thư mục xuất.")?;
    let stem = path
        .file_stem()
        .ok_or("Thiếu tên file xuất.")?
        .to_string_lossy();
    let extension = path
        .extension()
        .ok_or("Thiếu định dạng file xuất.")?
        .to_string_lossy();
    for number in 1..=10000 {
        let candidate = parent.join(format!("{stem}_{number}.{extension}"));
        if available(&candidate) {
            return Ok(candidate);
        }
    }
    Err("Không tìm được tên file xuất trống sau 10.000 lần.".into())
}
