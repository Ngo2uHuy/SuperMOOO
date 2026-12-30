use crate::error::{ProviderError, ProviderErrorKind};
use std::{
    collections::VecDeque,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};
use supermooo_core::{AppResult, paths::AppPaths, platform};
use supermooo_infrastructure::{
    cancellation::{Cancellation, Cancelled},
    resources::{HeavyProcess, RuntimeResources},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, Command},
    sync::{Mutex, OwnedMutexGuard},
    task::JoinHandle,
};

pub struct LlamaSpec {
    pub provider: &'static str,
    pub executable: PathBuf,
    pub model_path: PathBuf,
    pub model_label: String,
    pub threads: i32,
    pub parallelism: i32,
    pub context: i32,
    pub idle_timeout: Duration,
}
struct Running {
    child: Child,
    port: u16,
    generation: u64,
    readers: Vec<JoinHandle<()>>,
    #[cfg(windows)]
    _tree: supermooo_infrastructure::process::ProcessTree,
    _tracked: HeavyProcess,
}
impl Drop for Running {
    fn drop(&mut self) {
        for reader in &self.readers {
            reader.abort();
        }
    }
}

pub struct LlamaServer {
    spec: LlamaSpec,
    paths: AppPaths,
    resources: Arc<RuntimeResources>,
    client: reqwest::Client,
    use_lock: Arc<Mutex<()>>,
    state: Mutex<Option<Running>>,
    last_use: StdMutex<Instant>,
    next_generation: std::sync::atomic::AtomicU64,
}
pub struct LlamaLease {
    server: Arc<LlamaServer>,
    _guard: OwnedMutexGuard<()>,
    generation: u64,
    pub port: u16,
    pub client: reqwest::Client,
}
impl Drop for LlamaLease {
    fn drop(&mut self) {
        *self
            .server
            .last_use
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Instant::now();
    }
}
impl LlamaLease {
    pub async fn stop(&self) -> AppResult<()> {
        self.server.stop_generation(Some(self.generation)).await
    }
}
impl LlamaServer {
    pub fn new(
        spec: LlamaSpec,
        paths: AppPaths,
        resources: Arc<RuntimeResources>,
    ) -> AppResult<Arc<Self>> {
        Ok(Arc::new(Self {
            spec,
            paths,
            resources,
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_millis(500))
                .build()?,
            use_lock: Arc::new(Mutex::new(())),
            state: Mutex::new(None),
            last_use: StdMutex::new(Instant::now()),
            next_generation: std::sync::atomic::AtomicU64::new(1),
        }))
    }
    pub fn is_available(&self) -> bool {
        self.spec.executable.is_file() && self.spec.model_path.is_file()
    }
    pub async fn acquire(self: &Arc<Self>, cancel: &Cancellation) -> AppResult<LlamaLease> {
        cancel.check()?;
        let guard = tokio::select! {biased;_=cancel.cancelled()=>return Err(Cancelled.into()),guard=self.use_lock.clone().lock_owned()=>guard};
        {
            let mut state = self.state.lock().await;
            if let Some(running) = state.as_mut()
                && running.child.try_wait()?.is_none()
            {
                return Ok(LlamaLease {
                    server: self.clone(),
                    _guard: guard,
                    generation: running.generation,
                    port: running.port,
                    client: self.client.clone(),
                });
            }
        }
        self.stop_generation(None).await?;
        let running = self.start(cancel).await?;
        let (port, generation) = (running.port, running.generation);
        *self.state.lock().await = Some(running);
        self.monitor_idle(generation);
        Ok(LlamaLease {
            server: self.clone(),
            _guard: guard,
            generation,
            port,
            client: self.client.clone(),
        })
    }
    pub async fn shutdown(&self) -> AppResult<()> {
        let _guard = self.use_lock.lock().await;
        self.stop_generation(None).await
    }
    async fn stop_generation(&self, generation: Option<u64>) -> AppResult<()> {
        let mut state = self.state.lock().await;
        if state.as_ref().is_none_or(|running| {
            generation.is_some_and(|generation| running.generation != generation)
        }) {
            return Ok(());
        }
        let mut running = state.take().ok_or("Mất trạng thái llama-server.")?;
        drop(state);
        if running.child.try_wait()?.is_none() {
            running.child.kill().await?;
        }
        Ok(())
    }
    fn monitor_idle(self: &Arc<Self>, generation: u64) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let Some(server) = weak.upgrade() else {
                    break;
                };
                let Ok(_guard) = server.use_lock.try_lock() else {
                    continue;
                };
                if server
                    .state
                    .lock()
                    .await
                    .as_ref()
                    .is_none_or(|running| running.generation != generation)
                {
                    break;
                }
                let idle = server
                    .last_use
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .elapsed()
                    >= server.spec.idle_timeout;
                let memory_critical = server.resources.plan.automatic
                    && platform::machine_resources().is_ok_and(|machine| {
                        machine.available_memory_bytes
                            < i64::from(server.resources.plan.reserved_memory_gb) * 1_073_741_824
                    });
                if idle || memory_critical {
                    if let Err(error) = server.stop_generation(Some(generation)).await {
                        eprintln!("Không tắt được llama-server rảnh: {error}");
                    }
                    break;
                }
            }
        });
    }
    async fn start(&self, cancel: &Cancellation) -> AppResult<Running> {
        if !self.spec.executable.is_file() {
            return Err("Chưa có tools/llama_cpp/llama-server.exe.".into());
        }
        if !self.spec.model_path.is_file() {
            return Err(format!(
                "Chưa có {}: {}",
                self.spec.model_label,
                self.spec.model_path.display()
            )
            .into());
        }
        cancel.check()?;
        let port = {
            let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
            listener.local_addr()?.port()
        };
        let mut command = Command::new(&self.spec.executable);
        command
            .arg("-m")
            .arg(&self.spec.model_path)
            .args(["--host", "127.0.0.1", "--port"])
            .arg(port.to_string())
            .arg("-t")
            .arg(self.spec.threads.max(1).to_string())
            .arg("-np")
            .arg(self.spec.parallelism.max(1).to_string())
            .arg("-c")
            .arg(self.spec.context.max(1024).to_string())
            .arg("--no-webui")
            .current_dir(
                self.spec
                    .executable
                    .parent()
                    .ok_or("Thiếu thư mục llama-server.")?,
            )
            .envs(self.paths.child_environment())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000 | 0x0000_4000);
        let mut child = command.spawn()?;
        #[cfg(windows)]
        let tree = match supermooo_infrastructure::process::ProcessTree::attach(&child) {
            Ok(tree) => tree,
            Err(error) => {
                child.kill().await?;
                return Err(error);
            }
        };
        let log = Arc::new(StdMutex::new(VecDeque::new()));
        let stdout = child.stdout.take().ok_or("llama-server không mở stdout.")?;
        let stderr = child.stderr.take().ok_or("llama-server không mở stderr.")?;
        let mut running = Running {
            child,
            port,
            generation: self
                .next_generation
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            readers: vec![
                tokio::spawn(read_log(stdout, log.clone())),
                tokio::spawn(read_log(stderr, log.clone())),
            ],
            #[cfg(windows)]
            _tree: tree,
            _tracked: self.resources.track_process(),
        };
        let ready = async {
            loop {
                cancel.check()?;
                if running.child.try_wait()?.is_some() {
                    let tail = log
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .iter()
                        .rev()
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect::<Vec<_>>()
                        .join(" | ");
                    return Err(format!("llama-server kết thúc trước khi sẵn sàng: {tail}").into());
                }
                if self
                    .client
                    .get(format!("http://127.0.0.1:{port}/health"))
                    .timeout(Duration::from_millis(500))
                    .send()
                    .await
                    .is_ok_and(|response| response.status().is_success())
                {
                    return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let result = tokio::select! {biased;_=cancel.cancelled()=>Err(Cancelled.into()),result=tokio::time::timeout(Duration::from_secs(60),ready)=>result.unwrap_or_else(|_|Err(ProviderError::new(self.spec.provider,ProviderErrorKind::Timeout,"llama-server chưa sẵn sàng sau 60 giây.").into()))};
        if let Err(error) = result {
            if running.child.try_wait()?.is_none() {
                running.child.kill().await?;
            }
            return Err(error);
        }
        Ok(running)
    }
}
async fn read_log(stream: impl tokio::io::AsyncRead + Unpin, log: Arc<StdMutex<VecDeque<String>>>) {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut reader).take(4096).read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let mut log = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if log.len() == 50 {
            log.pop_front();
        }
        log.push_back(
            String::from_utf8_lossy(&line[..line.len().min(4096)])
                .trim()
                .into(),
        );
    }
}
