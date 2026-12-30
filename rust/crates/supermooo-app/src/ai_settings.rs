use super::{Instant, NativeApp, egui};
use crate::backend::{AiControlAction, AiControlOutcome};
use supermooo_ai::{asr::AsrProvider, llm::SPECS, settings::AiModelsSettings};
use supermooo_core::api_keys;
use supermooo_data::secrets::SecretInfo;
use supermooo_infrastructure::network::{
    profiles::{ProxyEntry, ProxyProfile},
    router::RouteSnapshot,
};

enum DeleteTarget {
    Key(String),
    Proxy(String),
}
pub(super) struct AiSettingsState {
    native: supermooo_ai::tts::settings::TtsNativeSettings,
    native_status: Option<Result<supermooo_ai::tts::runtime::NativeTtsStatus, String>>,
    native_dirty: bool,
    attempted: bool,
    pending: Option<String>,
    dirty: bool,
    models: AiModelsSettings,
    model_list: Vec<String>,
    keys: Vec<SecretInfo>,
    key_provider: String,
    key_value: String,
    profiles: Vec<ProxyEntry>,
    profile: ProxyProfile,
    proxy_password: String,
    vpns: Vec<String>,
    vpn_error: Option<String>,
    vpn: String,
    route: Option<RouteSnapshot>,
    ip: String,
    delete: Option<DeleteTarget>,
}
impl Default for AiSettingsState {
    fn default() -> Self {
        Self {
            native: supermooo_ai::tts::settings::TtsNativeSettings::default(),
            native_status: None,
            native_dirty: false,
            attempted: false,
            pending: None,
            dirty: false,
            models: AiModelsSettings::default(),
            model_list: Vec::new(),
            keys: Vec::new(),
            key_provider: "gemini".into(),
            key_value: String::new(),
            profiles: Vec::new(),
            profile: blank_proxy(),
            proxy_password: String::new(),
            vpns: Vec::new(),
            vpn_error: None,
            vpn: String::new(),
            route: None,
            ip: String::new(),
            delete: None,
        }
    }
}
fn blank_proxy() -> ProxyProfile {
    ProxyProfile {
        id: String::new(),
        name: String::new(),
        scheme: "http".into(),
        host: String::new(),
        port: 8080,
        username: None,
        enabled: true,
    }
}

impl NativeApp {
    fn submit_ai_control(&mut self, action: AiControlAction) {
        if self.ai_settings.pending.is_some() {
            return;
        }
        match self
            .backend
            .ai_control(&self.runtime, action, self.events.clone())
        {
            Ok(id) => self.ai_settings.pending = Some(id),
            Err(error) => self.report_error(error.to_string()),
        }
    }
    pub(super) fn ai_control_received(
        &mut self,
        id: String,
        result: Result<AiControlOutcome, String>,
    ) {
        if self.ai_settings.pending.as_deref() != Some(&id) {
            return;
        }
        self.ai_settings.pending = None;
        let mut notice = None;
        match result {
            Err(error) => self.report_error(error),
            Ok(AiControlOutcome::Loaded(snapshot)) => {
                let state = &mut self.ai_settings;
                state.native = snapshot.native;
                state.native_status = Some(snapshot.native_status);
                state.native_dirty = false;
                state.models = snapshot.models;
                state.keys = snapshot.keys;
                state.profiles = snapshot.profiles;
                (state.vpns, state.vpn_error) = match snapshot.vpns {
                    Ok(names) => (names, None),
                    Err(error) => (Vec::new(), Some(error)),
                };
                state.route = Some(snapshot.route);
                state.dirty = false;
                state.model_list.clear();
            }
            Ok(AiControlOutcome::NativeSaved(native, status)) => {
                self.ai_settings.native = native;
                self.ai_settings.native_dirty = false;
                self.ai_settings.native_status = Some(status);
                notice = Some("Đã lưu TTS local; cấu hình áp dụng ở lượt đọc kế tiếp.".into());
            }
            Ok(AiControlOutcome::NativeStatus(status)) => {
                self.ai_settings.native_status = Some(Ok(status))
            }
            Ok(AiControlOutcome::VinaInstalled(status)) => {
                self.ai_settings.native_status = Some(Ok(status));
                notice = Some("Đã cài Vina-TTS Micro. Khởi động lại SuperMOOO để dùng.".into());
            }
            Ok(AiControlOutcome::NativeStopped) => {
                if let Some(Ok(status)) = &mut self.ai_settings.native_status {
                    status.running_ports.clear();
                }
                notice = Some("Đã dừng server TTS do bản Rust khởi động.".into());
            }
            Ok(AiControlOutcome::ModelsSaved(models)) => {
                self.ai_settings.models = models;
                self.ai_settings.dirty = false;
                notice = Some("Đã lưu Model AI và bộ dịch.".into());
            }
            Ok(AiControlOutcome::Keys(keys, message)) => {
                self.ai_settings.keys = keys;
                notice = Some(message);
            }
            Ok(AiControlOutcome::Profiles(profiles, selected)) => {
                self.ai_settings.profiles = profiles;
                if let Some(profile) = selected {
                    self.ai_settings.profile = profile;
                } else if !self.ai_settings.profile.id.is_empty()
                    && !self
                        .ai_settings
                        .profiles
                        .iter()
                        .any(|entry| entry.profile.id == self.ai_settings.profile.id)
                {
                    self.ai_settings.profile = blank_proxy();
                }
                notice = Some("Đã lưu thay đổi hồ sơ proxy.".into());
            }
            Ok(AiControlOutcome::ModelList(models)) => {
                notice = Some(format!("Đã nhận {} model.", models.len()));
                self.ai_settings.model_list = models;
            }
            Ok(AiControlOutcome::Checked(check, keys)) => {
                self.ai_settings.keys = keys;
                if check.ok {
                    notice = Some(check.message);
                } else {
                    self.report_error(check.message);
                }
            }
            Ok(AiControlOutcome::Network(route, ip)) => {
                self.ai_settings.route = Some(route);
                self.ai_settings.ip = ip
                    .map(|ip| {
                        format!(
                            "IP: {} · {}",
                            ip.ip,
                            ip.country.unwrap_or_else(|| "Chưa rõ quốc gia".into())
                        )
                    })
                    .unwrap_or_default();
                notice = Some("Đã hoàn tất thao tác mạng.".into());
            }
            Ok(AiControlOutcome::WorkerModelsInstalled) => {
                notice = Some("Đã tải model dò chữ và xoá phụ đề.".into());
            }
        }
        if let Some(notice) = notice {
            self.toast = Some((notice, Instant::now()));
        }
    }

    pub(super) fn ai_settings_panel(&mut self, ui: &mut egui::Ui) {
        if !self.ai_settings.attempted {
            self.ai_settings.attempted = true;
            self.submit_ai_control(AiControlAction::Load);
        }
        if let Some(id) = self.ai_settings.pending.clone() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Đang xử lý cài đặt AI/mạng…");
                if ui.button("Huỷ thao tác").clicked() {
                    self.backend.cancel(&id);
                }
            });
        }
        let mut action = None;
        let can_stop_tts = self.backend.active_count() == 0;
        ui.add_enabled_ui(self.ai_settings.pending.is_none(), |ui| {
            let state = &mut self.ai_settings;
            ui.collapsing("TTS local",|ui|{
                state.native_dirty|=select(ui,"native_backend",&mut state.native.backend,&[("cpu","CPU"),("cuda","CUDA"),("vulkan","Vulkan")],self.filters.entry("native_backend").or_default());
                ui.horizontal(|ui|{ui.label("Cổng server chính");state.native_dirty|=ui.add(egui::DragValue::new(&mut state.native.port).range(1024..=65535)).changed();});
                ui.horizontal(|ui|{ui.label("Luồng CPU");state.native_dirty|=ui.add(egui::DragValue::new(&mut state.native.threads).range(1..=64)).changed();ui.label("Thiết bị GPU");state.native_dirty|=ui.add(egui::DragValue::new(&mut state.native.device).range(0..=16)).changed();});
                ui.horizontal(|ui|{ui.label("Model giữ trong RAM");state.native_dirty|=ui.add(egui::DragValue::new(&mut state.native.max_loaded_models).range(1..=2)).changed();ui.label("Kích thước khối chữ");state.native_dirty|=ui.add(egui::DragValue::new(&mut state.native.chunk_size).range(80..=1200)).changed();ui.label("Số bước OmniVoice");state.native_dirty|=ui.add(egui::DragValue::new(&mut state.native.steps).range(4..=64)).changed();});
                state.native_dirty|=ui.checkbox(&mut state.native.low_memory,"Tiết kiệm RAM").changed();
                let mut languages=vec![("auto","Tự nhận diện")];languages.extend(supermooo_core::languages::ALL.iter().copied());
                ui.label("Ngôn ngữ mặc định");state.native_dirty|=select(ui,"native_language",&mut state.native.language,&languages,self.filters.entry("native_language").or_default());
                ui.small("Chế độ hiệu năng tự động điều chỉnh số luồng và RAM theo máy. Các server của Rust dùng file cấu hình riêng; cổng chính đang được dùng sẽ báo lỗi.");
                ui.collapsing("Ngôn ngữ → model", |ui| {
                    for &(language, provider) in supermooo_ai::tts::routing::DEFAULTS {
                        let label = if language == "*" { "Ngôn ngữ khác" } else { language };
                        ui.label(format!("{label} · {}", native_name(provider)));
                    }
                });
                ui.horizontal(|ui|{
                    if ui.button("Lưu TTS local").clicked(){action=Some(AiControlAction::SaveNative(state.native.clone()));}
                    if ui.button("Kiểm tra model TTS").clicked(){action=Some(AiControlAction::NativeStatus);}
                    let vina_installed = state.native_status.as_ref().and_then(|status| status.as_ref().ok())
                        .is_some_and(|status| status.models.iter().any(|model| model.family == "vina-tts-micro" && model.installed));
                    if ui.add_enabled(!vina_installed && can_stop_tts, egui::Button::new("Tải Vina-TTS Micro (130 MB)")).clicked(){
                        action=Some(AiControlAction::InstallVina);
                    }
                    if ui.add_enabled(can_stop_tts,egui::Button::new("Dừng server TTS của Rust")).clicked(){action=Some(AiControlAction::StopNative);}
                });
                if let Some(status)=&state.native_status{match status{
                    Ok(status)=>{for model in &status.models{ui.label(format!("{} · {} · {}",model.family,if model.installed{"Đã cài"}else{"Chưa cài đầy đủ"},model.device));}ui.label(format!("Cổng TTS đang chạy: {}",if status.running_ports.is_empty(){"Chưa chạy".into()}else{status.running_ports.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")}));if status.vulkan_failed{ui.label("Vulkan lỗi ở lượt đầu; OmniVoice dùng cùng model trên CPU trong phiên này.");}}
                    Err(error)=>{ui.label(error);}
                }}
            });
            ui.collapsing("Model giọng đọc mặc định / TTS cloud",|ui|{
                let providers=[("native.vieneu","Vina-TTS Micro"),("native.omnivoice","OmniVoice"),("native.qwen3","Qwen3-TTS"),("native.cosyvoice3","CosyVoice3"),("native.irodori","Irodori"),("native.chatterbox","Chatterbox"),("native.breeze","Breeze TTS 2"),("openai","OpenAI TTS"),("gemini","Gemini TTS"),("elevenlabs","ElevenLabs"),("google","Google Cloud TTS")];
                if select(ui,"tts_default_provider",&mut state.models.tts_provider,&providers,self.filters.entry("tts_default_provider").or_default()){
                    let (voice,model)=match state.models.tts_provider.as_str(){"openai"=>("openai_marin","gpt-4o-mini-tts"),"gemini"=>("gemini_Kore","gemini-3.8-flash-lite-tts"),"elevenlabs"=>("elevenlabs_JBFqnCBsd6RMkjVDRZzb","eleven_flash_v2_5"),"google"=>("google_vi-VN-Neural2-A",""),"native.omnivoice"=>("cpp_omni_international_male",""),"native.qwen3"=>("cpp_qwen3_ryan",""),"native.cosyvoice3"=>("cpp_cosy_international_male",""),"native.irodori"=>("cpp_irodori_ja_male",""),"native.chatterbox"=>("cpp_chatterbox_en_us_male",""),"native.breeze"=>("cpp_breeze_zh_tw_male",""),_=>("cpp_vieneu_minh_quan_pro","")};
                    state.models.tts_voice=voice.into();state.models.tts_model=model.into();state.dirty=true;
                }
                ui.label("Voice id mặc định (chọn danh sách giọng ở S05)");state.dirty|=ui.text_edit_singleline(&mut state.models.tts_voice).changed();
                ui.label("Model TTS cloud (để trống = mặc định của provider)");state.dirty|=ui.text_edit_singleline(&mut state.models.tts_model).changed();
                ui.label("URL OpenAI TTS (để trống = api.openai.com/v1)");state.dirty|=ui.text_edit_singleline(&mut state.models.open_ai_tts_url).changed();
                ui.small("TTS cloud gửi văn bản tới nhà cung cấp khi tạo giọng. API key nhập trong mục DPAPI bên dưới; S05 đọc lựa chọn mặc định khi mở màn lần đầu.");
                if ui.button("Lưu Model AI & TTS").clicked(){action=Some(AiControlAction::SaveModels(state.models.clone()));}
            });
            ui.collapsing("Model AI & dịch phụ đề", |ui| {
                let providers: Vec<_> = SPECS.iter().map(|spec| (spec.id, spec.name)).collect();
                ui.label("Nhà cung cấp LLM");
                if select(ui, "ai_provider", &mut state.models.text_provider, &providers, self.filters.entry("ai_provider").or_default()) {
                    if let Some(spec) = SPECS.iter().find(|spec| spec.id == state.models.text_provider) { state.models.text_model = spec.default_model.into(); }
                    state.model_list.clear(); state.dirty = true;
                }
                ui.label("Tên model LLM");
                state.dirty |= ui.text_edit_singleline(&mut state.models.text_model).changed();
                if !state.model_list.is_empty() {
                    let models: Vec<_> = state.model_list.iter().map(|name| (name.as_str(), name.as_str())).collect();
                    state.dirty |= select(ui, "ai_model", &mut state.models.text_model, &models, self.filters.entry("ai_model").or_default());
                }
                ui.label("Nhận diện giọng nói (ASR)");
                if select(ui, "ai_asr_provider", &mut state.models.asr_backend, AsrProvider::CHOICES, self.filters.entry("ai_asr_provider").or_default()) {
                    if let Ok(provider) = AsrProvider::parse(&state.models.asr_backend) {
                        state.models.asr_model = provider.default_model().into();
                    }
                    state.dirty = true;
                }
                ui.label("Model ASR");
                state.dirty |= ui.text_edit_singleline(&mut state.models.asr_model).changed();
                ui.small("ASR cloud gửi âm thanh đến nhà cung cấp đã chọn và cần API key. Karaoke dùng Whisper local để lấy mốc từng từ.");
                ui.label("Bộ dịch");
                state.dirty |= select(ui, "ai_translator", &mut state.models.translator,
                    &[("auto", "Tự động"), ("local-mt", "Hy-MT2 offline"), ("llm", "LLM đã chọn"), ("google-free", "Google miễn phí (Internet)")], self.filters.entry("ai_translator").or_default());
                ui.small("Tự động: LLM có key hợp lệ → Hy-MT2 đã cài → Google miễn phí. Local/OpenAI-compatible dùng LLM. Lỗi khi chạy sẽ được báo.");
                ui.horizontal(|ui| {
                    if ui.button("Tải model dò chữ + xoá phụ đề").clicked() {
                        action = Some(AiControlAction::InstallVisionModels);
                    }
                });
                ui.small("Dùng AI worker Python để tải PP-OCRv4 và MI-GAN vào Models/vision.");
                ui.label("URL OpenAI-compatible (gồm /v1 nếu máy chủ yêu cầu)");
                state.dirty |= ui.text_edit_singleline(&mut state.models.open_ai_compat_url).changed();
                ui.label("URL LLM local");
                state.dirty |= ui.text_edit_singleline(&mut state.models.local_llm_url).changed();
                ui.horizontal(|ui| {
                    if ui.button("Lưu Model AI").clicked() { action = Some(AiControlAction::SaveModels(state.models.clone())); }
                    if ui.add_enabled(!state.dirty, egui::Button::new("Tải danh sách model")).clicked() { action = Some(AiControlAction::ListModels(state.models.text_provider.clone())); }
                    if ui.add_enabled(!state.dirty, egui::Button::new("Kiểm tra LLM")).clicked() { action = Some(AiControlAction::CheckProvider(state.models.text_provider.clone())); }
                });
                if state.dirty { ui.small("Lưu Model AI trước khi tải danh sách hoặc kiểm tra kết nối."); }
            });
            ui.collapsing("API key (DPAPI)", |ui| {
                let providers: Vec<_> = api_keys::PROVIDERS.iter().map(|provider| (*provider, *provider)).collect();
                select(ui, "ai_key_provider", &mut state.key_provider, &providers, self.filters.entry("ai_key_provider").or_default());
                ui.add(egui::TextEdit::singleline(&mut state.key_value).password(true).hint_text("Nhập API key tại đây").desired_width(420.0));
                if ui.add_enabled(!state.key_value.trim().is_empty(), egui::Button::new("Thêm API key")).clicked() {
                    action = Some(AiControlAction::AddKey { provider: state.key_provider.clone(), value: std::mem::take(&mut state.key_value) });
                }
                ui.small("Chỉ lưu key trên tài khoản Windows hiện tại. Nút Thêm kiểm tra định dạng; Kiểm tra LLM kết nối nhà cung cấp.");
                for key in &state.keys {
                    ui.horizontal(|ui| {
                        ui.label(format!("{} · {} · {}", key.name, key.hint, key.status));
                        if ui.button("Xoá key").clicked() { state.delete = Some(DeleteTarget::Key(key.name.clone())); }
                    });
                }
            });
            ui.collapsing("Mạng: Proxy / VPN", |ui| {
                if let Some(route) = &state.route {
                    ui.label(match route.mode.as_str() { "proxy" => format!("Đang dùng proxy: {}", route.proxy_uri.as_deref().unwrap_or("")), "vpn" => format!("Đang dùng VPN: {}", route.vpn_name.as_deref().unwrap_or("")), _ => "Đang kết nối trực tiếp".into() });
                }
                ui.small("Trạng thái tuyến chỉ giữ trong phiên. VPN chạy bằng ứng dụng riêng cần bật trong ứng dụng đó.");
                ui.horizontal(|ui| {
                    if ui.button("Kết nối trực tiếp").clicked() { action = Some(AiControlAction::Direct); }
                    if ui.button("Kiểm tra IP thật").clicked() { action = Some(AiControlAction::Verify); }
                });
                if !state.ip.is_empty() { ui.label(&state.ip); }
                for entry in &state.profiles {
                    ui.horizontal_wrapped(|ui| {
                        let mut favorite = entry.favorite;
                        if ui.checkbox(&mut favorite, "Ưa thích").changed() { action = Some(AiControlAction::Favorite(entry.profile.id.clone(), favorite)); }
                        ui.label(format!("{} · {}://{}:{}", entry.profile.name, entry.profile.scheme, entry.profile.host, entry.profile.port));
                        if ui.button("Dùng proxy").clicked() { action = Some(AiControlAction::ConnectProxy(entry.profile.id.clone())); }
                        if ui.button("Sửa").clicked() { state.profile = entry.profile.clone(); state.proxy_password.clear(); }
                        if ui.button("Xoá proxy").clicked() { state.delete = Some(DeleteTarget::Proxy(entry.profile.id.clone())); }
                    });
                }
                ui.separator();
                ui.label(if state.profile.id.is_empty() { "Thêm hồ sơ proxy" } else { "Sửa hồ sơ proxy" });
                field(ui, "Tên hồ sơ", &mut state.profile.name);
                select(ui, "proxy_scheme", &mut state.profile.scheme, &[("http", "HTTP"), ("https", "HTTPS"), ("socks4", "SOCKS4"), ("socks4a", "SOCKS4a"), ("socks5", "SOCKS5")], self.filters.entry("proxy_scheme").or_default());
                field(ui, "Host (không gồm scheme hoặc cổng)", &mut state.profile.host);
                ui.horizontal(|ui| { ui.label("Cổng"); ui.add(egui::DragValue::new(&mut state.profile.port).range(1..=65535)); });
                field(ui, "Tên đăng nhập (tuỳ chọn)", state.profile.username.get_or_insert_default());
                ui.add(egui::TextEdit::singleline(&mut state.proxy_password).password(true).hint_text("Mật khẩu mới; để trống = giữ mật khẩu đã lưu"));
                ui.checkbox(&mut state.profile.enabled, "Bật hồ sơ");
                ui.horizontal(|ui| {
                    if ui.button("Lưu proxy").clicked() {
                        action = Some(AiControlAction::SaveProxy(state.profile.clone(), Some(std::mem::take(&mut state.proxy_password))));
                    }
                    if ui.button("Hồ sơ mới").clicked() { state.profile = blank_proxy(); state.proxy_password.clear(); }
                });
                ui.separator();
                ui.label("Kết nối VPN Windows");
                let vpns: Vec<_> = state.vpns.iter().map(|name| (name.as_str(), name.as_str())).collect();
                select(ui, "windows_vpn", &mut state.vpn, &vpns, self.filters.entry("windows_vpn").or_default());
                if ui.add_enabled(!state.vpn.is_empty(), egui::Button::new("Kết nối VPN")).clicked() { action = Some(AiControlAction::ConnectVpn(state.vpn.clone())); }
                if let Some(error) = &state.vpn_error { ui.label(error); }
            });
            if ui.add_enabled(!state.dirty&&!state.native_dirty, egui::Button::new("Nạp lại cài đặt AI/mạng")).clicked() { action = Some(AiControlAction::Load); }
        });
        if let Some(target) = &self.ai_settings.delete {
            let name = match target {
                DeleteTarget::Key(name) | DeleteTarget::Proxy(name) => name.clone(),
            };
            let mut confirm = false;
            let mut dismiss = false;
            egui::Window::new("Xác nhận xoá")
                .collapsible(false)
                .resizable(false)
                .show(ui.ctx(), |ui| {
                    ui.label(format!("Xoá {name}? Thao tác này không hoàn tác được."));
                    ui.horizontal(|ui| {
                        confirm = ui
                            .add_enabled(
                                self.ai_settings.pending.is_none(),
                                egui::Button::new("Xoá mục đã chọn"),
                            )
                            .clicked();
                        dismiss = ui.button("Giữ lại").clicked();
                    });
                });
            if confirm {
                action = self.ai_settings.delete.take().map(|target| match target {
                    DeleteTarget::Key(name) => AiControlAction::DeleteKey(name),
                    DeleteTarget::Proxy(id) => AiControlAction::DeleteProxy(id),
                });
            } else if dismiss {
                self.ai_settings.delete = None;
            }
        }
        if let Some(action) = action {
            self.submit_ai_control(action);
        }
    }
}

fn field(ui: &mut egui::Ui, label: &str, value: &mut String) {
    ui.label(label);
    ui.text_edit_singleline(value);
}
fn native_name(provider: &str) -> &str {
    match provider {
        "native.vieneu" => "Vina-TTS Micro",
        "native.omnivoice" => "OmniVoice",
        "native.qwen3" => "Qwen3-TTS",
        "native.cosyvoice3" => "CosyVoice3",
        "native.irodori" => "Irodori",
        "native.chatterbox" => "Chatterbox",
        "native.breeze" => "Breeze TTS 2",
        "edge" => "Microsoft Edge",
        _ => provider,
    }
}
pub(super) fn select(
    ui: &mut egui::Ui,
    id: &'static str,
    value: &mut String,
    choices: &[(&str, &str)],
    filter: &mut String,
) -> bool {
    let mut changed = false;
    let label = choices
        .iter()
        .find(|(id, _)| *id == value)
        .map_or(value.as_str(), |(_, name)| *name);
    egui::ComboBox::from_id_salt(id)
        .selected_text(label)
        .width(300.0)
        .show_ui(ui, |ui| {
            ui.text_edit_singleline(filter);
            let search = filter.to_lowercase();
            for &(id, name) in choices {
                if name.to_lowercase().contains(&search) || id.to_lowercase().contains(&search) {
                    changed |= ui.selectable_value(value, id.to_owned(), name).changed();
                }
            }
        });
    changed
}
