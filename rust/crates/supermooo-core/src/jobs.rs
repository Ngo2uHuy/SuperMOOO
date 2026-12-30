#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobLane {
    Media,
    Network,
    AiWorker,
    Cloud,
    Publish,
}

impl JobLane {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Media => "Media",
            Self::Network => "Network",
            Self::AiWorker => "AiWorker",
            Self::Cloud => "Cloud",
            Self::Publish => "Publish",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    WaitingManualRetry,
}

#[derive(Clone, Debug)]
pub struct JobRequest {
    pub job_type: String,
    pub title: String,
    pub payload: serde_json::Value,
    pub lane: JobLane,
    pub priority: i32,
    pub max_attempts: i32,
    pub not_before: Option<i64>,
    pub parent_id: Option<String>,
    pub owner: Option<String>,
}

impl JobStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::Succeeded => "Succeeded",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::WaitingManualRetry => "WaitingManualRetry",
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSnapshot {
    pub id: String,
    pub job_type: String,
    pub title: String,
    pub status: String,
    pub progress: f64,
    pub message: Option<String>,
    pub error: Option<String>,
    pub attempts: i32,
    pub created_at: i64,
    pub finished_at: Option<i64>,
    pub result_json: Option<String>,
    pub owner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobsSettings {
    pub media: i32,
    pub network: i32,
    pub ai_worker: i32,
    pub cloud: i32,
    pub publish: i32,
}

impl Default for JobsSettings {
    fn default() -> Self {
        Self {
            media: 1,
            network: 3,
            ai_worker: 1,
            cloud: 2,
            publish: 2,
        }
    }
}

pub mod priority {
    pub const INTERACTIVE: i32 = 2;
    pub const NORMAL: i32 = 5;
    pub const BACKGROUND: i32 = 8;
}
