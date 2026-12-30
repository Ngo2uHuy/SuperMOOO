use super::{Backend, Events};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use supermooo_ai::tts::routing;
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
    languages, platform,
};
use supermooo_infrastructure::cancellation::{Cancellation, Cancelled};
use supermooo_media::{encoder::EncoderProfile, ffmpeg::Progress};
use supermooo_workflows::{
    audiobook::{self, Renderer, Silence},
    tts_studio::StudioRequest,
};

pub(super) const JOB: &str = "rust.audiobook";
static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AudiobookAction {
    Import,
    Split,
    Prepare,
    Preview,
    CleanTemp,
    #[default]
    Render,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudiobookCommand {
    pub action: AudiobookAction,
    pub project_path: PathBuf,
    pub project_id: Option<String>,
    pub files: Vec<PathBuf>,
    pub chapter_id: Option<String>,
    pub silence: Silence,
}

impl Backend {
    pub fn submit_audiobook(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        mut command: AudiobookCommand,
        events: Events,
    ) -> AppResult<String> {
        command.project_path = std::path::absolute(&command.project_path)?;
        let book = audiobook::load(&command.project_path)?;
        if command.project_id.as_ref().is_some_and(|id| *id != book.id) {
            return Err("File dự án đã đổi sang sách khác.".into());
        }
        command.project_id = Some(book.id);
        let (title, lane, priority) = match command.action {
            AudiobookAction::Import => {
                ("Thêm chương sách nói", JobLane::AiWorker, priority::NORMAL)
            }
            AudiobookAction::Split => (
                "Tách chương theo khoảng lặng",
                JobLane::Media,
                priority::NORMAL,
            ),
            AudiobookAction::Prepare => ("Chuẩn bị lời sách nói", JobLane::Media, priority::NORMAL),
            AudiobookAction::Preview => (
                "Nghe thử lời chương",
                JobLane::AiWorker,
                priority::INTERACTIVE,
            ),
            AudiobookAction::Render => ("Đọc & dựng sách nói", JobLane::Media, priority::NORMAL),
            AudiobookAction::CleanTemp => (
                "Dọn file tạm sách nói",
                JobLane::Media,
                priority::INTERACTIVE,
            ),
        };
        let cloud = match command.action {
            AudiobookAction::Import | AudiobookAction::Split | AudiobookAction::CleanTemp => false,
            AudiobookAction::Prepare => true,
            AudiobookAction::Preview | AudiobookAction::Render => {
                let voice_cloud = routing::provider_for(&book.options.voice_id)
                    .is_some_and(supermooo_ai::tts::cloud::is_cloud);
                let audio_asr = command.action == AudiobookAction::Render
                    && book.options.subtitles
                    && book.options.mode == "keep"
                    && book.chapters.iter().any(|chapter| !chapter.is_text)
                    && self.asr.configure(&mut Default::default())?.is_cloud();
                voice_cloud || audio_asr
            }
        };
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: title.into(),
                payload: serde_json::to_value(command)?,
                lane,
                priority,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S28".into()),
            },
            cloud,
            events,
        )
    }

    pub(super) async fn execute_audiobook(
        &self,
        command: AudiobookCommand,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let _gate = tokio::select! { biased; _ = cancel.cancelled() => return Err(Cancelled.into()), gate = GATE.lock() => gate };
        let path = command.project_path;
        let mut book = audiobook::load(&path)?;
        if command.project_id.as_ref().is_some_and(|id| *id != book.id) {
            return Err("File dự án đã đổi sang sách khác.".into());
        }
        let encoder = if command.action == AudiobookAction::Render && book.options.export_video {
            self.encoders
                .select(&self.resources.plan.encoder, cancel)
                .await?
        } else {
            EncoderProfile::X264
        };
        let renderer = Renderer {
            paths: &self.paths,
            probe: &self.probe,
            ffmpeg: &self.ffmpeg,
            tts: &self.tts,
            asr: &self.asr,
            wav: &self.wav,
            encoder,
        };
        let mut warnings = Vec::new();
        let mut preview = None;
        match command.action {
            AudiobookAction::Import => {
                let cancel_import = cancel.clone();
                let added = tokio::task::spawn_blocking(move || {
                    audiobook::import(&command.files, &cancel_import)
                })
                .await??;
                cancel.check()?;
                book.add_chapters(added)?;
                audiobook::save(&mut book, &path)?;
            }
            AudiobookAction::Split => {
                let index = book
                    .chapters
                    .iter()
                    .position(|chapter| Some(chapter.id.as_str()) == command.chapter_id.as_deref())
                    .ok_or("Chọn chương cần tách.")?;
                let pieces = renderer
                    .split(
                        &book.chapters[index],
                        command.silence,
                        Some(progress),
                        cancel,
                    )
                    .await?;
                if book.chapters.len() - 1 + pieces.len() > 500 {
                    return Err("Tách xong sẽ vượt 500 chương.".into());
                }
                cancel.check()?;
                book.chapters.splice(index..=index, pieces);
                audiobook::save(&mut book, &path)?;
            }
            AudiobookAction::Prepare => {
                renderer
                    .prepare(
                        &mut book,
                        &path,
                        command.chapter_id.as_deref(),
                        &self.translator,
                        &self.llm,
                        Some(progress),
                        cancel,
                    )
                    .await?
            }
            AudiobookAction::Preview => {
                let chapter = book
                    .chapters
                    .iter()
                    .find(|chapter| Some(chapter.id.as_str()) == command.chapter_id.as_deref())
                    .ok_or("Chọn chương cần nghe thử.")?;
                let text = if chapter.text.trim().is_empty() && book.options.mode == "keep" {
                    chapter.source_text.trim()
                } else {
                    chapter.text.trim()
                };
                let text = supermooo_media::speech::split_speech(
                    &text.chars().take(900).collect::<String>(),
                )
                .into_iter()
                .next()
                .ok_or("Chương chưa có lời đọc.")?
                .text;
                let code = languages::locale_code(if book.options.mode == "keep" {
                    &book.options.source_language
                } else {
                    &book.options.target_language
                })?;
                let output_path = self
                    .paths
                    .cache("preview")
                    .join(format!("book-preview-{}.wav", platform::new_id()?));
                let request = StudioRequest {
                    text,
                    voice_id: book.options.voice_id.clone(),
                    language: (code != "auto").then_some(code),
                    speed: book.options.speed,
                    output_path,
                    protect_output: true,
                    ..StudioRequest::default()
                };
                let result = supermooo_workflows::tts_studio::synthesize_script(
                    &self.paths,
                    &self.tts,
                    &self.ffmpeg,
                    &request,
                    Some(progress),
                    cancel,
                )
                .await?;
                preview = Some(result.path);
            }
            AudiobookAction::Render => {
                warnings = renderer
                    .render(&mut book, &path, Some(progress), cancel)
                    .await?;
                self.register_outputs(book.files().cloned().collect(), "audiobook", cancel)
                    .await?;
            }
            AudiobookAction::CleanTemp => {
                cancel.check()?;
                let (files, bytes) = tokio::task::spawn_blocking(move || {
                    audiobook::clean_project_temp(&path, &book)
                })
                .await??;
                return Ok(
                    json!({"audiobook": command.action, "removedFiles": files, "removedBytes": bytes}),
                );
            }
        }
        Ok(
            json!({"projectPath":path,"audiobook":command.action,"chapterCount":book.chapters.len(),"files":book.files().collect::<Vec<_>>(),"preview":preview,"warnings":warnings}),
        )
    }
}
