use crate::cancellation::{Cancellation, Cancelled};
use crate::disk_monitor::DiskMonitor;
use serde_json::Value;
use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, JobStatus, JobsSettings},
};
use supermooo_data::jobs::{ClaimedJob, JobRepository};
use tokio::{
    sync::{Notify, mpsc},
    task::JoinHandle,
};

pub struct JobContext {
    pub id: String,
    pub job_type: String,
    pub title: String,
    pub payload: Value,
    pub attempts: i32,
    pub max_attempts: i32,
    pub priority: i32,
}
pub trait JobHandler: Send + Sync {
    fn job_type(&self) -> &str;
    fn run<'a>(
        &'a self,
        context: JobContext,
        cancel: &'a Cancellation,
    ) -> Pin<Box<dyn Future<Output = AppResult<Value>> + Send + 'a>>;
}
pub enum JobEvent {
    Started(String, String),
    Finished(String, Result<Value, String>),
    Changed,
    Error(String),
}
pub type JobObserver = Arc<dyn Fn(JobEvent) + Send + Sync>;
#[derive(Debug)]
pub struct WaitingManualRetry(pub String);
impl std::fmt::Display for WaitingManualRetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for WaitingManualRetry {}

#[derive(Debug)]
pub struct DeferredJob {
    pub at: i64,
    pub reason: String,
}
impl std::fmt::Display for DeferredJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}
impl std::error::Error for DeferredJob {}

#[derive(Debug)]
pub struct PermanentJobError(pub String);
impl std::fmt::Display for PermanentJobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PermanentJobError {}
struct Submission {
    id: String,
    request: JobRequest,
    token: Cancellation,
}
struct Submissions {
    sender: mpsc::UnboundedSender<Submission>,
    receiver: Option<mpsc::UnboundedReceiver<Submission>>,
    closed: bool,
}
#[derive(Default)]
struct PendingJob {
    token: Cancellation,
    finishing: bool,
}
pub struct JobQueue {
    repository: JobRepository,
    disk: DiskMonitor,
    settings: JobsSettings,
    handlers: RwLock<HashMap<String, Arc<dyn JobHandler>>>,
    pending: Mutex<HashMap<String, PendingJob>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    observer: Mutex<Option<JobObserver>>,
    notify: Notify,
    started: AtomicBool,
    closing: AtomicBool,
    stop: Cancellation,
    submissions: Mutex<Submissions>,
}
impl JobQueue {
    pub fn new(repository: JobRepository, settings: JobsSettings, disk: DiskMonitor) -> Arc<Self> {
        let (sender, receiver) = mpsc::unbounded_channel();
        Arc::new(Self {
            repository,
            disk,
            settings,
            handlers: RwLock::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            tasks: Mutex::new(Vec::new()),
            observer: Mutex::new(None),
            notify: Notify::new(),
            started: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            stop: Cancellation::default(),
            submissions: Mutex::new(Submissions {
                sender,
                receiver: Some(receiver),
                closed: false,
            }),
        })
    }
    pub fn observe(&self, observer: JobObserver) {
        *self
            .observer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(observer);
    }
    fn emit(&self, event: JobEvent) {
        let observer = self
            .observer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(observer) = observer {
            observer(event);
        }
    }
    fn track(&self, task: JoinHandle<()>) {
        let mut tasks = self
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tasks.push(task);
    }
    pub fn register(&self, handler: Arc<dyn JobHandler>) {
        self.handlers
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(handler.job_type().into(), handler);
    }
    pub fn pending_count(&self) -> usize {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
    pub fn is_pending(&self, id: &str) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(id)
    }
    pub fn retry(self: &Arc<Self>, runtime: &tokio::runtime::Handle, id: &str) -> AppResult<()> {
        self.retry_inner(runtime, id, false)
    }
    pub fn restart(self: &Arc<Self>, runtime: &tokio::runtime::Handle, id: &str) -> AppResult<()> {
        self.retry_inner(runtime, id, true)
    }
    fn retry_inner(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        id: &str,
        restart: bool,
    ) -> AppResult<()> {
        let submissions = self
            .submissions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if submissions.closed {
            return Err("Hàng đợi đang đóng.".into());
        }
        let token = Cancellation::default();
        {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if pending.contains_key(id) {
                return Err("Tác vụ đang chờ hoặc đang chạy.".into());
            }
            pending.insert(
                id.into(),
                PendingJob {
                    token: token.clone(),
                    finishing: false,
                },
            );
        }
        let (queue, id) = (self.clone(), id.to_owned());
        self.track(runtime.spawn(async move {
            let types=queue.handlers.read().unwrap_or_else(std::sync::PoisonError::into_inner).keys().cloned().collect::<Vec<_>>();
            let (repository,key)=(queue.repository.clone(),id.clone());
            let result=async {
                if !blocking(move ||if restart{repository.restart_supported(&key,&types)}else{repository.retry_supported(&key,&types)}).await? {return Err("Không thể thử lại: tác vụ chưa được hỗ trợ hoặc không ở trạng thái kết thúc.".into());}
                if token.is_cancelled() || queue.stop.is_cancelled() {queue.cancel_pending(&id).await?;}
                else {queue.notify.notify_waiters();queue.emit(JobEvent::Changed);}
                Ok::<_,Box<dyn std::error::Error+Send+Sync>>(())
            }.await;
            if let Err(error)=result {queue.finish(&id,Err(error.to_string()));}
        }));
        drop(submissions);
        Ok(())
    }
    pub fn enqueue(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        id: String,
        request: JobRequest,
    ) -> AppResult<()> {
        let mut submissions = self
            .submissions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if submissions.closed {
            return Err("Hàng đợi đang đóng.".into());
        }
        let token = Cancellation::default();
        {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if pending.contains_key(&id) {
                return Err("Mã tác vụ đã có trong hàng đợi.".into());
            }
            pending.insert(
                id.clone(),
                PendingJob {
                    token: token.clone(),
                    finishing: false,
                },
            );
        }
        if let Some(receiver) = submissions.receiver.take() {
            let queue = self.clone();
            self.track(runtime.spawn(async move {
                queue.write_submissions(receiver).await;
            }));
        }
        if submissions
            .sender
            .send(Submission {
                id: id.clone(),
                request,
                token,
            })
            .is_err()
        {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id);
            return Err("Không thêm được tác vụ vào hàng đợi.".into());
        }
        Ok(())
    }

    pub fn enqueue_transactional(
        &self,
        id: &str,
        write: impl FnOnce() -> AppResult<()>,
    ) -> AppResult<()> {
        let submissions = self
            .submissions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if submissions.closed {
            return Err("Hàng đợi đang đóng.".into());
        }
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.contains_key(id) {
            return Err("Mã tác vụ đã có trong hàng đợi.".into());
        }
        write()?;
        pending.insert(id.into(), PendingJob::default());
        drop(pending);
        drop(submissions);
        self.notify.notify_waiters();
        self.emit(JobEvent::Changed);
        Ok(())
    }

    pub fn enqueue_group_transactional<T>(
        &self,
        write: impl FnOnce() -> AppResult<(Vec<String>, T)>,
    ) -> AppResult<T> {
        let submissions = self
            .submissions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if submissions.closed {
            return Err("Hàng đợi đang đóng.".into());
        }
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (ids, result) = write()?;
        let queued = !ids.is_empty();
        for id in ids {
            pending.insert(id, PendingJob::default());
        }
        drop(pending);
        drop(submissions);
        if queued {
            self.notify.notify_waiters();
            self.emit(JobEvent::Changed);
        }
        Ok(result)
    }
    async fn write_submissions(&self, mut receiver: mpsc::UnboundedReceiver<Submission>) {
        loop {
            let next =
                tokio::select! {biased;_=self.stop.cancelled()=>None,next=receiver.recv()=>next};
            let Some(next) = next else {
                while let Ok(next) = receiver.try_recv() {
                    self.write_submission(next).await;
                }
                return;
            };
            self.write_submission(next).await;
        }
    }
    async fn write_submission(&self, submission: Submission) {
        let Submission { id, request, token } = submission;
        let (repository, key) = (self.repository.clone(), id.clone());
        let result = async {
            blocking(move || repository.insert(&key, &request)).await?;
            if token.is_cancelled() || self.stop.is_cancelled() {
                self.cancel_pending(&id).await?;
            } else {
                self.notify.notify_waiters();
                self.emit(JobEvent::Changed);
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        }
        .await;
        if let Err(error) = result {
            self.finish(&id, Err(error.to_string()));
        }
    }
    pub fn cancel(self: &Arc<Self>, runtime: &tokio::runtime::Handle, id: &str) {
        let token = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .map(|pending| pending.token.clone());
        if let Some(token) = token {
            token.cancel();
            if !self.closing.load(Ordering::Acquire) {
                let (queue, id) = (self.clone(), id.to_owned());
                self.track(runtime.spawn(async move {
                    if let Err(error) = queue.cancel_pending(&id).await {
                        queue.emit(JobEvent::Error(error.to_string()));
                    }
                }));
            }
        }
    }
    async fn cancel_pending(&self, id: &str) -> AppResult<()> {
        let (repository, key) = (self.repository.clone(), id.to_owned());
        let closing = self.closing.load(Ordering::Acquire);
        let cancelled = blocking(move || repository.cancel_queued(&key, closing)).await?;
        if cancelled {
            self.finish(id, Err(Cancelled.to_string()));
        }
        Ok(())
    }
    pub fn cancel_all(self: &Arc<Self>, runtime: &tokio::runtime::Handle) {
        let ids = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for id in ids {
            self.cancel(runtime, &id);
        }
    }
    pub async fn start(self: &Arc<Self>) -> AppResult<()> {
        if self.started.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        if self.closing.load(Ordering::Acquire) {
            return Err("Hàng đợi đã đóng.".into());
        }
        let types = self
            .handlers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        let repository = self.repository.clone();
        let recovered = match blocking(move || repository.recover_supported(&types)).await {
            Ok(ids) => ids,
            Err(error) => {
                self.started.store(false, Ordering::Release);
                return Err(error);
            }
        };
        {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for id in recovered {
                pending.entry(id).or_default();
            }
        }
        self.emit(JobEvent::Changed);
        for (lane, parallel) in [
            (JobLane::Media, self.settings.media),
            (JobLane::Network, self.settings.network),
            (JobLane::AiWorker, self.settings.ai_worker),
            (JobLane::Cloud, self.settings.cloud),
            (JobLane::Publish, self.settings.publish),
        ] {
            for _ in 0..parallel.max(1) {
                let queue = self.clone();
                self.track(tokio::spawn(async move {
                    queue.worker(lane, i32::MAX).await;
                }));
            }
        }
        let queue = self.clone();
        self.track(tokio::spawn(async move {
            queue
                .worker(JobLane::Media, supermooo_core::jobs::priority::INTERACTIVE)
                .await;
        }));
        Ok(())
    }
    async fn worker(self: Arc<Self>, lane: JobLane, max_priority: i32) {
        loop {
            if self.stop.is_cancelled() {
                return;
            }
            let types = self
                .handlers
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            let repository = self.repository.clone();
            let job = match blocking(move || repository.claim_supported(lane, max_priority, &types))
                .await
            {
                Ok(Some(job)) => job,
                Ok(None) => {
                    tokio::select! {biased;_=self.stop.cancelled()=>return,()=self.notify.notified()=>{},()=tokio::time::sleep(Duration::from_millis(250))=>{}}
                    continue;
                }
                Err(error) => {
                    self.emit(JobEvent::Error(format!("Không lấy được tác vụ: {error}")));
                    tokio::select! {biased;_=self.stop.cancelled()=>return,()=tokio::time::sleep(Duration::from_secs(1))=>{}}
                    continue;
                }
            };
            let token = {
                let mut pending = self
                    .pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                pending.entry(job.id.clone()).or_default().token.clone()
            };
            if self.stop.is_cancelled() {
                token.cancel();
            }
            let disk_check = if lane == JobLane::Media && !token.is_cancelled() {
                let disk = self.disk.clone();
                match blocking(move || disk.below_minimum()).await {
                    Ok(Some(reason)) if !token.is_cancelled() => {
                        let (repository, id) = (self.repository.clone(), job.id.clone());
                        let due = supermooo_core::now_ms() + 10 * 60 * 1000;
                        match blocking(move || repository.defer(&id, due, &reason)).await {
                            Ok(()) => {
                                if token.is_cancelled()
                                    && let Err(error) = self.cancel_pending(&job.id).await
                                {
                                    self.emit(JobEvent::Error(error.to_string()));
                                }
                                self.emit(JobEvent::Changed);
                                continue;
                            }
                            Err(error) => Err(format!("Không hoãn được tác vụ: {error}").into()),
                        }
                    }
                    Ok(_) => Ok(()),
                    Err(error) => {
                        Err(format!("Không kiểm tra được dung lượng ổ đĩa: {error}").into())
                    }
                }
            } else {
                Ok(())
            };
            let handler = self
                .handlers
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&job.job_type)
                .cloned();
            let mut result = if token.is_cancelled() {
                Err(Cancelled.into())
            } else if let Err(error) = disk_check {
                Err(error)
            } else if let Some(handler) = handler {
                self.emit(JobEvent::Started(job.id.clone(), job.title.clone()));
                let context = JobContext::from(job.clone());
                let cancel = token.clone();
                let task = tokio::spawn(async move { handler.run(context, &cancel).await });
                let _abort = AbortOnDrop(task.abort_handle());
                match task.await {
                    Ok(result) => result,
                    Err(error) => Err(format!("Tác vụ kết thúc bất thường: {error}").into()),
                }
            } else {
                Err("Handler không còn sẵn sàng cho tác vụ.".into())
            };
            let preserve = job.payload["preserveOnShutdown"].as_bool() == Some(true);
            let deferred = if preserve && self.closing.load(Ordering::Acquire) && result.is_err() {
                Some((
                    supermooo_core::now_ms(),
                    "Tiếp tục khi mở lại ứng dụng.".to_owned(),
                ))
            } else if !token.is_cancelled() {
                result
                    .as_ref()
                    .err()
                    .and_then(|error| error.downcast_ref::<DeferredJob>())
                    .map(|deferred| (deferred.at, deferred.reason.clone()))
            } else {
                None
            };
            if let Some((at, reason)) = deferred {
                let (repository, id) = (self.repository.clone(), job.id.clone());
                match blocking(move || repository.defer(&id, at, &reason)).await {
                    Ok(()) => {
                        if token.is_cancelled()
                            && let Err(error) = self.cancel_pending(&job.id).await
                        {
                            self.emit(JobEvent::Error(error.to_string()));
                        }
                        self.emit(JobEvent::Changed);
                        continue;
                    }
                    Err(error) => {
                        result = Err(
                            PermanentJobError(format!("Không hoãn được tác vụ: {error}")).into(),
                        )
                    }
                }
            }
            let permanent = result
                .as_ref()
                .err()
                .is_some_and(|error| error.is::<PermanentJobError>());
            let mut manual = result
                .as_ref()
                .err()
                .is_some_and(|error| error.downcast_ref::<WaitingManualRetry>().is_some());
            if result.is_err() && !manual {
                let (repository, id) = (self.repository.clone(), job.id.clone());
                match blocking(move || repository.has_running_cloud_step(&id)).await {
                    Ok(billed) => manual = billed,
                    Err(error) => {
                        manual = true;
                        result=Err(WaitingManualRetry(format!("Không xác định được trạng thái tính phí của pipeline: {error}; lỗi tác vụ: {}",result.as_ref().err().map_or_else(String::new,ToString::to_string))).into());
                    }
                }
            }
            if result.is_err()
                && !token.is_cancelled()
                && !manual
                && !permanent
                && job.attempts < job.max_attempts
            {
                let (repository, id) = (self.repository.clone(), job.id.clone());
                match blocking(move || {
                    repository.requeue(&id, supermooo_core::now_ms() + 1000, false)
                })
                .await
                {
                    Ok(()) => {
                        self.emit(JobEvent::Changed);
                        continue;
                    }
                    Err(error) => {
                        self.finish(
                            &job.id,
                            Err(format!("Không đưa lại tác vụ vào hàng đợi: {error}")),
                        );
                        continue;
                    }
                }
            }
            let status = if result.is_ok() {
                JobStatus::Succeeded
            } else if manual {
                JobStatus::WaitingManualRetry
            } else if token.is_cancelled() {
                JobStatus::Cancelled
            } else {
                JobStatus::Failed
            };
            let result = result.map_err(|error| error.to_string());
            let (repository, id, value, error) = (
                self.repository.clone(),
                job.id.clone(),
                result.as_ref().ok().cloned(),
                result.as_ref().err().cloned(),
            );
            let result = match blocking(move || {
                repository.set_status(&id, status, error.as_deref(), value.as_ref())
            })
            .await
            {
                Ok(()) => result,
                Err(error) => Err(format!(
                    "Không lưu được trạng thái tác vụ: {error}; kết quả: {}",
                    result.as_ref().err().map_or("đã thực thi", String::as_str)
                )),
            };
            self.finish(&job.id, result);
        }
    }
    fn finish(&self, id: &str, result: Result<Value, String>) {
        {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(job) = pending.get_mut(id) else {
                return;
            };
            if job.finishing {
                return;
            }
            job.finishing = true;
        }
        self.emit(JobEvent::Finished(id.into(), result));
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
    }
    pub async fn stop(self: &Arc<Self>) -> AppResult<()> {
        self.submissions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closed = true;
        self.closing.store(true, Ordering::Release);
        self.stop.cancel();
        let ids = {
            let pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for job in pending.values() {
                job.token.cancel();
            }
            pending.keys().cloned().collect::<Vec<_>>()
        };
        let mut errors = Vec::new();
        for id in ids {
            if let Err(error) = self.cancel_pending(&id).await {
                errors.push(error.to_string());
            }
        }
        let mut tasks = std::mem::take(
            &mut *self
                .tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut timed_out = false;
        for task in &mut tasks {
            match tokio::time::timeout_at(deadline, task).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => errors.push(format!("Worker hàng đợi lỗi: {error}")),
                Err(_) => {
                    timed_out = true;
                    break;
                }
            }
        }
        if timed_out {
            for task in &tasks {
                task.abort();
            }
            errors.push(
                "Hàng đợi không dừng trong 30 giây; đã huỷ các worker do ứng dụng tạo.".into(),
            );
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(" | ").into())
        }
    }
}
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> AppResult<T> + Send + 'static,
) -> AppResult<T> {
    tokio::task::spawn_blocking(work).await?
}
struct AbortOnDrop(tokio::task::AbortHandle);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
impl From<ClaimedJob> for JobContext {
    fn from(job: ClaimedJob) -> Self {
        Self {
            id: job.id,
            job_type: job.job_type,
            title: job.title,
            payload: job.payload,
            attempts: job.attempts,
            max_attempts: job.max_attempts,
            priority: job.priority,
        }
    }
}
