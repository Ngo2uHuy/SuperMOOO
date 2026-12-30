use std::{
    collections::VecDeque,
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    resources::{HeavyProcess, RuntimeResources},
    tools::{ToolKind, ToolLocator},
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    sync::{Mutex, oneshot},
    task::JoinHandle,
};
use tonic::{
    Request,
    transport::{Channel, Endpoint},
};

pub mod proto {
    tonic::include_proto!("aivs.worker.v1");
}

const READY_PREFIX: &str = "AIVS_WORKER_READY port=";
const TOKEN_HEADER: &str = "x-aivs-token";

#[derive(Clone, Debug)]
pub struct WorkerOptions {
    pub ready_timeout: Duration,
    pub idle_timeout: Duration,
    pub shutdown_grace: Duration,
    pub restart_window: Duration,
    pub max_restarts: usize,
}
impl Default for WorkerOptions {
    fn default() -> Self {
        Self {
            ready_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(90),
            shutdown_grace: Duration::from_secs(3),
            restart_window: Duration::from_secs(300),
            max_restarts: 3,
        }
    }
}

struct WorkerProcess {
    child: Child,
    stdout: JoinHandle<()>,
    stderr: JoinHandle<()>,
    #[cfg(windows)]
    _tree: supermooo_infrastructure::process::ProcessTree,
    _tracked: HeavyProcess,
}
impl Drop for WorkerProcess {
    fn drop(&mut self) {
        self.stdout.abort();
        self.stderr.abort();
    }
}

#[derive(Default)]
struct WorkerActivity(StdMutex<Option<(usize, Instant)>>);
impl WorkerActivity {
    fn acquire(&self) {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = state.as_ref().map_or(0, |(active, _)| *active);
        *state = Some((active + 1, Instant::now()));
    }
    fn release(&self) {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((active, last_activity)) = state.as_mut() {
            *active = active.saturating_sub(1);
            *last_activity = Instant::now();
        }
    }
    fn is_idle(&self, timeout: Duration) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|(active, last_activity)| {
                *active == 0 && last_activity.elapsed() >= timeout
            })
    }
}

struct RunningWorker {
    process: WorkerProcess,
    channel: Channel,
    token: String,
    activity: Arc<WorkerActivity>,
}

pub struct AiWorkerHost {
    paths: AppPaths,
    tools: ToolLocator,
    resources: Arc<RuntimeResources>,
    options: WorkerOptions,
    state: Arc<Mutex<Option<RunningWorker>>>,
    failures: Arc<Mutex<VecDeque<Instant>>>,
    gate: Arc<Mutex<()>>,
}

pub struct WorkerLease {
    _host: Arc<AiWorkerHost>,
    activity: Arc<WorkerActivity>,
    channel: Channel,
    token: String,
}
impl WorkerLease {
    pub fn channel(&self) -> Channel {
        self.channel.clone()
    }
    pub fn token(&self) -> &str {
        &self.token
    }
}
impl Drop for WorkerLease {
    fn drop(&mut self) {
        self.activity.release();
    }
}

impl AiWorkerHost {
    pub fn new(
        paths: AppPaths,
        tools: ToolLocator,
        resources: Arc<RuntimeResources>,
        options: WorkerOptions,
    ) -> Arc<Self> {
        Arc::new(Self {
            paths,
            tools,
            resources,
            options,
            state: Arc::new(Mutex::new(None)),
            failures: Arc::new(Mutex::new(VecDeque::new())),
            gate: Arc::new(Mutex::new(())),
        })
    }

    pub async fn is_running(&self) -> bool {
        self.state
            .lock()
            .await
            .as_mut()
            .is_some_and(|worker| matches!(worker.process.child.try_wait(), Ok(None)))
    }

    pub async fn acquire(self: &Arc<Self>, cancel: &Cancellation) -> AppResult<WorkerLease> {
        cancel.check()?;
        let _guard = tokio::select! { guard = self.gate.clone().lock_owned() => guard, _ = cancel.cancelled() => return Err("Đã huỷ khi chờ AI worker.".into()) };
        cancel.check()?;
        {
            let mut state = self.state.lock().await;
            if let Some(worker) = state.as_mut() {
                if worker.process.child.try_wait()?.is_none() {
                    worker.activity.acquire();
                    return Ok(WorkerLease {
                        _host: self.clone(),
                        activity: worker.activity.clone(),
                        channel: worker.channel.clone(),
                        token: worker.token.clone(),
                    });
                }
                *state = None;
                self.record_failure().await;
            }
        }
        self.prune_failures().await;
        if self.failures.lock().await.len() >= self.options.max_restarts {
            return Err(
                "AI worker lỗi liên tục; tạm dừng khởi động lại. Kiểm tra Cài đặt > AI worker."
                    .into(),
            );
        }
        let worker = match self.start(cancel).await {
            Ok(worker) => worker,
            Err(error) => {
                if !cancel.is_cancelled() {
                    self.record_failure().await;
                }
                return Err(error);
            }
        };
        let channel = worker.channel.clone();
        let token = worker.token.clone();
        let activity = worker.activity.clone();
        activity.acquire();
        self.state.lock().await.replace(worker);
        self.monitor_idle(activity.clone());
        Ok(WorkerLease {
            _host: self.clone(),
            activity,
            channel,
            token,
        })
    }

    pub async fn stop(&self, cancel: &Cancellation) -> AppResult<()> {
        let _guard = self.gate.lock().await;
        let worker = self.state.lock().await.take();
        let Some(worker) = worker else {
            return Ok(());
        };
        self.shutdown(worker, cancel).await
    }

    async fn shutdown(&self, mut worker: RunningWorker, cancel: &Cancellation) -> AppResult<()> {
        if !cancel.is_cancelled() {
            let mut client =
                proto::worker_control_client::WorkerControlClient::new(worker.channel.clone());
            let request = authenticated(
                proto::ShutdownRequest {
                    grace_ms: self
                        .options
                        .shutdown_grace
                        .as_millis()
                        .min(i32::MAX as u128) as i32,
                },
                &worker.token,
            )?;
            let graceful = async {
                client.shutdown(request).await?;
                worker.process.child.wait().await?;
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
            };
            let result = tokio::select! {
                result = tokio::time::timeout(self.options.shutdown_grace, graceful) => matches!(result, Ok(Ok(()))),
                _ = cancel.cancelled() => false,
            };
            if result {
                return Ok(());
            }
        }
        worker.process.child.kill().await?;
        Ok(())
    }

    fn monitor_idle(self: &Arc<Self>, activity: Arc<WorkerActivity>) {
        let weak = Arc::downgrade(self);
        let interval = self
            .options
            .idle_timeout
            .min(Duration::from_secs(10))
            .max(Duration::from_millis(100));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let Some(host) = weak.upgrade() else {
                    break;
                };
                let _guard = host.gate.lock().await;
                let mut state = host.state.lock().await;
                let Some(worker) = state.as_ref() else {
                    break;
                };
                if !Arc::ptr_eq(&worker.activity, &activity) {
                    break;
                }
                if activity.is_idle(host.options.idle_timeout) {
                    let worker = state.take().expect("Worker đang được khoá");
                    drop(state);
                    if let Err(error) = host.shutdown(worker, &Cancellation::default()).await {
                        eprintln!("Không tắt được AI worker rảnh: {error}");
                    }
                    break;
                }
            }
        });
    }

    async fn start(&self, cancel: &Cancellation) -> AppResult<RunningWorker> {
        cancel.check()?;
        let python = self.tools.resolve(ToolKind::Python)?;
        // Python package đi cùng bản cài ở <AppRoot>\ai_worker; model/cache vẫn nằm trong workspace Worker.
        let worker_dir = self.paths.app_root.join("ai_worker");
        if !worker_dir.join("aivs_worker/__main__.py").is_file() {
            return Err("Thiếu package ai_worker trong thư mục ứng dụng.".into());
        }
        let token = random_token()?;
        let mut command = Command::new(python);
        command
            .args([
                "-E",
                "-X",
                "utf8",
                "-s",
                "-m",
                "aivs_worker",
                "--port",
                "0",
                "--models-dir",
            ])
            .arg(&self.paths.models)
            .arg("--watch-stdin")
            .current_dir(&worker_dir)
            .envs(self.paths.child_environment())
            .env("AIVS_WORKER_TOKEN", &token)
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUNBUFFERED", "1")
            .env(
                "OMP_NUM_THREADS",
                self.resources.plan.ai_threads.to_string(),
            )
            .env(
                "MKL_NUM_THREADS",
                self.resources.plan.ai_threads.to_string(),
            )
            .env(
                "OPENBLAS_NUM_THREADS",
                self.resources.plan.ai_threads.to_string(),
            )
            .env(
                "NUMEXPR_NUM_THREADS",
                self.resources.plan.ai_threads.to_string(),
            )
            .env(
                "AIVS_CPU_THREADS",
                self.resources.plan.ai_threads.to_string(),
            )
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000 | 0x0000_4000);
        cancel.check()?;
        let mut child = command.spawn()?;
        #[cfg(windows)]
        let tree = match supermooo_infrastructure::process::ProcessTree::attach(&child) {
            Ok(tree) => tree,
            Err(error) => {
                child.kill().await?;
                return Err(error);
            }
        };
        let stdout = child.stdout.take().ok_or("AI worker không mở stdout.")?;
        let mut stderr = child.stderr.take().ok_or("AI worker không mở stderr.")?;
        let (ready_sender, ready_receiver) = oneshot::channel();
        let mut process = WorkerProcess {
            child,
            stdout: tokio::spawn(read_worker_stdout(stdout, ready_sender)),
            stderr: tokio::spawn(async move {
                let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            }),
            #[cfg(windows)]
            _tree: tree,
            _tracked: self.resources.track_process(),
        };
        let connect = async {
            let port = ready_receiver
                .await
                .map_err(|_| "Mất kết nối khởi động AI worker.")??;
            let channel = Endpoint::from_shared(format!("http://127.0.0.1:{port}"))?
                .connect_timeout(self.options.ready_timeout)
                .connect()
                .await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(channel)
        };
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err("Đã huỷ khởi động AI worker.".into()),
            result = tokio::time::timeout(self.options.ready_timeout, connect) => result.unwrap_or_else(|_| Err("AI worker không sẵn sàng trong thời gian chờ.".into())),
        };
        let channel = match result {
            Ok(channel) => channel,
            Err(error) => {
                process.child.kill().await?;
                return Err(error);
            }
        };
        Ok(RunningWorker {
            process,
            channel,
            token,
            activity: Arc::new(WorkerActivity::default()),
        })
    }

    async fn prune_failures(&self) {
        self.failures
            .lock()
            .await
            .retain(|failure| failure.elapsed() <= self.options.restart_window);
    }
    async fn record_failure(&self) {
        self.failures.lock().await.push_back(Instant::now());
    }
}

#[derive(Clone)]
pub struct AiWorkerClient {
    host: Arc<AiWorkerHost>,
}
impl AiWorkerClient {
    pub fn new(host: Arc<AiWorkerHost>) -> Self {
        Self { host }
    }
    pub async fn stop(&self, cancel: &Cancellation) -> AppResult<()> {
        self.host.stop(cancel).await
    }

    pub async fn capabilities(&self, cancel: &Cancellation) -> AppResult<proto::Capabilities> {
        let lease = self.host.acquire(cancel).await?;
        let mut client = proto::worker_control_client::WorkerControlClient::new(lease.channel());
        Ok(cancellable(
            client.get_capabilities(authenticated(
                proto::GetCapabilitiesRequest::default(),
                lease.token(),
            )?),
            cancel,
        )
        .await?
        .into_inner())
    }

    pub async fn detect_speech(
        &self,
        request: proto::DetectSpeechRequest,
        cancel: &Cancellation,
    ) -> AppResult<proto::DetectSpeechResponse> {
        let lease = self.host.acquire(cancel).await?;
        let mut client = proto::audio_tools_client::AudioToolsClient::new(lease.channel());
        Ok(cancellable(
            client.detect_speech(authenticated(request, lease.token())?),
            cancel,
        )
        .await?
        .into_inner())
    }

    pub async fn speaker_embedding(
        &self,
        request: proto::SpeakerEmbeddingRequest,
        cancel: &Cancellation,
    ) -> AppResult<proto::SpeakerEmbeddingResponse> {
        let lease = self.host.acquire(cancel).await?;
        let mut client = proto::audio_tools_client::AudioToolsClient::new(lease.channel());
        Ok(cancellable(
            client.speaker_embedding(authenticated(request, lease.token())?),
            cancel,
        )
        .await?
        .into_inner())
    }

    pub async fn list_voice_models(
        &self,
        request: proto::ListVoiceModelsRequest,
        cancel: &Cancellation,
    ) -> AppResult<proto::ListVoiceModelsResponse> {
        let lease = self.host.acquire(cancel).await?;
        let mut client =
            proto::voice_conversion_client::VoiceConversionClient::new(lease.channel());
        Ok(cancellable(
            client.list_models(authenticated(request, lease.token())?),
            cancel,
        )
        .await?
        .into_inner())
    }

    pub async fn locate_subtitles(
        &self,
        request: proto::LocateSubtitlesRequest,
        cancel: &Cancellation,
    ) -> AppResult<proto::LocateSubtitlesResponse> {
        let lease = self.host.acquire(cancel).await?;
        let mut client = proto::video_text_client::VideoTextClient::new(lease.channel());
        Ok(cancellable(
            client.locate_subtitles(authenticated(request, lease.token())?),
            cancel,
        )
        .await?
        .into_inner())
    }

    pub async fn unload_models(
        &self,
        modules: Vec<String>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<String>> {
        let lease = self.host.acquire(cancel).await?;
        let mut client = proto::worker_control_client::WorkerControlClient::new(lease.channel());
        Ok(cancellable(
            client.unload_models(authenticated(
                proto::UnloadModelsRequest { modules },
                lease.token(),
            )?),
            cancel,
        )
        .await?
        .into_inner()
        .unloaded)
    }

    pub async fn transcribe(
        &self,
        request: proto::TranscribeRequest,
        cancel: &Cancellation,
    ) -> AppResult<Vec<proto::TranscribeEvent>> {
        let mut events = Vec::new();
        self.transcribe_events(request, cancel, |event| {
            events.push(event);
            Ok(())
        })
        .await?;
        Ok(events)
    }

    pub async fn transcribe_events(
        &self,
        request: proto::TranscribeRequest,
        cancel: &Cancellation,
        mut on_event: impl FnMut(proto::TranscribeEvent) -> AppResult<()> + Send,
    ) -> AppResult<()> {
        let lease = self.host.acquire(cancel).await?;
        let mut client = proto::asr_client::AsrClient::new(lease.channel());
        let mut stream = cancellable(
            client.transcribe(authenticated(request, lease.token())?),
            cancel,
        )
        .await?
        .into_inner();
        while let Some(event) = cancellable(stream.message(), cancel).await? {
            on_event(event)?;
        }
        cancel.check()?;
        Ok(())
    }

    pub async fn denoise(
        &self,
        request: proto::DenoiseRequest,
        cancel: &Cancellation,
    ) -> AppResult<Vec<proto::TaskEvent>> {
        let mut events = Vec::new();
        self.denoise_events(request, cancel, |event| {
            events.push(event);
            Ok(())
        })
        .await?;
        Ok(events)
    }

    pub async fn denoise_events(
        &self,
        request: proto::DenoiseRequest,
        cancel: &Cancellation,
        mut on_event: impl FnMut(proto::TaskEvent) -> AppResult<()> + Send,
    ) -> AppResult<()> {
        let lease = self.host.acquire(cancel).await?;
        let mut client = proto::audio_tools_client::AudioToolsClient::new(lease.channel());
        let mut stream = cancellable(
            client.denoise(authenticated(request, lease.token())?),
            cancel,
        )
        .await?
        .into_inner();
        while let Some(event) = cancellable(stream.message(), cancel).await? {
            on_event(event)?;
        }
        cancel.check()?;
        Ok(())
    }

    pub async fn separate_vocals(
        &self,
        request: proto::SeparateVocalsRequest,
        cancel: &Cancellation,
    ) -> AppResult<Vec<proto::TaskEvent>> {
        let mut events = Vec::new();
        self.separate_vocals_events(request, cancel, |event| {
            events.push(event);
            Ok(())
        })
        .await?;
        Ok(events)
    }

    pub async fn separate_vocals_events(
        &self,
        request: proto::SeparateVocalsRequest,
        cancel: &Cancellation,
        mut on_event: impl FnMut(proto::TaskEvent) -> AppResult<()> + Send,
    ) -> AppResult<()> {
        let lease = self.host.acquire(cancel).await?;
        let mut client = proto::audio_tools_client::AudioToolsClient::new(lease.channel());
        let mut stream = cancellable(
            client.separate_vocals(authenticated(request, lease.token())?),
            cancel,
        )
        .await?
        .into_inner();
        while let Some(event) = cancellable(stream.message(), cancel).await? {
            on_event(event)?;
        }
        cancel.check()?;
        Ok(())
    }

    pub async fn convert_voice(
        &self,
        request: proto::VoiceConvertRequest,
        cancel: &Cancellation,
    ) -> AppResult<Vec<proto::TaskEvent>> {
        let mut events = Vec::new();
        self.convert_voice_events(request, cancel, |event| {
            events.push(event);
            Ok(())
        })
        .await?;
        Ok(events)
    }

    pub async fn convert_voice_events(
        &self,
        request: proto::VoiceConvertRequest,
        cancel: &Cancellation,
        mut on_event: impl FnMut(proto::TaskEvent) -> AppResult<()> + Send,
    ) -> AppResult<()> {
        let lease = self.host.acquire(cancel).await?;
        let mut client =
            proto::voice_conversion_client::VoiceConversionClient::new(lease.channel());
        let mut stream = cancellable(
            client.convert(authenticated(request, lease.token())?),
            cancel,
        )
        .await?
        .into_inner();
        while let Some(event) = cancellable(stream.message(), cancel).await? {
            on_event(event)?;
        }
        cancel.check()?;
        Ok(())
    }

    pub async fn text_timeline(
        &self,
        request: proto::TextTimelineRequest,
        cancel: &Cancellation,
    ) -> AppResult<Vec<proto::TextTimelineEvent>> {
        let mut events = Vec::new();
        self.text_timeline_events(request, cancel, |event| {
            events.push(event);
            Ok(())
        })
        .await?;
        Ok(events)
    }

    pub async fn text_timeline_events(
        &self,
        request: proto::TextTimelineRequest,
        cancel: &Cancellation,
        mut on_event: impl FnMut(proto::TextTimelineEvent) -> AppResult<()> + Send,
    ) -> AppResult<()> {
        let lease = self.host.acquire(cancel).await?;
        let mut client = proto::video_text_client::VideoTextClient::new(lease.channel());
        let mut stream = cancellable(
            client.text_timeline(authenticated(request, lease.token())?),
            cancel,
        )
        .await?
        .into_inner();
        while let Some(event) = cancellable(stream.message(), cancel).await? {
            on_event(event)?;
        }
        cancel.check()?;
        Ok(())
    }

    pub async fn inpaint_subtitles(
        &self,
        request: proto::InpaintSubtitlesRequest,
        cancel: &Cancellation,
    ) -> AppResult<Vec<proto::InpaintEvent>> {
        let mut events = Vec::new();
        self.inpaint_subtitles_events(request, cancel, |event| {
            events.push(event);
            Ok(())
        })
        .await?;
        Ok(events)
    }

    pub async fn inpaint_subtitles_events(
        &self,
        request: proto::InpaintSubtitlesRequest,
        cancel: &Cancellation,
        mut on_event: impl FnMut(proto::InpaintEvent) -> AppResult<()> + Send,
    ) -> AppResult<()> {
        let lease = self.host.acquire(cancel).await?;
        let mut client = proto::video_text_client::VideoTextClient::new(lease.channel());
        let mut stream = cancellable(
            client.inpaint_subtitles(authenticated(request, lease.token())?),
            cancel,
        )
        .await?
        .into_inner();
        while let Some(event) = cancellable(stream.message(), cancel).await? {
            on_event(event)?;
        }
        cancel.check()?;
        Ok(())
    }
}
async fn cancellable<T>(
    call: impl std::future::Future<Output = Result<T, tonic::Status>>,
    cancel: &Cancellation,
) -> AppResult<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(supermooo_infrastructure::cancellation::Cancelled.into()),
        result = call => Ok(result?),
    }
}

fn authenticated<T>(message: T, token: &str) -> AppResult<Request<T>> {
    let mut request = Request::new(message);
    request.metadata_mut().insert(TOKEN_HEADER, token.parse()?);
    Ok(request)
}

fn random_token() -> AppResult<String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "Không tạo được token ngẫu nhiên cho AI worker.")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02X}")).collect())
}

async fn read_worker_stdout(
    mut stdout: tokio::process::ChildStdout,
    ready: oneshot::Sender<Result<u16, String>>,
) {
    let mut ready = Some(ready);
    let mut buffer = [0_u8; 4096];
    let mut line = Vec::new();
    let mut overflow = false;
    loop {
        let length = match stdout.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(length) => length,
        };
        for &byte in &buffer[..length] {
            if ready.is_none() {
                continue;
            }
            if byte == b'\n' {
                if !overflow
                    && let Ok(value) = std::str::from_utf8(&line)
                    && let Some(port) = value.trim().strip_prefix(READY_PREFIX)
                {
                    let parsed = port
                        .parse::<u16>()
                        .ok()
                        .filter(|port| *port != 0)
                        .ok_or_else(|| "Worker báo ready sai định dạng.".to_owned());
                    if let Some(sender) = ready.take() {
                        let _ = sender.send(parsed);
                    }
                }
                line.clear();
                overflow = false;
            } else if line.len() < 256 {
                line.push(byte);
            } else {
                overflow = true;
            }
        }
    }
    if let Some(ready) = ready {
        let _ = ready.send(Err(
            "AI worker thoát trước khi sẵn sàng; kiểm tra Python và thành phần worker.".into(),
        ));
    }
}
