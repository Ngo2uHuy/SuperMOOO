use crate::{
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    overlay::TemporaryDirectory,
    tools::format_number,
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::cancellation::Cancellation;

pub struct DubSegment {
    pub path: PathBuf,
    pub start: f64,
}
#[allow(clippy::too_many_arguments)]
pub async fn assemble(
    paths: &AppPaths,
    ffmpeg: &Arc<FfmpegRunner>,
    segments: &[DubSegment],
    total: f64,
    output: &Path,
    sample_rate: u32,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<()> {
    if !total.is_finite() || total <= 0.0 || !(8000..=96000).contains(&sample_rate) {
        return Err("Thời lượng timeline và tần số lấy mẫu không hợp lệ.".into());
    }
    for segment in segments {
        if !segment.start.is_finite() || segment.start < 0.0 || !segment.path.is_file() {
            return Err("Thiếu audio câu hoặc mốc bắt đầu không hợp lệ.".into());
        }
    }
    if segments.is_empty() {
        ffmpeg
            .run(
                FfmpegJob::new(
                    vec![
                        "-f".into(),
                        "lavfi".into(),
                        "-i".into(),
                        format!("anullsrc=r={sample_rate}:cl=mono").into(),
                        "-t".into(),
                        format_number(total, 3).into(),
                        "-c:a".into(),
                        "pcm_s16le".into(),
                    ],
                    Some(output.into()),
                    Some(total),
                    "Track im lặng",
                ),
                progress,
                cancel,
            )
            .await?;
        return Ok(());
    }
    let work = TemporaryDirectory::new(paths, "aivs-dub")?;
    let mut items: Vec<_> = segments
        .iter()
        .map(|segment| (segment.path.clone(), (segment.start * 1000.0) as i64))
        .collect();
    items.sort_by_key(|(_, ms)| *ms);
    let mut round = 0;
    while items.len() > 40 {
        let mut next = Vec::new();
        for chunk in items.chunks(40) {
            cancel.check()?;
            let base = chunk[0].1;
            let part = work.path().join(format!("p{round}_{}.wav", next.len()));
            let batch = chunk
                .iter()
                .map(|(path, ms)| (path.clone(), ms - base))
                .collect::<Vec<_>>();
            mix(ffmpeg, &batch, None, &part, sample_rate, None, cancel).await?;
            next.push((part, base));
            if let Some(progress) = &progress {
                progress(
                    0.8 * (next.len() as f64 * 40.0 / items.len() as f64).min(1.0),
                    "Ghép khối âm thanh",
                );
            }
        }
        items = next;
        round += 1;
    }
    mix(
        ffmpeg,
        &items,
        Some(total),
        output,
        sample_rate,
        progress,
        cancel,
    )
    .await
}
async fn mix(
    ffmpeg: &FfmpegRunner,
    items: &[(PathBuf, i64)],
    total: Option<f64>,
    output: &Path,
    sample_rate: u32,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<()> {
    let mut args: Vec<OsString> = Vec::new();
    let mut parts = Vec::new();
    let mut labels = String::new();
    for (index, (path, ms)) in items.iter().enumerate() {
        args.extend(["-i".into(), path.as_os_str().to_owned()]);
        parts.push(format!("[{index}:a]aresample={sample_rate},aformat=channel_layouts=mono,asetpts=PTS-STARTPTS,adelay={ms}:all=1[a{index}]"));
        labels.push_str(&format!("[a{index}]"));
    }
    let mut mix = format!(
        "{labels}amix=inputs={}:duration=longest:normalize=0:dropout_transition=0",
        items.len()
    );
    if let Some(total) = total {
        mix.push_str(&format!(",apad,atrim=duration={}", format_number(total, 3)));
    }
    parts.push(format!("{mix}[outa]"));
    args.extend([
        "-filter_complex".into(),
        parts.join(";").into(),
        "-map".into(),
        "[outa]".into(),
        "-c:a".into(),
        "pcm_s16le".into(),
        "-ar".into(),
        sample_rate.to_string().into(),
    ]);
    if let Some(total) = total {
        args.extend(["-t".into(), format_number(total, 3).into()]);
    }
    ffmpeg
        .run(
            FfmpegJob::new(args, Some(output.into()), total, "Ghép track lồng tiếng"),
            progress,
            cancel,
        )
        .await?;
    Ok(())
}
