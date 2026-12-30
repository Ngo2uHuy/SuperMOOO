use crate::{
    export::{ExportPlan, ExportSettings},
    ffmpeg::{FfmpegError, FfmpegJob, FfmpegRunner, LogLevel, Progress},
    probe::{MediaInfo, MediaProbe},
    tools::format_number,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};
use supermooo_core::{AppResult, paths::AppPaths, platform};
use supermooo_infrastructure::cancellation::Cancellation;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QaLevel {
    #[serde(rename = "Lỗi")]
    Error,
    #[serde(rename = "Cảnh báo")]
    Warning,
    #[serde(rename = "OK")]
    Ok,
}
impl QaLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "Lỗi",
            Self::Warning => "Cảnh báo",
            Self::Ok => "OK",
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QaItem {
    pub level: QaLevel,
    pub message: String,
    pub at: Option<f64>,
    pub end: Option<f64>,
}
impl QaItem {
    fn new(level: QaLevel, message: impl Into<String>) -> Self {
        Self {
            level,
            message: message.into(),
            at: None,
            end: None,
        }
    }
    pub fn line(&self) -> String {
        format!(
            "Kiểm tra thành phẩm – {}: {}",
            self.level.label(),
            self.message
        )
    }
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QaReport {
    pub video: PathBuf,
    pub size: u64,
    pub checked_at: String,
    pub duration: f64,
    pub check_seconds: f64,
    pub lufs: Option<f64>,
    pub true_peak: Option<f64>,
    pub speech_error_rate: Option<f64>,
    pub items: Vec<QaItem>,
    pub frames: Vec<PathBuf>,
}
impl QaReport {
    pub fn has_errors(&self) -> bool {
        self.items.iter().any(|i| i.level == QaLevel::Error)
    }
    pub fn problems(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|i| i.level != QaLevel::Ok)
            .map(QaItem::line)
            .collect()
    }
}
pub struct QaOptions<'a> {
    pub expected_seconds: Option<f64>,
    pub min_seconds: Option<f64>,
    pub export: Option<&'a ExportSettings>,
    pub allow_still: bool,
    pub target_lufs: f64,
}
impl Default for QaOptions<'_> {
    fn default() -> Self {
        Self {
            expected_seconds: None,
            min_seconds: None,
            export: None,
            allow_still: false,
            target_lufs: -14.0,
        }
    }
}
#[derive(Default)]
struct Analysis {
    black: Vec<(f64, f64)>,
    freeze: Vec<(f64, f64)>,
    silence: Vec<(f64, f64)>,
    lufs: Option<f64>,
    peak: Option<f64>,
    decode_errors: usize,
    decoded: f64,
    failure: Option<String>,
}
pub struct OutputQualityChecker<'a> {
    paths: &'a AppPaths,
    ffmpeg: &'a FfmpegRunner,
    probe: &'a MediaProbe,
}
impl<'a> OutputQualityChecker<'a> {
    pub fn new(paths: &'a AppPaths, ffmpeg: &'a FfmpegRunner, probe: &'a MediaProbe) -> Self {
        Self {
            paths,
            ffmpeg,
            probe,
        }
    }
    pub async fn check(
        &self,
        video: &Path,
        options: QaOptions<'_>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<QaReport> {
        cancel.check()?;
        if !options.target_lufs.is_finite() {
            return Err("Mức âm lượng kiểm tra phải hữu hạn.".into());
        }
        let start = Instant::now();
        let video = std::path::absolute(video)?;
        let mut report = QaReport {
            size: std::fs::metadata(&video).map_or(0, |m| m.len()),
            video: video.clone(),
            checked_at: platform::utc_now_iso(),
            duration: 0.0,
            check_seconds: 0.0,
            lufs: None,
            true_peak: None,
            speech_error_rate: None,
            items: Vec::new(),
            frames: Vec::new(),
        };
        let info = match self.probe.probe(&video, cancel).await {
            Ok(info) => info,
            Err(error) => {
                cancel.check()?;
                report.items.push(QaItem::new(
                    QaLevel::Error,
                    format!("Không đọc được file: {error}"),
                ));
                report.check_seconds = elapsed(start);
                return Ok(report);
            }
        };
        report.duration = info.duration_seconds;
        let duration = report.duration;
        check_format(&info, &options, &mut report.items);
        if duration <= 0.5 {
            report.items.push(QaItem::new(
                QaLevel::Error,
                format!("Video quá ngắn ({} s).", s(duration)),
            ));
            report.check_seconds = elapsed(start);
            return Ok(report);
        }
        let analysis = self.analyze(&info, progress, cancel).await?;
        report.lufs = analysis.lufs;
        report.true_peak = analysis.peak;
        check_analysis(&analysis, duration, &options, &mut report.items);
        if let Some(video) = &info.video {
            let limit = video
                .duration_seconds
                .unwrap_or(duration)
                .min(duration * analysis.decoded);
            report.frames = self
                .frames(&info.path, limit, &mut report.items, cancel)
                .await?;
        }
        if report.items.iter().all(|item| item.level == QaLevel::Ok) {
            report
                .items
                .push(QaItem::new(QaLevel::Ok, "Không phát hiện lỗi hình/tiếng."));
        }
        report.check_seconds = elapsed(start);
        Ok(report)
    }
    async fn analyze(
        &self,
        info: &MediaInfo,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Analysis> {
        let mut graph = Vec::new();
        let mut args: Vec<OsString> = vec!["-i".into(), info.path.as_os_str().to_owned()];
        if info.video.is_some() {
            graph.push("[0:v:0]fps=10,scale=320:-2,blackdetect=d=1:pix_th=0.03,freezedetect=n=-60dB:d=3[v]");
        }
        if info.audio.is_some() {
            graph.push("[0:a:0]silencedetect=n=-50dB:d=3,ebur128=peak=true:framelog=verbose[a]");
        }
        args.extend(["-filter_complex".into(), graph.join(";").into()]);
        if info.video.is_some() {
            args.extend(["-map".into(), "[v]".into()]);
        }
        if info.audio.is_some() {
            args.extend(["-map".into(), "[a]".into()]);
        }
        args.extend(["-f".into(), "null".into(), "-".into()]);
        let decoded = Arc::new(Mutex::new(0.0_f64));
        let observed = decoded.clone();
        let sink: Progress = Arc::new(move |fraction, message| {
            if (0.0..1.0).contains(&fraction) {
                let mut value = observed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *value = value.max(fraction);
            }
            if let Some(progress) = &progress {
                progress(fraction, message);
            }
        });
        let mut job = FfmpegJob::new(
            args,
            None,
            Some(info.duration_seconds),
            "Kiểm tra thành phẩm",
        );
        job.log_level = LogLevel::Info;
        let (log, failure) = match self.ffmpeg.run(job, Some(sink), cancel).await {
            Ok(log) => (log, None),
            Err(error) => {
                cancel.check()?;
                match error.downcast_ref::<FfmpegError>() {
                    Some(error) => (
                        error.log.clone(),
                        Some(
                            error
                                .log
                                .iter()
                                .rev()
                                .find(|line| !line.trim().is_empty())
                                .cloned()
                                .unwrap_or_else(|| format!("mã {}", error.exit_code)),
                        ),
                    ),
                    None => return Err(error),
                }
            }
        };
        let mut decoded = *decoded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if decoded >= 0.99 || (failure.is_none() && info.duration_seconds < 5.0) {
            decoded = 1.0;
        }
        Ok(parse(&log, info.duration_seconds, decoded, failure))
    }
    async fn frames(
        &self,
        video: &Path,
        limit: f64,
        items: &mut Vec<QaItem>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<PathBuf>> {
        if limit <= 0.0 || !limit.is_finite() {
            return Ok(Vec::new());
        }
        let digest = platform::sha256(video.to_string_lossy().to_lowercase().as_bytes())?;
        let folder = self.paths.cache("quality").join(&digest[..16]);
        tokio::fs::create_dir_all(&folder).await?;
        let marks = [
            0.5_f64.min(limit * 0.02),
            limit * 0.25,
            limit * 0.5,
            limit * 0.75,
            (limit - 0.5).max(0.0),
        ];
        let stamp = platform::new_id()?;
        let mut args: Vec<OsString> = Vec::new();
        let mut files = Vec::new();
        for mark in marks {
            args.extend([
                "-ss".into(),
                format_number(mark, 3).into(),
                "-i".into(),
                video.as_os_str().to_owned(),
            ]);
        }
        for i in 0..marks.len() {
            let path = folder.join(format!("frame_{stamp}_{}.jpg", i + 1));
            args.extend([
                "-map".into(),
                format!("{i}:v:0").into(),
                "-frames:v".into(),
                "1".into(),
                "-vf".into(),
                "scale=320:-2".into(),
                "-q:v".into(),
                "4".into(),
                "-threads:v".into(),
                "1".into(),
                path.as_os_str().to_owned(),
            ]);
            files.push(path);
        }
        if let Err(error) = self
            .ffmpeg
            .run(
                FfmpegJob::new(args, None, None, "Chụp khung kiểm tra"),
                None,
                cancel,
            )
            .await
        {
            cancel.check()?;
            if error.downcast_ref::<FfmpegError>().is_none() {
                return Err(error);
            }
            if !files.iter().any(|p| p.is_file()) {
                items.push(QaItem::new(
                    QaLevel::Warning,
                    format!("Không chụp được khung hình: {error}"),
                ));
            }
        }
        Ok(files.into_iter().filter(|p| p.is_file()).collect())
    }
}
fn check_format(info: &MediaInfo, o: &QaOptions<'_>, items: &mut Vec<QaItem>) {
    let video_file = info.path.extension().is_some_and(|e| {
        ["mp4", "mov", "mkv", "webm", "avi", "m4v"]
            .iter()
            .any(|s| e.eq_ignore_ascii_case(s))
    });
    if info.video.is_none() && video_file {
        items.push(QaItem::new(QaLevel::Error, "File không có luồng hình."));
    }
    if info.audio.is_none() {
        items.push(QaItem::new(QaLevel::Error, "File không có tiếng."));
    }
    if let Some(video) = &info.video {
        if !["h264", "hevc", "vp9", "av1"].contains(&video.codec.as_str()) {
            items.push(QaItem::new(
                QaLevel::Warning,
                format!(
                    "Codec hình \"{}\" có thể không được nền tảng nhận; nên xuất H.264.",
                    video.codec
                ),
            ));
        }
        if ["h264", "hevc"].contains(&video.codec.as_str())
            && let Some(pixel) = video
                .pixel_format
                .as_ref()
                .filter(|p| !["yuv420p", "yuvj420p"].contains(&p.as_str()))
        {
            items.push(QaItem::new(QaLevel::Warning,format!("Định dạng điểm ảnh {pixel}: nhiều trình phát/nền tảng không phát được (cần yuv420p).")));
        }
        let (w, h) = info.display_size();
        if let Some(plan) = ExportPlan::resolve_for(o.export, (w, h), video.fps, None)
            && (w, h) != (plan.width, plan.height)
        {
            items.push(QaItem::new(
                QaLevel::Warning,
                format!(
                    "Kích thước {w}×{h} khác preset Xuất cho ({}×{}).",
                    plan.width, plan.height
                ),
            ));
        }
        let audio = info.audio.as_ref().map_or_else(
            || ".".into(),
            |a| format!("; tiếng {} {} Hz.", a.codec, a.sample_rate),
        );
        items.push(QaItem::new(
            QaLevel::Ok,
            format!("Hình {w}×{h}, {}, {} fps{audio}", video.codec, s(video.fps)),
        ));
    }
    if let Some(audio) = &info.audio
        && !["aac", "mp3", "opus"].contains(&audio.codec.as_str())
    {
        items.push(QaItem::new(
            QaLevel::Warning,
            format!(
                "Codec tiếng \"{}\" có thể không được nền tảng nhận; nên dùng AAC.",
                audio.codec
            ),
        ));
    }
    let duration = info.duration_seconds;
    if let Some(expected) = o.expected_seconds.filter(|s| *s > 0.0) {
        let diff = duration - expected;
        if diff < -expected * 0.1 {
            items.push(QaItem::new(
                QaLevel::Error,
                format!(
                    "Video ngắn hơn dự kiến {} s ({}/{} s): có thể bị cắt cụt.",
                    s(-diff),
                    s(duration),
                    s(expected)
                ),
            ));
        } else if diff.abs() > 1.0_f64.max(expected * 0.03) {
            items.push(QaItem::new(
                QaLevel::Warning,
                format!(
                    "Thời lượng {} s lệch dự kiến {} s ({} s).",
                    s(duration),
                    s(expected),
                    s(diff)
                ),
            ));
        }
    }
    if let Some(min) = o.min_seconds
        && duration < min - 0.5
    {
        let mut item = QaItem::new(
            QaLevel::Warning,
            format!(
                "Video ngắn hơn giọng đọc {} s: câu cuối có thể bị cắt.",
                s(min - duration)
            ),
        );
        item.at = Some(duration);
        items.push(item);
    }
    if let (Some(video), Some(audio)) = (&info.video, &info.audio)
        && let (Some(vs), Some(aus)) = (video.duration_seconds, audio.duration_seconds)
        && (vs - aus).abs() > 1.0
    {
        let mut item = QaItem::new(
            QaLevel::Warning,
            if vs > aus {
                format!("Tiếng ngắn hơn hình {} s: cuối video bị câm.", s(vs - aus))
            } else {
                format!(
                    "Hình ngắn hơn tiếng {} s: cuối video đứng hình.",
                    s(aus - vs)
                )
            },
        );
        item.at = Some(vs.min(aus));
        items.push(item);
    }
}
fn check_analysis(a: &Analysis, duration: f64, o: &QaOptions<'_>, items: &mut Vec<QaItem>) {
    if let Some(failure) = &a.failure {
        items.push(QaItem::new(
            QaLevel::Error,
            format!("File hỏng, ffmpeg không đọc hết: {failure}"),
        ));
    } else if duration > 5.0 && a.decoded < 0.95 {
        let mut item = QaItem::new(
            QaLevel::Error,
            format!(
                "Chỉ giải mã được {:.0}% thời lượng: file hỏng hoặc bị cắt cụt.",
                a.decoded * 100.0
            ),
        );
        item.at = Some(a.decoded * duration);
        items.push(item);
    }
    if a.decode_errors > 0 {
        items.push(QaItem::new(
            if a.decode_errors >= 20 {
                QaLevel::Error
            } else {
                QaLevel::Warning
            },
            format!(
                "Có {} lỗi giải mã (khung hình/tiếng có thể bị nhoè, vỡ).",
                a.decode_errors
            ),
        ));
    }
    let black_total = a.black.iter().map(|(s, e)| e - s).sum::<f64>();
    if black_total >= duration * 0.5 {
        items.push(QaItem::new(
            QaLevel::Error,
            format!(
                "Phần lớn video là màn hình đen ({}/{} s).",
                s(black_total),
                s(duration)
            ),
        ));
    } else {
        add_spans(
            items,
            "Màn hình đen",
            a.black
                .iter()
                .copied()
                .filter(|(s, e)| {
                    e.min(duration - 0.5) - s.max(0.5)
                        > if *s <= 0.5 || *e >= duration - 0.5 {
                            2.0
                        } else {
                            1.0
                        }
                })
                .collect(),
        );
    }
    if !o.allow_still {
        let frozen = a
            .freeze
            .iter()
            .map(|&(start, end)| {
                (
                    start,
                    end,
                    end - start
                        - a.black
                            .iter()
                            .map(|&(bs, be)| (end.min(be) - start.max(bs)).max(0.0))
                            .sum::<f64>(),
                )
            })
            .filter(|(_, _, seconds)| *seconds > 0.0)
            .collect::<Vec<_>>();
        if frozen.iter().map(|(_, _, s)| s).sum::<f64>() >= duration * 0.6 {
            items.push(QaItem::new(
                QaLevel::Ok,
                "Video chủ yếu là hình tĩnh (ảnh/slide): không xét đoạn đứng hình.",
            ));
        } else {
            add_spans(
                items,
                "Hình đứng yên",
                frozen
                    .into_iter()
                    .filter(|(s, e, n)| e.min(duration - 0.5) - s.max(0.5) > 3.0 && *n > 3.0)
                    .map(|(s, e, _)| (s, e))
                    .collect(),
            );
        }
    }
    let silent = a.silence.iter().map(|(s, e)| e - s).sum::<f64>() >= duration * 0.9;
    if silent {
        items.push(QaItem::new(
            QaLevel::Error,
            "Gần như không có tiếng (câm cả video).",
        ));
    } else {
        add_spans(
            items,
            "Câm",
            a.silence
                .iter()
                .copied()
                .filter(|(s, e)| e.min(duration - 0.5) - s.max(0.5) > 3.0)
                .collect(),
        );
        if let Some(lufs) = a.lufs {
            if lufs < o.target_lufs - 6.0 {
                items.push(QaItem::new(
                    QaLevel::Warning,
                    format!(
                        "Âm lượng tổng {} LUFS, nhỏ hơn nhiều mức nền tảng {} LUFS.",
                        s(lufs),
                        s(o.target_lufs)
                    ),
                ));
            } else if lufs > o.target_lufs + 5.0 {
                items.push(QaItem::new(QaLevel::Warning,format!("Âm lượng tổng {} LUFS, to hơn nhiều mức nền tảng {} LUFS (sẽ bị hạ, dễ méo).",s(lufs),s(o.target_lufs))));
            }
        }
        if let Some(peak) = a.peak.filter(|p| *p > -1.0) {
            items.push(QaItem::new(
                QaLevel::Warning,
                format!(
                    "Đỉnh tiếng {} dBTP vượt -1 dBTP: dễ vỡ tiếng sau khi nền tảng nén lại.",
                    s(peak)
                ),
            ));
        }
        if a.lufs.is_some() || a.peak.is_some() {
            items.push(QaItem::new(
                QaLevel::Ok,
                format!(
                    "Âm lượng {} LUFS, đỉnh {} dBTP.",
                    a.lufs.map_or_else(|| "?".into(), s),
                    a.peak.map_or_else(|| "?".into(), s)
                ),
            ));
        }
    }
}
fn add_spans(items: &mut Vec<QaItem>, label: &str, spans: Vec<(f64, f64)>) {
    for &(start, end) in spans.iter().take(5) {
        let mut item = QaItem::new(
            QaLevel::Warning,
            format!(
                "{label} {} s ({}–{}).",
                s(end - start),
                clock(start),
                clock(end)
            ),
        );
        item.at = Some(start);
        item.end = Some(end);
        items.push(item);
    }
    if spans.len() > 5 {
        let mut item = QaItem::new(
            QaLevel::Warning,
            format!(
                "… và {} đoạn \"{}\" khác (tổng {} s).",
                spans.len() - 5,
                label.to_lowercase(),
                s(spans.iter().skip(5).map(|(s, e)| e - s).sum())
            ),
        );
        item.at = Some(spans[5].0);
        items.push(item);
    }
}
fn parse(log: &[String], duration: f64, decoded: f64, failure: Option<String>) -> Analysis {
    let mut a = Analysis {
        decoded,
        failure,
        ..Default::default()
    };
    let mut freeze_start = None;
    let mut silence_start = None;
    for line in log {
        if let (Some(start), Some(end)) = (value(line, "black_start:"), value(line, "black_end:")) {
            a.black.push((start, end));
        } else if let Some(start) = value(line, "freezedetect.freeze_start:") {
            freeze_start = Some(start);
        } else if let Some(end) = value(line, "freezedetect.freeze_end:") {
            if let Some(start) = freeze_start.take() {
                a.freeze.push((start, end));
            }
        } else if let Some(start) = value(line, "silence_start:") {
            silence_start = Some(start.max(0.0));
        } else if let Some(end) = value(line, "silence_end:") {
            if let Some(start) = silence_start.take() {
                a.silence.push((start, end));
            }
        } else if line.trim_start().starts_with("I:") {
            a.lufs = value(line, "I:");
        } else if line.trim_start().starts_with("Peak:") {
            a.peak = value(line, "Peak:");
        } else if [
            "error while decoding",
            "corrupt",
            "concealing",
            "invalid nal",
            "decode_slice_header error",
            "missing picture",
            "non-existing pps",
            "invalid data found",
        ]
        .iter()
        .any(|term| line.to_ascii_lowercase().contains(term))
        {
            a.decode_errors += 1;
        }
    }
    let end = duration * decoded;
    if let Some(start) = freeze_start
        && end > start
    {
        a.freeze.push((start, end));
    }
    if let Some(start) = silence_start
        && end > start
    {
        a.silence.push((start, end));
    }
    a.lufs = a.lufs.filter(|v| *v > -70.0);
    a
}
fn value(line: &str, key: &str) -> Option<f64> {
    let (_, tail) = line.split_once(key)?;
    tail.split_whitespace()
        .next()?
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}
fn elapsed(start: Instant) -> f64 {
    (start.elapsed().as_secs_f64() * 100.0).round_ties_even() / 100.0
}
fn s(value: f64) -> String {
    format_number((value * 10.0).round_ties_even() / 10.0, 1).replace('.', ",")
}
fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}
