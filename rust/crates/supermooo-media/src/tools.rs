use crate::{
    audio::{self, MixInput, MixRole},
    encoder::{EncoderDetector, EncoderProfile},
    export::{ExportPlan, ExportSettings},
    ffmpeg::{FfmpegError, FfmpegJob, FfmpegRunner, Progress},
    overlay::{
        LogoOverlay, LogoPosition, MaskBox, MaskFilter, MaskRegion, MaskStyle, PercentBox,
        TemporaryDirectory, path_for_filter,
    },
    probe::{MediaInfo, MediaProbe},
    subtitles::{self, AssOptions, Document},
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::cancellation::Cancellation;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConvertFormat {
    Mp4,
    Mp3,
    Wav,
    Flac,
    M4a,
    Gif,
    Webm,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubtitlePresetChoice {
    #[default]
    CapCutYellow,
    NeonCyan,
    ClassicWhite,
    BlackBox,
}
impl SubtitlePresetChoice {
    pub const fn id(self) -> &'static str {
        match self {
            Self::CapCutYellow => "CapCutYellow",
            Self::NeonCyan => "NeonCyan",
            Self::ClassicWhite => "ClassicWhite",
            Self::BlackBox => "BlackBox",
        }
    }
}
impl ConvertFormat {
    pub const ALL: [Self; 7] = [
        Self::Mp4,
        Self::Mp3,
        Self::Wav,
        Self::Flac,
        Self::M4a,
        Self::Gif,
        Self::Webm,
    ];
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
            Self::Flac => "flac",
            Self::M4a => "m4a",
            Self::Gif => "gif",
            Self::Webm => "webm",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnhanceLevel {
    #[default]
    Super,
    Ultra,
    FourK,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SplitMode {
    #[default]
    EqualParts,
    ByDuration,
    SceneChange,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SplitOptions {
    pub mode: SplitMode,
    pub parts: i32,
    pub segment_seconds: f64,
    pub scene_threshold: f64,
    pub min_seconds: f64,
    pub reencode: bool,
}
impl Default for SplitOptions {
    fn default() -> Self {
        Self {
            mode: SplitMode::EqualParts,
            parts: 3,
            segment_seconds: 60.0,
            scene_threshold: 0.3,
            min_seconds: 3.0,
            reencode: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SpeedOptions {
    pub speed_factor: f64,
    pub volume_factor: f64,
    pub reverse: bool,
}

impl Default for SpeedOptions {
    fn default() -> Self {
        Self {
            speed_factor: 1.0,
            volume_factor: 1.0,
            reverse: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MergeAudioOptions {
    pub replace_audio: bool,
    pub audio_volume: f64,
    pub video_volume: f64,
    pub smart_ducking: bool,
}
impl Default for MergeAudioOptions {
    fn default() -> Self {
        Self {
            replace_audio: false,
            audio_volume: 1.0,
            video_volume: 0.3,
            smart_ducking: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BackgroundMusicOptions {
    pub video_volume: f64,
    pub music_volume: f64,
    pub loop_music: bool,
    pub fade_in: f64,
    pub fade_out: f64,
    pub smart_ducking: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WatermarkOptions {
    pub text: String,
    pub position: LogoPosition,
    pub font_size: i32,
    pub opacity: f64,
}
impl Default for WatermarkOptions {
    fn default() -> Self {
        Self {
            text: String::new(),
            position: LogoPosition::BottomRight,
            font_size: 28,
            opacity: 0.85,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MaskOptions {
    pub region: MaskRegion,
    pub style: MaskStyle,
    pub custom: PercentBox,
    pub color: String,
}
impl Default for MaskOptions {
    fn default() -> Self {
        Self {
            region: MaskRegion::Bottom,
            style: MaskStyle::Blur,
            custom: PercentBox::default(),
            color: "black@0.88".into(),
        }
    }
}
impl Default for BackgroundMusicOptions {
    fn default() -> Self {
        Self {
            video_volume: 1.0,
            music_volume: 0.25,
            loop_music: true,
            fade_in: 0.0,
            fade_out: 0.0,
            smart_ducking: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaToolResult {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub message: String,
}

pub struct ConvertOptions<'a> {
    pub format: ConvertFormat,
    pub quality: &'a str,
    pub export: Option<&'a ExportSettings>,
}

pub struct BurnSubtitleOptions<'a> {
    pub style: SubtitlePresetChoice,
    pub font_size: i32,
    pub export: Option<&'a ExportSettings>,
    pub document: Option<Document>,
}

pub const FRAME_PREVIEW_SIZE: [usize; 2] = [640, 360];

pub struct MediaTools {
    paths: AppPaths,
    probe: Arc<MediaProbe>,
    ffmpeg: Arc<FfmpegRunner>,
    encoders: Arc<EncoderDetector>,
}
impl MediaTools {
    pub fn new(
        paths: AppPaths,
        probe: Arc<MediaProbe>,
        ffmpeg: Arc<FfmpegRunner>,
        encoders: Arc<EncoderDetector>,
    ) -> Arc<Self> {
        Arc::new(Self {
            paths,
            probe,
            ffmpeg,
            encoders,
        })
    }

    pub async fn capture_frame(
        &self,
        input: &Path,
        output: &Path,
        at: f64,
        overwrite: bool,
        cancel: &Cancellation,
    ) -> AppResult<(f64, f64)> {
        if !at.is_finite() || at < 0.0 {
            return Err("Mốc chụp khung không hợp lệ.".into());
        }
        let info = self.require_video(input, cancel).await?;
        let video = info.video.as_ref().ok_or("Nguồn không có hình.")?;
        let duration = video
            .duration_seconds
            .filter(|seconds| *seconds > 0.0)
            .unwrap_or(info.duration_seconds);
        if duration <= 0.0 {
            return Err("Không xác định được thời lượng hình.".into());
        }
        crate::stage::protect_output(output, &[input])?;
        let last = (duration - 0.1_f64.max(1.0 / video.fps.max(1.0))).max(0.0);
        let at = at.min(last);
        let mut args = vec![
            "-ss".into(),
            format_number(at, 6).into(),
            "-i".into(),
            std::path::absolute(input)?.into_os_string(),
            "-map".into(),
            "0:V:0".into(),
            "-frames:v".into(),
            "1".into(),
            "-an".into(),
        ];
        match output
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("jpg" | "jpeg") => args.extend(string_args(&["-q:v", "2", "-update", "1"])),
            Some("rgb") => {
                let [w, h] = FRAME_PREVIEW_SIZE;
                let fit = format!(
                    "scale={w}:{h}:force_original_aspect_ratio=decrease:reset_sar=1,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:black"
                );
                args.extend(string_args(&[
                    "-vf", &fit, "-c:v", "rawvideo", "-pix_fmt", "rgb24", "-f", "rawvideo",
                ]));
            }
            _ => return Err("Định dạng chụp khung không hợp lệ.".into()),
        }
        let mut job = FfmpegJob::new(args, Some(output.into()), None, "Chụp khung hình");
        job.light = true;
        job.replace_existing = overwrite;
        self.ffmpeg.run(job, None, cancel).await?;
        Ok((at, last))
    }

    pub async fn enhance(
        &self,
        input: &Path,
        options: (EnhanceLevel, bool),
        folder: Option<&Path>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        let info = self.require_video(input, cancel).await?;
        let (filter, quality) = match options.0 {
            EnhanceLevel::FourK => (
                "scale=-2:2160:flags=lanczos,unsharp=lx=7:ly=7:la=1.2:cx=7:cy=7:ca=0.6,eq=contrast=1.08:saturation=1.20:brightness=0.01",
                15,
            ),
            EnhanceLevel::Ultra => (
                "scale=-2:1080:flags=lanczos,unsharp=lx=7:ly=7:la=1.15:cx=7:cy=7:ca=0.65,eq=contrast=1.08:saturation=1.22:brightness=0.015",
                16,
            ),
            EnhanceLevel::Super => (
                "unsharp=lx=5:ly=5:la=0.95:cx=5:cy=5:ca=0.55,eq=contrast=1.06:saturation=1.18:brightness=0.01",
                16,
            ),
        };
        let post = if options.1 {
            let audio_filter = format!(
                "loudnorm=I=-16:TP=-1.5:LRA=11,{},acompressor=threshold=-12dB:ratio=2.5:attack=5:release=50",
                audio::FINITE_SAMPLES_FILTER
            );
            string_args(&[
                "-af",
                &audio_filter,
                "-c:a",
                "aac",
                "-b:a",
                "320k",
                "-movflags",
                "+faststart",
            ])
        } else {
            string_args(&["-c:a", "copy", "-movflags", "+faststart"])
        };
        let output = self.output_path(folder, input, "enhanced", "mp4")?;
        let mut args = input_args(input);
        args.extend(["-vf".into(), filter.into()]);
        self.run_video(
            FfmpegJob::new(
                args,
                Some(output.clone()),
                Some(info.duration_seconds),
                "Nâng chất lượng",
            ),
            post,
            VideoEncoding {
                quality,
                preset: "medium",
            },
            progress,
            cancel,
        )
        .await?;
        done(output, "Đã nâng chất lượng video.")
    }

    pub async fn compress(
        &self,
        input: &Path,
        crf: i32,
        folder: Option<&Path>,
        export: Option<&ExportSettings>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        if !(15..=40).contains(&crf) {
            return Err("CRF nén phải từ 15 đến 40.".into());
        }
        let info = self.require_video(input, cancel).await?;
        let output = self.output_path(folder, input, "compressed", "mp4")?;
        if let Some(plan) = ExportPlan::resolve_for(
            export,
            display_size_or_default(&info),
            info.video.as_ref().map_or(0.0, |video| video.fps),
            None,
        ) {
            self.run_video_with_plan(
                FfmpegJob::new(
                    framed_args(input, &plan, &info, None),
                    Some(output.clone()),
                    Some(info.duration_seconds),
                    "Nén media",
                ),
                plan.audio_args(),
                VideoEncoding {
                    quality: crf,
                    preset: "slow",
                },
                Some(&plan),
                progress,
                cancel,
            )
            .await?;
        } else {
            self.run_video(
                FfmpegJob::new(
                    input_args(input),
                    Some(output.clone()),
                    Some(info.duration_seconds),
                    "Nén media",
                ),
                string_args(&["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"]),
                VideoEncoding {
                    quality: crf,
                    preset: "slow",
                },
                progress,
                cancel,
            )
            .await?;
        }
        let before = std::fs::metadata(input)?.len();
        let after = std::fs::metadata(&output)?.len();
        let cut = if before > 0 {
            ((1.0 - after as f64 / before as f64) * 1000.0).round_ties_even() / 10.0
        } else {
            0.0
        };
        done(
            output,
            &format!("Đã nén, giảm {}% dung lượng.", format_number(cut, 1)),
        )
    }

    pub async fn change_speed(
        &self,
        input: &Path,
        options: SpeedOptions,
        folder: Option<&Path>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        let SpeedOptions {
            speed_factor: speed,
            volume_factor: volume,
            reverse,
        } = options;
        if !speed.is_finite() || !(0.25..=4.0).contains(&speed) {
            return Err("Tốc độ phải từ 0.25x đến 4x.".into());
        }
        if !volume.is_finite() || !(0.0..=4.0).contains(&volume) {
            return Err("Âm lượng phải từ 0 đến 4 lần.".into());
        }
        let info = self.require_video(input, cancel).await?;
        let (mut video_filters, mut audio_filters) = (Vec::new(), Vec::new());
        if reverse {
            video_filters.push("reverse".into());
            audio_filters.push("areverse".into());
        } else if (speed - 1.0).abs() > 1e-6 {
            video_filters.push(format!("setpts={}*PTS", format_number(1.0 / speed, 6)));
            audio_filters.push(tempo_chain(speed)?);
        }
        if (volume - 1.0).abs() > 1e-6 {
            audio_filters.push(format!("volume={}", format_number(volume, 3)));
        }
        let suffix = if reverse {
            "reversed".into()
        } else if (speed - 1.0).abs() > 1e-6 {
            format!("speed_{}x", format_number(speed, 2))
        } else {
            format!("vol_{}pct", (volume * 100.0).round_ties_even() as i32)
        };
        let output = self.output_path(folder, input, &suffix, "mp4")?;
        let mut args = input_args(input);
        if !video_filters.is_empty() {
            args.extend(["-vf".into(), video_filters.join(",").into()]);
        }
        if info.audio.is_some() && !audio_filters.is_empty() {
            args.extend(["-af".into(), audio_filters.join(",").into()]);
        }
        let post = if info.audio.is_some() {
            string_args(&["-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart"])
        } else {
            string_args(&["-an", "-movflags", "+faststart"])
        };
        let duration = info.duration_seconds / if reverse { 1.0 } else { speed };
        self.run_video(
            FfmpegJob::new(
                args,
                Some(output.clone()),
                Some(duration),
                "Điều chỉnh tốc độ",
            ),
            post,
            VideoEncoding {
                quality: 18,
                preset: "fast",
            },
            progress,
            cancel,
        )
        .await?;
        done(output, "Đã điều chỉnh tốc độ/âm lượng.")
    }

    pub async fn merge_audio(
        &self,
        input: &Path,
        voice: &Path,
        options: MergeAudioOptions,
        folder: Option<&Path>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        let output = self.output_path(folder, input, "dubbed", "mp4")?;
        self.merge_audio_to(input, voice, options, &output, progress, cancel)
            .await
    }

    pub async fn merge_audio_to(
        &self,
        input: &Path,
        voice: &Path,
        options: MergeAudioOptions,
        output: &Path,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        if [options.audio_volume, options.video_volume]
            .into_iter()
            .any(|volume| !volume.is_finite() || volume < 0.0)
        {
            return Err("Âm lượng phải không âm và hữu hạn.".into());
        }
        let info = self.require_video(input, cancel).await?;
        audio::require_audio(&self.probe, voice, cancel).await?;
        if info.duration_seconds <= 0.0 {
            return Err("Không xác định được thời lượng video.".into());
        }
        let mut inputs = Vec::new();
        if !options.replace_audio && info.audio.is_some() {
            inputs.push(MixInput::new(
                "0:a",
                MixRole::Original,
                options.video_volume,
            ));
        }
        inputs.push(MixInput::new("1:a", MixRole::Voice, options.audio_volume));
        let graph = audio::build_graph(
            &inputs,
            info.duration_seconds,
            options.smart_ducking,
            "aout",
            audio::DUCK_DB,
        )?;
        let mut args = input_args(input);
        args.extend([
            "-i".into(),
            voice.as_os_str().into(),
            "-filter_complex".into(),
            graph.filter.into(),
            "-map".into(),
            "0:v:0".into(),
            "-map".into(),
            format!("[{}]", graph.output_label).into(),
        ]);
        args.extend(string_args(&[
            "-c:v", "copy", "-c:a", "aac", "-b:a", "256k", "-t",
        ]));
        args.extend([
            format_number(info.duration_seconds, 3).into(),
            "-movflags".into(),
            "+faststart".into(),
        ]);
        self.run(
            args,
            output.to_owned(),
            &info,
            "Đã ghép âm thanh vào video.",
            progress,
            cancel,
        )
        .await
    }

    pub async fn background_music(
        &self,
        input: &Path,
        music: &Path,
        options: BackgroundMusicOptions,
        folder: Option<&Path>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        if [
            options.video_volume,
            options.music_volume,
            options.fade_in,
            options.fade_out,
        ]
        .into_iter()
        .any(|value| !value.is_finite() || value < 0.0)
        {
            return Err("Âm lượng và thời gian fade phải không âm và hữu hạn.".into());
        }
        let info = self.require_video(input, cancel).await?;
        audio::require_audio(&self.probe, music, cancel).await?;
        let mut pre_filter = Vec::new();
        if options.fade_in > 0.0 {
            pre_filter.push(format!(
                "afade=t=in:st=0:d={}",
                format_number(options.fade_in, 2)
            ));
        }
        if options.fade_out > 0.0 {
            pre_filter.push(format!(
                "afade=t=out:st={}:d={}",
                format_number((info.duration_seconds - options.fade_out).max(0.0), 2),
                format_number(options.fade_out, 2)
            ));
        }
        let mut inputs = Vec::new();
        if info.audio.is_some() {
            inputs.push(MixInput::new(
                "0:a",
                MixRole::Original,
                options.video_volume,
            ));
        }
        let mut bgm = MixInput::new("1:a", MixRole::Bgm, options.music_volume);
        if !pre_filter.is_empty() {
            bgm.pre_filter = Some(pre_filter.join(","));
        }
        inputs.push(bgm);
        let graph = audio::build_graph(
            &inputs,
            info.duration_seconds,
            options.smart_ducking && info.audio.is_some(),
            "aout",
            audio::DUCK_DB,
        )?;
        let output = self.output_path(folder, input, "with_bgm", "mp4")?;
        let mut args = input_args(input);
        if options.loop_music {
            args.extend(string_args(&["-stream_loop", "-1"]));
        }
        args.extend([
            "-i".into(),
            music.as_os_str().into(),
            "-filter_complex".into(),
            graph.filter.into(),
            "-map".into(),
            "0:v:0".into(),
            "-map".into(),
            format!("[{}]", graph.output_label).into(),
        ]);
        args.extend(string_args(&[
            "-c:v", "copy", "-c:a", "aac", "-b:a", "192k", "-t",
        ]));
        args.extend([
            format_number(info.duration_seconds, 3).into(),
            "-movflags".into(),
            "+faststart".into(),
        ]);
        self.run(args, output, &info, "Đã thêm nhạc nền.", progress, cancel)
            .await
    }

    pub async fn watermark(
        &self,
        input: &Path,
        logo: Option<&Path>,
        options: &WatermarkOptions,
        folder: Option<&Path>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        if !options.opacity.is_finite() {
            return Err("Độ mờ logo không hợp lệ.".into());
        }
        let info = self.require_video(input, cancel).await?;
        let (width, height) = display_size_or_default(&info);
        let output = self.output_path(folder, input, "watermarked", "mp4")?;
        let mut args = input_args(&std::path::absolute(input)?);
        let mut working_directory = None;
        let work;
        let message;
        if let Some(logo) = logo {
            if !logo.is_file() {
                return Err("Không tìm thấy ảnh logo.".into());
            }
            let graph = LogoOverlay {
                position: options.position,
                opacity: options.opacity,
                max_width_percent: 15.0,
                x: None,
                y: None,
            }
            .build(width, height, "1:v", "0:v", "vout")?;
            args.extend([
                "-loop".into(),
                "1".into(),
                "-i".into(),
                logo.as_os_str().into(),
                "-filter_complex".into(),
                graph.into(),
            ]);
            args.extend(string_args(&["-map", "[vout]", "-map", "0:a?", "-t"]));
            args.push(format_number(info.duration_seconds, 3).into());
            message = "Đã chèn logo.";
            work = None;
        } else {
            if options.text.trim().is_empty() {
                return Err("Nhập chữ hoặc chọn ảnh logo.".into());
            }
            work = Some(TemporaryDirectory::new(&self.paths, "aivs-wm")?);
            let directory = work
                .as_ref()
                .ok_or("Không tạo được thư mục watermark.")?
                .path();
            std::fs::write(directory.join("text.txt"), options.text.as_bytes())?;
            let position = match options.position {
                LogoPosition::TopLeft => "x=20:y=20",
                LogoPosition::BottomLeft => "x=20:y=h-th-20",
                LogoPosition::BottomRight => "x=w-tw-20:y=h-th-20",
                LogoPosition::Center => "x=(w-tw)/2:y=(h-th)/2",
                LogoPosition::TopRight => "x=w-tw-20:y=20",
            };
            let font = supermooo_core::platform::fonts()?.join("arial.ttf");
            if !font.is_file() {
                return Err("Không tìm thấy font Arial trong thư mục font Windows.".into());
            }
            let filter = format!(
                "drawtext=textfile=text.txt:expansion=none:fontfile='{}':fontcolor=white@{}:fontsize={}:{position}:box=1:boxcolor=black@0.4:boxborderw=4",
                path_for_filter(&font),
                format_number(options.opacity.clamp(0.0, 1.0), 2),
                options.font_size.clamp(8, 200)
            );
            args.extend(["-vf".into(), filter.into()]);
            working_directory = Some(directory.into());
            message = "Đã chèn chữ.";
        }
        let mut job = FfmpegJob::new(
            args,
            Some(output.clone()),
            Some(info.duration_seconds),
            "Chèn logo/chữ",
        );
        job.working_directory = working_directory;
        self.run_video(
            job,
            string_args(&["-c:a", "copy", "-movflags", "+faststart"]),
            VideoEncoding {
                quality: 18,
                preset: "fast",
            },
            progress,
            cancel,
        )
        .await?;
        drop(work);
        done(output, message)
    }

    pub async fn mask_region(
        &self,
        input: &Path,
        options: &MaskOptions,
        folder: Option<&Path>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        let info = self.require_video(input, cancel).await?;
        let (width, height) = display_size_or_default(&info);
        let rect = if options.region == MaskRegion::Custom {
            MaskBox::from_percent(options.custom, width, height)?
        } else {
            MaskBox::preset(options.region, width, height)?
        };
        let color = if options.color.trim().is_empty() {
            "black@0.88"
        } else {
            &options.color
        };
        let graph = MaskFilter {
            style: options.style,
            color,
            ..Default::default()
        }
        .build("0:v", "vout", rect)?;
        let suffix = match options.style {
            MaskStyle::Blur => "masked_blur",
            MaskStyle::Gradient => "masked_gradient",
            MaskStyle::BlackBox => "masked_blackbox",
            MaskStyle::ColorBox => "masked_colorbox",
        };
        let output = self.output_path(folder, input, suffix, "mp4")?;
        let mut args = input_args(input);
        args.extend(["-filter_complex".into(), graph.into()]);
        args.extend(string_args(&["-map", "[vout]", "-map", "0:a?"]));
        self.run_video(
            FfmpegJob::new(
                args,
                Some(output.clone()),
                Some(info.duration_seconds),
                "Che vùng phụ đề",
            ),
            string_args(&["-c:a", "copy", "-movflags", "+faststart"]),
            VideoEncoding {
                quality: 18,
                preset: "fast",
            },
            progress,
            cancel,
        )
        .await?;
        done(output, "Đã che vùng phụ đề.")
    }

    pub async fn burn_subtitles(
        &self,
        input: &Path,
        subtitle: &Path,
        folder: Option<&Path>,
        options: BurnSubtitleOptions<'_>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        let output = self.output_path(folder, input, "subtitled", "mp4")?;
        self.render_subtitles(
            input,
            subtitle,
            &output,
            (false, Some(options)),
            progress,
            cancel,
        )
        .await
    }

    pub async fn burn_subtitles_to(
        &self,
        input: &Path,
        subtitle: &Path,
        output: &Path,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        self.burn_subtitles_to_with_overwrite(input, subtitle, output, true, progress, cancel)
            .await
    }

    pub async fn burn_subtitles_to_with_overwrite(
        &self,
        input: &Path,
        subtitle: &Path,
        output: &Path,
        overwrite: bool,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        self.render_subtitles(input, subtitle, output, (overwrite, None), progress, cancel)
            .await
    }

    async fn render_subtitles(
        &self,
        input: &Path,
        subtitle: &Path,
        output: &Path,
        (overwrite, options): (bool, Option<BurnSubtitleOptions<'_>>),
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        let info = self.require_video(input, cancel).await?;
        if !subtitle.is_file() {
            return Err("Không tìm thấy file phụ đề.".into());
        }
        let extension = subtitle
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !matches!(extension.as_str(), "srt" | "ass" | "ssa" | "vtt") {
            return Err("File phụ đề phải là SRT, ASS, SSA hoặc VTT.".into());
        }
        let work = TemporaryDirectory::new(&self.paths, "aivs-subs")?;
        let source_size = display_size_or_default(&info);
        let plan = ExportPlan::resolve_for(
            options.as_ref().and_then(|options| options.export),
            source_size,
            info.video.as_ref().map_or(0.0, |video| video.fps),
            None,
        );
        let file = if let Some(options) = options
            && let Some(document) = options.document
        {
            let (width, height) = plan
                .as_ref()
                .map_or(source_size, |plan| (plan.width, plan.height));
            let mut style = subtitles::presets()?
                .iter()
                .find(|preset| preset.id == options.style.id())
                .ok_or("Không tìm thấy kiểu phụ đề.")?
                .style
                .clone();
            style.font_size = (f64::from(options.font_size.clamp(16, 120))
                * f64::from(width.min(height))
                / 1080.0)
                .round_ties_even()
                .max(8.0) as i32;
            let ass = subtitles::ass(
                &document,
                &style,
                &AssOptions {
                    width,
                    height,
                    source_time: false,
                    trim_start: 0.0,
                    speed: 1.0,
                    duration: info.duration_seconds,
                },
            )?;
            tokio::fs::write(work.path().join("subs.ass"), ass).await?;
            "subs.ass".to_owned()
        } else {
            let file = format!("subs.{extension}");
            tokio::fs::copy(subtitle, work.path().join(&file)).await?;
            file
        };
        let filter = format!("subtitles={file}");
        let input = std::path::absolute(input)?;
        let args = if let Some(plan) = &plan {
            framed_args(&input, plan, &info, Some(&filter))
        } else {
            let mut args = input_args(&input);
            args.extend(["-vf".into(), filter.into()]);
            args
        };
        let mut job = FfmpegJob::new(
            args,
            Some(output.to_owned()),
            Some(info.duration_seconds),
            "Gắn phụ đề",
        );
        job.working_directory = Some(work.path().into());
        job.replace_existing = overwrite;
        self.run_video_with_plan(
            job,
            plan.as_ref().map_or_else(
                || string_args(&["-c:a", "copy", "-movflags", "+faststart"]),
                |plan| {
                    let mut args = plan.audio_args();
                    args.extend(["-movflags".into(), "+faststart".into()]);
                    args
                },
            ),
            VideoEncoding {
                quality: 18,
                preset: "fast",
            },
            plan.as_ref(),
            progress,
            cancel,
        )
        .await?;
        done(output.to_owned(), "Đã gắn phụ đề vào video.")
    }

    pub async fn split(
        &self,
        input: &Path,
        options: SplitOptions,
        folder: Option<&Path>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        let SplitOptions {
            mode,
            parts,
            segment_seconds,
            scene_threshold,
            min_seconds,
            reencode,
        } = options;
        let info = self.probe.probe(input, cancel).await?;
        if mode == SplitMode::SceneChange && info.video.is_none() {
            return Err("Dò chuyển cảnh cần tệp có video.".into());
        }
        let total = info.duration_seconds;
        if !total.is_finite() || total <= 0.0 {
            return Err("Không xác định được thời lượng tệp.".into());
        }
        let scan = if mode == SplitMode::SceneChange {
            0.3
        } else {
            0.0
        };
        let mut minimum = 0.5;
        let mut cuts = Vec::new();
        match mode {
            SplitMode::EqualParts => {
                if !(2..=500).contains(&parts) {
                    return Err("Số phần từ 2 đến 500.".into());
                }
                for index in 1..parts {
                    cuts.push(total * f64::from(index) / f64::from(parts));
                }
            }
            SplitMode::ByDuration => {
                if !segment_seconds.is_finite() || segment_seconds < 1.0 {
                    return Err("Mỗi phần tối thiểu 1 giây.".into());
                }
                let mut at = segment_seconds;
                while at < total {
                    cuts.push(at);
                    if cuts.len() > 500 {
                        return Err("Vượt giới hạn 500 đoạn; tăng thời lượng mỗi phần.".into());
                    }
                    at += segment_seconds;
                }
            }
            SplitMode::SceneChange => {
                if !scene_threshold.is_finite() || !(0.05..=0.9).contains(&scene_threshold) {
                    return Err("Ngưỡng chuyển cảnh từ 0,05 đến 0,9.".into());
                }
                if !min_seconds.is_finite() || min_seconds < 0.5 {
                    return Err("Độ dài tối thiểu mỗi đoạn là 0,5 giây.".into());
                }
                minimum = min_seconds;
                let work = TemporaryDirectory::new(&self.paths, "aivs-scene")?;
                let mut args = input_args(&std::path::absolute(input)?);
                args.extend(string_args(&["-an", "-sn", "-vf"]));
                args.push(format!("scale=320:-2:flags=fast_bilinear,select='gt(scene,{})',metadata=print:file=scenes.txt", format_number(scene_threshold, 3)).into());
                args.extend(string_args(&["-f", "null", "-"]));
                let mut job = FfmpegJob::new(args, None, Some(total), "Dò chuyển cảnh");
                job.working_directory = Some(work.path().to_path_buf());
                self.ffmpeg
                    .run(
                        job,
                        scaled_progress(progress.clone(), 0.0, scan, "Dò chuyển cảnh".into()),
                        cancel,
                    )
                    .await?;
                let metadata = work.path().join("scenes.txt");
                match tokio::fs::read_to_string(metadata).await {
                    Ok(metadata) => {
                        for line in metadata.lines() {
                            if let Some((_, time)) = line.split_once("pts_time:")
                                && let Some(time) = time.split_whitespace().next()
                                && let Ok(time) = time.parse::<f64>()
                                && time.is_finite()
                            {
                                cuts.push(time);
                            }
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        cuts.sort_by(f64::total_cmp);
        let mut ranges = Vec::new();
        let mut start = 0.0;
        for cut in cuts {
            if cut - start >= minimum && total - cut >= minimum {
                ranges.push((start, cut));
                start = cut;
            }
        }
        if total > start {
            ranges.push((start, total));
        }
        if ranges.len() < 2 {
            return Err("Không tách được: chỉ ra một đoạn.".into());
        }
        if ranges.len() > 500 {
            return Err(
                "Vượt giới hạn 500 đoạn; tăng ngưỡng, độ dài tối thiểu hoặc thời lượng mỗi phần."
                    .into(),
            );
        }
        let root = match folder {
            Some(folder) => folder.to_path_buf(),
            None => self.paths.output_root(None)?.join("MediaTools"),
        };
        std::fs::create_dir_all(&root)?;
        let base = input.file_stem().unwrap_or_default().to_string_lossy();
        let mut directory = root.join(format!("{base}_split"));
        let mut suffix = 2;
        while directory.exists() {
            directory = root.join(format!("{base}_split_{suffix}"));
            suffix += 1;
        }
        std::fs::create_dir_all(&directory)?;
        let mut first = None;
        let mut size = 0;
        for (index, (from, to)) in ranges.iter().enumerate() {
            cancel.check()?;
            let extension = if info.video.is_some() {
                "mp4"
            } else {
                input
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or("m4a")
            };
            let output = directory.join(format!("{base}_{:03}.{extension}", index + 1));
            let part_progress = scaled_progress(
                progress.clone(),
                scan + (1.0 - scan) * index as f64 / ranges.len() as f64,
                (1.0 - scan) / ranges.len() as f64,
                format!("Cắt đoạn {}/{}", index + 1, ranges.len()),
            );
            let mut args: Vec<OsString> = vec![
                "-ss".into(),
                format_number(*from, 3).into(),
                "-t".into(),
                format_number(to - from, 3).into(),
                "-i".into(),
                input.as_os_str().into(),
            ];
            let mut copied = false;
            if !reencode {
                let mut copy = args.clone();
                copy.extend(string_args(&[
                    "-c",
                    "copy",
                    "-avoid_negative_ts",
                    "make_zero",
                    "-movflags",
                    "+faststart",
                ]));
                match self
                    .ffmpeg
                    .run(
                        FfmpegJob::new(copy, Some(output.clone()), Some(to - from), "Tách video"),
                        part_progress.clone(),
                        cancel,
                    )
                    .await
                {
                    Ok(_) => copied = true,
                    Err(error)
                        if !cancel.is_cancelled()
                            && error.downcast_ref::<FfmpegError>().is_some() => {}
                    Err(error) => return Err(error),
                }
            }
            if !copied && info.video.is_some() {
                self.run_video(
                    FfmpegJob::new(args, Some(output.clone()), Some(to - from), "Tách video"),
                    string_args(&["-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart"]),
                    VideoEncoding {
                        quality: 18,
                        preset: "fast",
                    },
                    part_progress,
                    cancel,
                )
                .await?;
            } else if !copied {
                args.extend(string_args(&["-c:a", "aac", "-b:a", "256k"]));
                self.ffmpeg
                    .run(
                        FfmpegJob::new(args, Some(output.clone()), Some(to - from), "Tách video"),
                        part_progress,
                        cancel,
                    )
                    .await?;
            }
            first.get_or_insert(output.clone());
            size += std::fs::metadata(output)?.len();
        }
        Ok(MediaToolResult {
            path: first.ok_or("Không có file đầu ra.")?,
            size_bytes: size,
            message: format!(
                "Đã tách {} đoạn vào thư mục {}.",
                ranges.len(),
                directory.display()
            ),
        })
    }

    pub async fn concat(
        &self,
        inputs: &[PathBuf],
        folder: Option<&Path>,
        export: Option<&ExportSettings>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        if inputs.len() < 2 {
            return Err("Nối clip cần ít nhất 2 tệp.".into());
        }
        let mut infos = Vec::with_capacity(inputs.len());
        for input in inputs {
            let info = self.require_video(input, cancel).await?;
            if !info.duration_seconds.is_finite() || info.duration_seconds <= 0.0 {
                return Err(format!("{} phải có thời lượng hợp lệ.", input.display()).into());
            }
            infos.push(info);
        }
        let folder = folder.map_or(
            self.paths.output_root(None)?.join("MediaTools"),
            Path::to_path_buf,
        );
        let stem = inputs[0].file_stem().unwrap_or_default().to_string_lossy();
        let output = self.output_path(Some(&folder), Path::new(stem.as_ref()), "joined", "mp4")?;
        let duration: f64 = infos.iter().map(|info| info.duration_seconds).sum();
        let plan = ExportPlan::resolve_for(
            export,
            display_size_or_default(&infos[0]),
            infos[0].video.as_ref().map_or(0.0, |video| video.fps),
            None,
        );
        if plan.is_none() && compatible(&infos) {
            let work = TemporaryDirectory::new(&self.paths, "aivs-concat")?;
            let manifest = work.path().join("list.txt");
            tokio::fs::write(&manifest, super::ffmpeg::concat_list(inputs)?).await?;
            let mut args = string_args(&["-f", "concat", "-safe", "0", "-i"]);
            args.push(manifest.into_os_string());
            args.extend(string_args(&["-c", "copy", "-movflags", "+faststart"]));
            match self
                .ffmpeg
                .run(
                    FfmpegJob::new(args, Some(output.clone()), Some(duration), "Nối clip"),
                    progress.clone(),
                    cancel,
                )
                .await
            {
                Ok(_) => {
                    return done(
                        output,
                        &format!("Đã nối {} clip (giữ nguyên chất lượng).", inputs.len()),
                    );
                }
                Err(error)
                    if !cancel.is_cancelled() && error.downcast_ref::<FfmpegError>().is_some() => {}
                Err(error) => return Err(error),
            }
        }
        let (width, height) = plan.as_ref().map_or_else(
            || display_size_or_default(&infos[0]),
            |plan| (plan.width, plan.height),
        );
        let (width, height) = (width + width % 2, height + height % 2);
        let fps = plan.as_ref().map_or_else(
            || {
                infos[0]
                    .video
                    .as_ref()
                    .map_or(30.0, |video| video.fps)
                    .round()
                    .clamp(1.0, 120.0)
            },
            |plan| f64::from(plan.frame_rate()),
        );
        let fps_text = format_number(fps, 3);
        let mut args = Vec::new();
        let mut filters = Vec::new();
        for (index, input) in inputs.iter().enumerate() {
            args.extend(["-i".into(), input.as_os_str().into()]);
            if let Some(plan) = &plan {
                let fit = format!("fit{index}");
                filters.push(plan.fit_graph_as(
                    &format!("{index}:v"),
                    &fit,
                    display_size_or_default(&infos[index]),
                ));
                filters.push(format!(
                    "[{fit}]fps={fps_text},setsar=1,format=yuv420p,settb=AVTB,setpts=PTS-STARTPTS[v{index}]"
                ));
            } else {
                filters.push(format!("[{index}:v]scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,fps={fps_text},setsar=1,format=yuv420p,settb=AVTB,setpts=PTS-STARTPTS[v{index}]"));
            }
            let duration = format_number(infos[index].duration_seconds, 3);
            filters.push(if infos[index].audio.is_some() {
                format!("[{index}:a]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,apad,atrim=duration={duration},asetpts=PTS-STARTPTS[a{index}]")
            } else {
                format!("anullsrc=r=48000:cl=stereo,atrim=duration={duration},asetpts=PTS-STARTPTS[a{index}]")
            });
        }
        let labels: String = (0..inputs.len())
            .map(|index| format!("[v{index}][a{index}]"))
            .collect();
        filters.push(format!(
            "{labels}concat=n={}:v=1:a=1[vout][aout]",
            inputs.len()
        ));
        args.extend([
            "-filter_complex".into(),
            filters.join(";").into(),
            "-map".into(),
            "[vout]".into(),
            "-map".into(),
            "[aout]".into(),
        ]);
        let post = plan.as_ref().map_or_else(
            || {
                string_args(&[
                    "-c:a",
                    "aac",
                    "-b:a",
                    "192k",
                    "-ar",
                    "48000",
                    "-movflags",
                    "+faststart",
                ])
            },
            |plan| {
                let mut args = plan.audio_args();
                args.extend(["-movflags".into(), "+faststart".into()]);
                args
            },
        );
        self.run_video_with_plan(
            FfmpegJob::new(args, Some(output.clone()), Some(duration), "concat"),
            post,
            VideoEncoding {
                quality: 18,
                preset: "fast",
            },
            plan.as_ref(),
            progress,
            cancel,
        )
        .await?;
        done(output, &format!("Đã nối {} clip.", inputs.len()))
    }

    async fn require_video(&self, input: &Path, cancel: &Cancellation) -> AppResult<MediaInfo> {
        let info = self.probe.probe(input, cancel).await?;
        if info.video.is_none() {
            return Err("Tệp nguồn không có luồng video.".into());
        }
        Ok(info)
    }

    pub async fn convert(
        &self,
        input: &Path,
        options: ConvertOptions<'_>,
        folder: Option<&Path>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        let ConvertOptions {
            format,
            quality,
            export,
        } = options;
        let info = self.probe.probe(input, cancel).await?;
        if format == ConvertFormat::Mp4 && info.video.is_none() {
            return Err("Đổi sang MP4 cần file có video.".into());
        }
        let output = self.output_path(folder, input, "converted", format.extension())?;
        if format == ConvertFormat::Mp4
            && let Some(plan) = ExportPlan::resolve_for(
                export,
                display_size_or_default(&info),
                info.video.as_ref().map_or(0.0, |video| video.fps),
                None,
            )
        {
            let crf = match quality {
                "Ultra" => 15,
                "High" => 18,
                _ => 22,
            };
            self.run_video_with_plan(
                FfmpegJob::new(
                    framed_args(input, &plan, &info, None),
                    Some(output.clone()),
                    Some(info.duration_seconds),
                    "convert",
                ),
                plan.audio_args(),
                VideoEncoding {
                    quality: crf,
                    preset: "medium",
                },
                Some(&plan),
                progress,
                cancel,
            )
            .await?;
            return done(output, "Converted to MP4.");
        }
        let mut args = input_args(input);
        let codec = match format {
            ConvertFormat::Mp4 => {
                let crf = match quality {
                    "Ultra" => 15,
                    "High" => 18,
                    _ => 22,
                };
                self.run_video(
                    FfmpegJob::new(
                        args,
                        Some(output.clone()),
                        Some(info.duration_seconds),
                        "Đổi định dạng",
                    ),
                    string_args(&["-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart"]),
                    VideoEncoding {
                        quality: crf,
                        preset: "medium",
                    },
                    progress,
                    cancel,
                )
                .await?;
                return done(output, "Đã đổi sang MP4.");
            }
            ConvertFormat::Mp3 => vec!["-vn", "-c:a", "libmp3lame", "-b:a", "320k"],
            ConvertFormat::Wav => vec!["-vn", "-c:a", "pcm_s16le"],
            ConvertFormat::Flac => vec!["-vn", "-c:a", "flac", "-compression_level", "8"],
            ConvertFormat::M4a => vec!["-vn", "-c:a", "aac", "-b:a", "320k"],
            ConvertFormat::Gif => vec![
                "-vf",
                "fps=18,scale=540:-2:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=256[p];[s1][p]paletteuse=dither=bayer",
            ],
            ConvertFormat::Webm => vec![
                "-c:v",
                "libvpx-vp9",
                "-crf",
                "24",
                "-b:v",
                "0",
                "-c:a",
                "libopus",
                "-b:a",
                "192k",
            ],
        };
        args.extend(codec.into_iter().map(OsString::from));
        self.run(
            args,
            output,
            &info,
            "Đã đổi định dạng media.",
            progress,
            cancel,
        )
        .await
    }

    pub async fn extract_audio(
        &self,
        input: &Path,
        format: ConvertFormat,
        bitrate: &str,
        folder: Option<&Path>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        let info = self.probe.probe(input, cancel).await?;
        if info.audio.is_none() {
            return Err("File nguồn không có âm thanh.".into());
        }
        let output = self.output_path(folder, input, "audio", format.extension())?;
        let mut args = input_args(input);
        let bitrate = if (3..=4).contains(&bitrate.len())
            && bitrate.ends_with('k')
            && bitrate[..bitrate.len() - 1]
                .bytes()
                .all(|byte| byte.is_ascii_digit())
        {
            bitrate
        } else {
            "320k"
        };
        let codec = match format {
            ConvertFormat::Wav => vec!["-vn", "-c:a", "pcm_s16le"],
            ConvertFormat::Flac => vec!["-vn", "-c:a", "flac", "-compression_level", "8"],
            ConvertFormat::Mp3 => vec!["-vn", "-c:a", "libmp3lame", "-b:a", bitrate],
            _ => return Err("Tách âm thanh chỉ hỗ trợ MP3, WAV hoặc FLAC.".into()),
        };
        args.extend(codec.into_iter().map(OsString::from));
        self.run(args, output, &info, "Đã tách âm thanh.", progress, cancel)
            .await
    }

    pub async fn trim(
        &self,
        input: &Path,
        range: (&str, &str),
        reencode: bool,
        folder: Option<&Path>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        let info = self.probe.probe(input, cancel).await?;
        let from = parse_time(range.0)?;
        let to = parse_time(range.1)?;
        if to <= from {
            return Err("Thời điểm kết thúc phải sau thời điểm bắt đầu.".into());
        }
        if from >= info.duration_seconds {
            return Err("Thời điểm bắt đầu vượt thời lượng file.".into());
        }
        let duration = to.min(info.duration_seconds) - from;
        let extension = if info.video.is_some() {
            "mp4"
        } else {
            input
                .extension()
                .and_then(|extension| extension.to_str())
                .unwrap_or("m4a")
        };
        let output = self.output_path(folder, input, "trimmed", extension)?;
        let range: Vec<OsString> = vec![
            "-ss".into(),
            format!("{from:.6}").into(),
            "-t".into(),
            format!("{duration:.6}").into(),
            "-i".into(),
            input.as_os_str().into(),
        ];
        let mut copied = false;
        if !reencode {
            let mut args = range.clone();
            args.extend(
                [
                    "-c",
                    "copy",
                    "-avoid_negative_ts",
                    "make_zero",
                    "-movflags",
                    "+faststart",
                ]
                .into_iter()
                .map(OsString::from),
            );
            match self
                .ffmpeg
                .run(
                    FfmpegJob::new(args, Some(output.clone()), Some(duration), "Cắt"),
                    progress.clone(),
                    cancel,
                )
                .await
            {
                Ok(_) => copied = true,
                Err(error)
                    if !cancel.is_cancelled() && error.downcast_ref::<FfmpegError>().is_some() =>
                {
                    eprintln!("Cắt copy không thành công, mã hoá lại: {error}");
                }
                Err(error) => return Err(error),
            }
        }
        if !copied {
            let post = string_args(&["-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart"]);
            if info.video.is_some() {
                self.run_video(
                    FfmpegJob::new(range, Some(output.clone()), Some(duration), "Cắt"),
                    post,
                    VideoEncoding {
                        quality: 18,
                        preset: "fast",
                    },
                    progress,
                    cancel,
                )
                .await?;
            } else {
                let mut args = range;
                args.extend(post);
                self.ffmpeg
                    .run(
                        FfmpegJob::new(args, Some(output.clone()), Some(duration), "Cắt"),
                        progress,
                        cancel,
                    )
                    .await?;
            }
        }
        done(
            output,
            if copied {
                "Đã cắt (giữ nguyên chất lượng, cắt theo keyframe gần nhất)."
            } else {
                "Đã cắt chính xác (mã hoá lại)."
            },
        )
    }

    async fn run_video(
        &self,
        job: FfmpegJob,
        post: Vec<OsString>,
        encoding: VideoEncoding,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        self.run_video_with_plan(job, post, encoding, None, progress, cancel)
            .await
    }

    async fn run_video_with_plan(
        &self,
        job: FfmpegJob,
        post: Vec<OsString>,
        encoding: VideoEncoding,
        plan: Option<&ExportPlan>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let best = self.encoders.best(cancel).await?;
        for profile in [best, EncoderProfile::X264] {
            let mut attempt = job.clone();
            attempt.args.extend(plan.map_or_else(
                || profile.video_args(Some(encoding.preset), None, encoding.quality),
                |plan| plan.video_args(profile),
            ));
            attempt.args.extend(post.iter().cloned());
            match self.ffmpeg.run(attempt, progress.clone(), cancel).await {
                Ok(_) => return Ok(()),
                Err(error)
                    if profile != EncoderProfile::X264
                        && error.downcast_ref::<FfmpegError>().is_some() =>
                {
                    eprintln!(
                        "Encoder {} không xử lý được, thử lại bằng x264: {error}",
                        profile.key
                    );
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("Lần chạy x264 luôn trả về kết quả")
    }

    async fn run(
        &self,
        args: Vec<OsString>,
        output: PathBuf,
        info: &MediaInfo,
        message: &str,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<MediaToolResult> {
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    args,
                    Some(output.clone()),
                    Some(info.duration_seconds),
                    "Đang xử lý",
                ),
                progress,
                cancel,
            )
            .await?;
        done(output, message)
    }

    fn output_path(
        &self,
        folder: Option<&Path>,
        input: &Path,
        suffix: &str,
        extension: &str,
    ) -> AppResult<PathBuf> {
        let folder = match folder {
            Some(folder) => folder.to_path_buf(),
            None => self.paths.output_root(None)?.join("MediaTools"),
        };
        std::fs::create_dir_all(&folder)?;
        let stem = input.file_stem().unwrap_or_default().to_string_lossy();
        let stem: String = stem
            .chars()
            .map(|character| {
                if character.is_control() || "<>:\"/\\|?*".contains(character) {
                    '_'
                } else {
                    character
                }
            })
            .take(100)
            .collect();
        let stem = stem.trim().trim_end_matches('.');
        let stem = if stem.is_empty() { "media" } else { stem };
        let name = format!("{stem}_{suffix}");
        let mut output = folder.join(format!("{name}.{extension}"));
        let mut index = 2;
        while output.exists() || crate::ffmpeg::partial_path(&output).exists() {
            output = folder.join(format!("{name}_{index}.{extension}"));
            index += 1;
        }
        Ok(output)
    }
}

struct VideoEncoding {
    quality: i32,
    preset: &'static str,
}

fn compatible(infos: &[MediaInfo]) -> bool {
    let Some(first) = infos.first() else {
        return false;
    };
    let (Some(video), Some(audio)) = (&first.video, &first.audio) else {
        return false;
    };
    infos.iter().all(|info| {
        let (Some(other_video), Some(other_audio)) = (&info.video, &info.audio) else {
            return false;
        };
        other_video.codec == video.codec
            && other_video.width == video.width
            && other_video.height == video.height
            && other_video.rotation == video.rotation
            && (other_video.fps - video.fps).abs() < 0.01
            && other_audio.codec == audio.codec
            && other_audio.sample_rate == audio.sample_rate
            && other_audio.channels == audio.channels
    })
}

fn scaled_progress(
    progress: Option<Progress>,
    offset: f64,
    scale: f64,
    message: String,
) -> Option<Progress> {
    progress.map(|progress| {
        Arc::new(move |fraction: f64, _: &str| {
            progress(
                if fraction < 0.0 {
                    fraction
                } else {
                    offset + scale * fraction.clamp(0.0, 1.0)
                },
                &message,
            );
        }) as Progress
    })
}

fn display_size_or_default(info: &MediaInfo) -> (i32, i32) {
    let (width, height) = info.display_size();
    (
        if width > 0 { width } else { 1920 },
        if height > 0 { height } else { 1080 },
    )
}

fn string_args(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

pub fn format_number(value: f64, digits: usize) -> String {
    let factor = 10_f64.powi(digits.min(15) as i32);
    let rounded = (value * factor).round_ties_even() / factor;
    let formatted = format!("{rounded:.precision$}", precision = digits.min(15));
    if digits == 0 {
        formatted
    } else {
        formatted
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

pub fn tempo_chain(mut tempo: f64) -> AppResult<String> {
    if !tempo.is_finite() || tempo <= 0.0 {
        return Err("Hệ số tốc độ âm thanh phải là số dương hữu hạn.".into());
    }
    let mut parts = Vec::new();
    while tempo > 2.0 {
        parts.push("atempo=2".into());
        tempo /= 2.0;
    }
    while tempo < 0.5 {
        parts.push("atempo=0.5".into());
        tempo /= 0.5;
    }
    parts.push(format!("atempo={}", format_number(tempo, 6)));
    Ok(parts.join(","))
}

fn framed_args(
    input: &Path,
    plan: &ExportPlan,
    info: &MediaInfo,
    after: Option<&str>,
) -> Vec<OsString> {
    let graph = plan.fit_graph_as("0:v", "fit", display_size_or_default(info));
    let (graph, map) = after.map_or((graph.clone(), "[fit]"), |after| {
        (format!("{graph};[fit]{after}[vout]"), "[vout]")
    });
    vec![
        "-i".into(),
        input.as_os_str().into(),
        "-filter_complex".into(),
        graph.into(),
        "-map".into(),
        map.into(),
        "-map".into(),
        "0:a?".into(),
    ]
}

fn input_args(input: &Path) -> Vec<OsString> {
    vec!["-i".into(), input.as_os_str().into()]
}
fn done(path: PathBuf, message: &str) -> AppResult<MediaToolResult> {
    Ok(MediaToolResult {
        size_bytes: std::fs::metadata(&path)?.len(),
        path,
        message: message.into(),
    })
}
pub fn parse_time(text: &str) -> AppResult<f64> {
    let normalized = text.trim().replace(',', ".");
    let parts: Vec<_> = normalized.split(':').collect();
    let invalid =
        || format!("Mốc thời gian không hợp lệ: \"{text}\" (dùng giây, mm:ss hoặc hh:mm:ss).");
    if !(1..=3).contains(&parts.len()) {
        return Err(invalid().into());
    }
    let mut seconds = 0.0;
    for part in parts {
        let value: f64 = part.trim().parse().map_err(|_| invalid())?;
        if !value.is_finite() || value < 0.0 {
            return Err(invalid().into());
        }
        seconds = seconds * 60.0 + value;
    }
    if !seconds.is_finite() {
        return Err(invalid().into());
    }
    Ok(seconds)
}
