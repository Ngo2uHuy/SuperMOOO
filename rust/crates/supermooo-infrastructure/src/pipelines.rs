use crate::{cancellation::Cancellation, job_queue::WaitingManualRetry};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};
use supermooo_core::{
    AppResult,
    jobs::JobStatus,
    pipelines::{
        JobStepRecord, PipelineDefinition, PipelineSnapshot, PipelineState, StepDefinition,
        StepOutput,
    },
};
use supermooo_data::{jobs::JobRepository, settings::SettingsStore};

pub type PipelineProgress = Arc<dyn Fn(f64, &str) + Send + Sync>;
pub struct StepContext<'a> {
    pub job_id: &'a str,
    pub work_folder: &'a Path,
    pub input: &'a Value,
    pub state: &'a mut PipelineState,
    pub progress: PipelineProgress,
}
pub trait PipelineStep: Send + Sync {
    fn kind(&self) -> &'static str;
    fn is_cloud_billed(&self, _options: &Value) -> bool {
        false
    }
    fn execute<'a>(
        &'a self,
        context: StepContext<'a>,
        options: Value,
        cancel: &'a Cancellation,
    ) -> Pin<Box<dyn Future<Output = AppResult<StepOutput>> + Send + 'a>>;
}
pub struct PipelineExecution {
    pub job_id: String,
    pub definition: Arc<PipelineDefinition>,
    pub input: Value,
    pub work_folder: PathBuf,
    pub progress: PipelineProgress,
}
pub struct PipelineRunner {
    steps: HashMap<&'static str, Arc<dyn PipelineStep>>,
    repository: JobRepository,
    settings: SettingsStore,
}
impl PipelineRunner {
    pub fn new(
        steps: Vec<Arc<dyn PipelineStep>>,
        repository: JobRepository,
        settings: SettingsStore,
    ) -> AppResult<Self> {
        let mut registered = HashMap::new();
        for step in steps {
            let kind = step.kind();
            if registered.insert(kind, step).is_some() {
                return Err(format!("Trùng bước pipeline cho kind '{kind}'.").into());
            }
        }
        Ok(Self {
            steps: registered,
            repository,
            settings,
        })
    }
    pub fn supports(&self, definition: &PipelineDefinition) -> bool {
        definition
            .steps
            .iter()
            .all(|step| self.steps.contains_key(step.kind.as_str()))
    }
    pub async fn run(
        &self,
        execution: PipelineExecution,
        cancel: &Cancellation,
    ) -> AppResult<PipelineSnapshot> {
        let e = execution;
        e.definition.validate()?;
        if !self.supports(&e.definition) {
            let unknown = e
                .definition
                .steps
                .iter()
                .filter(|s| !self.steps.contains_key(s.kind.as_str()))
                .map(|s| format!("'{}' ({})", s.id, s.kind))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "Pipeline '{}' dùng bước chưa được cài đặt: {unknown}.",
                e.definition.id
            )
            .into());
        }
        if !e.input.is_object() {
            return Err("Đầu vào pipeline phải là đối tượng JSON.".into());
        }
        cancel.check()?;
        tokio::fs::create_dir_all(&e.work_folder).await?;
        let (repository, settings, id) = (
            self.repository.clone(),
            self.settings.clone(),
            e.job_id.clone(),
        );
        let (prior, defaults) = tokio::task::spawn_blocking(move || -> AppResult<_> {
            Ok((repository.steps(&id)?, settings.get("pipeline.defaults")?))
        })
        .await??;
        let prior = prior
            .into_iter()
            .map(|record| (record.idx, record))
            .collect::<BTreeMap<_, _>>();
        if prior.keys().any(|index| *index >= e.definition.steps.len()) {
            return Err("Số bước khác tiến độ đã lưu; chọn Chạy lại từ đầu.".into());
        }
        let mut snapshot = PipelineSnapshot::default();
        for (index, definition) in e.definition.steps.iter().enumerate() {
            cancel.check()?;
            let step = &self.steps[definition.kind.as_str()];
            let previous = prior.get(&index);
            if let Some(record) = previous {
                if record.step_id != definition.id || record.kind != definition.kind {
                    return Err(format!(
                        "Bước '{}' khác checkpoint đã lưu; chọn Chạy lại từ đầu.",
                        definition.id
                    )
                    .into());
                }
                if record.status == "Succeeded" {
                    snapshot =
                        serde_json::from_str(record.state_json.as_deref().ok_or_else(|| {
                            format!(
                                "Checkpoint bước '{}' thiếu trạng thái; chọn Chạy lại từ đầu.",
                                definition.id
                            )
                        })?)?;
                    (e.progress)(
                        (index + 1) as f64 / e.definition.steps.len() as f64,
                        &format!("{} (đã xong)", definition.id),
                    );
                    continue;
                }
            }
            let attempts = previous.map_or(0, |record| record.attempts);
            if definition
                .when
                .as_ref()
                .is_some_and(|key| e.input.get(key).and_then(Value::as_bool) != Some(true))
            {
                self.save(
                    &e.job_id,
                    step_record(
                        index,
                        definition,
                        JobStatus::Succeeded,
                        false,
                        attempts,
                        Some("bỏ qua (when=false)".into()),
                    ),
                    &snapshot,
                )
                .await?;
                (e.progress)(
                    (index + 1) as f64 / e.definition.steps.len() as f64,
                    &definition.id,
                );
                continue;
            }
            let options = bind_options(definition, &defaults, &e.input)?;
            let billed = step.is_cloud_billed(&options);
            let attempts = attempts.saturating_add(1);
            self.save(
                &e.job_id,
                step_record(
                    index,
                    definition,
                    JobStatus::Running,
                    billed,
                    attempts,
                    None,
                ),
                &snapshot,
            )
            .await?;
            let sink = e.progress.clone();
            let name = definition.id.clone();
            let count = e.definition.steps.len();
            let progress: PipelineProgress = Arc::new(move |fraction, message| {
                let scaled = if !fraction.is_finite() || fraction < 0.0 {
                    -1.0
                } else {
                    (index as f64 + fraction.clamp(0.0, 1.0)) / count as f64
                };
                sink(scaled, &format!("{name}: {message}"));
            });
            let result = step
                .execute(
                    StepContext {
                        job_id: &e.job_id,
                        work_folder: &e.work_folder,
                        input: &e.input,
                        state: &mut snapshot.state,
                        progress,
                    },
                    options,
                    cancel,
                )
                .await;
            match result {
                Ok(output) => {
                    snapshot.state.extend(output.values);
                    snapshot.files.extend(output.files);
                    if let Err(error) = self
                        .save(
                            &e.job_id,
                            step_record(
                                index,
                                definition,
                                JobStatus::Succeeded,
                                billed,
                                attempts,
                                None,
                            ),
                            &snapshot,
                        )
                        .await
                    {
                        if billed {
                            return Err(WaitingManualRetry(format!("Bước '{}' có thể đã tính phí nhưng không lưu được checkpoint: {error}. Kiểm tra rồi thử lại thủ công.",definition.id)).into());
                        }
                        return Err(error);
                    }
                }
                Err(error) => {
                    let status = if cancel.is_cancelled() {
                        JobStatus::Cancelled
                    } else {
                        JobStatus::Failed
                    };
                    let mut message = error.to_string();
                    if let Err(save_error) = self
                        .save(
                            &e.job_id,
                            step_record(
                                index,
                                definition,
                                status,
                                billed,
                                attempts,
                                Some(message.clone()),
                            ),
                            &snapshot,
                        )
                        .await
                    {
                        message.push_str(&format!("; không lưu được checkpoint: {save_error}"));
                    }
                    if billed {
                        return Err(WaitingManualRetry(format!("Bước '{}' (cloud, tính phí) lỗi: {message}. Kiểm tra rồi thử lại thủ công.",definition.id)).into());
                    }
                    cancel.check()?;
                    return Err(message.into());
                }
            }
            (e.progress)(
                (index + 1) as f64 / e.definition.steps.len() as f64,
                &definition.id,
            );
        }
        Ok(snapshot)
    }
    async fn save(
        &self,
        job_id: &str,
        record: JobStepRecord,
        snapshot: &PipelineSnapshot,
    ) -> AppResult<()> {
        let state = (record.status == "Succeeded").then(|| snapshot.clone());
        let (repository, id) = (self.repository.clone(), job_id.to_owned());
        tokio::task::spawn_blocking(move || {
            let mut record = record;
            record.state_json = state
                .map(|snapshot| serde_json::to_string(&snapshot))
                .transpose()?;
            repository.upsert_step(&id, &record)
        })
        .await?
    }
}
fn step_record(
    index: usize,
    definition: &StepDefinition,
    status: JobStatus,
    billed: bool,
    attempts: i32,
    error: Option<String>,
) -> JobStepRecord {
    JobStepRecord {
        idx: index,
        step_id: definition.id.clone(),
        kind: definition.kind.clone(),
        status: status.as_str().into(),
        cloud_billed: billed,
        attempts,
        state_json: None,
        error,
        started_at: None,
        finished_at: None,
    }
}

pub fn bind_options(
    definition: &StepDefinition,
    defaults: &Value,
    input: &Value,
) -> AppResult<Value> {
    if (!defaults.is_null() && !defaults.is_object())
        || input
            .get("stepOptions")
            .is_some_and(|v| !v.is_null() && !v.is_object())
    {
        return Err("pipeline.defaults và stepOptions phải là đối tượng JSON.".into());
    }
    let mut merged = Map::new();
    for source in [
        Some(&definition.options),
        defaults.get(&definition.kind),
        input.get("stepOptions").and_then(|v| v.get(&definition.id)),
    ]
    .into_iter()
    .flatten()
    {
        if source.is_null() {
            continue;
        }
        let object = source
            .as_object()
            .ok_or_else(|| format!("Tuỳ chọn bước '{}' phải là đối tượng JSON.", definition.id))?;
        for (name, value) in object {
            let key = merged
                .keys()
                .find(|key| key.eq_ignore_ascii_case(name))
                .cloned()
                .unwrap_or_else(|| name.clone());
            merged.insert(key, value.clone());
        }
    }
    Ok(Value::Object(merged))
}
pub fn decode_options<T: Serialize + DeserializeOwned + Default>(value: Value) -> AppResult<T> {
    fn canonical(value: Value, schema: &Value) -> Value {
        match (value, schema) {
            (Value::Object(object), Value::Object(fields)) => Value::Object(
                object
                    .into_iter()
                    .map(|(key, value)| {
                        match fields
                            .iter()
                            .find(|(field, _)| field.eq_ignore_ascii_case(&key))
                        {
                            Some((name, schema)) => (name.clone(), canonical(value, schema)),
                            None => (key, value),
                        }
                    })
                    .collect(),
            ),
            (value, _) => value,
        }
    }
    let schema = serde_json::to_value(T::default())?;
    Ok(serde_json::from_value(canonical(value, &schema))?)
}
