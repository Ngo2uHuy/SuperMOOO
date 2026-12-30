use super::{Backend, Events};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
    platform,
};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::ffmpeg::Progress;
use supermooo_workflows::karaoke::{Options, Prepared, Services};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KaraokeAction {
    #[default]
    Prepare,
    Render,
    ReadPrepared,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct KaraokeCommand {
    pub action: KaraokeAction,
    pub source: PathBuf,
    pub prepared: PathBuf,
    pub options: Options,
}

impl Backend {
    pub fn submit_karaoke(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: KaraokeCommand,
        events: Events,
    ) -> AppResult<String> {
        command.options.validate()?;
        let action = command.action;
        let title = match action {
            KaraokeAction::Prepare => "Chuẩn bị lời karaoke",
            KaraokeAction::Render => "Dựng video karaoke",
            KaraokeAction::ReadPrepared => "Mở lời karaoke đã chuẩn bị",
        };
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: "rust.karaoke".into(),
                title: title.into(),
                payload: serde_json::to_value(command)?,
                lane: if action == KaraokeAction::Prepare {
                    JobLane::AiWorker
                } else {
                    JobLane::Media
                },
                priority: if action == KaraokeAction::ReadPrepared {
                    priority::INTERACTIVE
                } else {
                    priority::NORMAL
                },
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S27".into()),
            },
            false,
            events,
        )
    }

    pub(super) async fn execute_karaoke(
        &self,
        command: KaraokeCommand,
        job_id: &str,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let services = Services {
            paths: &self.paths,
            probe: &self.probe,
            ffmpeg: &self.ffmpeg,
            cleanup: &self.cleanup,
            wav: &self.wav,
            asr: &self.asr.local,
        };
        match command.action {
            KaraokeAction::Prepare => {
                let directory = self.paths.cache("jobs").join(job_id);
                let path = directory.join("karaoke_prepared.json");
                if !path.is_file() {
                    let prepared = services
                        .prepare(&command.source, &command.options, Some(progress), cancel)
                        .await?;
                    let stage = supermooo_media::overlay::TemporaryDirectory::new_in(
                        &directory,
                        "karaoke-prepared",
                    )?;
                    let file = stage.path().join("data.json");
                    tokio::fs::write(&file, serde_json::to_vec(&prepared)?).await?;
                    cancel.check()?;
                    platform::publish_new(&file, &path)?;
                }
                review(&path, load(&path).await?)
            }
            KaraokeAction::ReadPrepared => {
                let path = std::path::absolute(command.prepared)?;
                review(&path, load(&path).await?)
            }
            KaraokeAction::Render => {
                let prepared = load(&command.prepared).await?;
                let root = match command.options.output_folder.as_ref() {
                    Some(path) => std::path::absolute(path)?,
                    None => {
                        let settings = self.settings.get("paths")?;
                        self.paths
                            .output_root(
                                supermooo_data::settings::field(&settings, "OutputRoot")
                                    .and_then(Value::as_str),
                            )?
                            .join("Karaoke")
                    }
                };
                let encoder = self
                    .encoders
                    .select(&self.resources.plan.encoder, cancel)
                    .await?;
                let result = services
                    .render(
                        prepared,
                        &command.options,
                        &root,
                        encoder,
                        Some(progress),
                        cancel,
                    )
                    .await?;
                self.register_outputs(
                    vec![
                        result.path.clone(),
                        result.output_audio.clone(),
                        result.ass_file.clone(),
                        result.lrc_file.clone(),
                    ],
                    "karaoke",
                    cancel,
                )
                .await?;
                Ok(serde_json::to_value(result)?)
            }
        }
    }
}

async fn load(path: &Path) -> AppResult<Prepared> {
    let file = tokio::fs::metadata(path).await?;
    if !file.is_file() || file.len() > 24 * 1024 * 1024 {
        return Err("File lời đã chuẩn bị phải nhỏ hơn 24 MB.".into());
    }
    let mut data: Value = serde_json::from_slice(&tokio::fs::read(path).await?)?;
    if data.get("durationSeconds").is_some() {
        return Ok(serde_json::from_value(data)?);
    }
    let source = data["source"].as_str().ok_or("File lời WPF thiếu nguồn.")?;
    let metadata = tokio::fs::metadata(source).await?;
    let transcript = &mut data["transcript"];
    let duration = old_time(&transcript["duration"])?;
    transcript["durationSeconds"] = json!(duration);
    for segment in transcript["segments"]
        .as_array_mut()
        .ok_or("File lời WPF thiếu transcript.")?
    {
        segment["start"] = json!(old_time(&segment["start"])?);
        segment["end"] = json!(old_time(&segment["end"])?);
        for key in ["avgLogprob", "noSpeechProb"] {
            if segment[key].is_null() {
                segment[key] = json!(0.0);
            }
        }
        if segment["words"].is_null() {
            segment["words"] = json!([]);
        }
        for word in segment["words"]
            .as_array_mut()
            .ok_or("Mốc từng từ của WPF không hợp lệ.")?
        {
            word["start"] = json!(old_time(&word["start"])?);
            word["end"] = json!(old_time(&word["end"])?);
        }
    }
    if data["title"].is_null() {
        data["title"] = json!(
            Path::new(data["source"].as_str().unwrap_or_default())
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
        );
    }
    data["background"] = Value::Null;
    data["durationSeconds"] = json!(duration);
    data["sourceBytes"] = json!(metadata.len());
    data["sourceModified"] = serde_json::to_value(metadata.modified()?)?;
    Ok(serde_json::from_value(data)?)
}

fn old_time(value: &Value) -> AppResult<f64> {
    if let Some(text) = value.as_str() {
        supermooo_workflows::subtitles::parse_time(text)
    } else {
        value
            .as_f64()
            .ok_or_else(|| "Mốc thời gian WPF không hợp lệ.".into())
    }
}

fn review(path: &Path, prepared: Prepared) -> AppResult<Value> {
    Ok(json!({
        "prepared": std::path::absolute(path)?,
        "source": prepared.source,
        "language": prepared.language,
        "lyricsSource": prepared.lyrics_source,
        "lines": prepared.lines,
        "lyrics": prepared.lyrics,
        "hasVideo": prepared.has_video,
        "warnings": prepared.warnings,
    }))
}
