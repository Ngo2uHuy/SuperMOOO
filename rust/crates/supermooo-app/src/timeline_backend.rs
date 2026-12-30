use super::{Backend, Events};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    ffmpeg::Progress,
    quality::{OutputQualityChecker, QaOptions},
    reup::ReupEffectProfile,
    timeline::{self, Clip, MIN_DURATION, TimelineProject, TimelineRenderer, Track},
};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TimelineAction {
    #[default]
    Render,
    Preview,
    Load,
    Save,
    Import,
    FromReup,
    FromReview,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TimelineCommand {
    pub action: TimelineAction,
    pub project: TimelineProject,
    pub project_path: PathBuf,
    pub output: PathBuf,
    pub inputs: Vec<PathBuf>,
    pub track: Option<Track>,
    pub position: f64,
    pub reup: Option<Box<ReupEffectProfile>>,
    pub review: Option<Box<supermooo_workflows::review::ReviewOptions>>,
    pub scenes: Vec<supermooo_workflows::storyboard::ReviewScene>,
}

impl Backend {
    pub fn submit_timeline(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: TimelineCommand,
        owner: &'static str,
        events: Events,
    ) -> AppResult<String> {
        let title = match command.action {
            TimelineAction::Render => "Xuất Timeline",
            TimelineAction::Preview => "Dựng xem trước Timeline",
            TimelineAction::Load => "Mở dự án Timeline",
            TimelineAction::Save => "Lưu dự án Timeline",
            TimelineAction::Import => "Nạp clip Timeline",
            TimelineAction::FromReup => "Chuyển nguồn Reup sang Timeline",
            TimelineAction::FromReview => "Chuyển cảnh review sang Timeline",
        };
        let render = matches!(
            command.action,
            TimelineAction::Render | TimelineAction::Preview
        );
        if render {
            command.project.validate(true)?;
        }
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: "rust.timeline".into(),
                title: title.into(),
                payload: serde_json::to_value(&command)?,
                lane: JobLane::Media,
                priority: if render {
                    priority::NORMAL
                } else {
                    priority::INTERACTIVE
                },
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some(format!("screen:{owner}")),
            },
            false,
            events,
        )
    }

    pub async fn execute_timeline(
        &self,
        command: TimelineCommand,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        cancel.check()?;
        match command.action {
            TimelineAction::Load => {
                let path = std::path::absolute(&command.project_path)?;
                let file = path.clone();
                let project = tokio::task::spawn_blocking(move || timeline::load(&file)).await??;
                Ok(json!({"project":project,"path":path}))
            }
            TimelineAction::Save => {
                let path = std::path::absolute(&command.project_path)?;
                let file = path.clone();
                tokio::task::spawn_blocking(move || timeline::save(&command.project, &file))
                    .await??;
                Ok(json!({"path":path}))
            }
            TimelineAction::Import => {
                Ok(json!({"project":self.timeline_import(command,cancel).await?}))
            }
            TimelineAction::FromReup => {
                Ok(json!({"project":self.timeline_from_reup(command,cancel).await?}))
            }
            TimelineAction::FromReview => {
                Ok(json!({"project":self.timeline_from_review(command,cancel).await?}))
            }
            TimelineAction::Render | TimelineAction::Preview => {
                let preview = command.action == TimelineAction::Preview;
                let encoder = if preview {
                    supermooo_media::encoder::EncoderProfile::X264
                } else {
                    self.encoders
                        .select(&self.resources.plan.encoder, cancel)
                        .await?
                };
                let duration = TimelineRenderer {
                    paths: &self.paths,
                    ffmpeg: &self.ffmpeg,
                    probe: &self.probe,
                    encoder,
                }
                .render(&command.project, &command.output, preview, progress, cancel)
                .await?;
                let mut warnings = Vec::new();
                let mut qa_path = None;
                if !preview {
                    self.register_outputs(vec![command.output.clone()], "timeline", cancel)
                        .await?;
                    let options = QaOptions {
                        export: command.project.export.as_ref(),
                        expected_seconds: Some(command.project.duration()),
                        ..Default::default()
                    };
                    match OutputQualityChecker::new(&self.paths, &self.ffmpeg, &self.probe)
                        .check(&command.output, options, None, cancel)
                        .await
                    {
                        Ok(report) => {
                            warnings.extend(report.problems());
                            let path =
                                std::path::absolute(&command.output)?.with_extension("qa.json");
                            let save = (|| -> AppResult<()> {
                                let stage = supermooo_media::overlay::TemporaryDirectory::new_in(
                                    path.parent().ok_or("Thiếu thư mục QA.")?,
                                    "timeline-qa",
                                )?;
                                let file = stage.path().join("report.json");
                                std::fs::write(&file, serde_json::to_vec_pretty(&report)?)?;
                                supermooo_core::platform::publish_new(&file, &path)
                            })();
                            match save {
                                Ok(()) => qa_path = Some(path),
                                Err(e) => {
                                    warnings.push(format!("Không lưu được báo cáo thành phẩm: {e}"))
                                }
                            }
                        }
                        Err(e) => {
                            cancel.check()?;
                            warnings.push(format!("Không kiểm tra được thành phẩm: {e}"));
                        }
                    }
                }
                Ok(
                    json!({"path":std::path::absolute(&command.output)?,"durationSeconds":duration,"qaReport":qa_path,"warnings":warnings}),
                )
            }
        }
    }

    async fn timeline_import(
        &self,
        command: TimelineCommand,
        cancel: &Cancellation,
    ) -> AppResult<TimelineProject> {
        if command.inputs.is_empty() || command.inputs.len() > 200 {
            return Err("Chọn từ 1 đến 200 file.".into());
        }
        if !command.position.is_finite() || command.position < 0.0 {
            return Err("Mốc chèn không hợp lệ.".into());
        }
        let track = command.track.unwrap_or(Track::Video);
        let mut project = command.project;
        let mut position = command.position;
        for path in command.inputs {
            if track == Track::Subtitle {
                let entries = tokio::task::spawn_blocking(move || {
                    supermooo_workflows::subtitles::read(&path)
                })
                .await??;
                for entry in entries {
                    if project.clips.len() >= 500 {
                        return Err("Timeline tối đa 500 thành phần.".into());
                    }
                    let mut clip = Clip::media(
                        track,
                        PathBuf::new(),
                        entry.end - entry.start,
                        position + entry.start,
                    )?;
                    clip.text = entry.text;
                    project.clips.push(clip);
                }
            } else {
                let path = std::path::absolute(path)?;
                let info = self.probe.probe(&path, cancel).await?;
                let valid = match track {
                    Track::Video | Track::Overlay => info.video.is_some(),
                    Track::Voiceover | Track::Music => info.audio.is_some(),
                    Track::Subtitle => unreachable!(),
                };
                if !valid {
                    return Err(
                        format!("File thiếu luồng media phù hợp: {}", path.display()).into(),
                    );
                }
                let mut clip = Clip::media(track, path, info.duration_seconds, position)?;
                if track != Track::Video {
                    let available = project.duration() - position;
                    if available < MIN_DURATION {
                        return Err(
                            "Thêm video và đặt mốc trước cuối video để chèn audio hoặc lớp phủ."
                                .into(),
                        );
                    }
                    clip.out_point = clip.out_point.min(available);
                    if track == Track::Music {
                        clip.volume = 0.2;
                    }
                }
                position += clip.duration();
                project.clips.push(clip);
            }
        }
        project.normalize();
        project.validate(false)?;
        Ok(project)
    }

    async fn timeline_from_reup(
        &self,
        command: TimelineCommand,
        cancel: &Cancellation,
    ) -> AppResult<TimelineProject> {
        let source = std::path::absolute(command.inputs.first().ok_or("Chọn video nguồn Reup.")?)?;
        let p = command.reup.ok_or("Thiếu hồ sơ Reup.")?;
        let info = self.probe.probe(&source, cancel).await?;
        if info.video.is_none() {
            return Err("Nguồn Reup không có video.".into());
        }
        let name = source
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut video = Clip::media(Track::Video, source, info.duration_seconds, 0.0)?;
        video.in_point = p.video.trim_start.unwrap_or(0.0);
        video.out_point = p
            .video
            .trim_end
            .unwrap_or(info.duration_seconds)
            .min(info.duration_seconds);
        video.volume = p.audio.original_volume;
        video.muted = p.audio.mute_original;
        let total = video.duration();
        let trim = video.in_point;
        let mut project = TimelineProject {
            name,
            aspect: if ["16:9", "9:16", "1:1"].contains(&p.canvas.aspect.as_str()) {
                p.canvas.aspect.clone()
            } else {
                "Original".into()
            },
            height: p.output.height,
            fps: p.output.fps,
            clips: vec![video],
            ..Default::default()
        };
        for (track, path, start, volume, repeat) in [
            (
                Track::Voiceover,
                p.audio.voiceover_path.as_ref(),
                p.audio.voiceover_offset,
                p.audio.voiceover_volume,
                false,
            ),
            (
                Track::Music,
                p.audio.bgm_path.as_ref(),
                0.0,
                p.audio.bgm_volume,
                p.audio.bgm_loop,
            ),
        ] {
            let Some(path) = path else {
                continue;
            };
            if !start.is_finite() || start < 0.0 || start >= total {
                return Err("Mốc audio nằm ngoài video.".into());
            }
            let path = std::path::absolute(path)?;
            let info = self.probe.probe(&path, cancel).await?;
            if info.audio.is_none() || info.duration_seconds < MIN_DURATION {
                return Err("Nguồn không có audio hợp lệ.".into());
            }
            let mut clip = Clip::media(track, path, info.duration_seconds, start)?;
            clip.volume = volume;
            append_audio(&mut project, clip, total, repeat)?;
        }
        if let Some(subtitles) = &p.subtitles {
            let offset = if subtitles.time_base.eq_ignore_ascii_case("Source") {
                trim
            } else {
                0.0
            };
            for cue in &subtitles.document.cues {
                let start = (cue.start - offset).max(0.0);
                let end = (cue.end - offset).min(total);
                if end - start >= MIN_DURATION {
                    let mut clip =
                        Clip::media(Track::Subtitle, PathBuf::new(), end - start, start)?;
                    clip.text = cue.text.clone();
                    project.clips.push(clip);
                }
            }
        }
        project.validate(true)?;
        Ok(project)
    }
    async fn timeline_from_review(
        &self,
        command: TimelineCommand,
        cancel: &Cancellation,
    ) -> AppResult<TimelineProject> {
        let source = std::path::absolute(command.inputs.first().ok_or("Chọn phim nguồn.")?)?;
        let options = command.review.ok_or("Thiếu cấu hình review.")?;
        let info = self.probe.probe(&source, cancel).await?;
        if info.video.is_none() {
            return Err("Phim nguồn không có video.".into());
        }
        let name = source
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut project = TimelineProject {
            name,
            height: options.height,
            aspect: if ["16:9", "9:16", "1:1"].contains(&options.aspect.as_str()) {
                options.aspect.clone()
            } else {
                "Original".into()
            },
            ..Default::default()
        };
        if command.scenes.is_empty() {
            let mut clip = Clip::media(Track::Video, source, info.duration_seconds, 0.0)?;
            clip.volume = options.volume;
            project.clips.push(clip);
        } else {
            supermooo_workflows::review::validate_scenes(&command.scenes, info.duration_seconds)?;
            let mut start = 0.0;
            for scene in command.scenes {
                let mut clip =
                    Clip::media(Track::Video, source.clone(), info.duration_seconds, start)?;
                clip.in_point = scene.start;
                clip.out_point = scene.end;
                clip.text = scene.narration;
                clip.volume = options.volume;
                let duration = clip.duration();
                project.clips.push(clip);
                if options.captions && !scene.caption.trim().is_empty() {
                    let mut cue = Clip::media(Track::Subtitle, PathBuf::new(), duration, start)?;
                    cue.text = scene.caption;
                    project.clips.push(cue);
                }
                start += duration;
            }
        }
        if let Some(path) = options.music_path {
            let path = std::path::absolute(path)?;
            let info = self.probe.probe(&path, cancel).await?;
            if info.audio.is_none() || info.duration_seconds < MIN_DURATION {
                return Err("Nguồn nhạc nền không có audio hợp lệ.".into());
            }
            let mut clip = Clip::media(Track::Music, path, info.duration_seconds, 0.0)?;
            clip.volume = options.music_volume;
            let total = project.duration();
            append_audio(&mut project, clip, total, true)?;
        }
        project.validate(true)?;
        Ok(project)
    }
}

fn append_audio(
    project: &mut TimelineProject,
    mut clip: Clip,
    total: f64,
    repeat: bool,
) -> AppResult<()> {
    while total - clip.start >= MIN_DURATION {
        if project.clips.len() >= 500 {
            return Err("Timeline tối đa 500 thành phần.".into());
        }
        clip.out_point = clip.source_duration.min(total - clip.start);
        project.clips.push(clip.clone());
        if !repeat {
            break;
        }
        clip.start += clip.duration();
        clip.id = timeline::new_clip_id()?;
    }
    Ok(())
}
