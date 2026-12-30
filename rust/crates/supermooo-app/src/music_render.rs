use super::{Backend, MusicChapter, MusicProject, MusicRender, MusicTrack, write_project};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use supermooo_core::{AppResult, platform};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    encoder::EncoderProfile,
    export::{ExportPlan, even},
    ffmpeg::{FfmpegJob, concat_list},
    overlay::{TemporaryDirectory, path_for_filter},
};

const FPS: f64 = 30.0;
const SAMPLE_RATE: f64 = 48_000.0;
const PCM: [&str; 8] = [
    "-c:a",
    "pcm_s16le",
    "-ar",
    "48000",
    "-ac",
    "2",
    "-rf64",
    "auto",
];

pub(super) async fn render(
    backend: &Backend,
    path: &Path,
    mut project: MusicProject,
    audio_only: bool,
    cancel: &Cancellation,
) -> AppResult<Value> {
    if project.tracks.is_empty() {
        return Err("Playlist chưa có audio.".into());
    }
    project.render.audio_only |= audio_only;
    let settings = &project.render;
    let audio_only = settings.audio_only;
    if !(0.0..=30.0).contains(&settings.crossfade_seconds)
        || !(-30.0..=-9.0).contains(&settings.target_lufs)
    {
        return Err("Crossfade phải trong 0–30 giây và âm lượng trong -30 đến -9 LUFS.".into());
    }
    for track in &project.tracks {
        track_audio(track)?;
        if !audio_only {
            track_image(track)?;
        }
    }
    let fingerprint = fingerprint(&project)?;

    let folder = std::path::absolute(path)?
        .with_extension("assets")
        .join(&project.id)
        .join("render");
    let work = TemporaryDirectory::new_in(&folder, "staging")?;
    let scratch = work.path();
    let pending = scratch.join("output");
    tokio::fs::create_dir(&pending).await?;
    let destination = folder.join(platform::new_id()?);

    let mut normalized = Vec::with_capacity(project.tracks.len());
    for (index, track) in project.tracks.iter_mut().enumerate() {
        let output = scratch.join(format!("track-{index}.wav"));
        normalize(backend, track, settings.target_lufs, &output, cancel).await?;
        normalized.push(output);
        track.normalized_audio_path = None;
        track.output_video_path = None;
        track.manifest_path = None;
    }
    let (chapters, fades) = timeline(&project.tracks, settings.crossfade_seconds);
    let mixed = pending.join("playlist.wav");
    mix(
        backend,
        &normalized,
        &project.tracks,
        &fades,
        &mixed,
        cancel,
    )
    .await?;
    let duration = backend.probe.probe(&mixed, cancel).await?.duration_seconds;
    project.chapters = chapters;
    if let Some(last) = project.chapters.last_mut() {
        last.duration_seconds = (duration - last.start_seconds).max(0.0);
    }
    project.output_audio_path = Some(destination.join("playlist.wav"));
    project.output_video_path = None;
    project.thumbnail_path = None;
    project.render_fingerprint = Some(fingerprint.clone());

    let warnings = if audio_only {
        Vec::new()
    } else {
        let visuals = Visuals::new(backend, settings, scratch, cancel).await?;
        let mut clips = Vec::with_capacity(project.tracks.len());
        let last_frame = (duration * FPS).ceil() as u64;
        for (index, (track, chapter)) in
            project.tracks.iter_mut().zip(&project.chapters).enumerate()
        {
            let first_frame = (chapter.start_seconds * FPS).round() as u64;
            let next_frame = project
                .chapters
                .get(index + 1)
                .map_or(last_frame, |next| (next.start_seconds * FPS).round() as u64);
            let clip = scratch.join(format!("visual-{index}.mp4"));
            if next_frame > first_frame {
                visuals
                    .run(
                        track,
                        &mixed,
                        first_frame as f64 / FPS,
                        next_frame - first_frame,
                        &clip,
                        cancel,
                    )
                    .await?;
                clips.push(clip.clone());
            }
            if settings.export_individual_videos {
                let visual = scratch.join(format!("individual-{index}.mp4"));
                let full = (track.duration_seconds * FPS).ceil() as u64;
                visuals
                    .run(track, &normalized[index], 0.0, full.max(1), &visual, cancel)
                    .await?;
                let filename = format!("bai-{:03}.mp4", index + 1);
                visuals
                    .mux(
                        &visual,
                        &normalized[index],
                        track.duration_seconds,
                        &pending.join(&filename),
                        cancel,
                    )
                    .await?;
                track.output_video_path = Some(destination.join(filename));
            }
            let manifest = format!("bai-{:03}.json", index + 1);
            track.manifest_path = Some(destination.join(&manifest));
            tokio::fs::write(pending.join(manifest), serde_json::to_vec_pretty(track)?).await?;
        }

        let mute = scratch.join("playlist-muted.mp4");
        concat(backend, &clips, "v", &mute, cancel).await?;
        let video = pending.join("playlist.mp4");
        visuals.mux(&mute, &mixed, duration, &video, cancel).await?;
        let thumbnail = pending.join("thumbnail.jpg");
        let mut job = FfmpegJob::new(
            vec![
                "-i".into(),
                file_arg(&video),
                "-frames:v".into(),
                "1".into(),
                "-q:v".into(),
                "2".into(),
                "-update".into(),
                "1".into(),
            ],
            Some(thumbnail),
            None,
            "Tạo ảnh bìa playlist",
        );
        job.light = true;
        backend.ffmpeg.run(job, None, cancel).await?;
        project.output_video_path = Some(destination.join("playlist.mp4"));
        project.thumbnail_path = Some(destination.join("thumbnail.jpg"));
        let mut warnings = Vec::new();
        if let Some(plan) = &visuals.plan {
            warnings
                .extend(plan.limit_warnings(duration, tokio::fs::metadata(&video).await?.len()));
            warnings.extend(plan.warnings.clone());
        }
        warnings
    };

    let metadata = json!({
        "title": project.title, "description": description(&project),
        "outputAudioPath": project.output_audio_path, "outputVideoPath": project.output_video_path,
        "thumbnailPath": project.thumbnail_path, "chapters": project.chapters, "tracks": project.tracks
    });
    tokio::fs::write(
        pending.join("metadata.json"),
        serde_json::to_vec_pretty(&metadata)?,
    )
    .await?;
    if !audio_only {
        tokio::fs::write(pending.join("title.txt"), project.title.as_bytes()).await?;
        tokio::fs::write(pending.join("description.txt"), description(&project)).await?;
    }
    project.metadata_path = Some(destination.join("metadata.json"));
    cancel.check()?;
    if self::fingerprint(&project)? != fingerprint {
        return Err("Tệp nguồn đã thay đổi trong lúc dựng playlist. Hãy thử lại.".into());
    }
    tokio::fs::rename(pending, &destination).await?;
    write_project(path, &project)?;
    let audio = destination.join("playlist.wav");
    backend.files.register_output(&audio, "music")?;
    for video in project.output_video_path.iter().chain(
        project
            .tracks
            .iter()
            .filter_map(|track| track.output_video_path.as_ref()),
    ) {
        backend.files.register_output(video, "music")?;
    }
    Ok(json!({
        "musicProject": project, "audio": audio, "video": project.output_video_path, "warnings": warnings
    }))
}

pub(crate) fn fingerprint(project: &MusicProject) -> AppResult<String> {
    fn stamp(path: &Path) -> AppResult<Value> {
        let path = std::path::absolute(path)?;
        let metadata = std::fs::metadata(&path)?;
        let modified = metadata.modified()?.duration_since(std::time::UNIX_EPOCH)?;
        Ok(json!({"path": path, "length": metadata.len(), "modified": modified}))
    }
    let tracks = project
        .tracks
        .iter()
        .map(|track| {
            let audio = stamp(track_audio(track)?)?;
            let image = if project.render.audio_only {
                None
            } else {
                Some(stamp(track_image(track)?)?)
            };
            Ok(json!({"id": track.id, "title": track.title, "audio": audio, "image": image}))
        })
        .collect::<AppResult<Vec<_>>>()?;
    let inputs = serde_json::to_vec(&json!({
        "title": project.title, "description": project.description, "render": project.render, "tracks": tracks,
    }))?;
    Ok(format!("rust-v1:{}", platform::sha256(&inputs)?))
}

fn track_audio(track: &MusicTrack) -> AppResult<&Path> {
    track
        .audio_path
        .as_deref()
        .filter(|path| path.is_file())
        .ok_or_else(|| format!("Bài {} chưa có tệp audio.", track.title).into())
}

fn track_image(track: &MusicTrack) -> AppResult<&Path> {
    track
        .image_path
        .as_deref()
        .filter(|path| path.is_file())
        .ok_or_else(|| format!("Bài {} chưa có ảnh nền.", track.title).into())
}

async fn normalize(
    backend: &Backend,
    track: &mut MusicTrack,
    lufs: f64,
    output: &Path,
    cancel: &Cancellation,
) -> AppResult<()> {
    let source = track_audio(track)?;
    let info = backend.probe.probe(source, cancel).await?;
    let duration = info
        .audio
        .as_ref()
        .and_then(|audio| audio.duration_seconds)
        .unwrap_or(info.duration_seconds);
    if info.audio.is_none() || !(0.0..=14_400.0).contains(&duration) || duration == 0.0 {
        return Err(format!("Bài {} cần có audio dài tối đa 4 giờ.", track.title).into());
    }
    let args = vec![
        "-i".into(),
        file_arg(source),
        "-map".into(),
        "0:a:0".into(),
        "-vn".into(),
        "-af".into(),
        format!("aformat=channel_layouts=stereo,loudnorm=I={lufs}:TP=-1.5:LRA=11").into(),
    ];
    pcm(
        backend,
        args,
        output,
        duration,
        "Chuẩn hoá âm lượng",
        cancel,
    )
    .await?;
    let normalized = backend.probe.probe(output, cancel).await?;
    if normalized.duration_seconds < 1.0 / SAMPLE_RATE {
        return Err(format!("Bài {} không có mẫu audio sau chuẩn hoá.", track.title).into());
    }
    track.duration_seconds = normalized.duration_seconds;
    Ok(())
}

fn timeline(tracks: &[MusicTrack], crossfade: f64) -> (Vec<MusicChapter>, Vec<f64>) {
    let fades: Vec<_> = tracks
        .windows(2)
        .map(|pair| {
            let seconds =
                crossfade.min(pair[0].duration_seconds.min(pair[1].duration_seconds) / 2.0);
            (seconds * SAMPLE_RATE).floor() / SAMPLE_RATE
        })
        .collect();
    let mut start = 0.0;
    let chapters = tracks
        .iter()
        .enumerate()
        .map(|(index, track)| {
            let duration = track.duration_seconds - fades.get(index).copied().unwrap_or_default();
            let chapter = MusicChapter {
                track_id: track.id.clone(),
                title: track.title.clone(),
                start_seconds: start,
                duration_seconds: duration,
            };
            start += duration;
            chapter
        })
        .collect();
    (chapters, fades)
}

async fn mix(
    backend: &Backend,
    inputs: &[PathBuf],
    tracks: &[MusicTrack],
    fades: &[f64],
    output: &Path,
    cancel: &Cancellation,
) -> AppResult<()> {
    let work = inputs[0].parent().ok_or("Thiếu thư mục dựng audio.")?;
    let mut pieces = Vec::with_capacity(inputs.len() * 2);
    // Chỉ trộn hai đoạn ở ranh giới để mỗi lượt FFmpeg có tối đa hai đầu vào.
    for (index, source) in inputs.iter().enumerate() {
        let head = index.checked_sub(1).map_or(0.0, |previous| fades[previous]);
        let tail = fades.get(index).copied().unwrap_or_default();
        let duration = tracks[index].duration_seconds;
        let body = duration - head - tail;
        if head == 0.0 && tail == 0.0 {
            pieces.push(source.clone());
        } else if body >= 1.0 / SAMPLE_RATE {
            let clip = work.join(format!("body-{index}.wav"));
            let args = vec![
                "-ss".into(),
                seconds(head),
                "-i".into(),
                file_arg(source),
                "-t".into(),
                seconds(body),
                "-map".into(),
                "0:a:0".into(),
            ];
            pcm(backend, args, &clip, body, "Cắt đoạn thân bài", cancel).await?;
            pieces.push(clip);
        }
        if tail > 0.0 {
            let overlap = work.join(format!("fade-{index}.wav"));
            let args = vec![
                "-ss".into(), seconds(duration - tail), "-t".into(), seconds(tail), "-i".into(), file_arg(source),
                "-t".into(), seconds(tail), "-i".into(), file_arg(&inputs[index + 1]),
                "-filter_complex".into(),
                format!("[0:a][1:a]acrossfade=d={tail:.9}:c1=qsin:c2=qsin,alimiter=limit=0.841395:level=false:latency=true[a]").into(),
                "-map".into(), "[a]".into(),
            ];
            pcm(backend, args, &overlap, tail, "Chuyển bài", cancel).await?;
            pieces.push(overlap);
        }
    }
    concat(backend, &pieces, "a", output, cancel).await
}

async fn pcm(
    backend: &Backend,
    mut args: Vec<OsString>,
    output: &Path,
    duration: f64,
    label: &str,
    cancel: &Cancellation,
) -> AppResult<()> {
    args.extend(PCM.into_iter().map(OsString::from));
    backend
        .ffmpeg
        .run(
            FfmpegJob::new(args, Some(output.to_owned()), Some(duration), label),
            None,
            cancel,
        )
        .await?;
    Ok(())
}

async fn concat(
    backend: &Backend,
    paths: &[PathBuf],
    stream: &str,
    output: &Path,
    cancel: &Cancellation,
) -> AppResult<()> {
    let manifest = output.with_extension("ffconcat");
    tokio::fs::write(&manifest, concat_list(paths)?).await?;
    let mut args = vec![
        "-f".into(),
        "concat".into(),
        "-safe".into(),
        "0".into(),
        "-i".into(),
        file_arg(&manifest),
        "-map".into(),
        format!("0:{stream}:0").into(),
        "-c".into(),
        "copy".into(),
    ];
    if stream == "a" {
        args.extend(["-rf64".into(), "auto".into()]);
    }
    let result = backend
        .ffmpeg
        .run(
            FfmpegJob::new(args, Some(output.to_owned()), None, "Ghép playlist"),
            None,
            cancel,
        )
        .await;
    result?;
    tokio::fs::remove_file(manifest).await?;
    Ok(())
}

struct Visuals<'a> {
    backend: &'a Backend,
    settings: &'a MusicRender,
    work: &'a Path,
    encoder: EncoderProfile,
    plan: Option<ExportPlan>,
    width: i32,
    height: i32,
    font: Option<String>,
}

impl<'a> Visuals<'a> {
    async fn new(
        backend: &'a Backend,
        settings: &'a MusicRender,
        work: &'a Path,
        cancel: &Cancellation,
    ) -> AppResult<Self> {
        let encoder = backend
            .encoders
            .select(&backend.resources.plan.encoder, cancel)
            .await?;
        let plan = ExportPlan::resolve_for(settings.export.as_ref(), (0, 0), FPS, None);
        let h = even(f64::from(settings.height.clamp(360, 2160)));
        let (width, height) = plan
            .as_ref()
            .map_or((even(f64::from(h) * 16.0 / 9.0), h), |p| {
                (p.width, p.height)
            });
        let font = if settings.show_title {
            let font = platform::fonts()?.join("segoeui.ttf");
            if !font.is_file() {
                return Err("Không tìm thấy font Segoe UI để vẽ tên bài.".into());
            }
            Some(path_for_filter(&font))
        } else {
            None
        };
        Ok(Self {
            backend,
            settings,
            work,
            encoder,
            plan,
            width,
            height,
            font,
        })
    }

    async fn run(
        &self,
        track: &MusicTrack,
        audio: &Path,
        offset: f64,
        frames: u64,
        output: &Path,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let image = std::path::absolute(track_image(track)?)?;
        let source = self.backend.probe.probe(&image, cancel).await?;
        if source.video.is_none() {
            return Err(format!("Ảnh nền của {} không có luồng hình hợp lệ.", track.title).into());
        }
        let (w, h) = (self.width, self.height);
        let mut graph = self.plan.as_ref().map_or_else(
            || format!("[0:v]scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},setsar=1[base]"),
            |p| p.fit_graph_as("0:v", "base", source.display_size()),
        );
        let mut current = "base".to_owned();
        if self.settings.slow_pan {
            graph.push_str(&format!(";[base]zoompan=z='1+0.06*on/{frames}':x='iw/2-iw/zoom/2':y='ih/2-ih/zoom/2':d=1:s={w}x{h}:fps={FPS}[pan]"));
            current = "pan".into();
        }
        if let Some(font) = &self.font {
            tokio::fs::write(self.work.join("title.txt"), wrap_title(&track.title)).await?;
            graph.push_str(&format!(
                ";[{current}]drawtext=fontfile='{font}':textfile=title.txt:expansion=none:fontsize={}:fontcolor=white:x=(w-tw)/2:y=h/12:box=1:boxcolor=black@0.55:boxborderw={}[titled]",
                h / 30,
                h / 60
            ));
            current = "titled".into();
        }
        let mut args = vec![
            "-loop".into(),
            "1".into(),
            "-framerate".into(),
            "30".into(),
            "-i".into(),
            file_arg(&image),
        ];
        if self.settings.waveform {
            args.extend(["-ss".into(), seconds(offset), "-i".into(), file_arg(audio)]);
            graph.push_str(&format!(
                ";[1:a]aformat=channel_layouts=mono,showwaves=s={}x{}:mode=cline:rate=30:colors=white@0.8[wave];[{current}][wave]overlay=x=40:y=H-h-40:eof_action=pass[v]",
                w - 80,
                h / 7
            ));
        } else {
            graph.push_str(&format!(";[{current}]null[v]"));
        }
        args.extend([
            "-filter_complex".into(),
            graph.into(),
            "-map".into(),
            "[v]".into(),
            "-frames:v".into(),
            frames.to_string().into(),
            "-an".into(),
            "-r".into(),
            "30".into(),
        ]);
        args.extend(self.plan.as_ref().map_or_else(
            || self.encoder.video_args(Some("veryfast"), None, 20),
            |p| p.video_args(self.encoder),
        ));
        let mut job = FfmpegJob::new(
            args,
            Some(output.to_owned()),
            Some(frames as f64 / FPS),
            "Dựng ảnh nền playlist",
        );
        job.working_directory = Some(self.work.to_owned());
        self.backend.ffmpeg.run(job, None, cancel).await?;
        Ok(())
    }

    async fn mux(
        &self,
        video: &Path,
        audio: &Path,
        duration: f64,
        output: &Path,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let bitrate = self.plan.as_ref().map_or(192, |plan| plan.audio_kbps);
        let args = vec![
            "-i".into(),
            file_arg(video),
            "-i".into(),
            file_arg(audio),
            "-map".into(),
            "0:v:0".into(),
            "-map".into(),
            "1:a:0".into(),
            "-c:v".into(),
            "copy".into(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            format!("{bitrate}k").into(),
            "-ar".into(),
            "48000".into(),
            "-t".into(),
            seconds(duration),
            "-movflags".into(),
            "+faststart".into(),
        ];
        self.backend
            .ffmpeg
            .run(
                FfmpegJob::new(
                    args,
                    Some(output.to_owned()),
                    Some(duration),
                    "Xuất video playlist",
                ),
                None,
                cancel,
            )
            .await?;
        Ok(())
    }
}

fn wrap_title(title: &str) -> String {
    let mut text = String::new();
    let mut line = 0;
    for word in title.split_whitespace() {
        let size = word.chars().count();
        if line > 0 {
            if line + 1 + size > 36 {
                text.push('\n');
                line = 0;
            } else {
                text.push(' ');
                line += 1;
            }
        }
        text.push_str(word);
        line += size;
    }
    text
}

pub(crate) fn description(project: &MusicProject) -> String {
    let mut text = project.description.trim().to_owned();
    if !text.is_empty() && !project.chapters.is_empty() {
        text.push_str("\n\n");
    }
    for (index, chapter) in project.chapters.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        let seconds = chapter.start_seconds.floor() as u64;
        let time = if seconds >= 3600 {
            format!(
                "{}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            )
        } else {
            format!("{:02}:{:02}", seconds / 60, seconds % 60)
        };
        text.push_str(&format!(
            "{time} {}",
            chapter.title.replace(['\r', '\n'], " ")
        ));
    }
    text
}

fn file_arg(path: &Path) -> OsString {
    path.as_os_str().to_owned()
}

fn seconds(value: f64) -> OsString {
    format!("{value:.9}").into()
}
