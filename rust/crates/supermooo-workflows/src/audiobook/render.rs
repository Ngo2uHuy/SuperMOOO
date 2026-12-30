use super::{Chapter, Options, Project, save};
use crate::{
    subtitles::{self, SubtitleEntry},
    tts_studio::{self, StudioRequest, scaled},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    ffi::OsString,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_ai::{
    asr::{AsrOptions, AsrService},
    tts::service::TtsService,
};
use supermooo_core::{AppResult, languages, paths::AppPaths, platform};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    audio::{DUCK_DB, MixInput, MixRole, WavPreparer, build_graph},
    encoder::EncoderProfile,
    export::ExportPlan,
    ffmpeg::{FfmpegJob, FfmpegRunner, LogLevel, Progress, concat_list},
    overlay::TemporaryDirectory,
    probe::MediaProbe,
    speech::split_captions,
    stage::protect_output,
    subtitles::{AssOptions, Cue, Document, Style, ass},
    tools::format_number as number,
};

pub struct Renderer<'a> {
    pub paths: &'a AppPaths,
    pub probe: &'a MediaProbe,
    pub ffmpeg: &'a Arc<FfmpegRunner>,
    pub tts: &'a Arc<TtsService>,
    pub asr: &'a AsrService,
    pub wav: &'a WavPreparer,
    pub encoder: EncoderProfile,
}

struct Part {
    audio: PathBuf,
    duration: f64,
    cues: Vec<SubtitleEntry>,
}

struct Mark<'a> {
    title: &'a str,
    start: f64,
    end: f64,
}

struct VideoJob<'a> {
    project: &'a Project,
    parts: &'a [Part],
    starts: &'a [f64],
    total: f64,
    audio: &'a Path,
    metadata: &'a Path,
    work: &'a Path,
    output: &'a Path,
}

impl Renderer<'_> {
    pub async fn render(
        &self,
        project: &mut Project,
        project_path: &Path,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<String>> {
        project.validate()?;
        let options = project.options.clone();
        if project.chapters.is_empty() {
            return Err("Sách nói chưa có chương.".into());
        }
        if !(options.export_video || options.export_m4b || options.export_mp3) {
            return Err("Chọn ít nhất một định dạng MP4, M4B hoặc MP3.".into());
        }
        let project_path = std::path::absolute(project_path)?;
        let parent = project_path.parent().ok_or("Thiếu thư mục dự án.")?;
        let render_dir = render_folder(&project_path, project)?;
        let mut warnings = Vec::new();
        let title = safe_name(&project.title);
        let output_dir = project
            .output_folder
            .as_deref()
            .filter(|path| !path.as_os_str().is_empty())
            .map_or_else(|| parent.join(format!("{title}_xuat")), Path::to_path_buf);
        let output_dir = std::path::absolute(output_dir)?;
        if options.export_video {
            validate_backgrounds(project)?;
        }
        if let Some(path) = &options.bgm_path
            && !path.as_os_str().is_empty()
            && !path.is_file()
        {
            return Err("Không tìm thấy file nền âm thanh.".into());
        }
        tokio::fs::create_dir_all(&render_dir).await?;
        let work = TemporaryDirectory::new_in(&render_dir, "book-render")?;
        let stage = TemporaryDirectory::new_in(&output_dir, "book-output")?;
        let use_tts = |chapter: &Chapter| options.mode != "keep" || chapter.is_text;
        let language = languages::locale_code(if options.mode == "keep" {
            &options.source_language
        } else {
            &options.target_language
        })?;
        if options.mode != "keep" && language == "auto" {
            return Err("Chọn ngôn ngữ đích cho sách nói.".into());
        }
        let language = (language != "auto").then_some(language);
        let route = if project.chapters.iter().any(use_tts) {
            if options.voice_id.trim().is_empty() {
                return Err("Chọn giọng đọc sách nói.".into());
            }
            Some(
                self.tts
                    .route(&options.voice_id, language.as_deref(), cancel)
                    .await?,
            )
        } else {
            None
        };
        let mut asr_options = AsrOptions {
            language: options.source_language.clone(),
            word_timestamps: false,
            ..Default::default()
        };
        if options.subtitles && project.chapters.iter().any(|chapter| !use_tts(chapter)) {
            self.asr.configure(&mut asr_options)?;
        }
        let mut parts = Vec::new();
        let count = project.chapters.len() as f64;
        for index in 0..project.chapters.len() {
            cancel.check()?;
            let chapter = &project.chapters[index];
            let stage = scaled(&progress, 0.62 * index as f64 / count, 0.62 / count);
            let part = if use_tts(chapter) {
                let route = route.as_ref().ok_or("Thiếu tuyến giọng đọc sách nói.")?;
                self.speak(
                    chapter,
                    &options,
                    language.as_deref(),
                    route,
                    &render_dir,
                    work.path(),
                    stage,
                    cancel,
                )
                .await?
            } else {
                self.keep(
                    chapter,
                    &options,
                    &asr_options,
                    &render_dir,
                    work.path(),
                    stage,
                    cancel,
                )
                .await?
            };
            project.chapters[index].duration_seconds = (part.duration * 1000.0).round() / 1000.0;
            save(project, &project_path)?;
            parts.push(part);
        }

        let (starts, book) = self
            .join_parts(
                &parts,
                options.chapter_gap_seconds,
                work.path(),
                &progress,
                cancel,
            )
            .await?;
        let total = self.duration(&book, cancel).await?;
        let audio = if let Some(bgm) = options
            .bgm_path
            .as_deref()
            .filter(|path| !path.as_os_str().is_empty())
        {
            let graph = build_graph(
                &[
                    MixInput::new("0:a", MixRole::Voice, 1.0),
                    MixInput::new("1:a", MixRole::Bgm, options.bgm_volume),
                ],
                total,
                true,
                "mix",
                DUCK_DB,
            )?;
            let mixed = work.path().join("mixed.wav");
            let args = vec![
                "-i".into(),
                path_arg(&book),
                "-stream_loop".into(),
                "-1".into(),
                "-i".into(),
                path_arg(bgm),
                "-filter_complex".into(),
                graph.filter.into(),
                "-map".into(),
                "[mix]".into(),
                "-t".into(),
                number(total, 6).into(),
                "-c:a".into(),
                "pcm_s16le".into(),
                "-ar".into(),
                "48000".into(),
                "-ac".into(),
                "2".into(),
                "-rf64".into(),
                "auto".into(),
            ];
            self.ffmpeg
                .run(
                    FfmpegJob::new(args, Some(mixed.clone()), Some(total), "Trộn nền âm thanh"),
                    scaled(&progress, 0.66, 0.03),
                    cancel,
                )
                .await?;
            let final_audio = work.path().join("book-final.wav");
            normalize(
                self.ffmpeg,
                AudioJob {
                    input: vec!["-i".into(), path_arg(&mixed)],
                    duration: total,
                    trim: None,
                    clean: false,
                    fade: None,
                    loudness: &options.loudness,
                    output: &final_audio,
                },
                scaled(&progress, 0.69, 0.04),
                cancel,
            )
            .await?;
            final_audio
        } else {
            book
        };
        let marks = if options.merge_chapters {
            vec![Mark {
                title: &project.title,
                start: 0.0,
                end: total,
            }]
        } else {
            project
                .chapters
                .iter()
                .zip(&starts)
                .enumerate()
                .map(|(index, (chapter, &start))| Mark {
                    title: &chapter.title,
                    start,
                    end: starts.get(index + 1).copied().unwrap_or(total),
                })
                .collect()
        };
        let metadata = work.path().join("chapters.ffmeta");
        tokio::fs::write(&metadata, ffmetadata(project, &marks)).await?;
        let list = marks
            .iter()
            .map(chapter_line)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let cues = parts
            .iter()
            .zip(&starts)
            .flat_map(|(part, &start)| {
                part.cues.iter().filter_map(move |cue| {
                    let end = cue.end.min(part.duration);
                    (end > cue.start)
                        .then(|| subtitle(cue.start + start, end + start, cue.text.clone()))
                })
            })
            .collect::<Vec<_>>();

        let outputs = [
            options.export_video,
            options.export_m4b,
            options.export_mp3,
            options.export_chapter_list,
            options.subtitles && !cues.is_empty(),
        ];
        let tails = [".mp4", ".m4b", ".mp3", "_moc_chuong.txt", ".srt"];
        let destination = output_names(&output_dir, &title, &outputs, &tails)?;
        let staged = tails.map(|tail| stage.path().join(format!("book{tail}")));
        let sources = project
            .inputs()
            .chain(project.files().map(PathBuf::as_path))
            .chain([project_path.as_path()])
            .filter(|path| !path.as_os_str().is_empty())
            .collect::<Vec<_>>();
        for output in destination.iter().flatten() {
            protect_output(output, &sources)?;
        }
        if options.export_m4b {
            self.export_audio(
                &audio,
                &metadata,
                &staged[1],
                total,
                true,
                scaled(&progress, 0.73, 0.03),
                cancel,
            )
            .await?;
        }
        if options.export_mp3 {
            self.export_audio(
                &audio,
                &metadata,
                &staged[2],
                total,
                false,
                scaled(&progress, 0.76, 0.03),
                cancel,
            )
            .await?;
        }
        if options.export_video {
            let video = VideoJob {
                project,
                parts: &parts,
                starts: &starts,
                total,
                audio: &audio,
                metadata: &metadata,
                work: work.path(),
                output: &staged[0],
            };
            warnings.extend(self.export_video(video, &progress, cancel).await?);
        }
        if options.export_chapter_list {
            tokio::fs::write(&staged[3], &list).await?;
        }
        if outputs[4] {
            tokio::fs::write(&staged[4], subtitles::format_srt(&cues, false)?).await?;
        }
        cancel.check()?;
        for (source, output) in staged.iter().zip(&destination) {
            if let Some(output) = output {
                platform::publish_new(source, output)?;
            }
        }
        let protected = if options.auto_clean_temp {
            project
                .files()
                .map(PathBuf::as_path)
                .chain(project.inputs())
                .chain(destination.iter().flatten().map(PathBuf::as_path))
                .filter_map(|path| fs::canonicalize(path).ok())
                .collect()
        } else {
            Default::default()
        };
        [
            project.output_video_path,
            project.output_m4b_path,
            project.output_mp3_path,
            project.chapters_path,
            project.subtitle_path,
        ] = destination;
        save(project, &project_path)?;
        drop(work);
        drop(stage);
        let cleaned = if options.auto_clean_temp {
            clean_temp(temp_files(&render_dir, &protected))
        } else {
            (0, 0)
        };
        if let Some(progress) = progress {
            let message = if cleaned.0 == 0 {
                "Đã xuất sách nói.".to_owned()
            } else {
                format!(
                    "Đã xuất sách nói; đã dọn {} file tạm ({:.1} MB).",
                    cleaned.0,
                    cleaned.1 as f64 / 1_048_576.0
                )
            };
            progress(1.0, &message);
        }
        Ok(warnings)
    }

    async fn duration(&self, audio: &Path, cancel: &Cancellation) -> AppResult<f64> {
        let info = self.probe.probe(audio, cancel).await?;
        if info.audio.is_none()
            || !info.duration_seconds.is_finite()
            || info.duration_seconds <= 0.0
        {
            return Err("Không xác định được thời lượng âm thanh của chương.".into());
        }
        Ok(info.duration_seconds)
    }

    #[allow(clippy::too_many_arguments)]
    async fn keep(
        &self,
        chapter: &Chapter,
        options: &Options,
        asr_options: &AsrOptions,
        cache: &Path,
        work: &Path,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Part> {
        let source = chapter
            .source_path
            .as_deref()
            .filter(|path| path.is_file())
            .ok_or_else(|| format!("Chương «{}» thiếu nguồn audio/video.", chapter.title))?;
        let duration = self.duration(source, cancel).await?;
        let start = chapter.clip_start.unwrap_or_default();
        let seconds = chapter.clip_end.unwrap_or(duration).min(duration) - start;
        if seconds <= 0.1 {
            return Err(format!("Đoạn cắt của chương «{}» nằm ngoài file.", chapter.title).into());
        }
        let stamp = stamp(source)?;
        let hash = key(json!([
            1,
            stamp,
            start,
            seconds,
            options.loudness,
            options.clean_voice
        ]))?;
        let audio = cache.join(format!("rust-{hash}-keep.wav"));
        if !options.reuse_cache || !nonempty(&audio) {
            let input = vec![
                "-ss".into(),
                number(start, 6).into(),
                "-i".into(),
                path_arg(source),
            ];
            normalize(
                self.ffmpeg,
                AudioJob {
                    input,
                    duration: seconds,
                    trim: Some(seconds),
                    clean: options.clean_voice,
                    fade: Some(0.3),
                    loudness: &options.loudness,
                    output: &audio,
                },
                scaled(&progress, 0.0, if options.subtitles { 0.6 } else { 1.0 }),
                cancel,
            )
            .await?;
        }
        let duration = self.duration(&audio, cancel).await?;
        let cues = if options.subtitles {
            self.recognize(
                chapter,
                asr_options,
                options.reuse_cache,
                work,
                scaled(&progress, 0.6, 0.4),
                cancel,
            )
            .await?
        } else {
            Vec::new()
        };
        Ok(Part {
            audio,
            duration,
            cues,
        })
    }

    pub(super) async fn recognize(
        &self,
        chapter: &Chapter,
        asr_options: &AsrOptions,
        reuse: bool,
        work: &Path,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<SubtitleEntry>> {
        let source = chapter
            .source_path
            .as_deref()
            .filter(|path| path.is_file())
            .ok_or("Thiếu file nguồn chương.")?;
        let duration = self.duration(source, cancel).await?;
        let start = chapter.clip_start.unwrap_or_default();
        let seconds = chapter.clip_end.unwrap_or(duration).min(duration) - start;
        if seconds <= 0.1 {
            return Err("Đoạn nhận diện nằm ngoài file nguồn.".into());
        }
        let hash = key(json!([1, stamp(source)?, start, seconds, asr_options]))?;
        let cache = self
            .paths
            .cache("asr")
            .join(format!("audiobook-{hash}.json"));
        if reuse
            && nonempty(&cache)
            && let Ok(cues) = subtitles::read(&cache)
            && !cues.is_empty()
            && subtitles::validate(&cues, Some(seconds)).is_ok()
        {
            return Ok(cues);
        }
        let prepared;
        let clip;
        let path = if chapter.clip_start.is_some() || chapter.clip_end.is_some() {
            clip = work.join(format!("asr-{hash}.wav"));
            self.ffmpeg
                .run(
                    FfmpegJob::new(
                        vec![
                            "-ss".into(),
                            number(start, 6).into(),
                            "-i".into(),
                            path_arg(source),
                            "-t".into(),
                            number(seconds, 6).into(),
                            "-vn".into(),
                            "-ac".into(),
                            "1".into(),
                            "-ar".into(),
                            "16000".into(),
                            "-c:a".into(),
                            "pcm_s16le".into(),
                        ],
                        Some(clip.clone()),
                        Some(seconds),
                        "Cắt tiếng cho nhận diện chương",
                    ),
                    None,
                    cancel,
                )
                .await?;
            &clip
        } else {
            prepared = self.wav.prepare(source, 16_000, cancel).await?;
            &prepared.path
        };
        let result = self
            .asr
            .transcribe(path, asr_options, progress, cancel)
            .await?;
        let cues = subtitles::from_transcript(&result)
            .into_iter()
            .filter(|cue| cue.end > cue.start && !cue.text.trim().is_empty())
            .collect::<Vec<_>>();
        if cues.is_empty() {
            return Err(
                format!("Không tìm thấy lời thoại trong chương «{}».", chapter.title).into(),
            );
        }
        if reuse {
            subtitles::write_json(&cache, &cues)?;
        }
        Ok(cues)
    }

    #[allow(clippy::too_many_arguments)]
    async fn speak(
        &self,
        chapter: &Chapter,
        options: &Options,
        language: Option<&str>,
        route: &(String, String),
        cache: &Path,
        work: &Path,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Part> {
        let text = if chapter.text.trim().is_empty() && options.mode == "keep" {
            chapter.source_text.trim()
        } else {
            chapter.text.trim()
        };
        if text.is_empty() {
            return Err(format!("Chương «{}» chưa có lời đọc.", chapter.title).into());
        }
        let tone = self.tts.tone(&options.voice_id)?;
        let hash = key(json!([
            1,
            text,
            route,
            language,
            options.speed,
            options.loudness,
            tone
        ]))?;
        let audio = cache.join(format!("rust-{hash}-voice.wav"));
        let cue_file = cache.join(format!("rust-{hash}-cues.json"));
        if options.reuse_cache
            && nonempty(&audio)
            && nonempty(&cue_file)
            && let Ok(cues) = subtitles::read(&cue_file)
        {
            let duration = self.duration(&audio, cancel).await?;
            if subtitles::validate(&cues, Some(duration)).is_ok() {
                return Ok(Part {
                    audio,
                    duration,
                    cues,
                });
            }
        }
        let request = StudioRequest {
            text: text.into(),
            voice_id: options.voice_id.clone(),
            language: language.map(str::to_owned),
            speed: options.speed,
            output_path: work.join(format!("raw-{hash}.wav")),
            ..StudioRequest::default()
        };
        let spoken = tts_studio::synthesize_on_route(
            self.paths,
            self.tts,
            self.ffmpeg,
            &request,
            Some(route),
            scaled(&progress, 0.0, 0.85),
            cancel,
        )
        .await?;
        normalize(
            self.ffmpeg,
            AudioJob {
                input: vec!["-i".into(), path_arg(&spoken.path)],
                duration: spoken.duration_seconds,
                trim: None,
                clean: false,
                fade: Some(0.02),
                loudness: &options.loudness,
                output: &audio,
            },
            scaled(&progress, 0.85, 0.15),
            cancel,
        )
        .await?;
        let duration = self.duration(&audio, cancel).await?;
        let mut cues = Vec::new();
        for cue in spoken.cues {
            let lines = split_captions(&cue.text);
            let length: usize = lines.iter().map(|line| line.chars().count()).sum();
            let mut start = cue.start;
            for line in lines {
                let end = (start
                    + (cue.end - cue.start) * line.chars().count() as f64 / length.max(1) as f64)
                    .min(duration);
                if end > start {
                    cues.push(subtitle(start, end, line));
                }
                start = end;
            }
        }
        subtitles::write_json(&cue_file, &cues)?;
        Ok(Part {
            audio,
            duration,
            cues,
        })
    }

    async fn join_parts(
        &self,
        parts: &[Part],
        gap: f64,
        work: &Path,
        progress: &Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<(Vec<f64>, PathBuf)> {
        let mut starts = vec![0.0];
        if parts.len() == 1 {
            return Ok((starts, parts[0].audio.clone()));
        }
        let mut files = Vec::new();
        let silence = work.join("gap.wav");
        let mut gap_duration = 0.0;
        if gap > 0.0 {
            self.ffmpeg
                .run(
                    FfmpegJob::new(
                        vec![
                            "-f".into(),
                            "lavfi".into(),
                            "-i".into(),
                            "anullsrc=r=48000:cl=stereo".into(),
                            "-t".into(),
                            number(gap, 6).into(),
                            "-c:a".into(),
                            "pcm_s16le".into(),
                        ],
                        Some(silence.clone()),
                        Some(gap),
                        "Khoảng nghỉ giữa chương",
                    ),
                    None,
                    cancel,
                )
                .await?;
            gap_duration = self.duration(&silence, cancel).await?;
        }
        let mut cursor = 0.0;
        for (index, part) in parts.iter().enumerate() {
            if index > 0 {
                starts.push(cursor);
            }
            files.push(part.audio.clone());
            cursor += part.duration;
            if gap_duration > 0.0 && index + 1 < parts.len() {
                files.push(silence.clone());
                cursor += gap_duration;
            }
        }
        let manifest = work.join("audio.concat");
        tokio::fs::write(&manifest, concat_list(&files)?).await?;
        let audio = work.join("book.wav");
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    vec![
                        "-f".into(),
                        "concat".into(),
                        "-safe".into(),
                        "0".into(),
                        "-i".into(),
                        path_arg(&manifest),
                        "-map".into(),
                        "0:a:0".into(),
                        "-c:a".into(),
                        "copy".into(),
                        "-rf64".into(),
                        "auto".into(),
                    ],
                    Some(audio.clone()),
                    Some(cursor),
                    "Ghép các chương",
                ),
                scaled(progress, 0.62, 0.04),
                cancel,
            )
            .await?;
        Ok((starts, audio))
    }

    #[allow(clippy::too_many_arguments)]
    async fn export_audio(
        &self,
        audio: &Path,
        metadata: &Path,
        output: &Path,
        total: f64,
        m4b: bool,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let mut args = vec![
            "-i".into(),
            path_arg(audio),
            "-f".into(),
            "ffmetadata".into(),
            "-i".into(),
            path_arg(metadata),
            "-map".into(),
            "0:a:0".into(),
            "-map_metadata".into(),
            "1".into(),
            "-map_chapters".into(),
            "1".into(),
        ];
        let codec: &[&str] = if m4b {
            &[
                "-c:a",
                "aac",
                "-b:a",
                "96k",
                "-movflags",
                "+faststart",
                "-f",
                "ipod",
            ]
        } else {
            &["-c:a", "libmp3lame", "-b:a", "128k", "-id3v2_version", "3"]
        };
        args.extend(codec.iter().copied().map(OsString::from));
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    args,
                    Some(output.into()),
                    Some(total),
                    if m4b { "Xuất M4B" } else { "Xuất MP3" },
                ),
                progress,
                cancel,
            )
            .await?;
        Ok(())
    }

    async fn export_video(
        &self,
        video: VideoJob<'_>,
        progress: &Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<String>> {
        let options = &video.project.options;
        let fps = if options.background == "video" || options.visualizer != "none" {
            25
        } else if options.subtitles {
            10
        } else {
            5
        };
        let plan = ExportPlan::resolve_for(options.export.as_ref(), (0, 0), f64::from(fps), None);
        let (w, h) = plan
            .as_ref()
            .map_or((options.height * 16 / 9, options.height), |plan| {
                (plan.width, plan.height)
            });
        let mut paths = Vec::new();
        let mut next_frame = 0;
        let rate = fps.to_string();
        for (index, chapter) in video.project.chapters.iter().enumerate() {
            cancel.check()?;
            let part = &video.parts[index];
            let begin_frame = next_frame;
            next_frame = video.starts.get(index + 1).map_or_else(
                || (video.total * f64::from(fps)).ceil(),
                |seconds| (seconds * f64::from(fps)).round(),
            ) as u64;
            next_frame = next_frame.max(begin_frame + 1);
            let frames = next_frame - begin_frame;
            let duration = frames as f64 / f64::from(fps);
            let (image, motion) = backgrounds(chapter, options);
            let mut args: Vec<OsString> = if let Some(path) = image {
                vec![
                    "-loop".into(),
                    "1".into(),
                    "-framerate".into(),
                    rate.clone().into(),
                    "-i".into(),
                    path_arg(path),
                ]
            } else if let Some(path) = motion {
                vec![
                    "-stream_loop".into(),
                    "-1".into(),
                    "-i".into(),
                    path_arg(path),
                ]
            } else {
                vec![
                    "-f".into(),
                    "lavfi".into(),
                    "-i".into(),
                    format!(
                        "color=c=0x{}:s={w}x{h}:r={rate}",
                        &options.background_color[1..]
                    )
                    .into(),
                ]
            };
            let mut graph = if let Some(plan) = plan
                .as_ref()
                .filter(|_| image.is_some() || motion.is_some())
            {
                format!(
                    "{};[fit]fps={rate},setsar=1,format=yuv420p[bg]",
                    plan.fit_graph_as("0:v", "fit", (0, 0))
                )
            } else {
                format!(
                    "[0:v]scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},setsar=1,fps={rate},format=yuv420p[bg]"
                )
            };
            let visual = options.visualizer != "none";
            let mut last = "bg";
            if visual {
                args.extend([
                    "-ss".into(),
                    number(begin_frame as f64 / f64::from(fps), 6).into(),
                    "-i".into(),
                    path_arg(video.audio),
                ]);
                if options.visualizer == "waves" {
                    write!(
                        graph,
                        ";[1:a]aformat=channel_layouts=mono,showwaves=s={}x{}:mode=cline:rate={rate}:colors=white@0.8[vis]",
                        w - 80,
                        h / 7
                    )?;
                } else {
                    write!(
                        graph,
                        ";[1:a]showcqt=s=640x160:fps={rate}:sono_h=0:axis=0,format=rgba,colorkey=0x000000:0.12:0.08,scale={}:{}[vis]",
                        w - 80,
                        h / 6
                    )?;
                }
                graph.push_str(";[bg][vis]overlay=x=40:y=H-h-40:eof_action=pass[ov]");
                last = "ov";
            }
            let subtitle_style = Style {
                font_name: "Segoe UI".into(),
                font_size: h / 20,
                outline: 3,
                bold: true,
                position_y: Some(if visual { 74.0 } else { 88.0 }),
                ..Style::default()
            };
            let mut cues = Vec::new();
            if options.subtitles {
                cues.extend(part.cues.iter().enumerate().map(|(index, cue)| Cue {
                    index: index + 1,
                    start: cue.start,
                    end: cue.end.min(part.duration).max(cue.start),
                    text: cue.text.clone(),
                    words: None,
                    style: None,
                }));
            }
            if options.show_chapter_title
                && options.title_seconds > 0.0
                && (!options.merge_chapters || index == 0)
            {
                let title = if options.merge_chapters {
                    &video.project.title
                } else {
                    &chapter.title
                };
                let style = Style {
                    font_size: h / 18,
                    position_y: Some(46.0),
                    box_background: true,
                    back_opacity: 0.55,
                    ..subtitle_style.clone()
                };
                cues.push(Cue {
                    index: cues.len() + 1,
                    start: 0.0,
                    end: duration.min(options.title_seconds),
                    text: title.clone(),
                    words: None,
                    style: Some(style),
                });
            }
            if !cues.is_empty() {
                let file = format!("chapter-{index}.ass");
                let script = ass(
                    &Document { cues },
                    &subtitle_style,
                    &AssOptions {
                        width: w,
                        height: h,
                        source_time: false,
                        trim_start: 0.0,
                        speed: 1.0,
                        duration,
                    },
                )?;
                tokio::fs::write(video.work.join(&file), script).await?;
                write!(graph, ";[{last}]ass=filename={file}[v]")?;
            } else {
                write!(graph, ";[{last}]null[v]")?;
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
                rate.clone().into(),
            ]);
            args.extend(plan.as_ref().map_or_else(
                || self.encoder.video_args(Some("veryfast"), None, 23),
                |plan| plan.video_args_with_preset(self.encoder, "veryfast"),
            ));
            if self.encoder.key == "x264" && motion.is_none() && !visual {
                args.extend(["-tune".into(), "stillimage".into()]);
            }
            if plan.is_none() {
                args.extend(["-g".into(), (fps * 10).to_string().into()]);
            }
            let path = video.work.join(format!("chapter-{index}.mp4"));
            let mut job = FfmpegJob::new(
                args,
                Some(path.clone()),
                Some(duration),
                "Dựng hình chương sách nói",
            );
            job.working_directory = Some(video.work.into());
            self.ffmpeg
                .run(
                    job,
                    scaled(
                        progress,
                        0.79 + 0.17 * index as f64 / video.parts.len() as f64,
                        0.17 / video.parts.len() as f64,
                    ),
                    cancel,
                )
                .await?;
            paths.push(path);
        }
        let manifest = video.work.join("pictures.concat");
        tokio::fs::write(&manifest, concat_list(&paths)?).await?;
        let args = vec![
            "-f".into(),
            "concat".into(),
            "-safe".into(),
            "0".into(),
            "-i".into(),
            path_arg(&manifest),
            "-i".into(),
            path_arg(video.audio),
            "-f".into(),
            "ffmetadata".into(),
            "-i".into(),
            path_arg(video.metadata),
            "-map".into(),
            "0:v:0".into(),
            "-map".into(),
            "1:a:0".into(),
            "-map_metadata".into(),
            "2".into(),
            "-map_chapters".into(),
            "2".into(),
            "-c:v".into(),
            "copy".into(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            format!("{}k", plan.as_ref().map_or(160, |p| p.audio_kbps)).into(),
            "-t".into(),
            number(video.total, 6).into(),
            "-movflags".into(),
            "+faststart".into(),
        ];
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    args,
                    Some(video.output.into()),
                    Some(video.total),
                    "Xuất MP4 sách nói",
                ),
                scaled(progress, 0.96, 0.03),
                cancel,
            )
            .await?;
        Ok(plan.map_or(Vec::new(), |plan| {
            let mut warnings = plan.warnings.clone();
            warnings.extend(plan.limit_warnings(
                video.total,
                std::fs::metadata(video.output).map_or(0, |data| data.len()),
            ));
            warnings
        }))
    }
}

fn backgrounds<'a>(
    chapter: &'a Chapter,
    options: &'a Options,
) -> (Option<&'a Path>, Option<&'a Path>) {
    let image = chapter
        .image_path
        .as_deref()
        .filter(|path| path.is_file())
        .or_else(|| {
            if options.background == "image" {
                options.background_path.as_deref()
            } else {
                None
            }
        });
    let video = if image.is_none() && options.background == "video" {
        options.background_path.as_deref()
    } else {
        None
    };
    (image, video)
}

fn validate_backgrounds(project: &Project) -> AppResult<()> {
    for chapter in &project.chapters {
        let (image, video) = backgrounds(chapter, &project.options);
        if project.options.background != "color" && !image.or(video).is_some_and(Path::is_file) {
            return Err(format!("Chương «{}» chưa có file nền hợp lệ.", chapter.title).into());
        }
    }
    Ok(())
}

struct AudioJob<'a> {
    input: Vec<OsString>,
    duration: f64,
    trim: Option<f64>,
    clean: bool,
    fade: Option<f64>,
    loudness: &'a str,
    output: &'a Path,
}

async fn normalize(
    ffmpeg: &FfmpegRunner,
    audio: AudioJob<'_>,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<()> {
    let (db, peak) = if audio.loudness == "acx" {
        (-19, -3.0)
    } else {
        (-16, -1.5)
    };
    let head = if audio.clean {
        "afftdn=nf=-25,deesser,"
    } else {
        ""
    };
    let base = format!("loudnorm=I={db}:TP={peak}:LRA=11");
    let mut args = audio.input;
    args.extend(["-map".into(), "0:a:0".into(), "-vn".into()]);
    let mut pre = head.to_owned();
    if let Some(seconds) = audio.trim {
        write!(pre, "atrim=duration={},", number(seconds, 6))?;
    }
    let mut measure = args.clone();
    measure.extend([
        "-af".into(),
        format!("{pre}{base}:print_format=json").into(),
        "-f".into(),
        "null".into(),
        "-".into(),
    ]);
    let mut job = FfmpegJob::new(measure, None, Some(audio.duration), "Đo âm lượng chương");
    job.log_level = LogLevel::Info;
    let log = ffmpeg.run(job, scaled(&progress, 0.0, 0.5), cancel).await?;
    let mut filter = format!("{pre}{base}");
    if let Some(index) = log
        .iter()
        .rposition(|line| line.trim_start().starts_with('{'))
        && let Some(end) = log[index..]
            .iter()
            .position(|line| line.trim_end().ends_with('}'))
        && let Ok(data) = serde_json::from_str::<Value>(&log[index..=index + end].join("\n"))
    {
        let pairs = [
            ("measured_I", "input_i"),
            ("measured_TP", "input_tp"),
            ("measured_LRA", "input_lra"),
            ("measured_thresh", "input_thresh"),
            ("offset", "target_offset"),
        ];
        let measured: Option<Vec<_>> = pairs
            .iter()
            .map(|(parameter, key)| {
                data[*key]
                    .as_str()?
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .map(|value| format!("{parameter}={value}"))
            })
            .collect();
        if data["input_tp"].as_str() == Some("-inf") {
            // Đường xử lý loudnorm động có thể sinh NaN với audio im lặng.
            filter = format!("{pre}anull");
        } else if let Some(measured) = measured {
            write!(filter, ":{}:linear=true", measured.join(":"))?;
        }
    }
    if let Some(fade) = audio.fade {
        let tail = (audio.duration / 4.0).min(0.3);
        write!(
            filter,
            ",afade=t=in:d={},afade=t=out:st={}:d={}",
            number(fade.min(audio.duration / 4.0), 6),
            number(audio.duration - tail, 6),
            number(tail, 6)
        )?;
    }
    args.extend([
        "-af".into(),
        filter.into(),
        "-ar".into(),
        "48000".into(),
        "-ac".into(),
        "2".into(),
        "-c:a".into(),
        "pcm_s16le".into(),
        "-rf64".into(),
        "auto".into(),
    ]);
    ffmpeg
        .run(
            FfmpegJob::new(
                args,
                Some(audio.output.into()),
                Some(audio.duration),
                "Chuẩn hoá âm lượng chương",
            ),
            scaled(&progress, 0.5, 0.5),
            cancel,
        )
        .await?;
    Ok(())
}

fn path_arg(path: &Path) -> OsString {
    path.as_os_str().to_owned()
}

fn stamp(path: &Path) -> AppResult<Value> {
    let meta = std::fs::metadata(path)?;
    Ok(json!([
        std::fs::canonicalize(path)?,
        meta.len(),
        meta.modified()?
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
            .to_string()
    ]))
}

fn key(value: Value) -> AppResult<String> {
    platform::sha256(&serde_json::to_vec(&value)?)
}

fn nonempty(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

fn subtitle(start: f64, end: f64, text: String) -> SubtitleEntry {
    SubtitleEntry {
        start,
        end,
        text,
        translation: String::new(),
        words: None,
    }
}

fn safe_name(title: &str) -> String {
    let name: String = title
        .chars()
        .take(120)
        .map(|ch| {
            if ch.is_control() || "/\\:*?\"<>|".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let name = name.trim().trim_end_matches('.').trim_end();
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if name.is_empty() {
        "SachNoi".into()
    } else if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.as_bytes()[3].is_ascii_digit()
    {
        format!("_{name}")
    } else {
        name.into()
    }
}

fn output_names(
    directory: &Path,
    name: &str,
    enabled: &[bool; 5],
    tails: &[&str; 5],
) -> AppResult<[Option<PathBuf>; 5]> {
    for i in 0..10_000 {
        let suffix = if i == 0 {
            String::new()
        } else {
            format!("_{i}")
        };
        let paths = std::array::from_fn(|index| {
            enabled[index].then(|| directory.join(format!("{name}{suffix}{}", tails[index])))
        });
        let mut exists = false;
        for path in paths.iter().flatten() {
            exists |= path.try_exists()?;
        }
        if !exists {
            return Ok(paths);
        }
    }
    Err("Không tìm được tên xuất sách nói còn trống.".into())
}

fn chapter_line(mark: &Mark<'_>) -> String {
    let seconds = mark.start.round() as u64;
    let clock = if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    };
    format!("{clock} {}", mark.title.replace(['\r', '\n'], " "))
}

fn render_folder(project_path: &Path, project: &Project) -> AppResult<PathBuf> {
    let project_path = std::path::absolute(project_path)?;
    let stem = project_path.file_stem().ok_or("Thiếu tên file dự án.")?;
    let mut assets = stem.to_os_string();
    assets.push(".assets");
    Ok(project_path
        .with_file_name(assets)
        .join(&project.id)
        .join("render"))
}

pub fn temp_usage(project_path: &Path, project: &Project) -> AppResult<(usize, u64)> {
    let (files, _) = project_temp_files(project_path, project)?;
    Ok((files.len(), files.iter().map(|(_, length)| length).sum()))
}

pub fn clean_project_temp(project_path: &Path, project: &Project) -> AppResult<(usize, u64)> {
    Ok(clean_temp(project_temp_files(project_path, project)?))
}

fn project_temp_files(project_path: &Path, project: &Project) -> AppResult<RenderTempFiles> {
    project.validate()?;
    let keep = project
        .files()
        .map(PathBuf::as_path)
        .chain(project.inputs())
        .filter_map(|path| fs::canonicalize(path).ok())
        .collect();
    Ok(temp_files(&render_folder(project_path, project)?, &keep))
}

type RenderTempFiles = (Vec<(PathBuf, u64)>, Vec<PathBuf>);

fn temp_files(folder: &Path, keep: &HashSet<PathBuf>) -> RenderTempFiles {
    if folder
        .ancestors()
        .take(3)
        .any(|path| fs::symlink_metadata(path).map_or(true, |metadata| is_link(&metadata)))
    {
        return Default::default();
    }
    let mut files = Vec::new();
    let mut directories = Vec::new();
    collect_temp_entries(folder, true, &mut files, &mut directories);
    files.retain(|(path, _)| fs::canonicalize(path).is_ok_and(|path| !keep.contains(&path)));
    (files, directories)
}

fn clean_temp((files, directories): RenderTempFiles) -> (usize, u64) {
    let mut count = 0;
    let mut bytes = 0;
    for (path, length) in files {
        if fs::remove_file(&path).is_ok() {
            count += 1;
            bytes += length;
        }
    }
    for directory in directories.into_iter().rev() {
        let _ = fs::remove_dir(directory);
    }
    (count, bytes)
}

fn collect_temp_entries(
    folder: &Path,
    render_root: bool,
    files: &mut Vec<(PathBuf, u64)>,
    directories: &mut Vec<PathBuf>,
) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_link(&metadata) {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if metadata.is_dir() && render_root && is_work_directory(name) {
            directories.push(path.clone());
            collect_temp_entries(&path, false, files, directories);
        } else if metadata.is_file() && is_temp_file(name, render_root) {
            files.push((path, metadata.len()));
        }
    }
}

fn is_hex(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_work_directory(name: &str) -> bool {
    is_hex(name, 64)
        || name
            .strip_prefix("book-render-")
            .is_some_and(|id| is_hex(id, 32))
}

fn is_temp_file(name: &str, render_root: bool) -> bool {
    let name = name.to_ascii_lowercase();
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    if !matches!(
        extension,
        "wav" | "mp4" | "concat" | "ass" | "txt" | "json" | "ffmeta" | "tmp"
    ) {
        return false;
    }
    if !render_root {
        return true;
    }
    let stem = stem.strip_prefix("rust-").unwrap_or(stem);
    let hash = stem.split(['_', '-']).next().unwrap_or_default();
    is_hex(hash, 64) || (extension == "ffmeta" && is_hex(hash, 32))
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn ffmetadata(project: &Project, marks: &[Mark<'_>]) -> String {
    let escape = |value: &str| {
        value
            .replace('\\', "\\\\")
            .replace('=', "\\=")
            .replace(';', "\\;")
            .replace('#', "\\#")
            .replace(['\r', '\n'], " ")
    };
    let title = escape(&project.title);
    let mut result = format!(";FFMETADATA1\ntitle={title}\nalbum={title}\ngenre=Audiobook\n");
    if !project.author.trim().is_empty() {
        let artist = escape(&project.author);
        result.push_str(&format!("artist={artist}\nalbum_artist={artist}\n"));
    }
    for mark in marks {
        let start = (mark.start * 1000.0).round() as u64;
        let end = (mark.end * 1000.0).round() as u64;
        result.push_str(&format!(
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART={start}\nEND={}\ntitle={}\n",
            end.max(start + 1),
            escape(mark.title)
        ));
    }
    result
}
