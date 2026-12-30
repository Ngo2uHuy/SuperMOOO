use crate::{
    encoder::EncoderProfile,
    export::{ExportPlan, ExportSettings},
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    overlay::TemporaryDirectory,
    probe::MediaProbe,
    project::{ProjectRenderer, RenderClip, RenderProject},
    slideshow,
    stage::protect_output,
    subtitles::{self, AssOptions, Cue, Document, Style},
    tools::format_number,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::{AppResult, paths::AppPaths, platform};
use supermooo_infrastructure::cancellation::Cancellation;

pub const MIN_DURATION: f64 = 0.08;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub enum Track {
    Video = 0,
    Voiceover = 1,
    Music = 2,
    Subtitle = 3,
    Overlay = 4,
}

impl TryFrom<u8> for Track {
    type Error = &'static str;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Video),
            1 => Ok(Self::Voiceover),
            2 => Ok(Self::Music),
            3 => Ok(Self::Subtitle),
            4 => Ok(Self::Overlay),
            _ => Err("Loại track Timeline không hợp lệ."),
        }
    }
}

impl From<Track> for u8 {
    fn from(track: Track) -> Self {
        track as u8
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Clip {
    pub id: String,
    pub track: Track,
    pub path: PathBuf,
    pub start: f64,
    #[serde(rename = "In")]
    pub in_point: f64,
    #[serde(rename = "Out")]
    pub out_point: f64,
    pub source_duration: f64,
    #[serde(default)]
    pub text: String,
    #[serde(default = "one")]
    pub volume: f64,
    #[serde(default)]
    pub muted: bool,
}

fn one() -> f64 {
    1.0
}

impl Clip {
    pub fn duration(&self) -> f64 {
        self.out_point - self.in_point
    }
    pub fn end(&self) -> f64 {
        self.start + self.duration()
    }
    pub fn media(track: Track, path: PathBuf, duration: f64, start: f64) -> AppResult<Self> {
        Ok(Self {
            id: new_clip_id()?,
            track,
            path,
            start,
            in_point: 0.0,
            out_point: duration,
            source_duration: duration,
            text: String::new(),
            volume: 1.0,
            muted: false,
        })
    }
}

pub fn new_clip_id() -> AppResult<String> {
    let id = platform::new_id()?;
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &id[..8],
        &id[8..12],
        &id[12..16],
        &id[16..20],
        &id[20..]
    ))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct TimelineProject {
    pub version: u32,
    pub name: String,
    pub clips: Vec<Clip>,
    pub aspect: String,
    pub height: i32,
    pub fps: i32,
    pub export: Option<ExportSettings>,
}

impl Default for TimelineProject {
    fn default() -> Self {
        Self {
            version: 1,
            name: "Dự án mới".into(),
            clips: Vec::new(),
            aspect: "16:9".into(),
            height: 720,
            fps: 30,
            export: None,
        }
    }
}

impl TimelineProject {
    pub fn duration(&self) -> f64 {
        self.clips
            .iter()
            .filter(|clip| clip.track == Track::Video)
            .map(Clip::duration)
            .sum()
    }
    pub fn normalize(&mut self) {
        let mut position = 0.0;
        for clip in self.clips.iter_mut().filter(|c| c.track == Track::Video) {
            clip.start = position;
            position += clip.duration();
        }
    }
    pub fn validate(&self, for_render: bool) -> AppResult<()> {
        if self.version != 1 {
            return Err("Phiên bản dự án Timeline chưa được hỗ trợ.".into());
        }
        if self.clips.len() > 500 {
            return Err("Timeline tối đa 500 thành phần.".into());
        }
        if !["16:9", "9:16", "1:1", "4:5", "Original"].contains(&self.aspect.as_str())
            || !(144..=2160).contains(&self.height)
            || !(1..=60).contains(&self.fps)
        {
            return Err("Thông số khung hình Timeline không hợp lệ.".into());
        }
        let mut ids = HashSet::new();
        let mut video_start = 0.0;
        let mut videos = 0;
        let duration = self.duration();
        for clip in &self.clips {
            let id = clip.id.replace('-', "").to_ascii_lowercase();
            if id.len() != 32
                || !id.bytes().all(|b| b.is_ascii_hexdigit())
                || id.bytes().all(|b| b == b'0')
                || !ids.insert(id)
            {
                return Err("Mã clip Timeline không hợp lệ hoặc bị trùng.".into());
            }
            if [
                clip.start,
                clip.in_point,
                clip.out_point,
                clip.source_duration,
                clip.volume,
            ]
            .iter()
            .any(|n| !n.is_finite())
                || clip.start < 0.0
                || clip.in_point < 0.0
                || clip.duration() < MIN_DURATION - 1e-8
                || clip.end() > 14_400.0
                || !(0.0..=2.0).contains(&clip.volume)
            {
                return Err("Thời gian hoặc âm lượng clip không hợp lệ.".into());
            }
            if clip.track != Track::Subtitle
                && (clip.path.as_os_str().is_empty()
                    || clip.out_point > clip.source_duration + 0.02)
            {
                return Err("Mốc cắt vượt thời lượng nguồn hoặc thiếu đường dẫn media.".into());
            }
            if clip.track == Track::Video {
                if (clip.start - video_start).abs() > 0.001 {
                    return Err("Các clip video phải nối liên tiếp.".into());
                }
                video_start += clip.duration();
                videos += 1;
            } else if for_render && clip.end() > duration + 0.02 {
                return Err("Audio, lớp phủ hoặc phụ đề vượt cuối video.".into());
            }
        }
        if videos > 200 {
            return Err("Timeline tối đa 200 clip video.".into());
        }
        if for_render && duration < MIN_DURATION {
            return Err("Thêm ít nhất một clip video trước khi xem hoặc xuất.".into());
        }
        Ok(())
    }
    pub fn split(&mut self, index: usize, position: f64) -> AppResult<()> {
        let clip = self.clips.get(index).ok_or("Chưa chọn clip.")?;
        let offset = position - clip.start;
        if !offset.is_finite() || offset < MIN_DURATION || clip.duration() - offset < MIN_DURATION {
            return Err("Đặt mốc chia cách mỗi đầu clip ít nhất 0,08 giây.".into());
        }
        let mut next = self.clone();
        let mut right = next.clips[index].clone();
        right.id = new_clip_id()?;
        right.start = position;
        right.in_point += offset;
        next.clips[index].out_point = right.in_point;
        next.clips.insert(index + 1, right);
        next.normalize();
        next.validate(false)?;
        *self = next;
        Ok(())
    }
}

pub fn load(path: &Path) -> AppResult<TimelineProject> {
    if std::fs::metadata(path)?.len() > 8 * 1024 * 1024 {
        return Err("File dự án Timeline quá lớn.".into());
    }
    let mut project: TimelineProject = serde_json::from_slice(&std::fs::read(path)?)?;
    project.validate(false)?;
    let path = std::path::absolute(path)?;
    let parent = path.parent().ok_or("Thiếu thư mục dự án.")?;
    for clip in project
        .clips
        .iter_mut()
        .filter(|c| c.track != Track::Subtitle)
    {
        clip.path = std::path::absolute(parent.join(&clip.path))?;
    }
    Ok(project)
}

pub fn save(project: &TimelineProject, path: &Path) -> AppResult<()> {
    project.validate(false)?;
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("aivtimeline"))
    {
        return Err("Dự án Timeline phải dùng đuôi .aivtimeline.".into());
    }
    protect_output(
        path,
        &project
            .clips
            .iter()
            .filter(|c| c.track != Track::Subtitle)
            .map(|c| c.path.as_path())
            .collect::<Vec<_>>(),
    )?;
    let path = std::path::absolute(path)?;
    let parent = path.parent().ok_or("Thiếu thư mục dự án.")?;
    let staging = TemporaryDirectory::new_in(parent, "timeline-save")?;
    let data = serde_json::to_vec_pretty(project)?;
    if data.len() > 8 * 1024 * 1024 {
        return Err("File dự án Timeline quá lớn.".into());
    }
    let source = staging.path().join("project.aivtimeline");
    std::fs::write(&source, data)?;
    std::fs::rename(source, path)?;
    Ok(())
}

pub struct TimelineRenderer<'a> {
    pub paths: &'a AppPaths,
    pub ffmpeg: &'a Arc<FfmpegRunner>,
    pub probe: &'a Arc<MediaProbe>,
    pub encoder: EncoderProfile,
}

impl TimelineRenderer<'_> {
    pub async fn render(
        &self,
        project: &TimelineProject,
        output: &Path,
        preview: bool,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<f64> {
        project.validate(true)?;
        let output = std::path::absolute(output)?;
        if !output
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
        {
            return Err("Đầu ra phải là file MP4.".into());
        }
        if output.exists() {
            return Err("Thành phẩm đã tồn tại.".into());
        }
        let inputs = project
            .clips
            .iter()
            .filter(|c| c.track != Track::Subtitle)
            .collect::<Vec<_>>();
        protect_output(
            &output,
            &inputs.iter().map(|c| c.path.as_path()).collect::<Vec<_>>(),
        )?;
        for clip in inputs {
            let info = self.probe.probe(&clip.path, cancel).await?;
            let valid = match clip.track {
                Track::Video | Track::Overlay => info.video.is_some(),
                Track::Voiceover | Track::Music => info.audio.is_some(),
                Track::Subtitle => true,
            };
            if !valid || clip.out_point > info.duration_seconds + 0.02 {
                return Err(format!(
                    "Nguồn đã thay đổi hoặc thiếu luồng media: {}",
                    clip.path.display()
                )
                .into());
            }
        }
        let work = TemporaryDirectory::new_in(
            output.parent().ok_or("Thiếu thư mục xuất.")?,
            "timeline-render",
        )?;
        let base = work.path().join("base.mp4");
        let export = if preview {
            None
        } else {
            project.export.clone()
        };
        let video = RenderProject {
            name: project.name.clone(),
            aspect: project.aspect.clone(),
            height: if preview { 360 } else { project.height },
            fps: project.fps,
            fade_seconds: 0.0,
            captions: false,
            export,
            clips: project
                .clips
                .iter()
                .filter(|c| c.track == Track::Video)
                .map(|clip| RenderClip {
                    path: clip.path.clone(),
                    start: clip.in_point,
                    end: clip.out_point,
                    volume: if clip.muted { 0.0 } else { clip.volume },
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let encoder = if preview {
            EncoderProfile::X264
        } else {
            self.encoder
        };
        ProjectRenderer::new(self.paths, self.ffmpeg, self.probe, encoder)
            .render(
                &video,
                &base,
                &[],
                None,
                slideshow::scale(&progress, 0.0, 0.8),
                cancel,
            )
            .await?;
        let duration = project.duration();
        let info = self.probe.probe(&base, cancel).await?;
        let (w, h) = info.display_size();
        let mut args = vec![OsString::from("-i"), base.into_os_string()];
        let mut filters = Vec::new();
        let mut labels = "[0:a:0]".to_owned();
        let mut input_index = 1;
        for clip in project
            .clips
            .iter()
            .filter(|c| !c.muted && matches!(c.track, Track::Voiceover | Track::Music))
        {
            add_input(&mut args, clip)?;
            let delay = (clip.start * 48_000.0).round_ties_even() as u64;
            let volume = format_number(clip.volume, 4);
            filters.push(format!("[{input_index}:a:0]aresample=48000,asetpts=PTS-STARTPTS,volume={volume},adelay={delay}S:all=1[a{input_index}]"));
            labels.push_str(&format!("[a{input_index}]"));
            input_index += 1;
        }
        filters.push(format!("{labels}amix=inputs={input_index}:duration=first:normalize=0,alimiter=limit=0.95:latency=1[a]"));
        let mut picture = "[0:v:0]".to_owned();
        for clip in project
            .clips
            .iter()
            .filter(|c| !c.muted && c.track == Track::Overlay)
        {
            // FFmpeg's automatic VP9 decoder drops WebM alpha before the overlay filter.
            if clip
                .path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("webm"))
                && self
                    .probe
                    .probe(&clip.path, cancel)
                    .await?
                    .video
                    .is_some_and(|v| v.codec == "vp9")
            {
                args.extend(["-c:v".into(), "libvpx-vp9".into()]);
            }
            add_input(&mut args, clip)?;
            let start = format_number(clip.start, 6);
            filters.push(format!("[{input_index}:v:0]setpts=PTS-STARTPTS+{start}/TB,scale={w}:{h}:force_original_aspect_ratio=decrease,format=yuva420p[o{input_index}]"));
            filters.push(format!(
                "{picture}[o{input_index}]overlay=(W-w)/2:(H-h)/2:eof_action=pass[v{input_index}]"
            ));
            picture = format!("[v{input_index}]");
            input_index += 1;
        }
        let mut cues = project
            .clips
            .iter()
            .filter(|c| !c.muted && c.track == Track::Subtitle)
            .map(|c| Cue {
                start: c.start,
                end: c.end(),
                text: c.text.clone(),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        if !cues.is_empty() {
            cues.sort_by(|a, b| a.start.total_cmp(&b.start));
            let ass = subtitles::ass(
                &Document { cues },
                &Style {
                    font_size: (h / 22).max(16),
                    position_y: Some(88.0),
                    ..Default::default()
                },
                &AssOptions {
                    width: w,
                    height: h,
                    source_time: false,
                    trim_start: 0.0,
                    speed: 1.0,
                    duration,
                },
            )?;
            tokio::fs::write(work.path().join("captions.ass"), ass).await?;
            filters.push(format!("{picture}ass=filename=captions.ass[vfinal]"));
            picture = "[vfinal]".into();
        }
        let plan = ExportPlan::resolve_for(
            video.export.as_ref(),
            (w, h),
            f64::from(video.fps),
            Some((w, h)),
        );
        let reencode = picture != "[0:v:0]";
        args.extend([
            "-filter_complex".into(),
            filters.join(";").into(),
            "-map".into(),
            if reencode {
                picture.into()
            } else {
                "0:v:0".into()
            },
            "-map".into(),
            "[a]".into(),
        ]);
        if reencode {
            args.extend(plan.as_ref().map_or_else(
                || encoder.video_args(Some("veryfast"), None, if preview { 26 } else { 21 }),
                |p| p.video_args_with_preset(encoder, "veryfast"),
            ));
        } else {
            args.extend(["-c:v".into(), "copy".into()]);
        }
        args.extend([
            "-c:a".into(),
            "aac".into(),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
        ]);
        if let Some(plan) = plan {
            args.extend(["-b:a".into(), format!("{}k", plan.audio_kbps).into()]);
        }
        args.extend([
            "-t".into(),
            format_number(duration, 6).into(),
            "-movflags".into(),
            "+faststart".into(),
        ]);
        let rendered = work.path().join("rendered.mp4");
        let mut job = FfmpegJob::new(
            args,
            Some(rendered.clone()),
            Some(duration),
            "Trộn Timeline",
        );
        job.working_directory = Some(work.path().to_owned());
        job.replace_existing = false;
        self.ffmpeg
            .run(job, slideshow::scale(&progress, 0.8, 0.2), cancel)
            .await?;
        let result = self.probe.probe(&rendered, cancel).await?;
        if result.video.is_none()
            || result.audio.is_none()
            || (result.duration_seconds - duration).abs() > 0.15
        {
            return Err("File xuất không khớp thời lượng Timeline.".into());
        }
        cancel.check()?;
        platform::publish_new(&rendered, &output)?;
        Ok(result.duration_seconds)
    }
}

fn add_input(args: &mut Vec<OsString>, clip: &Clip) -> AppResult<()> {
    args.extend([
        "-ss".into(),
        format_number(clip.in_point, 6).into(),
        "-t".into(),
        format_number(clip.duration(), 6).into(),
        "-i".into(),
        std::path::absolute(&clip.path)?.into_os_string(),
    ]);
    Ok(())
}
