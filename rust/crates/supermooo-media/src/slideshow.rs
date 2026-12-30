use crate::{
    concat::{self, ConcatOptions},
    encoder::EncoderProfile,
    export::{ExportPlan, ExportSettings, even},
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    overlay::TemporaryDirectory,
    probe::MediaProbe,
    stage::protect_output,
    tools::format_number,
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::cancellation::Cancellation;

pub struct SlideshowOptions<'a> {
    pub encoder: EncoderProfile,
    pub slide: &'a Path,
    pub voiceover: &'a Path,
    pub subtitles: Option<&'a Path>,
    pub height: i32,
    pub ken_burns: bool,
    pub fade: bool,
    pub waveform: bool,
    pub waveform_color: &'a str,
    pub intro: Option<&'a Path>,
    pub outro: Option<&'a Path>,
    pub fps: i32,
    pub export: Option<&'a ExportSettings>,
}
pub async fn render(
    paths: &AppPaths,
    ffmpeg: &FfmpegRunner,
    probe: &MediaProbe,
    options: SlideshowOptions<'_>,
    output: &Path,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<Vec<String>> {
    let o = options;
    let encoder = o.encoder;
    if !o.slide.is_file() {
        return Err("Không tìm thấy slide.".into());
    }
    let color = o
        .waveform_color
        .strip_prefix('#')
        .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Màu sóng âm phải có dạng #RRGGBB.")?;
    let mut inputs = vec![o.slide, o.voiceover];
    inputs.extend([o.intro, o.outro, o.subtitles].into_iter().flatten());
    protect_output(output, &inputs)?;
    let voice = probe.probe(o.voiceover, cancel).await?;
    let seconds = voice.duration_seconds;
    if voice.audio.is_none() || !seconds.is_finite() || seconds <= 0.05 {
        return Err("Giọng đọc không có âm thanh hoặc thời lượng hợp lệ.".into());
    }
    for extra in [o.intro, o.outro].into_iter().flatten() {
        let info = probe.probe(extra, cancel).await?;
        if info.video.is_none()
            || !info.duration_seconds.is_finite()
            || info.duration_seconds <= 0.0
        {
            return Err(format!("{} phải có video và thời lượng hợp lệ.", extra.display()).into());
        }
    }
    let fps = o.fps.clamp(15, 60);
    let plan = ExportPlan::resolve_for(o.export, (0, 0), f64::from(fps), None);
    let h = plan
        .as_ref()
        .map_or(even(f64::from(o.height.clamp(360, 2160))), |plan| {
            plan.height
        });
    let w = plan
        .as_ref()
        .map_or_else(|| even(f64::from(h) * 16.0 / 9.0), |plan| plan.width);
    let video = o.slide.extension().is_some_and(|ext| {
        [
            "mp4", "mov", "mkv", "webm", "avi", "flv", "ts", "m4v", "wmv",
        ]
        .iter()
        .any(|s| ext.eq_ignore_ascii_case(s))
    });
    let frames = (seconds * f64::from(fps)).ceil().max(1.0);
    if frames > f64::from(i32::MAX) {
        return Err("Giọng đọc quá dài để dựng Ken Burns.".into());
    }
    let frames = frames as i32;
    let mut background = if o.ken_burns && !video {
        format!(
            "[0:v]scale={}:{}:force_original_aspect_ratio=increase,crop={}:{},zoompan=z='1+0.2*on/{frames}':d={frames}:x='iw/2-(iw/zoom/2)':y='ih/2-(ih/zoom/2)':s={w}x{h}:fps={fps},setsar=1",
            w * 2,
            h * 2,
            w * 2,
            h * 2
        )
    } else if let Some(plan) = &plan {
        format!("{};[fit]fps={fps}", plan.fit_graph_as("0:v", "fit", (0, 0)))
    } else {
        format!(
            "[0:v]scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={fps}"
        )
    };
    if o.fade && seconds >= 3.0 {
        background.push_str(&format!(
            ",fade=t=in:st=0:d=1,fade=t=out:st={}:d=1",
            format_number((seconds - 1.0).max(0.5), 2)
        ));
    }
    background.push_str("[bg]");
    let work = TemporaryDirectory::new(paths, "aivs-slide")?;
    let captions = if let Some(path) = o.subtitles {
        tokio::fs::copy(path, work.path().join("captions.srt")).await?;
        "subtitles=captions.srt,"
    } else {
        ""
    };
    let graph = if o.waveform {
        format!(
            "{background};[1:a]showwaves=s={w}x120:mode=line:colors=0x{color}:scale=cbrt:rate={fps}[wave];[bg][wave]overlay=0:H-140,{captions}format=yuv420p[vout]"
        )
    } else {
        format!("{background};[bg]{captions}format=yuv420p[vout]")
    };
    let mut args: Vec<OsString> = if video {
        vec!["-stream_loop".into(), "-1".into()]
    } else if o.ken_burns {
        Vec::new()
    } else {
        vec!["-loop".into(), "1".into()]
    };
    args.extend([
        "-i".into(),
        o.slide.as_os_str().to_owned(),
        "-i".into(),
        o.voiceover.as_os_str().to_owned(),
        "-filter_complex".into(),
        graph.into(),
        "-map".into(),
        "[vout]".into(),
        "-map".into(),
        "1:a".into(),
    ]);
    args.extend(plan.as_ref().map_or_else(
        || encoder.video_args(Some("veryfast"), None, 23),
        |plan| plan.video_args(encoder),
    ));
    args.extend([
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        format!("{}k", plan.as_ref().map_or(192, |p| p.audio_kbps)).into(),
    ]);
    if plan.is_some() {
        args.extend(["-ar".into(), "48000".into()]);
    }
    args.extend([
        "-t".into(),
        format_number(seconds, 3).into(),
        "-movflags".into(),
        "+faststart".into(),
    ]);
    let extras = o.intro.is_some() || o.outro.is_some();
    let body = if extras {
        work.path().join("body.mp4")
    } else {
        output.to_owned()
    };
    let body_progress = if extras {
        scale(&progress, 0.0, 0.75)
    } else {
        progress.clone()
    };
    let mut job = FfmpegJob::new(args, Some(body.clone()), Some(seconds), "Dựng video slide");
    if o.subtitles.is_some() {
        job.working_directory = Some(work.path().to_owned());
    }
    job.replace_existing = false;
    ffmpeg.run(job, body_progress, cancel).await?;
    let total = if extras {
        let files: [Option<PathBuf>; 3] = [
            o.intro.map(Path::to_path_buf),
            Some(body),
            o.outro.map(Path::to_path_buf),
        ];
        concat::intro_outro(
            ffmpeg,
            probe,
            &files.into_iter().flatten().collect::<Vec<_>>(),
            output,
            ConcatOptions {
                width: w,
                height: h,
                fps,
                encoder,
                preset: "faster",
                export: o.export,
                strip_metadata: false,
            },
            scale(&progress, 0.75, 0.25),
            cancel,
        )
        .await?
    } else {
        seconds
    };
    let mut warnings = Vec::new();
    if let Some(plan) = plan {
        warnings.extend(plan.limit_warnings(total, std::fs::metadata(output)?.len()));
        warnings.extend(plan.warnings);
    }
    Ok(warnings)
}
pub fn scale(progress: &Option<Progress>, start: f64, share: f64) -> Option<Progress> {
    progress.as_ref().map(|p| {
        let p = p.clone();
        Arc::new(move |fraction: f64, message: &str| {
            p(start + share * fraction.clamp(0.0, 1.0), message)
        }) as Progress
    })
}
