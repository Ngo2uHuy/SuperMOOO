use crate::{
    audio::{self, MixInput, MixRole},
    encoder::EncoderProfile,
    export::{ExportPlan, ExportSettings, even},
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    overlay::TemporaryDirectory,
    probe::{MediaInfo, MediaProbe},
    slideshow,
    stage::protect_output,
    tools::{format_number, tempo_chain},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::{AppResult, paths::AppPaths, platform};
use supermooo_infrastructure::cancellation::Cancellation;

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "serde_json::Value")]
pub enum ExportMode {
    #[default]
    Montage,
    Individual,
}
impl TryFrom<serde_json::Value> for ExportMode {
    type Error = &'static str;
    fn try_from(value: serde_json::Value) -> Result<Self, Self::Error> {
        match value {
            serde_json::Value::String(s) if s.eq_ignore_ascii_case("Montage") => Ok(Self::Montage),
            serde_json::Value::String(s) if s.eq_ignore_ascii_case("Individual") => {
                Ok(Self::Individual)
            }
            serde_json::Value::Number(n) if n.as_i64() == Some(0) => Ok(Self::Montage),
            serde_json::Value::Number(n) if n.as_i64() == Some(1) => Ok(Self::Individual),
            _ => Err("Kiểu xuất phải là Montage hoặc Individual."),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RenderClip {
    #[serde(alias = "Path")]
    pub path: PathBuf,
    #[serde(alias = "Start")]
    pub start: f64,
    #[serde(alias = "End")]
    pub end: f64,
    #[serde(alias = "Speed")]
    pub speed: f64,
    #[serde(alias = "Volume")]
    pub volume: f64,
    #[serde(alias = "Caption")]
    pub caption: String,
    #[serde(alias = "Narration")]
    pub narration: String,
    #[serde(alias = "Rotation")]
    pub rotation: i32,
    #[serde(alias = "FlipH")]
    pub flip_h: bool,
    #[serde(alias = "FlipV")]
    pub flip_v: bool,
}
impl Default for RenderClip {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            start: 0.0,
            end: 0.0,
            speed: 1.0,
            volume: 1.0,
            caption: String::new(),
            narration: String::new(),
            rotation: 0,
            flip_h: false,
            flip_v: false,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RenderProject {
    #[serde(alias = "Name")]
    pub name: String,
    #[serde(alias = "Clips")]
    pub clips: Vec<RenderClip>,
    #[serde(alias = "Aspect")]
    pub aspect: String,
    #[serde(alias = "Fit")]
    pub fit: String,
    #[serde(alias = "Height")]
    pub height: i32,
    #[serde(alias = "Fps")]
    pub fps: i32,
    #[serde(alias = "FadeSeconds")]
    pub fade_seconds: f64,
    #[serde(alias = "Captions")]
    pub captions: bool,
    #[serde(alias = "VoiceId")]
    pub voice_id: Option<String>,
    #[serde(alias = "MusicPath")]
    pub music_path: Option<PathBuf>,
    #[serde(alias = "MusicVolume")]
    pub music_volume: f64,
    #[serde(alias = "VoiceoverPath")]
    pub voiceover_path: Option<PathBuf>,
    #[serde(alias = "VoiceoverVolume")]
    pub voiceover_volume: f64,
    #[serde(alias = "ExportMode")]
    pub export_mode: ExportMode,
    #[serde(alias = "Export")]
    pub export: Option<ExportSettings>,
}
impl Default for RenderProject {
    fn default() -> Self {
        Self {
            name: String::new(),
            clips: Vec::new(),
            aspect: "Original".into(),
            fit: "Contain".into(),
            height: 720,
            fps: 30,
            fade_seconds: 0.25,
            captions: true,
            voice_id: None,
            music_path: None,
            music_volume: 0.12,
            voiceover_path: None,
            voiceover_volume: 1.0,
            export_mode: ExportMode::Montage,
            export: None,
        }
    }
}
#[derive(Clone)]
pub struct CaptionStyle {
    pub font_size: i32,
    pub color: String,
    pub card: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderResult {
    pub files: Vec<PathBuf>,
    pub duration_seconds: f64,
}
pub struct ProjectRenderer<'a> {
    paths: &'a AppPaths,
    ffmpeg: &'a Arc<FfmpegRunner>,
    probe: &'a Arc<MediaProbe>,
    encoder: EncoderProfile,
}
impl<'a> ProjectRenderer<'a> {
    pub fn new(
        paths: &'a AppPaths,
        ffmpeg: &'a Arc<FfmpegRunner>,
        probe: &'a Arc<MediaProbe>,
        encoder: EncoderProfile,
    ) -> Self {
        Self {
            paths,
            ffmpeg,
            probe,
            encoder,
        }
    }
    pub async fn render(
        &self,
        project: &RenderProject,
        output: &Path,
        narration: &[Option<PathBuf>],
        style: Option<&CaptionStyle>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<RenderResult> {
        let p = project;
        self.validate(p, cancel).await?;
        if output.exists() {
            return Err(format!("Thành phẩm đã tồn tại: {}", output.display()).into());
        }
        if p.export_mode == ExportMode::Individual {
            if p.voiceover_path.is_some() {
                return Err("File lời đọc toàn video chỉ dùng với kiểu xuất montage.".into());
            }
            let output = std::path::absolute(output)?;
            let work = TemporaryDirectory::new_in(
                output.parent().ok_or("Thiếu thư mục xuất.")?,
                "aivs-review-parts",
            )?;
            let mut total = 0.0;
            let mut names = Vec::new();
            for (i, clip) in p.clips.iter().enumerate() {
                cancel.check()?;
                let one = RenderProject {
                    clips: vec![clip.clone()],
                    export_mode: ExportMode::Montage,
                    ..p.clone()
                };
                let name = format!("part_{:03}.mp4", i + 1);
                let result = self
                    .render_one(
                        &one,
                        &work.path().join(&name),
                        &[narration.get(i).cloned().flatten()],
                        style,
                        slideshow::scale(
                            &progress,
                            i as f64 / p.clips.len() as f64,
                            1.0 / p.clips.len() as f64,
                        ),
                        cancel,
                    )
                    .await?;
                total += result.duration_seconds;
                names.push(name);
            }
            cancel.check()?;
            platform::publish_new(work.path(), &output)?;
            Ok(RenderResult {
                files: names.into_iter().map(|name| output.join(name)).collect(),
                duration_seconds: total,
            })
        } else {
            self.render_one(p, output, narration, style, progress, cancel)
                .await
        }
    }
    async fn validate(
        &self,
        p: &RenderProject,
        cancel: &Cancellation,
    ) -> AppResult<HashMap<PathBuf, MediaInfo>> {
        if p.clips.is_empty() || p.clips.len() > 200 {
            return Err("Cần từ 1 đến 200 clip.".into());
        }
        if !(144..=2160).contains(&p.height)
            || !(15..=60).contains(&p.fps)
            || !p.fade_seconds.is_finite()
            || !(0.0..=2.0).contains(&p.fade_seconds)
        {
            return Err("Độ cao 144–2160, fps 15–60, chuyển cảnh 0–2 giây.".into());
        }
        if !p.music_volume.is_finite()
            || !(0.0..=1.0).contains(&p.music_volume)
            || !p.voiceover_volume.is_finite()
            || !(0.0..=4.0).contains(&p.voiceover_volume)
        {
            return Err("Âm lượng nhạc 0–1; lời đọc 0–4.".into());
        }
        let mut sources = HashMap::new();
        let mut total = 0.0;
        for (i, clip) in p.clips.iter().enumerate() {
            cancel.check()?;
            if !clip.start.is_finite()
                || !clip.end.is_finite()
                || clip.start < 0.0
                || clip.end - clip.start < 0.08
                || !clip.speed.is_finite()
                || !(0.25..=4.0).contains(&clip.speed)
                || !clip.volume.is_finite()
                || !(0.0..=4.0).contains(&clip.volume)
                || ![0, 90, 180, 270].contains(&clip.rotation)
            {
                return Err(format!(
                    "Clip {}: mốc cắt, tốc độ, âm lượng hoặc góc xoay không hợp lệ.",
                    i + 1
                )
                .into());
            }
            if !sources.contains_key(&clip.path) {
                sources.insert(
                    clip.path.clone(),
                    self.probe.probe(&clip.path, cancel).await?,
                );
            }
            let info = &sources[&clip.path];
            if info.video.is_none()
                || !info.duration_seconds.is_finite()
                || clip.end > info.duration_seconds + 0.02
            {
                return Err(format!(
                    "Clip {}: nguồn không có video hoặc mốc cắt vượt thời lượng nguồn.",
                    i + 1
                )
                .into());
            }
            total += (clip.end - clip.start) / clip.speed;
        }
        if !total.is_finite() || total > 14400.0 {
            return Err("Timeline tối đa 4 giờ.".into());
        }
        for file in [p.music_path.as_ref(), p.voiceover_path.as_ref()]
            .into_iter()
            .flatten()
        {
            if self.probe.probe(file, cancel).await?.audio.is_none() {
                return Err("Nhạc nền/lời đọc phải là file có âm thanh.".into());
            }
        }
        if let Some(voice) = &p.voiceover_path
            && self.probe.probe(voice, cancel).await?.duration_seconds > total + 0.02
        {
            return Err(
                "File lời đọc dài hơn timeline; thêm cảnh hoặc rút ngắn audio trước khi xuất."
                    .into(),
            );
        }
        Ok(sources)
    }
    async fn render_one(
        &self,
        p: &RenderProject,
        output: &Path,
        narration: &[Option<PathBuf>],
        style: Option<&CaptionStyle>,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<RenderResult> {
        let sources = self.validate(p, cancel).await?;
        let mut inputs = p.clips.iter().map(|c| c.path.as_path()).collect::<Vec<_>>();
        inputs.extend(
            [p.music_path.as_deref(), p.voiceover_path.as_deref()]
                .into_iter()
                .flatten(),
        );
        inputs.extend(narration.iter().filter_map(|p| p.as_deref()));
        protect_output(output, &inputs)?;
        let output = std::path::absolute(output)?;
        if output.exists() {
            return Err("File xuất đã tồn tại; chọn tên mới.".into());
        }
        let first = &sources[&p.clips[0].path];
        let first_size = rotated_size(&p.clips[0], first);
        let plan = ExportPlan::resolve_for(p.export.as_ref(), first_size, f64::from(p.fps), None);
        let (width, height) = match &plan {
            Some(plan) => (plan.width, plan.height),
            None => dimensions(p, first)?,
        };
        let work = TemporaryDirectory::new(self.paths, "aivs-render")?;
        let mut parts = Vec::new();
        let mut expected = 0.0;
        for (i, clip) in p.clips.iter().enumerate() {
            let part = work.path().join(format!("{i}.mp4"));
            let info = &sources[&clip.path];
            self.render_clip(
                ClipRender {
                    project: p,
                    clip,
                    source: info,
                    narration: narration.get(i).and_then(|p| p.as_deref()),
                    output: &part,
                    work: work.path(),
                    index: i,
                    width,
                    height,
                    plan: plan.as_ref(),
                    style,
                    progress: slideshow::scale(
                        &progress,
                        0.85 * i as f64 / p.clips.len() as f64,
                        0.85 / p.clips.len() as f64,
                    ),
                },
                cancel,
            )
            .await?;
            expected += (clip.end - clip.start) / clip.speed;
            parts.push(part);
        }
        let manifest = work.path().join("concat.txt");
        let text = parts
            .iter()
            .map(|p| {
                format!(
                    "file '{}'",
                    p.to_string_lossy()
                        .replace('\\', "/")
                        .replace('\'', "'\\''")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        tokio::fs::write(&manifest, text).await?;
        let joined = work.path().join("joined.mp4");
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    vec![
                        "-f".into(),
                        "concat".into(),
                        "-safe".into(),
                        "0".into(),
                        "-i".into(),
                        manifest.into_os_string(),
                        "-c".into(),
                        "copy".into(),
                    ],
                    Some(joined.clone()),
                    Some(expected),
                    "Ghép clip",
                ),
                slideshow::scale(&progress, 0.85, 0.03),
                cancel,
            )
            .await?;
        let actual = self.probe.probe(&joined, cancel).await?.duration_seconds;
        let mut args = vec!["-i".into(), joined.into_os_string()];
        let mut mix = vec![MixInput::new("0:a", MixRole::Original, 1.0)];
        let mut next = 1;
        if let Some(music) = &p.music_path {
            args.extend([
                "-stream_loop".into(),
                "-1".into(),
                "-i".into(),
                music.as_os_str().to_owned(),
            ]);
            mix.push(MixInput::new(
                format!("{next}:a"),
                MixRole::Bgm,
                p.music_volume,
            ));
            next += 1;
        }
        if let Some(voice) = &p.voiceover_path {
            args.extend(["-i".into(), voice.as_os_str().to_owned()]);
            mix.push(MixInput::new(
                format!("{next}:a"),
                MixRole::Voice,
                p.voiceover_volume,
            ));
        }
        if mix.len() > 1 {
            let graph = audio::build_graph(&mix, actual, false, "mixed", audio::DUCK_DB)?;
            args.extend([
                "-filter_complex".into(),
                graph.filter.into(),
                "-map".into(),
                "0:v:0".into(),
                "-map".into(),
                format!("[{}]", graph.output_label).into(),
                "-c:a".into(),
                "aac".into(),
                "-b:a".into(),
                format!("{}k", plan.as_ref().map_or(192, |p| p.audio_kbps)).into(),
            ]);
        } else {
            args.extend([
                "-map".into(),
                "0:v:0".into(),
                "-map".into(),
                "0:a:0".into(),
                "-c:a".into(),
                "copy".into(),
            ]);
        }
        args.extend([
            "-c:v".into(),
            "copy".into(),
            "-t".into(),
            format_number(actual, 3).into(),
            "-movflags".into(),
            "+faststart".into(),
        ]);
        let staging = TemporaryDirectory::new_in(
            output.parent().ok_or("Thiếu thư mục xuất.")?,
            "aivs-render-output",
        )?;
        let finished = staging.path().join("finished.mp4");
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    args,
                    Some(finished.clone()),
                    Some(actual),
                    "Hoàn thiện âm thanh",
                ),
                slideshow::scale(&progress, 0.88, 0.12),
                cancel,
            )
            .await?;
        let info = self.probe.probe(&finished, cancel).await?;
        if info.video.is_none()
            || info.audio.is_none()
            || (info.duration_seconds - expected).abs()
                > 0.4_f64.max(2.0 * parts.len() as f64 / f64::from(p.fps))
        {
            return Err("File xuất không khớp timeline; kết quả chưa được lưu.".into());
        }
        cancel.check()?;
        platform::publish_new(&finished, &output)?;
        if let Some(progress) = progress {
            progress(1.0, "Xong");
        }
        Ok(RenderResult {
            files: vec![output],
            duration_seconds: info.duration_seconds,
        })
    }
    async fn render_clip(&self, c: ClipRender<'_>, cancel: &Cancellation) -> AppResult<()> {
        let p = c.project;
        let clip = c.clip;
        let seconds = (clip.end - clip.start) / clip.speed;
        let mut video = vec![format!(
            "setpts=(PTS-STARTPTS)/{}",
            format_number(clip.speed, 6)
        )];
        video.extend(transform_filters(clip)?);
        let fit_at = video.len();
        if c.plan.is_none() {
            video.push(if p.fit.eq_ignore_ascii_case("Cover"){format!("scale={}:{}:force_original_aspect_ratio=increase,crop={}:{}",c.width,c.height,c.width,c.height)}else{format!("scale={}:{}:force_original_aspect_ratio=decrease,pad={}:{}:(ow-iw)/2:(oh-ih)/2:color=black",c.width,c.height,c.width,c.height)});
            video.push("setsar=1".into());
        }
        video.push(format!("fps={}", p.fps));
        if p.captions && !clip.caption.trim().is_empty() {
            let name = format!("cap{}.ass", c.index);
            tokio::fs::write(
                c.work.join(&name),
                caption_ass(&clip.caption, seconds, c.width, c.height, c.style)?,
            )
            .await?;
            video.push(format!("ass=filename={name}"));
        }
        let mut audio = vec![
            format!("atrim=duration={}", format_number(clip.end - clip.start, 3)),
            "asetpts=PTS-STARTPTS".into(),
            tempo_chain(clip.speed)?,
            format!("volume={}", format_number(clip.volume, 4)),
            format!("apad,atrim=duration={}", format_number(seconds, 3)),
        ];
        let fade = p.fade_seconds.min(seconds / 2.0);
        if fade > 0.0 {
            for filter in [
                format!("fade=t=in:d={}", format_number(fade, 3)),
                format!(
                    "fade=t=out:st={}:d={}",
                    format_number(seconds - fade, 3),
                    format_number(fade, 3)
                ),
            ] {
                video.push(filter);
            }
            audio.extend([
                format!("afade=t=in:d={}", format_number(fade, 3)),
                format!(
                    "afade=t=out:st={}:d={}",
                    format_number(seconds - fade, 3),
                    format_number(fade, 3)
                ),
            ]);
        }
        let mut args = vec![
            "-ss".into(),
            format_number(clip.start, 3).into(),
            "-t".into(),
            format_number(clip.end - clip.start, 3).into(),
            "-i".into(),
            clip.path.as_os_str().to_owned(),
        ];
        let mut next = 1;
        let source_audio = if c.source.audio.is_some() {
            "0:a:0"
        } else {
            args.extend([
                "-f".into(),
                "lavfi".into(),
                "-i".into(),
                "anullsrc=r=48000:cl=stereo".into(),
            ]);
            next = 2;
            "1:a:0"
        };
        let mut graph = match c.plan {
            None => format!("[0:v:0]{}[v]", video.join(",")),
            Some(plan) => format!(
                "[0:v:0]{}[pre];{};[fit]{}[v]",
                video[..fit_at].join(","),
                plan.fit_graph_as("pre", "fit", rotated_size(clip, c.source)),
                video[fit_at..].join(",")
            ),
        };
        graph.push_str(&format!(
            ";[{source_audio}]aresample=48000,{}[source]",
            audio.join(",")
        ));
        let mut audio_label = "[source]";
        if let Some(narration) = c.narration {
            let voice = self.probe.probe(narration, cancel).await?;
            if voice.audio.is_none() || voice.duration_seconds > seconds + 0.02 {
                return Err(format!("Lời bình clip {} dài hơn clip hoặc không có âm thanh; tăng thời lượng hoặc rút gọn lời bình.",c.index+1).into());
            }
            args.extend(["-i".into(), narration.as_os_str().to_owned()]);
            graph.push_str(&format!(";[{next}:a]aresample=48000,apad,atrim=duration={}[nar];[source][nar]amix=inputs=2:duration=longest:normalize=0[a]",format_number(seconds,3)));
            audio_label = "[a]";
        }
        args.extend([
            "-filter_complex".into(),
            graph.into(),
            "-map".into(),
            "[v]".into(),
            "-map".into(),
            audio_label.into(),
            "-t".into(),
            format_number(seconds, 3).into(),
        ]);
        args.extend(c.plan.map_or_else(
            || self.encoder.video_args(Some("veryfast"), None, 23),
            |p| p.video_args_with_preset(self.encoder, "veryfast"),
        ));
        args.extend([
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            format!("{}k", c.plan.map_or(192, |p| p.audio_kbps)).into(),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
        ]);
        let mut job = FfmpegJob::new(args, Some(c.output.to_owned()), Some(seconds), "Dựng clip");
        job.working_directory = Some(c.work.to_owned());
        self.ffmpeg.run(job, c.progress, cancel).await?;
        Ok(())
    }
}
struct ClipRender<'a> {
    project: &'a RenderProject,
    clip: &'a RenderClip,
    source: &'a MediaInfo,
    narration: Option<&'a Path>,
    output: &'a Path,
    work: &'a Path,
    index: usize,
    width: i32,
    height: i32,
    plan: Option<&'a ExportPlan>,
    style: Option<&'a CaptionStyle>,
    progress: Option<Progress>,
}
pub fn transform_filters(clip: &RenderClip) -> AppResult<Vec<String>> {
    let mut filters = match clip.rotation {
        0 => Vec::new(),
        90 => vec!["transpose=1".into()],
        180 => vec!["hflip".into(), "vflip".into()],
        270 => vec!["transpose=2".into()],
        _ => return Err("Góc xoay chỉ nhận 0, 90, 180, 270.".into()),
    };
    if clip.flip_h {
        filters.push("hflip".into());
    }
    if clip.flip_v {
        filters.push("vflip".into());
    }
    Ok(filters)
}
fn rotated_size(clip: &RenderClip, info: &MediaInfo) -> (i32, i32) {
    let (w, h) = info.display_size();
    if [90, 270].contains(&clip.rotation) {
        (h, w)
    } else {
        (w, h)
    }
}
pub fn dimensions(p: &RenderProject, first: &MediaInfo) -> AppResult<(i32, i32)> {
    let source = rotated_size(p.clips.first().ok_or("Cần ít nhất một clip.")?, first);
    let ratio = if p.aspect.eq_ignore_ascii_case("Original") {
        f64::from(source.0) / f64::from(source.1.max(1))
    } else {
        let (w, h) = p
            .aspect
            .split_once(':')
            .ok_or("Tỉ lệ khung hình phải là Original hoặc rộng:cao.")?;
        w.trim().parse::<f64>()? / h.trim().parse::<f64>()?
    };
    if !ratio.is_finite() || ratio <= 0.0 {
        return Err("Tỉ lệ khung hình không hợp lệ.".into());
    }
    let side = f64::from(p.height.clamp(144, 2160));
    let (w, h) = if ratio >= 1.0 {
        (even(side * ratio), even(side))
    } else {
        (even(side), even(side / ratio))
    };
    if w > 4096 || h > 4096 {
        return Err("Tỉ lệ nguồn quá lớn; chọn 16:9, 9:16 hoặc 1:1.".into());
    }
    Ok((w, h))
}
pub fn segment_source(info: &MediaInfo, seconds: f64) -> AppResult<Vec<RenderClip>> {
    if !seconds.is_finite() || !(5.0..=600.0).contains(&seconds) {
        return Err("Độ dài mỗi phần từ 5 đến 600 giây.".into());
    }
    if info.video.is_none() || !info.duration_seconds.is_finite() || info.duration_seconds <= 0.08 {
        return Err("Nguồn không có video hợp lệ.".into());
    }
    if (info.duration_seconds / seconds).ceil() > 200.0 {
        return Err("Tối đa 200 phần; tăng độ dài mỗi phần.".into());
    }
    let mut start = 0.0;
    let mut clips = Vec::new();
    while start < info.duration_seconds - 0.08 {
        let mut end = (start + seconds).min(info.duration_seconds);
        if info.duration_seconds - end > 0.0 && info.duration_seconds - end < 0.08 {
            end = info.duration_seconds;
        }
        clips.push(RenderClip {
            path: info.path.clone(),
            start,
            end,
            ..Default::default()
        });
        start = end;
    }
    Ok(clips)
}
fn caption_ass(
    text: &str,
    seconds: f64,
    w: i32,
    h: i32,
    style: Option<&CaptionStyle>,
) -> AppResult<String> {
    let default = CaptionStyle {
        font_size: (h / 27).max(16),
        color: "#FFFFFF".into(),
        card: false,
    };
    let style = style.unwrap_or(&default);
    let hex = style
        .color
        .strip_prefix('#')
        .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Màu phụ đề phải có dạng #RRGGBB.")?;
    if !(1..=512).contains(&style.font_size) {
        return Err("Cỡ chữ phụ đề không hợp lệ.".into());
    }
    let color = format!("&H00{}{}{}", &hex[4..6], &hex[2..4], &hex[..2]);
    let (primary, outline, border, padding) = if style.card {
        ("&H00111111".to_owned(), "&H26FFFFFF", 3, 6)
    } else {
        (color, "&H00000000", 1, 3)
    };
    let margin = (f64::from(w) * 0.05).round_ties_even() as i32;
    let bottom = (f64::from(h) * 0.12).round_ties_even() as i32;
    let escaped = text
        .replace(['{', '}', '\\'], "")
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .replace('\n', "\\N");
    let centiseconds = (seconds * 100.0).round_ties_even().max(1.0) as u64;
    let end = format!(
        "{}:{:02}:{:02}.{:02}",
        centiseconds / 360000,
        centiseconds / 6000 % 60,
        centiseconds / 100 % 60,
        centiseconds % 100
    );
    Ok(format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: {w}\nPlayResY: {h}\nWrapStyle: 0\nScaledBorderAndShadow: yes\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Arial,{},{primary},{primary},{outline},{outline},-1,0,0,0,100,100,0,0,{border},{padding},0,2,{margin},{margin},{bottom},1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,{end},Default,,0,0,0,,{escaped}\n",
        style.font_size
    ))
}
