use super::{Backend, Events};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::motion::{self, MotionRenderer, MotionRequest};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MotionAction {
    #[default]
    Catalog,
    Render,
    Preview,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MotionCommand {
    pub action: MotionAction,
    pub request: MotionRequest,
    pub output: PathBuf,
}
impl Backend {
    pub fn submit_motion(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: MotionCommand,
        events: Events,
    ) -> AppResult<String> {
        let action = command.action;
        let title = match command.action {
            MotionAction::Catalog => "Danh mục HyperFrames",
            MotionAction::Render => "Dựng đồ hoạ động",
            MotionAction::Preview => "Xem trước đồ hoạ động",
        };
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: "rust.motion".into(),
                title: title.into(),
                payload: serde_json::to_value(&command)?,
                lane: JobLane::Media,
                priority: if matches!(action, MotionAction::Preview) {
                    priority::INTERACTIVE
                } else {
                    priority::NORMAL
                },
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S17".into()),
            },
            false,
            events,
        )
    }
    pub async fn execute_motion(
        &self,
        command: MotionCommand,
        progress: Option<supermooo_media::ffmpeg::Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        if command.action == MotionAction::Catalog {
            return Ok(serde_json::to_value(motion::catalog(&self.paths)?)?);
        }
        let output = command.output;
        let mut request = command.request;
        request.preview = command.action == MotionAction::Preview;
        let duration = MotionRenderer {
            paths: &self.paths,
            ffmpeg: &self.ffmpeg,
            resources: &self.resources,
        }
        .render(request, &output, progress, cancel)
        .await?;
        Ok(serde_json::json!({"path":std::path::absolute(output)?,"durationSeconds":duration}))
    }
}
