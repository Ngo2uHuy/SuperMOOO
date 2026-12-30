use crate::{
    encoder::EncoderProfile,
    export::ExportPlan,
    export::ExportSettings,
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    probe::MediaProbe,
    stage::protect_output,
    tools::format_number,
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use supermooo_core::AppResult;
use supermooo_infrastructure::cancellation::Cancellation;

pub struct ConcatOptions<'a> {
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    pub encoder: EncoderProfile,
    pub preset: &'a str,
    pub export: Option<&'a ExportSettings>,
    pub strip_metadata: bool,
}

pub fn audio_normalization(input: Option<&str>, duration: f64, output: &str) -> String {
    let duration = format_number(duration, 3);
    let source = input.map_or_else(
        || "anullsrc=r=48000:cl=stereo".into(),
        |input| format!("[{input}]aresample=48000,aformat=channel_layouts=stereo,apad"),
    );
    format!("{source},atrim=duration={duration},asetpts=PTS-STARTPTS[{output}]")
}

pub async fn intro_outro(
    ffmpeg: &FfmpegRunner,
    probe: &MediaProbe,
    files: &[PathBuf],
    output: &Path,
    options: ConcatOptions<'_>,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<f64> {
    if files.len() < 2 {
        return Err("Cần ít nhất hai file để nối intro/outro.".into());
    }
    normalize_and_concat(ffmpeg, probe, files, output, options, progress, cancel).await
}

pub async fn normalize_and_concat(
    ffmpeg: &FfmpegRunner,
    probe: &MediaProbe,
    files: &[PathBuf],
    output: &Path,
    options: ConcatOptions<'_>,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<f64> {
    if files.is_empty() {
        return Err("Cần ít nhất một clip để xuất video.".into());
    }
    let (w, h, fps) = (options.width, options.height, options.fps);
    if w < 2 || h < 2 || w % 2 != 0 || h % 2 != 0 || !(1..=120).contains(&fps) {
        return Err("Kích thước hoặc fps nối intro/outro không hợp lệ.".into());
    }
    protect_output(
        output,
        &files.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
    )?;
    let mut args: Vec<OsString> = Vec::new();
    let mut graph = Vec::new();
    let mut total = 0.0;
    for (i, file) in files.iter().enumerate() {
        cancel.check()?;
        let info = probe.probe(file, cancel).await?;
        if info.video.is_none()
            || !info.duration_seconds.is_finite()
            || info.duration_seconds <= 0.0
        {
            return Err(format!("{} phải có video và thời lượng hợp lệ.", file.display()).into());
        }
        total += info.duration_seconds;
        args.extend(["-i".into(), file.as_os_str().to_owned()]);
        graph.push(format!("[{i}:v]scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={fps},settb=AVTB,setpts=PTS-STARTPTS[v{i}]"));
        let audio = format!("{i}:a:0");
        graph.push(audio_normalization(
            info.audio.as_ref().map(|_| audio.as_str()),
            info.duration_seconds,
            &format!("a{i}"),
        ));
    }
    graph.push(format!(
        "{}concat=n={}:v=1:a=1[vo][ao]",
        (0..files.len())
            .map(|i| format!("[v{i}][a{i}]"))
            .collect::<String>(),
        files.len()
    ));
    args.extend([
        "-filter_complex".into(),
        graph.join(";").into(),
        "-map".into(),
        "[vo]".into(),
        "-map".into(),
        "[ao]".into(),
    ]);
    let plan = ExportPlan::resolve_for(options.export, (w, h), f64::from(fps), Some((w, h)));
    args.extend(plan.as_ref().map_or_else(
        || options.encoder.video_args(Some(options.preset), None, 23),
        |plan| plan.video_args_exact_preset(options.encoder, options.preset),
    ));
    args.extend([
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        format!("{}k", plan.as_ref().map_or(192, |p| p.audio_kbps)).into(),
        "-ar".into(),
        "48000".into(),
        "-movflags".into(),
        "+faststart".into(),
    ]);
    if options.strip_metadata {
        args.extend(
            [
                "-map_metadata",
                "-1",
                "-map_chapters",
                "-1",
                "-fflags",
                "+bitexact",
                "-flags:v",
                "+bitexact",
                "-flags:a",
                "+bitexact",
                "-metadata:s:v:0",
                "encoder=",
            ]
            .into_iter()
            .map(OsString::from),
        );
    }
    let mut job = FfmpegJob::new(
        args,
        Some(output.to_owned()),
        Some(total),
        "Nối intro/outro",
    );
    job.replace_existing = false;
    ffmpeg.run(job, progress, cancel).await?;
    Ok(total)
}
