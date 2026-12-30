use crate::AppResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

pub type PipelineState = BTreeMap<String, String>;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepDefinition {
    #[serde(alias = "Id")]
    pub id: String,
    #[serde(alias = "Kind")]
    pub kind: String,
    #[serde(default, alias = "When")]
    pub when: Option<String>,
    #[serde(default, alias = "Options")]
    pub options: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineDefinition {
    #[serde(alias = "Id")]
    pub id: String,
    #[serde(default, alias = "Title")]
    pub title: String,
    #[serde(alias = "Steps")]
    pub steps: Vec<StepDefinition>,
}
impl PipelineDefinition {
    pub fn validate(&self) -> AppResult<()> {
        if self.id.trim().is_empty() || self.steps.is_empty() {
            return Err("Pipeline cần id và ít nhất một bước.".into());
        }
        let mut ids = HashSet::new();
        for step in &self.steps {
            if step.id.trim().is_empty() || step.kind.trim().is_empty() {
                return Err("Mỗi bước pipeline cần id và kind.".into());
            }
            if !ids.insert(&step.id) {
                return Err(
                    format!("Pipeline '{}' có id bước trùng '{}'.", self.id, step.id).into(),
                );
            }
            if !step.options.is_null() && !step.options.is_object() {
                return Err(format!("Tuỳ chọn bước '{}' phải là đối tượng JSON.", step.id).into());
            }
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepOutput {
    #[serde(default)]
    pub values: PipelineState,
    #[serde(default)]
    pub files: Vec<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineSnapshot {
    #[serde(default)]
    pub state: PipelineState,
    #[serde(default)]
    pub files: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobStepRecord {
    pub idx: usize,
    pub step_id: String,
    pub kind: String,
    pub status: String,
    pub cloud_billed: bool,
    pub attempts: i32,
    pub state_json: Option<String>,
    pub error: Option<String>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}
