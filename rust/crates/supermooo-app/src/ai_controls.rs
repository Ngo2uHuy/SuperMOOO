use super::{Backend, Event, Events};
use std::sync::Arc;
use supermooo_ai::{llm::ProviderCheck, settings::AiModelsSettings};
use supermooo_core::{AppResult, api_keys, platform};
use supermooo_data::secrets::{SecretInfo, SecretStore};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    network::{
        profiles::{ProxyEntry, ProxyProfile, ProxyProfileStore},
        router::{IpCheck, RouteSnapshot},
    },
    process::{ProcessSpec, run},
    tools::ToolKind,
};

pub struct AiControlSnapshot {
    pub native: supermooo_ai::tts::settings::TtsNativeSettings,
    pub native_status: Result<supermooo_ai::tts::runtime::NativeTtsStatus, String>,
    pub models: AiModelsSettings,
    pub keys: Vec<SecretInfo>,
    pub profiles: Vec<ProxyEntry>,
    pub vpns: Result<Vec<String>, String>,
    pub route: RouteSnapshot,
}
pub enum AiControlAction {
    SaveNative(supermooo_ai::tts::settings::TtsNativeSettings),
    NativeStatus,
    InstallVina,
    StopNative,
    Load,
    SaveModels(AiModelsSettings),
    AddKey { provider: String, value: String },
    DeleteKey(String),
    ListModels(String),
    CheckProvider(String),
    SaveProxy(ProxyProfile, Option<String>),
    DeleteProxy(String),
    Favorite(String, bool),
    ConnectProxy(String),
    ConnectVpn(String),
    Direct,
    Verify,
    InstallVisionModels,
}
pub enum AiControlOutcome {
    NativeSaved(
        supermooo_ai::tts::settings::TtsNativeSettings,
        Result<supermooo_ai::tts::runtime::NativeTtsStatus, String>,
    ),
    NativeStatus(supermooo_ai::tts::runtime::NativeTtsStatus),
    NativeStopped,
    VinaInstalled(supermooo_ai::tts::runtime::NativeTtsStatus),
    Loaded(Box<AiControlSnapshot>),
    ModelsSaved(AiModelsSettings),
    Keys(Vec<SecretInfo>, String),
    Profiles(Vec<ProxyEntry>, Option<ProxyProfile>),
    ModelList(Vec<String>),
    Checked(ProviderCheck, Vec<SecretInfo>),
    Network(RouteSnapshot, Option<IpCheck>),
    WorkerModelsInstalled,
}

impl Backend {
    pub fn ai_control(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        action: AiControlAction,
        events: Events,
    ) -> AppResult<String> {
        let id = platform::new_id()?;
        let cancel = Cancellation::default();
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), cancel.clone());
        let (backend, operation_id) = (self.clone(), id.clone());
        runtime.spawn(async move {
            let worker = backend.clone();
            let result =
                tokio::spawn(async move { worker.run_ai_control(action, &cancel).await }).await;
            backend
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&operation_id);
            let result = match result {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(_) => Err("Thao tác cài đặt AI/mạng kết thúc bất thường.".into()),
            };
            events.send(Event::AiControl(operation_id, result));
        });
        Ok(id)
    }

    async fn run_ai_control(
        &self,
        action: AiControlAction,
        cancel: &Cancellation,
    ) -> AppResult<AiControlOutcome> {
        cancel.check()?;
        match action {
            AiControlAction::Load => {
                let native_status = self
                    .tts
                    .native
                    .runtime
                    .status()
                    .await
                    .map_err(|error| error.to_string());
                let (settings, database, network) = (
                    self.settings.clone(),
                    self.database.clone(),
                    self.network.clone(),
                );
                tokio::task::spawn_blocking(move || {
                    Ok(AiControlOutcome::Loaded(Box::new(AiControlSnapshot {
                        native: serde_json::from_value(settings.get("tts.native")?)?,
                        native_status,
                        models: serde_json::from_value(settings.get("ai.models")?)?,
                        keys: SecretStore::new(database.clone()).list("ai")?,
                        profiles: ProxyProfileStore::new(database).list()?,
                        vpns: network.vpn_names().map_err(|error| error.to_string()),
                        route: network.current(),
                    })))
                })
                .await?
            }
            AiControlAction::SaveNative(native) => {
                native.validate()?;
                let settings = self.settings.clone();
                let saved = tokio::task::spawn_blocking(move || {
                    let fields = serde_json::to_value(&native)?;
                    settings.update_object("tts.native", |root| {
                        for (name, value) in fields
                            .as_object()
                            .ok_or("Cài đặt TTS native không hợp lệ.")?
                        {
                            let key = root
                                .keys()
                                .find(|key| key.eq_ignore_ascii_case(name))
                                .cloned()
                                .unwrap_or_else(|| name.clone());
                            root.insert(key, value.clone());
                        }
                        Ok(())
                    })?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(native)
                })
                .await??;
                Ok(AiControlOutcome::NativeSaved(
                    saved,
                    self.tts
                        .native
                        .runtime
                        .status()
                        .await
                        .map_err(|error| error.to_string()),
                ))
            }
            AiControlAction::NativeStatus => Ok(AiControlOutcome::NativeStatus(
                self.tts.native.runtime.status().await?,
            )),
            AiControlAction::InstallVina => {
                let runtime = &self.tts.native.runtime;
                supermooo_ai::tts::vina::install(runtime, cancel).await?;
                Ok(AiControlOutcome::VinaInstalled(runtime.status().await?))
            }
            AiControlAction::StopNative => {
                self.tts.native.runtime.shutdown().await?;
                Ok(AiControlOutcome::NativeStopped)
            }
            AiControlAction::SaveModels(mut models) => {
                models.validate_text()?;
                models.validate_asr()?;
                models.validate_tts()?;
                let settings = self.settings.clone();
                tokio::task::spawn_blocking(move || {
                    settings.update_object("ai.models", |root| {
                        for (name, value) in [
                            ("TextProvider", &models.text_provider),
                            ("TextModel", &models.text_model),
                            ("AsrBackend", &models.asr_backend),
                            ("AsrModel", &models.asr_model),
                            ("Translator", &models.translator),
                            ("OpenAiCompatUrl", &models.open_ai_compat_url),
                            ("LocalLlmUrl", &models.local_llm_url),
                            ("TtsProvider", &models.tts_provider),
                            ("TtsVoice", &models.tts_voice),
                            ("TtsModel", &models.tts_model),
                            ("OpenAiTtsUrl", &models.open_ai_tts_url),
                        ] {
                            let key = root
                                .keys()
                                .find(|key| key.eq_ignore_ascii_case(name))
                                .cloned()
                                .unwrap_or_else(|| name.into());
                            root.insert(key, value.clone().into());
                        }
                        Ok(())
                    })?;
                    Ok(AiControlOutcome::ModelsSaved(serde_json::from_value(
                        settings.get("ai.models")?,
                    )?))
                })
                .await?
            }
            AiControlAction::AddKey {
                provider,
                mut value,
            } => {
                let database = self.database.clone();
                tokio::task::spawn_blocking(move || {
                    value = value.trim().into();
                    let check = api_keys::validate(&provider, &value);
                    if !check.ok {
                        return Err(check.message.into());
                    }
                    let store = SecretStore::new(database);
                    store.add_api_key(&provider, &value, check.status())?;
                    Ok(AiControlOutcome::Keys(
                        store.list("ai")?,
                        "Đã lưu API key bằng DPAPI.".into(),
                    ))
                })
                .await?
            }
            AiControlAction::DeleteKey(name) => {
                let database = self.database.clone();
                tokio::task::spawn_blocking(move || {
                    let store = SecretStore::new(database);
                    store.delete("ai", &name)?;
                    Ok(AiControlOutcome::Keys(
                        store.list("ai")?,
                        "Đã xoá API key đã chọn.".into(),
                    ))
                })
                .await?
            }
            AiControlAction::ListModels(provider) => Ok(AiControlOutcome::ModelList(
                self.llm.list_models(&provider, cancel).await?,
            )),
            AiControlAction::CheckProvider(provider) => {
                let check = self.llm.check(&provider, cancel).await?;
                let database = self.database.clone();
                let keys =
                    tokio::task::spawn_blocking(move || SecretStore::new(database).list("ai"))
                        .await??;
                Ok(AiControlOutcome::Checked(check, keys))
            }
            AiControlAction::ConnectProxy(id) => {
                self.network.connect_proxy(&id, cancel).await?;
                Ok(AiControlOutcome::Network(self.network.current(), None))
            }
            AiControlAction::ConnectVpn(name) => {
                self.network.connect_vpn(&name, cancel).await?;
                Ok(AiControlOutcome::Network(self.network.current(), None))
            }
            AiControlAction::Direct => {
                self.network.disconnect(cancel).await?;
                Ok(AiControlOutcome::Network(self.network.current(), None))
            }
            AiControlAction::Verify => Ok(AiControlOutcome::Network(
                self.network.current(),
                Some(self.network.verify(cancel).await?),
            )),
            AiControlAction::InstallVisionModels => {
                let python = self.tools.resolve(ToolKind::Python)?;
                let worker_dir = self.paths.app_root.join("ai_worker");
                if !worker_dir.join("aivs_worker/__main__.py").is_file() {
                    return Err("Thiếu package ai_worker trong thư mục ứng dụng.".into());
                }
                let result = run(
                    ProcessSpec {
                        executable: python,
                        arguments: [
                            "-E",
                            "-X",
                            "utf8",
                            "-s",
                            "-m",
                            "aivs_worker.install_models",
                            "--models-dir",
                            self.paths.models.to_string_lossy().as_ref(),
                            "--models",
                            "textdet",
                            "inpaint",
                        ]
                        .into_iter()
                        .map(Into::into)
                        .collect(),
                        working_directory: Some(worker_dir),
                        environment: self.paths.child_environment(),
                        heavy: true,
                        capture_stdout: true,
                    },
                    None,
                    cancel,
                    Some(&self.resources),
                )
                .await?;
                if result.exit_code != 0 {
                    return Err(format!(
                        "Tải model dò chữ/inpaint thất bại (mã {}). {}",
                        result.exit_code,
                        result.output_tail.join(" ")
                    )
                    .into());
                }
                Ok(AiControlOutcome::WorkerModelsInstalled)
            }
            action => {
                let store = ProxyProfileStore::new(self.database.clone());
                tokio::task::spawn_blocking(move || {
                    let mut selected = None;
                    match action {
                        AiControlAction::SaveProxy(profile, password) => {
                            selected = Some(store.save(profile, password.as_deref())?);
                        }
                        AiControlAction::DeleteProxy(id) => store.delete(&id)?,
                        AiControlAction::Favorite(id, favorite) => store.favorite(&id, favorite)?,
                        _ => unreachable!(),
                    }
                    Ok(AiControlOutcome::Profiles(store.list()?, selected))
                })
                .await?
            }
        }
    }
}
