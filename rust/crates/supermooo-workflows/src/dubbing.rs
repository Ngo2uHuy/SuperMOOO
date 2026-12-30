use super::tts_studio::{scaled, synthesize_with_retry};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_ai::tts::{
    native::{TtsRequest, cleanup},
    service::TtsService,
    tags,
};
use supermooo_ai::{asr::AsrOptions, audio::AudioCleanup};
use supermooo_core::{AppResult, languages, paths::AppPaths, platform};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    audio::{self, AudioMixer, MixRequest},
    concat::audio_normalization,
    dub::{self, DubSegment},
    encoder::EncoderProfile,
    export::{ExportPlan, ExportSettings, even, fit_graph_as},
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    overlay::{MaskBox, MaskFilter, MaskRegion, PercentBox, TemporaryDirectory},
    probe::{MediaInfo, MediaProbe},
    reup::{CanvasOptions, dimensions},
    stage::protect_output,
    subtitles::{AssOptions, Cue, Document, Style, Word, ass},
    tempo::{self, TempoAction, TempoOptions, TempoPlan},
    tools::{MaskOptions, MediaTools, format_number},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DubbingRequest {
    pub source_path: PathBuf,
    pub subtitle_path: PathBuf,
    pub use_asr: bool,
    pub asr_provider: Option<String>,
    pub asr_model: String,
    pub source_language: String,
    pub voice_id: String,
    pub language: Option<String>,
    pub output_path: PathBuf,
    pub speed: f64,
    pub mute_original: bool,
    pub original_volume: f64,
    pub voice_volume: f64,
    pub smart_ducking: bool,
    pub auto_fit: bool,
    pub tempo: TempoOptions,
    pub skip_failed_sentences: bool,
    pub overwrite: bool,
    pub translate: bool,
    pub translation_backend: Option<String>,
    pub translation_context: Option<String>,
    pub separate_vocals: bool,
    pub separation_quality: String,
    pub bgm_path: Option<PathBuf>,
    pub bgm_volume: f64,
    pub burn_subtitles: bool,
    pub subtitles_only: bool,
    pub use_edited_subtitles: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mask: Option<MaskOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_blur: Option<SubtitleBlur>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_style: Option<Style>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<DubbingLayout>,
    pub canvas: Option<OverlayAsset>,
    pub logo: Option<OverlayAsset>,
    pub pip: Option<OverlayAsset>,
    pub outro_file: Option<PathBuf>,
    pub mirror: bool,
    pub cut_meta: bool,
    pub blur_on_text: bool,
    pub inpaint_subtitles: bool,
    pub inpaint_fast: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayAsset {
    pub file: PathBuf,
    #[serde(alias = "box", alias = "Box")]
    pub area: Option<PercentBox>,
}

pub enum BurnedText {
    Timeline(Vec<(f64, f64)>),
    Patch { file: PathBuf, x: i32, y: i32 },
}

#[derive(Default)]
pub struct VideoParts<'a> {
    pub dubbed_audio: Option<&'a Path>,
    pub outro: Option<(&'a Path, &'a MediaInfo)>,
    pub burned_text: Option<&'a BurnedText>,
}

const CUT_META_SECONDS: f64 = 1.5;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleBlur {
    pub area: PercentBox,
    pub strength: i32,
    pub feather: i32,
    pub only_during_subtitles: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DubbingLayout {
    pub aspect: String,
    pub height: i32,
    pub fit: String,
    pub export: Option<ExportSettings>,
}

impl DubbingLayout {
    fn validate(&self) -> AppResult<()> {
        if (self.height != 0 && !(360..=2160).contains(&self.height))
            || !matches!(
                self.fit.to_ascii_lowercase().as_str(),
                "contain" | "cover" | "crop" | "pad" | "blur"
            )
        {
            return Err("Khung xuất lồng tiếng không hợp lệ.".into());
        }
        self.frame_size((1920, 1080))?;
        Ok(())
    }

    fn frame_size(&self, source: (i32, i32)) -> AppResult<(i32, i32)> {
        if self.height == 0
            && let Some((width, height)) = self.aspect.trim().split_once(':')
        {
            let ratio = f64::from(width.parse::<u32>()?) / f64::from(height.parse::<u32>()?);
            let width = f64::from(source.0).max((f64::from(source.1) * ratio).round_ties_even());
            let size = (even(width), even((width / ratio).round_ties_even()));
            if !(2..=8192).contains(&size.0) || !(2..=8192).contains(&size.1) {
                return Err("Khung hình lồng tiếng tối đa 8192 pixel mỗi chiều.".into());
            }
            return Ok(size);
        }
        dimensions(
            &CanvasOptions {
                aspect: self.aspect.clone(),
                ..Default::default()
            },
            self.height,
            source,
        )
    }
}
impl Default for DubbingRequest {
    fn default() -> Self {
        Self {
            source_path: PathBuf::new(),
            subtitle_path: PathBuf::new(),
            use_asr: false,
            asr_provider: None,
            asr_model: String::new(),
            source_language: String::new(),
            voice_id: "cpp_vieneu_minh_quan_pro".into(),
            language: Some("vi".into()),
            output_path: PathBuf::new(),
            speed: 1.0,
            mute_original: false,
            original_volume: 0.15,
            voice_volume: 1.0,
            smart_ducking: true,
            auto_fit: true,
            tempo: TempoOptions::default(),
            skip_failed_sentences: false,
            overwrite: false,
            translate: false,
            translation_backend: None,
            translation_context: None,
            separate_vocals: false,
            separation_quality: "roformer".into(),
            bgm_path: None,
            bgm_volume: 0.12,
            burn_subtitles: false,
            subtitles_only: false,
            use_edited_subtitles: true,
            mask: None,
            subtitle_blur: None,
            subtitle_style: None,
            layout: None,
            canvas: None,
            logo: None,
            pip: None,
            outro_file: None,
            mirror: false,
            cut_meta: false,
            blur_on_text: false,
            inpaint_subtitles: false,
            inpaint_fast: false,
        }
    }
}
impl DubbingRequest {
    pub fn asr_options(&self) -> AsrOptions {
        AsrOptions {
            provider: self.asr_provider.clone(),
            model: self.asr_model.clone(),
            language: self.source_language.clone(),
            ..Default::default()
        }
    }

    pub fn output_for(&self, source: &Path) -> PathBuf {
        let suffix = match (self.subtitles_only, self.renders_video()) {
            (true, false) => "subtitled.srt",
            (true, true) => "subtitled.mp4",
            (false, _) => "dubbed.mp4",
        };
        source.with_extension(suffix)
    }

    pub fn renders_video(&self) -> bool {
        !self.subtitles_only
            || self.burn_subtitles
            || self.mask.is_some()
            || self.subtitle_blur.is_some()
    }

    pub fn composes_video(&self) -> bool {
        self.layout.is_some()
            || self.mask.is_some()
            || self.subtitle_blur.is_some()
            || self.video_assets().next().is_some()
            || self.mirror
            || self.cut_meta
            || (self.burn_subtitles && self.subtitle_style.is_some())
    }

    fn overlays(&self) -> impl Iterator<Item = (&OverlayAsset, bool)> {
        [
            (self.canvas.as_ref(), false),
            (self.logo.as_ref(), false),
            (self.pip.as_ref(), true),
        ]
        .into_iter()
        .filter_map(|(asset, loop_video)| Some((asset?, loop_video)))
    }

    fn video_assets(&self) -> impl Iterator<Item = &Path> {
        self.overlays()
            .map(|(asset, _)| asset.file.as_path())
            .chain(self.outro_file.as_deref())
    }

    fn body_duration(&self, source_duration: f64) -> AppResult<f64> {
        let duration = source_duration - if self.cut_meta { CUT_META_SECONDS } else { 0.0 };
        if !duration.is_finite() || duration <= 0.0 {
            return Err(if self.cut_meta {
                "Video phải dài hơn 1,5 giây để cắt đầu video."
            } else {
                "Video phải có thời lượng hợp lệ."
            }
            .into());
        }
        Ok(duration)
    }

    pub fn source_url(&self) -> Option<&str> {
        self.source_path
            .to_str()
            .filter(|source| super::review_pipeline::is_url(source))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DubbingResult {
    pub path: PathBuf,
    pub subtitle_count: usize,
    pub voice_path: PathBuf,
    pub duration_seconds: f64,
    pub route_provider: String,
    pub route_voice: String,
    pub warnings: Vec<String>,
    pub subtitle_path: PathBuf,
    pub separation: super::separation::SeparationResult,
}

#[allow(clippy::too_many_arguments)]
pub async fn render_layout(
    ffmpeg: &FfmpegRunner,
    request: &DubbingRequest,
    info: &MediaInfo,
    work: &Path,
    entries: &[super::subtitles::SubtitleEntry],
    parts: VideoParts<'_>,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<(f64, Vec<String>)> {
    let layout = request.layout.as_ref();
    let VideoParts {
        dubbed_audio,
        outro,
        burned_text,
    } = parts;
    let size = info.display_size();
    let fps = info.video.as_ref().ok_or("Nguồn không có hình.")?.fps;
    let total = info.duration_seconds;
    let body_duration = request.body_duration(total)?;
    let plan = ExportPlan::resolve_for(
        layout.and_then(|layout| layout.export.as_ref()),
        size,
        fps,
        None,
    );
    let target = match (&plan, layout) {
        (Some(plan), _) => (plan.width, plan.height),
        (None, Some(layout)) => layout.frame_size(size)?,
        _ => (even(f64::from(size.0)), even(f64::from(size.1))),
    };
    let mut args = vec![
        "-i".into(),
        std::path::absolute(&request.source_path)?.into_os_string(),
    ];
    let mut next_input = 1;
    let has_audio = dubbed_audio.is_some() || info.audio.is_some();
    let mut audio = if info.audio.is_some() {
        "0:a:0"
    } else {
        "0:a:0?"
    }
    .to_owned();
    if let Some(dubbed_audio) = dubbed_audio {
        args.extend([
            "-i".into(),
            std::path::absolute(dubbed_audio)?.into_os_string(),
        ]);
        next_input += 1;
        audio = "1:a:0".into();
    }
    let mut graph = String::new();
    let mut input = "0:v:0";
    if let Some(BurnedText::Patch { file, x, y }) = burned_text {
        args.extend(["-i".into(), file.as_os_str().to_owned()]);
        graph.push_str(&format!(
            "[{next_input}:v:0]setpts=PTS-STARTPTS[inpaint_patch];[0:v:0][inpaint_patch]overlay={x}:{y}:eof_action=pass[inpainted];"
        ));
        input = "inpainted";
        next_input += 1;
    }
    if let Some(mask) = &request.mask {
        let rect = if mask.region == MaskRegion::Custom {
            MaskBox::from_percent(mask.custom, size.0, size.1)?
        } else {
            MaskBox::preset(mask.region, size.0, size.1)?
        };
        graph.push_str(
            &MaskFilter {
                style: mask.style,
                color: if mask.color.trim().is_empty() {
                    "black@0.88"
                } else {
                    &mask.color
                },
                ..Default::default()
            }
            .build(input, "masked", rect)?,
        );
        graph.push(';');
        input = "masked";
    }
    let detected = match burned_text {
        Some(BurnedText::Timeline(spans)) => Some(spans.as_slice()),
        _ => None,
    };
    if !matches!(burned_text, Some(BurnedText::Patch { .. }))
        && !detected.is_some_and(<[_]>::is_empty)
        && let Some(blur) = &request.subtitle_blur
    {
        let rect = MaskBox::from_percent(blur.area, size.0, size.1)?;
        let gate = if let Some(spans) = detected {
            Some(between(spans.iter().copied()))
        } else {
            blur.only_during_subtitles.then(|| {
                between(
                    entries
                        .iter()
                        .filter(|entry| !entry.display().trim().is_empty())
                        .map(|entry| (entry.start, entry.end)),
                )
            })
        };
        let ratio_x = f64::from(target.0) / f64::from(size.0);
        let ratio_y = f64::from(target.1) / f64::from(size.1);
        let crop = plan.as_ref().is_some_and(|_| {
            layout
                .and_then(|l| l.export.as_ref())
                .is_some_and(|e| e.fit == "crop")
        }) || (plan.is_none()
            && layout
                .is_some_and(|l| matches!(l.fit.to_ascii_lowercase().as_str(), "cover" | "crop")));
        let scale = if crop {
            ratio_x.max(ratio_y)
        } else {
            ratio_x.min(ratio_y)
        };
        graph.push_str(
            &MaskFilter {
                key: "oldsubtitle",
                blur_strength: (f64::from(blur.strength) / scale).round_ties_even() as i32,
                feather: (f64::from(blur.feather) / scale).round_ties_even() as i32,
                enable: gate
                    .as_deref()
                    .map(|gate| if gate.is_empty() { "0" } else { gate }),
                ..Default::default()
            }
            .build(input, "old_subtitles_blurred", rect)?,
        );
        graph.push(';');
        input = "old_subtitles_blurred";
    }
    if request.mirror {
        graph.push_str(&format!("[{input}]hflip[mirrored];"));
        input = "mirrored";
    }
    if let Some(plan) = &plan {
        graph.push_str(&plan.fit_graph_as(input, "fitted", size));
    } else {
        let fit = match layout
            .map(|layout| layout.fit.to_ascii_lowercase())
            .as_deref()
        {
            Some("cover" | "crop") => "crop",
            Some("blur") => "blur",
            _ => "pad",
        };
        graph.push_str(&fit_graph_as(input, "fitted", size, target, fit));
    }
    let mut video = String::from("fitted");
    for (asset, loop_video) in request.overlays() {
        let rect = MaskBox::from_percent(
            asset.area.unwrap_or(PercentBox {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
            }),
            target.0,
            target.1,
        )?;
        if loop_video {
            args.extend(["-stream_loop".into(), "-1".into()]);
        }
        args.extend([
            "-i".into(),
            std::path::absolute(&asset.file)?.into_os_string(),
        ]);
        let label = format!("overlay{next_input}");
        graph.push_str(&format!(
            ";[{next_input}:v:0]scale={}:{}:force_original_aspect_ratio=decrease,setsar=1,setpts=PTS-STARTPTS,format=rgba[{label}asset];[{video}][{label}asset]overlay={}:{}[{label}]",
            rect.w, rect.h, rect.x, rect.y
        ));
        video = label;
        next_input += 1;
    }
    if request.burn_subtitles {
        if let Some(style) = &request.subtitle_style {
            let mut style = style.clone();
            if request.subtitles_only {
                style.font_size = ((f64::from(style.font_size) * f64::from(target.0.min(target.1))
                    / 1080.0)
                    .round_ties_even() as i32)
                    .max(8);
            }
            let cues = entries
                .iter()
                .filter(|entry| !entry.display().trim().is_empty())
                .enumerate()
                .map(|(index, entry)| Cue {
                    index: index + 1,
                    start: entry.start,
                    end: entry.end,
                    text: entry.display().trim().into(),
                    words: entry
                        .words
                        .as_ref()
                        .filter(|words| entry.translation.trim().is_empty() && !words.is_empty())
                        .map(|words| {
                            words
                                .iter()
                                .map(|word| Word {
                                    text: word.text.clone(),
                                    start: word.start,
                                    end: word.end,
                                })
                                .collect()
                        }),
                    style: None,
                })
                .collect();
            let script = ass(
                &Document { cues },
                &style,
                &AssOptions {
                    width: target.0,
                    height: target.1,
                    source_time: false,
                    trim_start: 0.0,
                    speed: 1.0,
                    duration: total,
                },
            )?;
            tokio::fs::write(work.join("captions.ass"), script).await?;
            graph.push_str(&format!(";[{video}]ass=captions.ass[captioned]"));
        } else {
            super::subtitles::write_srt(&work.join("captions.srt"), entries, true)?;
            graph.push_str(&format!(";[{video}]subtitles=captions.srt[captioned]"));
        }
        video = "captioned".into();
    }
    let mut audio_filtered = false;
    if request.cut_meta {
        graph.push_str(&format!(
            ";[{video}]trim=start={CUT_META_SECONDS},setpts=PTS-STARTPTS[cutv]"
        ));
        video = "cutv".into();
        if has_audio {
            graph.push_str(&format!(
                ";[{audio}]atrim=start={CUT_META_SECONDS},asetpts=PTS-STARTPTS[cuta]"
            ));
            audio = "cuta".into();
            audio_filtered = true;
        }
    }
    let mut duration = body_duration;
    if let Some((outro, outro_info)) = outro {
        args.extend(["-i".into(), outro.as_os_str().to_owned()]);
        let fps = plan.as_ref().map_or(30, ExportPlan::frame_rate);
        let outro_audio = format!("{next_input}:a:0");
        let fitted = fit_graph_as(
            &format!("{next_input}:v:0"),
            "outrofitted",
            outro_info.display_size(),
            target,
            "pad",
        );
        graph.push_str(&format!(
            ";[{video}]trim=duration={},fps={fps},format=yuv420p,settb=AVTB,setpts=PTS-STARTPTS[bodyv];{fitted};[outrofitted]fps={fps},format=yuv420p,settb=AVTB,setpts=PTS-STARTPTS[outrov];{};{};[bodyv][bodya][outrov][outroa]concat=n=2:v=1:a=1[finalv][finala]",
            format_number(body_duration, 3),
            audio_normalization(has_audio.then_some(audio.as_str()), body_duration, "bodya"),
            audio_normalization(outro_info.audio.is_some().then_some(outro_audio.as_str()), outro_info.duration_seconds, "outroa"),
        ));
        video = "finalv".into();
        audio = "finala".into();
        audio_filtered = true;
        duration += outro_info.duration_seconds;
    }
    tokio::fs::write(work.join("video-filter.txt"), graph).await?;
    args.extend([
        "-/filter_complex".into(),
        "video-filter.txt".into(),
        "-map".into(),
        format!("[{video}]").into(),
        "-map".into(),
        if audio_filtered {
            format!("[{audio}]")
        } else {
            audio
        }
        .into(),
    ]);
    let encoder = EncoderProfile::X264;
    args.extend(plan.as_ref().map_or_else(
        || encoder.video_args(Some("fast"), None, 21),
        |plan| plan.video_args(encoder),
    ));
    args.extend(["-pix_fmt".into(), "yuv420p".into()]);
    if layout.is_some() || dubbed_audio.is_some() || audio_filtered {
        args.extend([
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            format!("{}k", plan.as_ref().map_or(256, |plan| plan.audio_kbps)).into(),
            "-ar".into(),
            "48000".into(),
        ]);
    } else {
        args.extend(["-c:a".into(), "copy".into()]);
    }
    args.extend([
        "-t".into(),
        format_number(duration, 3).into(),
        "-movflags".into(),
        "+faststart".into(),
    ]);
    if dubbed_audio.is_some() {
        args.extend([
            "-map_metadata".into(),
            "-1".into(),
            "-map_chapters".into(),
            "-1".into(),
        ]);
    }
    let output = std::path::absolute(&request.output_path)?;
    let mut job = FfmpegJob::new(args, Some(output.clone()), Some(duration), "Xuất video");
    job.working_directory = Some(work.into());
    job.replace_existing = request.overwrite;
    ffmpeg.run(job, progress, cancel).await?;
    if let Some(plan) = plan {
        let limits = plan.limit_warnings(duration, tokio::fs::metadata(output).await?.len());
        let mut warnings = plan.warnings;
        warnings.extend(limits);
        Ok((duration, warnings))
    } else {
        Ok((duration, Vec::new()))
    }
}

fn between(spans: impl Iterator<Item = (f64, f64)>) -> String {
    spans
        .map(|(start, end)| format!("between(t,{start:.3},{end:.3})"))
        .collect::<Vec<_>>()
        .join("+")
}

#[allow(clippy::too_many_arguments)]
pub async fn execute(
    paths: &AppPaths,
    tts: &Arc<TtsService>,
    media: &Arc<MediaTools>,
    probe: &Arc<MediaProbe>,
    ffmpeg: &Arc<FfmpegRunner>,
    cleanup_service: &AudioCleanup,
    request: &DubbingRequest,
    burned_text: Option<&BurnedText>,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<DubbingResult> {
    validate(request)?;
    if request.source_url().is_some() {
        return Err("Tải video nguồn trước khi lồng tiếng.".into());
    }
    let entries = super::subtitles::read(&request.subtitle_path)?;
    if entries.is_empty() {
        return Err("Phụ đề không có câu để lồng tiếng.".into());
    }
    let info = probe.probe(&request.source_path, cancel).await?;
    let total = info.duration_seconds;
    if info.video.is_none() || !total.is_finite() || total <= 0.0 {
        return Err("File nguồn phải là video có thời lượng hợp lệ.".into());
    }
    request.body_duration(total)?;
    let outro = if let Some(path) = &request.outro_file {
        let path = std::path::absolute(path)?;
        let info = probe.probe(&path, cancel).await?;
        if info.video.is_none()
            || !info.duration_seconds.is_finite()
            || info.duration_seconds <= 0.0
        {
            return Err("Outro phải là video có thời lượng hợp lệ.".into());
        }
        Some((path, info))
    } else {
        None
    };
    super::subtitles::validate(&entries, Some(total))?;
    if entries.windows(2).any(|pair| pair[0].start > pair[1].start) {
        return Err("Phụ đề cần được sắp theo thời gian bắt đầu.".into());
    }
    let entries: Vec<_> = entries
        .into_iter()
        .filter(|entry| !entry.display().trim().is_empty())
        .collect();
    if let Some(language) = &request.language {
        for (index, entry) in entries.iter().enumerate() {
            if !languages::script_matches(&tags::strip(entry.display())?, language)? {
                return Err(format!(
                    "Câu {}/{} không phải {}; dịch hoặc sửa phụ đề trước khi lồng tiếng.",
                    index + 1,
                    entries.len(),
                    languages::text_language(language)?
                )
                .into());
            }
        }
    }
    let route = tts
        .route(&request.voice_id, request.language.as_deref(), cancel)
        .await?;
    let work = TemporaryDirectory::new(paths, "aivs-dubbing")?;
    let mut segments = Vec::new();
    let separation = if request.separate_vocals && !request.mute_original {
        super::separation::execute(
            paths,
            cleanup_service,
            ffmpeg,
            probe,
            &request.source_path,
            &request.separation_quality,
            scaled(&progress, 0.0, 0.2),
            cancel,
        )
        .await?
    } else {
        Default::default()
    };
    let mut warnings = separation.warnings.clone();
    if matches!(burned_text, Some(BurnedText::Timeline(spans)) if spans.is_empty()) {
        warnings.push("Không thấy chữ trong vùng phụ đề gốc: bỏ qua làm mờ/xoá.".into());
    }
    let supports_rate = tts.supports_rate(&route.1);
    for (index, entry) in entries.iter().enumerate() {
        cancel.check()?;
        let text = entry.display().trim();
        if let Some(progress) = &progress {
            progress(
                0.2 + 0.5 * index as f64 / entries.len() as f64,
                &format!("Tạo giọng {}/{}", index + 1, entries.len()),
            );
        }
        let path = work.path().join(format!("seg_{index:04}.wav"));
        let request_tts = TtsRequest {
            text: text.into(),
            voice_id: request.voice_id.clone(),
            output_path: path.clone(),
            language: request.language.clone(),
            rate: if supports_rate { request.speed } else { 1.0 },
            pitch_semitones: 0.0,
        };
        let result = match synthesize_with_retry(tts, &request_tts, &route, cancel).await {
            Ok(result) => result,
            Err(error) if request.skip_failed_sentences && !cancel.is_cancelled() => {
                warnings.push(format!(
                    "Câu {}/{} bị bỏ qua: {error}",
                    index + 1,
                    entries.len()
                ));
                continue;
            }
            Err(error) => {
                return Err(
                    format!("Lỗi tạo giọng câu {}/{}: {error}", index + 1, entries.len()).into(),
                );
            }
        };
        let pending_tempo = if supports_rate { 1.0 } else { request.speed };
        let seconds = result.duration_seconds / pending_tempo;
        let slot = (entry.end - entry.start).max(0.5);
        let next = entries.get(index + 1).map_or(total, |entry| entry.start);
        let mut plan = if request.auto_fit {
            tempo::plan(
                seconds,
                slot,
                (next - entry.end).max(0.0),
                &request.tempo,
                supports_rate,
            )?
        } else {
            TempoPlan {
                action: TempoAction::Keep,
                tempo: 1.0,
                output_seconds: seconds,
                limit_seconds: seconds,
                resynth_rate_factor: 1.0,
                warning: None,
            }
        };
        let mut result = result;
        if plan.action == TempoAction::Resynthesize {
            let again = TtsRequest {
                rate: request.speed * plan.resynth_rate_factor,
                output_path: work.path().join(format!("seg_{index:04}.resynth.wav")),
                ..request_tts
            };
            result = synthesize_with_retry(tts, &again, &route, cancel).await?;
            plan = tempo::plan(
                result.duration_seconds,
                slot,
                (next - entry.end).max(0.0),
                &request.tempo,
                false,
            )?;
        }
        if matches!(plan.action, TempoAction::Atempo | TempoAction::Truncate)
            || (pending_tempo - 1.0).abs() > 1e-6
        {
            let output = work.path().join(format!("seg_{index:04}.fit.wav"));
            tempo::apply(
                ffmpeg,
                &result.path,
                &output,
                &plan,
                slot,
                pending_tempo,
                cancel,
            )
            .await?;
            result.path = output;
        }
        if let Some(warning) = plan.warning {
            warnings.push(format!("Câu {}: {warning}", index + 1));
        }
        segments.push(DubSegment {
            path: result.path,
            start: entry.start,
        });
    }
    if segments.is_empty() {
        return Err("Không có lời thoại hợp lệ trong phụ đề.".into());
    }
    let assembled = work.path().join("dub.wav");
    dub::assemble(
        paths,
        ffmpeg,
        &segments,
        total,
        &assembled,
        48000,
        scaled(&progress, 0.7, 0.1),
        cancel,
    )
    .await?;
    let output = std::path::absolute(&request.output_path)?;
    let mixed = work.path().join("mixed.wav");
    AudioMixer::new(ffmpeg.clone(), probe.clone())
        .mix(
            MixRequest {
                voice_path: Some(assembled.clone()),
                original_path: if request.mute_original || info.audio.is_none() {
                    None
                } else {
                    Some(
                        separation
                            .background_path
                            .clone()
                            .unwrap_or_else(|| request.source_path.clone()),
                    )
                },
                bgm_path: request.bgm_path.clone(),
                output: mixed.clone(),
                original_volume: request.original_volume,
                voice_volume: request.voice_volume,
                bgm_volume: request.bgm_volume,
                smart_ducking: request.smart_ducking,
                duration_seconds: Some(total),
                duck_db: if separation.background_path.is_some() {
                    audio::LIGHT_DUCK_DB
                } else {
                    audio::DUCK_DB
                },
            },
            scaled(&progress, 0.8, 0.1),
            cancel,
        )
        .await?;
    let directory = paths.cache("dubbing");
    tokio::fs::create_dir_all(&directory).await?;
    let voice_path = directory.join(format!("dub-{}.wav", platform::new_id()?));
    tokio::fs::copy(&assembled, &voice_path).await?;
    let subtitle_path = directory.join(format!("segments-{}.json", platform::new_id()?));
    let merged = async {
        let bytes = serde_json::to_vec_pretty(&entries)?;
        super::subtitles::atomic_write(&subtitle_path, &bytes)?;
        if request.composes_video() {
            let (duration, render_warnings) = render_layout(
                ffmpeg,
                request,
                &info,
                work.path(),
                &entries,
                VideoParts {
                    dubbed_audio: Some(&mixed),
                    outro: outro.as_ref().map(|(path, info)| (path.as_path(), info)),
                    burned_text,
                },
                scaled(&progress, 0.9, 0.1),
                cancel,
            )
            .await?;
            warnings.extend(render_warnings);
            return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(duration);
        }
        let muxed = if request.burn_subtitles {
            work.path().join("muxed.mp4")
        } else {
            output.clone()
        };
        let mut job = FfmpegJob::new(
            vec![
                "-i".into(),
                request.source_path.as_os_str().to_owned(),
                "-i".into(),
                mixed.as_os_str().to_owned(),
                "-map".into(),
                "0:v:0".into(),
                "-map".into(),
                "1:a:0".into(),
                "-c:v".into(),
                "copy".into(),
                "-c:a".into(),
                "aac".into(),
                "-b:a".into(),
                "256k".into(),
                "-t".into(),
                format_number(total, 3).into(),
                "-movflags".into(),
                "+faststart".into(),
            ],
            Some(muxed.clone()),
            Some(total),
            "Ghép giọng vào video",
        );
        job.replace_existing = request.overwrite;
        ffmpeg
            .run(
                job,
                scaled(
                    &progress,
                    0.9,
                    if request.burn_subtitles { 0.025 } else { 0.1 },
                ),
                cancel,
            )
            .await?;
        if request.burn_subtitles {
            let captions = work.path().join("captions.srt");
            super::subtitles::write_srt(&captions, &entries, true)?;
            media
                .burn_subtitles_to_with_overwrite(
                    &muxed,
                    &captions,
                    &output,
                    request.overwrite,
                    scaled(&progress, 0.925, 0.075),
                    cancel,
                )
                .await?;
        }
        Ok(total)
    }
    .await;
    let duration_seconds = match merged {
        Ok(duration) => duration,
        Err(error) => {
            cleanup(&voice_path).await;
            cleanup(&subtitle_path).await;
            return Err(error);
        }
    };
    Ok(DubbingResult {
        path: output,
        subtitle_count: segments.len(),
        voice_path,
        duration_seconds,
        route_provider: route.0,
        route_voice: route.1,
        warnings,
        subtitle_path,
        separation,
    })
}
pub fn validate(request: &DubbingRequest) -> AppResult<()> {
    if (request.blur_on_text || request.inpaint_subtitles) && request.subtitle_blur.is_none() {
        return Err("Chọn vùng phụ đề gốc để dò chữ hoặc xoá phụ đề.".into());
    }
    if request.subtitles_only
        && (request.video_assets().next().is_some()
            || request.mirror
            || request.cut_meta
            || request.inpaint_subtitles
            || request.blur_on_text)
    {
        return Err("Các tuỳ chọn hiệu ứng hình và dò chữ gốc chỉ dùng khi lồng tiếng.".into());
    }
    let area_valid = |area: PercentBox| {
        [area.x, area.y, area.w, area.h]
            .into_iter()
            .all(|number| (0.0..=100.0).contains(&number))
            && area.w > 0.0
            && area.h > 0.0
    };
    if request
        .overlays()
        .any(|(asset, _)| asset.area.is_some_and(|area| !area_valid(area)))
    {
        return Err("Vùng tệp chèn cần x,y,w,h trong khoảng 0–100%, với w và h lớn hơn 0.".into());
    }
    for asset in request.video_assets() {
        if !asset.is_file() {
            return Err(format!("Không tìm thấy tệp chèn: {}", asset.display()).into());
        }
    }
    if let Some(blur) = &request.subtitle_blur
        && (!(1..=50).contains(&blur.strength)
            || !(0..=30).contains(&blur.feather)
            || !area_valid(blur.area)
            || ((request.blur_on_text || request.inpaint_subtitles)
                && (blur.area.x + blur.area.w > 100.001 || blur.area.y + blur.area.h > 100.001)))
    {
        return Err("Vùng làm mờ hoặc độ mờ/mềm viền không hợp lệ.".into());
    }
    if let Some(style) = request
        .subtitle_style
        .as_ref()
        .filter(|_| request.burn_subtitles)
    {
        let color_valid = |color: &str| {
            let hex = color.trim().trim_start_matches('#');
            matches!(hex.len(), 6 | 8) && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        };
        if !(8..=200).contains(&style.font_size)
            || style.font_name.trim().is_empty()
            || style.font_name.contains(['\r', '\n'])
            || [
                &style.primary_color,
                &style.back_color,
                &style.outline_color,
            ]
            .into_iter()
            .chain(style.karaoke_color.iter())
            .any(|color| !color_valid(color))
        {
            return Err(
                "Kiểu phụ đề không hợp lệ. Chọn cỡ chữ từ 8–200 và nhập màu dạng #RRGGBB.".into(),
            );
        }
    }
    if let Some(layout) = &request.layout {
        layout.validate()?;
    }
    if let Some(url) = request.source_url() {
        supermooo_infrastructure::network::router::parse_web_url(url)?;
    } else if !request.source_path.is_file() {
        return Err("Không tìm thấy file nguồn.".into());
    }
    if !request.subtitle_path.is_file()
        && ((!request.use_asr && !request.use_edited_subtitles)
            || !request.subtitle_path.as_os_str().is_empty())
    {
        return Err("Không tìm thấy file phụ đề.".into());
    }
    let extension = if request.renders_video() {
        "mp4"
    } else {
        "srt"
    };
    if request.output_path.as_os_str().is_empty() && request.source_url().is_none() {
        return Err("Chọn đường dẫn xuất.".into());
    }
    if !request.output_path.as_os_str().is_empty()
        && !request
            .output_path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
    {
        return Err(format!("File xuất cần có đuôi .{extension}.").into());
    }
    if request.output_path.exists() {
        let inputs = [&request.source_path, &request.subtitle_path]
            .into_iter()
            .chain(request.bgm_path.iter().filter(|_| !request.subtitles_only))
            .map(PathBuf::as_path)
            .chain(request.video_assets())
            .filter(|input| input.is_file())
            .collect::<Vec<_>>();
        protect_output(&request.output_path, &inputs)?;
        if !request.overwrite {
            return Err("File xuất đã tồn tại; chọn file khác hoặc xác nhận ghi đè.".into());
        }
    }
    if request.translate
        && request
            .language
            .as_deref()
            .is_none_or(|language| language.is_empty() || language == "auto")
    {
        return Err("Chọn ngôn ngữ đích cụ thể để dịch phụ đề.".into());
    }
    if request.subtitles_only {
        return Ok(());
    }
    if request.voice_id.trim().is_empty() {
        return Err("Chọn giọng lồng tiếng.".into());
    }
    if !request.speed.is_finite()
        || !(0.5..=2.0).contains(&request.speed)
        || [
            request.original_volume,
            request.voice_volume,
            request.bgm_volume,
        ]
        .iter()
        .any(|value| !value.is_finite() || !(0.0..=4.0).contains(value))
    {
        return Err("Tốc độ hoặc âm lượng không hợp lệ.".into());
    }
    request.tempo.validate()?;
    if !["roformer", "mdx"].contains(&request.separation_quality.as_str()) {
        return Err("Chọn chất lượng tách giọng roformer hoặc mdx.".into());
    }
    if request
        .bgm_path
        .as_ref()
        .is_some_and(|path| !path.is_file())
    {
        return Err("Không tìm thấy file nhạc nền.".into());
    }
    Ok(())
}
