use super::{
    settings::{CPU_FAMILIES, MODELS, RUNTIME_VERSIONS, TtsNativeSettings, model_spec},
    wav,
};
use crate::error::{ProviderError, ProviderErrorKind};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use supermooo_core::{AppResult, paths::AppPaths, platform};
use supermooo_data::settings::SettingsStore;
use supermooo_infrastructure::{
    cancellation::{Cancellation, Cancelled},
    process::{self, ProcessSpec},
    resources::RuntimeResources,
    tools::{ToolKind, ToolLocator},
};
use tokio::{io::AsyncWriteExt, sync::Mutex, task::JoinHandle};

const MAX_AUDIO: usize = 256 * 1024 * 1024;
struct Running {
    cancel: Cancellation,
    task: JoinHandle<AppResult<process::ProcessResult>>,
    key: String,
    port: u16,
    config_path: PathBuf,
    verified: bool,
}
impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.task.abort();
    }
}
struct Instance {
    gate: Mutex<()>,
    state: Mutex<Option<Running>>,
}
impl Instance {
    fn new() -> Self {
        Self {
            gate: Mutex::new(()),
            state: Mutex::new(None),
        }
    }
}
#[derive(Serialize)]
pub struct ModelStatus {
    pub family: &'static str,
    pub installed: bool,
    pub model_path: PathBuf,
    pub device: String,
}
#[derive(Serialize)]
pub struct NativeTtsStatus {
    pub models: Vec<ModelStatus>,
    pub running_ports: Vec<u16>,
    pub vulkan_failed: bool,
}
pub struct NativeTtsRuntime {
    pub paths: AppPaths,
    settings: SettingsStore,
    tools: ToolLocator,
    pub(crate) resources: Arc<RuntimeResources>,
    http: reqwest::Client,
    instances: [Instance; 3],
    config_dir: PathBuf,
    vulkan_failed: AtomicBool,
    vina_active: bool,
    pub(super) vina_gate: Mutex<()>,
}
impl NativeTtsRuntime {
    pub fn new(
        paths: AppPaths,
        settings: SettingsStore,
        tools: ToolLocator,
        resources: Arc<RuntimeResources>,
    ) -> AppResult<Arc<Self>> {
        let config_dir = paths
            .data_root
            .join("native_tts/rust")
            .join(platform::new_id()?);
        // Giữ cùng model khi một tác vụ đang đọc nhiều đoạn.
        let vina_active = super::vina::ready(&paths);
        Ok(Arc::new(Self {
            paths,
            settings,
            tools,
            resources,
            http: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(3))
                .build()?,
            instances: [Instance::new(), Instance::new(), Instance::new()],
            config_dir,
            vulkan_failed: AtomicBool::new(false),
            vina_active,
            vina_gate: Mutex::new(()),
        }))
    }
    pub fn effective_settings(&self) -> AppResult<TtsNativeSettings> {
        let mut settings: TtsNativeSettings =
            serde_json::from_value(self.settings.get("tts.native")?)?;
        if self.resources.plan.automatic {
            settings.threads = self.resources.plan.ai_threads;
            if platform::machine_resources()?.total_memory_bytes < 16 * 1_073_741_824 {
                settings.max_loaded_models = 1;
                settings.low_memory = true;
            }
        }
        settings.validate()?;
        Ok(settings)
    }
    pub fn model_path(&self, family: &str) -> AppResult<PathBuf> {
        let spec = model_spec(family)?;
        Ok(self
            .paths
            .models
            .join("native_tts")
            .join(spec.folder)
            .join(spec.file))
    }
    pub fn vina_ready(&self) -> bool {
        self.vina_active
    }
    pub fn anchors_dir(&self) -> PathBuf {
        self.paths.data_root.join("native_tts/anchors")
    }
    fn old_exe(&self) -> Option<PathBuf> {
        self.tools.resolve(ToolKind::NativeTtsServer).ok()
    }
    pub fn runtime_exe(&self, backend: &str, family: &str) -> Option<PathBuf> {
        let spec = model_spec(family).ok()?;
        let mut roots = Vec::new();
        if let Some(exe) = self.old_exe()
            && let Some(parent) = exe.parent().and_then(Path::parent)
        {
            roots.push(parent.to_owned());
        }
        roots.extend(self.paths.tool_roots());
        for version in RUNTIME_VERSIONS {
            for root in &roots {
                let directory = root.join(format!("audiocpp_{version}_{backend}"));
                let exe = directory.join("audiocpp_server.exe");
                if exe.is_file()
                    && directory
                        .join("model_specs")
                        .join(format!("{}.json", spec.family))
                        .is_file()
                {
                    return Some(exe);
                }
            }
        }
        None
    }
    pub fn uses_vulkan(&self, family: &str, settings: &TtsNativeSettings) -> bool {
        family == "omnivoice"
            && settings.backend == "cpu"
            && !self.vulkan_failed.load(Ordering::Relaxed)
            && self.runtime_exe("vulkan", family).is_some()
    }
    pub fn installed(&self, family: &str, settings: &TtsNativeSettings) -> bool {
        if family == "vieneu" {
            return self.vina_ready();
        }
        if !self.model_path(family).is_ok_and(|path| is_gguf(&path)) {
            return false;
        }
        if CPU_FAMILIES.contains(&family) {
            return self.runtime_exe("cpu", family).is_some();
        }
        if self.uses_vulkan(family, settings) {
            return true;
        }
        self.old_exe().is_some()
    }
    pub async fn status(&self) -> AppResult<NativeTtsStatus> {
        let settings = self.effective_settings()?;
        let models = MODELS
            .iter()
            .map(|spec| {
                if spec.id == "vieneu" {
                    let installed = super::vina::ready(&self.paths);
                    return Ok(ModelStatus {
                        family: "vina-tts-micro",
                        installed,
                        model_path: self.model_path(spec.id)?,
                        device: if installed && !self.vina_ready() {
                            "CPU · khởi động lại để dùng"
                        } else {
                            "CPU"
                        }
                        .into(),
                    });
                }
                Ok(ModelStatus {
                    family: spec.id,
                    installed: self.installed(spec.id, &settings),
                    model_path: self.model_path(spec.id)?,
                    device: if self.uses_vulkan(spec.id, &settings) {
                        "GPU Vulkan"
                    } else if spec.id == "omnivoice" && settings.backend != "cpu" {
                        "GPU"
                    } else {
                        "CPU"
                    }
                    .into(),
                })
            })
            .collect::<AppResult<_>>()?;
        let mut running_ports = Vec::new();
        for instance in &self.instances {
            if let Some(running) = instance.state.lock().await.as_ref()
                && !running.task.is_finished()
            {
                running_ports.push(running.port);
            }
        }
        Ok(NativeTtsStatus {
            models,
            running_ports,
            vulkan_failed: self.vulkan_failed.load(Ordering::Relaxed),
        })
    }
    fn model_entry(&self, family: &str, options: Value) -> AppResult<Value> {
        Ok(
            json!({"id":family,"family":model_spec(family)?.family,"path":self.model_path(family)?,"task":"tts","mode":"offline","session_options":options}),
        )
    }
    fn build_config(
        &self,
        index: usize,
        settings: &TtsNativeSettings,
        port: u16,
    ) -> AppResult<(PathBuf, Value)> {
        let mut models = Vec::new();
        let (exe, backend, device, threads, max_loaded) = match index {
            0 => {
                let old = self.old_exe().ok_or(
                    "Chưa có audiocpp_server.exe; đặt đường dẫn ở Cài đặt → Đường dẫn & công cụ.",
                )?;
                if is_gguf(&self.model_path("omnivoice")?) {
                    models.push(self.model_entry(
                        "omnivoice",
                        json!({"omnivoice.mem_saver":settings.low_memory}),
                    )?);
                }
                let exe = if settings.backend == "cpu" {
                    self.runtime_exe("cpu", "omnivoice").unwrap_or(old)
                } else {
                    old
                };
                (
                    exe,
                    settings.backend.as_str(),
                    settings.device,
                    settings.threads,
                    settings.max_loaded_models,
                )
            }
            1 => {
                let exe = CPU_FAMILIES
                    .iter()
                    .find_map(|family| self.runtime_exe("cpu", family))
                    .ok_or("Chưa có runtime audio.cpp CPU.")?;
                for family in CPU_FAMILIES {
                    if is_gguf(&self.model_path(family)?) {
                        let mut options = json!({});
                        if ["qwen3", "irodori", "chatterbox"].contains(family) {
                            options[format!("{}.mem_saver", model_spec(family)?.family)] =
                                (settings.low_memory || *family == "irodori").into();
                        }
                        models.push(self.model_entry(family, options)?);
                    }
                }
                let max_loaded =
                    if platform::machine_resources()?.total_memory_bytes >= 24 * 1_073_741_824 {
                        settings.max_loaded_models
                    } else {
                        1
                    };
                (exe, "cpu", 0, settings.threads, max_loaded)
            }
            2 => {
                let exe = self
                    .runtime_exe("vulkan", "omnivoice")
                    .ok_or("Chưa có runtime audio.cpp Vulkan.")?;
                models.push(self.model_entry(
                    "omnivoice",
                    json!({"omnivoice.mem_saver":settings.low_memory}),
                )?);
                (exe, "vulkan", settings.device, 2, 1)
            }
            _ => return Err("Server TTS không hợp lệ.".into()),
        };
        if models.is_empty() {
            return Err("Chưa cài model GGUF / phát âm native (Models/native_tts).".into());
        }
        Ok((
            exe,
            json!({"host":"127.0.0.1","port":port,"backend":backend,"device":device,"threads":threads,"lazy_load":true,"max_loaded_models":max_loaded,"idle_unload_ms":0,"log_request_body":false,"max_request_body_bytes":4*1024*1024,"busy_timeout_ms":1_800_000,"models":models,"ui":false}),
        ))
    }
    async fn ensure_started(
        self: &Arc<Self>,
        index: usize,
        settings: &TtsNativeSettings,
        cancel: &Cancellation,
    ) -> AppResult<u16> {
        {
            let state = self.instances[index].state.lock().await;
            if let Some(running) = state.as_ref()
                && !running.task.is_finished()
            {
                let (exe, config) = self.build_config(index, settings, running.port)?;
                if running.key == format!("{}{}", exe.display(), config) {
                    return Ok(running.port);
                }
            }
        }
        self.stop_instance(index).await?;
        cancel.check()?;
        let port = free_port(settings.port, index)?;
        let (exe, config) = self.build_config(index, settings, port)?;
        let key = format!("{}{}", exe.display(), config);
        tokio::fs::create_dir_all(&self.config_dir).await?;
        let config_path = self.config_dir.join(format!("server-{index}.json"));
        tokio::fs::write(&config_path, serde_json::to_vec(&config)?).await?;
        let mut spec = ProcessSpec::new(
            exe.clone(),
            [
                "--config".into(),
                config_path.as_os_str().to_owned(),
                "--no-ui".into(),
            ],
        );
        spec.working_directory = exe.parent().map(Path::to_owned);
        spec.environment = self.paths.child_environment();
        if index == 2 {
            spec.environment
                .insert("GGML_VK_DISABLE_F16".into(), "1".into());
        }
        spec.heavy = true;
        let process_cancel = Cancellation::default();
        let (resources, token) = (self.resources.clone(), process_cancel.clone());
        let task =
            tokio::spawn(async move { process::run(spec, None, &token, Some(&resources)).await });
        let running = Running {
            cancel: process_cancel,
            task,
            key,
            port,
            config_path,
            verified: false,
        };
        let ready = async {
            loop {
                cancel.check()?;
                if running.task.is_finished() {
                    return Err("Server native không khởi động; kiểm tra backend và model.".into());
                }
                if self
                    .http
                    .get(format!("http://127.0.0.1:{port}/health"))
                    .timeout(Duration::from_millis(500))
                    .send()
                    .await
                    .is_ok_and(|response| response.status().is_success())
                {
                    if running.task.is_finished() {
                        return Err("Server native đã dừng khi kiểm tra khởi động.".into());
                    }
                    return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let ready = tokio::select! {biased;_=cancel.cancelled()=>Err(Cancelled.into()),result=tokio::time::timeout(Duration::from_secs(60), ready)=>result.unwrap_or_else(|_|Err(ProviderError::new("native",ProviderErrorKind::Timeout,"Server native chưa sẵn sàng sau 60 giây.").into()))};
        *self.instances[index].state.lock().await = Some(running);
        if let Err(error) = ready {
            self.stop_instance(index).await?;
            return Err(error);
        }
        let process_cancel = self.instances[index]
            .state
            .lock()
            .await
            .as_ref()
            .ok_or("Mất trạng thái server TTS.")?
            .cancel
            .clone();
        self.monitor_memory(index, port, process_cancel);
        Ok(port)
    }
    pub async fn synthesize(
        self: &Arc<Self>,
        payload: &Value,
        output: &Path,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let family = payload
            .get("model")
            .and_then(Value::as_str)
            .ok_or("Payload TTS thiếu model.")?;
        model_spec(family)?;
        if family == "vieneu" {
            return Err("Vina-TTS chạy qua vina-tts.exe.".into());
        }
        let settings = self.effective_settings()?;
        let first = if self.uses_vulkan(family, &settings) {
            2
        } else if family == "omnivoice" {
            0
        } else {
            1
        };
        let index = if first == 2 && self.vulkan_failed.load(Ordering::Relaxed) {
            0
        } else {
            first
        };
        let result = self
            .synthesize_on(index, &settings, payload, output, cancel)
            .await;
        if result.is_err() && index == 2 && !cancel.is_cancelled() {
            let verified = self.instances[index]
                .state
                .lock()
                .await
                .as_ref()
                .is_some_and(|running| running.verified);
            if !verified {
                self.vulkan_failed.store(true, Ordering::Relaxed);
                let _gate = self.instances[index].gate.lock().await;
                self.stop_instance(index).await?;
                drop(_gate);
                return self
                    .synthesize_on(0, &settings, payload, output, cancel)
                    .await;
            }
        }
        result
    }
    async fn synthesize_on(
        self: &Arc<Self>,
        index: usize,
        settings: &TtsNativeSettings,
        payload: &Value,
        output: &Path,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let _gate = tokio::select! {biased;_=cancel.cancelled()=>return Err(Cancelled.into()),guard=self.instances[index].gate.lock()=>guard};
        if index == 2 && self.vulkan_failed.load(Ordering::Relaxed) {
            return Err("Runtime Vulkan đã dừng; OmniVoice cần chạy cùng model trên CPU.".into());
        }
        let port = self.ensure_started(index, settings, cancel).await?;
        let output = std::path::absolute(output)?;
        tokio::fs::create_dir_all(output.parent().ok_or("Thiếu thư mục xuất audio.")?).await?;
        let temporary = output.with_extension(format!("{}.part", platform::new_id()?));
        let call = async {
            let mut response = self
                .http
                .post(format!("http://127.0.0.1:{port}/v1/audio/speech"))
                .json(payload)
                .send()
                .await
                .map_err(|_| {
                    ProviderError::new(
                        "native",
                        ProviderErrorKind::Network,
                        "Mất kết nối TTS native.",
                    )
                })?;
            if !response.status().is_success() {
                return Err(ProviderError::new(
                    "native",
                    ProviderErrorKind::BadResponse,
                    format!(
                        "TTS native trả HTTP {}; kiểm tra model và tham số.",
                        response.status()
                    ),
                )
                .into());
            }
            let mut file = tokio::fs::File::create(&temporary).await?;
            let mut total = 0usize;
            while let Some(chunk) = response.chunk().await.map_err(|_| {
                ProviderError::new(
                    "native",
                    ProviderErrorKind::Network,
                    "Mất kết nối khi đọc audio TTS native.",
                )
            })? {
                total = total.saturating_add(chunk.len());
                if total > MAX_AUDIO {
                    return Err("Audio quá lớn; chia kịch bản thành các phần ngắn hơn.".into());
                }
                file.write_all(&chunk).await?;
            }
            file.flush().await?;
            drop(file);
            let path = temporary.clone();
            tokio::task::spawn_blocking(move || wav::describe_file(&path))
                .await?
                .map_err(|_| {
                    ProviderError::new(
                        "native",
                        ProviderErrorKind::BadResponse,
                        "Server native trả audio rỗng hoặc không phải WAV.",
                    )
                })?;
            cancel.check()?;
            tokio::fs::rename(&temporary, &output).await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        };
        let result = tokio::select! {biased;_=cancel.cancelled()=>Err(Cancelled.into()),result=tokio::time::timeout(Duration::from_secs(1800),call)=>result.unwrap_or_else(|_|Err(ProviderError::new("native",ProviderErrorKind::Timeout,"TTS native quá thời gian; chia văn bản ngắn hơn.").into()))};
        let interrupted = cancel.is_cancelled()
            || result.as_ref().err().is_some_and(|error| {
                error
                    .downcast_ref::<ProviderError>()
                    .is_some_and(|error| error.kind == ProviderErrorKind::Timeout)
            });
        if interrupted {
            self.stop_instance(index).await?;
        }
        if let Err(error) = tokio::fs::remove_file(&temporary).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("Không dọn được audio TTS tạm: {error}");
        }
        if result.is_ok()
            && let Some(running) = self.instances[index].state.lock().await.as_mut()
        {
            running.verified = true;
        }
        result
    }
    async fn stop_instance(&self, index: usize) -> AppResult<()> {
        let running = self.instances[index].state.lock().await.take();
        let Some(mut running) = running else {
            return Ok(());
        };
        running.cancel.cancel();
        if tokio::time::timeout(Duration::from_secs(5), &mut running.task)
            .await
            .is_err()
        {
            running.task.abort();
            let _ = (&mut running.task).await;
        }
        if let Err(error) = tokio::fs::remove_file(&running.config_path).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error.into());
        }
        Ok(())
    }
    pub async fn shutdown(&self) -> AppResult<()> {
        let mut errors = Vec::new();
        for index in 0..3 {
            let _guard = self.instances[index].gate.lock().await;
            if let Err(error) = self.stop_instance(index).await {
                errors.push(error.to_string());
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(" | ").into())
        }
    }
    fn monitor_memory(self: &Arc<Self>, index: usize, port: u16, process_cancel: Cancellation) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::select! {_=process_cancel.cancelled()=>break,()=tokio::time::sleep(Duration::from_secs(10))=>{}}
                let Some(runtime) = weak.upgrade() else {
                    break;
                };
                let Ok(_gate) = runtime.instances[index].gate.try_lock() else {
                    continue;
                };
                if runtime.instances[index]
                    .state
                    .lock()
                    .await
                    .as_ref()
                    .is_none_or(|running| running.port != port || running.task.is_finished())
                {
                    break;
                }
                if runtime.resources.plan.automatic
                    && platform::machine_resources().is_ok_and(|machine| {
                        machine.available_memory_bytes
                            < i64::from(runtime.resources.plan.reserved_memory_gb) * 1_073_741_824
                    })
                {
                    if let Err(error) = runtime.stop_instance(index).await {
                        eprintln!("Không dừng được TTS native khi thiếu RAM: {error}");
                    }
                    break;
                }
            }
        });
    }
}
fn is_gguf(path: &Path) -> bool {
    let mut magic = [0; 4];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .is_ok()
        && &magic == b"GGUF"
}
fn free_port(base: u16, index: usize) -> AppResult<u16> {
    for attempt in 0..if index == 0 { 1 } else { 10 } {
        let offset = index + 3 * attempt;
        let port = if usize::from(base) + offset <= 65535 {
            base.saturating_add(offset as u16)
        } else {
            base.saturating_sub(offset as u16)
        };
        if std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_ok() {
            return Ok(port);
        }
    }
    Err("Cổng TTS đang được dùng; đổi cổng ở Cài đặt → TTS local.".into())
}
