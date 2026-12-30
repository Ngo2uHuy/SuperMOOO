use crate::{
    encoder::EncoderProfile,
    export::{ExportPlan, ExportSettings, even},
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    tools::format_number,
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use supermooo_core::AppResult;
use supermooo_infrastructure::cancellation::Cancellation;

pub struct StageOptions<'a> {
    pub stage: &'a Path,
    pub scenery: &'a Path,
    pub screen_key: bool,
    pub height: i32,
    pub dialogue: &'a Path,
    pub music: Option<&'a Path>,
    pub music_volume: f64,
    pub captions: Option<&'a Path>,
    pub export: Option<&'a ExportSettings>,
}
pub fn size(height: i32) -> (i32, i32) {
    let h = even(f64::from(height.clamp(360, 1440)));
    (even(f64::from(h) * 16.0 / 9.0), h)
}
fn visual(stage: &Path, scenery: &Path, key: bool, w: i32, h: i32) -> (Vec<OsString>, Vec<String>) {
    let image = scenery.extension().is_some_and(|e| {
        ["png", "jpg", "jpeg", "webp", "bmp"]
            .iter()
            .any(|s| e.eq_ignore_ascii_case(s))
    });
    let mut args: Vec<OsString> = if image {
        ["-loop", "1", "-framerate", "25"]
            .into_iter()
            .map(Into::into)
            .collect()
    } else {
        vec!["-stream_loop".into(), "-1".into()]
    };
    args.extend([
        "-i".into(),
        scenery.as_os_str().to_owned(),
        "-loop".into(),
        "1".into(),
        "-framerate".into(),
        "25".into(),
        "-i".into(),
        stage.as_os_str().to_owned(),
    ]);
    let back = if image {
        format!(
            "[0:v]scale={}:{}:force_original_aspect_ratio=increase,crop={}:{},zoompan=z='1.05':x='iw/2-iw/zoom/2+sin(on/140)*iw/100':y='ih/2-ih/zoom/2':d=1:s={w}x{h}:fps=25,setsar=1[scene]",
            w * 2,
            h * 2,
            w * 2,
            h * 2
        )
    } else {
        format!(
            "[0:v]scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},setsar=1,fps=25[scene]"
        )
    };
    (
        args,
        vec![
            back,
            format!(
                "[1:v]scale={w}:{h},setsar=1,format=rgba{}[stage]",
                if key {
                    ",chromakey=0x00FF00:0.14:0.03"
                } else {
                    ""
                }
            ),
            "[scene][stage]overlay=0:0:shortest=1[composite]".into(),
        ],
    )
}
pub fn protect_output(output: &Path, inputs: &[&Path]) -> AppResult<()> {
    let normalized = |p: &Path| -> AppResult<String> {
        Ok(if p.exists() {
            std::fs::canonicalize(p)?
        } else {
            std::path::absolute(p)?
        }
        .to_string_lossy()
        .to_lowercase())
    };
    let output = normalized(output)?;
    for input in inputs {
        if normalized(input)? == output {
            return Err("File xuất không được ghi đè nguồn media.".into());
        }
    }
    Ok(())
}
pub async fn preview(
    ffmpeg: &FfmpegRunner,
    stage: &Path,
    scenery: &Path,
    key: bool,
    output: PathBuf,
    cancel: &Cancellation,
) -> AppResult<PathBuf> {
    for path in [stage, scenery] {
        if !path.is_file() {
            return Err(format!("Chưa có hình/video sân khấu: {}", path.display()).into());
        }
    }
    protect_output(&output, &[stage, scenery])?;
    let (w, h) = size(360);
    let (mut args, mut graph) = visual(stage, scenery, key, w, h);
    graph.push("[composite]format=yuv420p[video]".into());
    args.extend([
        "-filter_complex".into(),
        graph.join(";").into(),
        "-map".into(),
        "[video]".into(),
        "-frames:v".into(),
        "1".into(),
        "-update".into(),
        "1".into(),
    ]);
    let mut job = FfmpegJob::new(args, Some(output.clone()), None, "Khung sân khấu");
    job.light = true;
    ffmpeg.run(job, None, cancel).await?;
    Ok(output)
}
pub async fn render(
    ffmpeg: &FfmpegRunner,
    o: StageOptions<'_>,
    duration: f64,
    output: &Path,
    encoder: EncoderProfile,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<Vec<String>> {
    let mut inputs = vec![o.stage, o.scenery, o.dialogue];
    if let Some(music) = o.music {
        inputs.push(music);
    }
    for path in &inputs {
        if !path.is_file() {
            return Err(format!("Không tìm thấy media Talkshow: {}", path.display()).into());
        }
    }
    protect_output(output, &inputs)?;
    let plan = ExportPlan::resolve(o.export, size(o.height));
    let (w, h) = size(plan.as_ref().map_or(o.height, |p| p.width.min(p.height)));
    let (mut args, mut graph) = visual(o.stage, o.scenery, o.screen_key, w, h);
    args.extend(["-i".into(), o.dialogue.as_os_str().to_owned()]);
    if let Some(music) = o.music {
        args.extend([
            "-stream_loop".into(),
            "-1".into(),
            "-i".into(),
            music.as_os_str().to_owned(),
        ]);
    }
    let mut video = "composite";
    if let Some(plan) = &plan
        && (plan.width, plan.height) != (w, h)
    {
        graph.push(plan.fit_graph((w, h)));
        video = "fitted";
    }
    let mut working = None;
    if let Some(captions) = o.captions {
        working = captions.parent().map(Path::to_path_buf);
        graph.push(format!("[{video}]ass=filename=caps.ass[captioned]"));
        video = "captioned";
    }
    graph.push(format!("[{video}]format=yuv420p[video]"));
    graph.push(if o.music.is_some(){format!("[2:a]aresample=48000[dlg];[3:a]aresample=48000,volume={},apad,atrim=duration={}[bgm];[dlg][bgm]amix=inputs=2:duration=longest:normalize=0,alimiter=limit=0.95[audio]",format_number(o.music_volume,3),format_number(duration,3))}else{"[2:a]aresample=48000[audio]".into()});
    args.extend([
        "-filter_complex".into(),
        graph.join(";").into(),
        "-map".into(),
        "[video]".into(),
        "-map".into(),
        "[audio]".into(),
        "-t".into(),
        format_number(duration, 3).into(),
    ]);
    args.extend(plan.as_ref().map_or_else(
        || encoder.video_args(Some("veryfast"), None, 23),
        |p| p.video_args(encoder),
    ));
    args.extend([
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        format!("{}k", plan.as_ref().map_or(128, |p| p.audio_kbps)).into(),
        "-ar".into(),
        "48000".into(),
        "-movflags".into(),
        "+faststart".into(),
    ]);
    let mut job = FfmpegJob::new(
        args,
        Some(output.to_owned()),
        Some(duration),
        "Dựng sân khấu",
    );
    job.working_directory = working;
    ffmpeg.run(job, progress, cancel).await?;
    let mut warnings = Vec::new();
    if let Some(plan) = plan {
        warnings.extend(plan.limit_warnings(duration, std::fs::metadata(output)?.len()));
        warnings.extend(plan.warnings);
    }
    Ok(warnings)
}
