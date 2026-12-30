use super::{Instant, NativeApp, egui};
use crate::backend::{AvatarCommand, AvatarVideo, LiveCommand};
use serde_json::{Value, json};
use std::path::PathBuf;
use supermooo_core::platform;
use supermooo_data::{
    live::{Clip, Faq, Product},
    settings::field,
};

const SAMPLES: &str = "Giá bao nhiêu vậy shop? | Bạn bấm vào giỏ hàng để xem giá chính xác nha.\nCó ship tận nơi không? | Bạn gửi địa chỉ để shop kiểm tra phí giao hàng nha.\nCó những size nào? | Bạn cho shop biết kích thước cần tìm để tư vấn nha.\nBảo hành bao lâu? | Shop kiểm tra chính sách của sản phẩm và báo bạn nha.";

#[derive(Default)]
pub(super) struct State {
    loaded: bool,
    products: Vec<Product>,
    faqs: Vec<Faq>,
    product: Product,
    faq: Faq,
    product_filter: String,
    faq_filter: String,
    source_filter: String,
    product_clip: String,
    faq_clip: String,
    source: String,
    question: String,
    bulk: String,
    answer: Option<Value>,
    pending: Option<String>,
    read_products: bool,
    read_faqs: bool,
    deleting: Option<LiveCommand>,
    obs: Obs,
    speak: bool,
    voice: String,
    audio: Option<PathBuf>,
    answer_clip: Option<PathBuf>,
    lip_sync: bool,
    answer_job: Option<String>,
}

struct Obs {
    port: u16,
    loop_video: String,
    platform: String,
    layout: String,
    fit: String,
    filter: [String; 3],
    profiles: Value,
    auto: bool,
    loaded: bool,
}

impl Default for Obs {
    fn default() -> Self {
        Self {
            port: 18120,
            loop_video: String::new(),
            platform: "tiktok".into(),
            layout: "portrait".into(),
            fit: "contain".into(),
            filter: Default::default(),
            profiles: json!({}),
            auto: false,
            loaded: false,
        }
    }
}

impl Obs {
    fn apply_profile(&mut self) {
        let profile = field(&self.profiles, &self.platform).unwrap_or(&Value::Null);
        let layout = field(profile, "Layout").and_then(Value::as_str);
        self.layout = match layout {
            Some(value @ ("portrait" | "landscape")) => value,
            _ if self.platform == "tiktok" => "portrait",
            _ => "landscape",
        }
        .into();
        self.fit = if field(profile, "Fit").and_then(Value::as_str) == Some("cover") {
            "cover"
        } else {
            "contain"
        }
        .into();
    }

    fn preferences(&self) -> Value {
        json!({"Port": self.port, "LoopVideoPath": self.loop_video.trim(), "Platform": self.platform, "Profiles": self.profiles})
    }
}

impl State {
    fn use_product(&mut self, row: Product) {
        let changed = self.product.id != row.id;
        self.product_clip = row.clip_path.clone().unwrap_or_default();
        self.product = row;
        if changed {
            self.faqs.clear();
            self.use_faq(Faq::default());
            self.answer = None;
        }
        self.read_faqs = !self.product.id.is_empty();
    }

    fn use_faq(&mut self, row: Faq) {
        self.faq_clip = row.clip_path.clone().unwrap_or_default();
        self.faq = row;
    }
}

impl NativeApp {
    fn live_submit(&mut self, command: LiveCommand) {
        match self
            .backend
            .submit_live(&self.runtime, command, self.events.clone())
        {
            Ok(id) => self.live.pending = Some(id),
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn live_finished(&mut self, id: &str, outcome: &Result<Value, String>) {
        if self.live.answer_job.as_deref() == Some(id) {
            self.live.answer_job = None;
            if let Ok(value) = outcome
                && let Some(path) = value["avatarVideo"].as_str()
            {
                self.live.answer_clip = Some(path.into());
                self.live_auto_broadcast();
            }
            return;
        }
        let state = &mut self.live;
        if outcome
            .as_ref()
            .is_ok_and(|result| result["liveKind"].is_string())
        {
            state.read_products = true;
            state.read_faqs = !state.product.id.is_empty();
        }
        if state.pending.as_deref() != Some(id) {
            return;
        }
        state.pending = None;
        let Ok(value) = outcome else {
            return;
        };
        let mut speech = None;
        let mut auto = false;
        let mut lip_sync = false;
        let handled = (|| -> Result<Option<String>, serde_json::Error> {
            if let Some(rows) = value.get("liveProducts") {
                state.products = serde_json::from_value(rows.clone())?;
                if state.source.is_empty() {
                    state.source = field(&value["settings"], "AnswerSource")
                        .and_then(Value::as_str)
                        .unwrap_or("local")
                        .into();
                }
                if !state.obs.loaded {
                    let settings = &value["settings"];
                    state.speak = field(settings, "SpeakAnswers")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    state.voice = field(settings, "VoiceId")
                        .and_then(Value::as_str)
                        .unwrap_or("cpp_vieneu_minh_quan_pro")
                        .into();
                    state.obs.port = field(settings, "Port")
                        .and_then(Value::as_u64)
                        .and_then(|v| u16::try_from(v).ok())
                        .unwrap_or(18120);
                    state.obs.loop_video = field(settings, "LoopVideoPath")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .into();
                    state.obs.platform = field(settings, "Platform")
                        .and_then(Value::as_str)
                        .filter(|v| matches!(*v, "facebook" | "youtube" | "tiktok"))
                        .unwrap_or("tiktok")
                        .into();
                    state.obs.profiles = field(settings, "Profiles")
                        .filter(|profiles| profiles.is_object())
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    state.obs.apply_profile();
                    state.obs.loaded = true;
                }
                if !state.product.id.is_empty()
                    && let Some(row) = state.products.iter().find(|row| row.id == state.product.id)
                {
                    state.use_product(row.clone());
                }
            } else if let Some(product) = value.get("liveProductSaved") {
                state.use_product(serde_json::from_value(product.clone())?);
                state.read_products = true;
                return Ok(Some("Đã lưu sản phẩm.".into()));
            } else if value["liveProductRemoved"].as_bool() == Some(true) {
                state.use_product(Product::default());
                state.read_products = true;
                return Ok(Some("Đã xoá sản phẩm.".into()));
            } else if let Some(rows) = value.get("liveFaqs") {
                if value["productId"].as_str() == Some(&state.product.id) {
                    state.faqs = serde_json::from_value(rows.clone())?;
                    if !state.faq.id.is_empty()
                        && let Some(row) = state.faqs.iter().find(|row| row.id == state.faq.id)
                    {
                        state.use_faq(row.clone());
                    }
                }
            } else if let Some(faq) = value.get("liveFaqSaved") {
                state.use_faq(serde_json::from_value(faq.clone())?);
                state.read_faqs = true;
                return Ok(Some("Đã lưu FAQ.".into()));
            } else if value["liveFaqRemoved"].as_bool() == Some(true) {
                state.use_faq(Faq::default());
                state.read_faqs = true;
                return Ok(Some("Đã xoá FAQ.".into()));
            } else if let Some(added) = value["liveFaqImported"].as_u64() {
                state.read_faqs = true;
                return Ok(Some(format!("Đã thêm {added} FAQ.")));
            } else if let Some(text) = value["liveScript"].as_str() {
                state.product.script = text.into();
                return Ok(Some(
                    "Đã gợi ý lời thoại. Hãy kiểm tra thông tin trước khi dùng.".into(),
                ));
            } else if value["liveAnswer"].is_string() {
                state.answer = Some(value.clone());
                state.answer_clip = value["faq"]["clipPath"]
                    .as_str()
                    .map(PathBuf::from)
                    .filter(|file| file.is_file());
                state.audio = None;
                if state.answer_clip.is_some() {
                    auto = true;
                } else if state.speak {
                    speech = value["liveAnswer"].as_str().map(str::to_owned);
                }
            } else if let Some(path) = value["liveSpeech"].as_str() {
                state.audio = Some(path.into());
                auto = true;
                lip_sync = state.lip_sync;
            } else if let Some(action) = value["liveBroadcast"].as_str() {
                let message = match action {
                    "started" => "Đã bật máy chủ phát OBS.",
                    "stopped" => "Đã tắt máy chủ phát OBS.",
                    "enqueued" => "Đã đưa vào hàng phát OBS.",
                    _ => "Đã đổi video nền OBS.",
                };
                return Ok(Some(message.into()));
            }
            Ok(None)
        })();
        match handled {
            Ok(Some(message)) => self.toast = Some((message, Instant::now())),
            Ok(None) => {}
            Err(error) => self.report_error(error.to_string()),
        }
        if let Some(text) = speech {
            self.live_submit(LiveCommand::Speak {
                text,
                voice: Some(self.live.voice.clone()),
            });
        }
        if auto {
            if let Some(path) = &self.live.audio
                && self.live.answer_clip.is_none()
                && let Err(error) = platform::play_wav(Some(path))
            {
                self.report_error(error.to_string());
            }
            self.live_auto_broadcast();
        }
        if lip_sync && let Some(audio) = self.live.audio.clone() {
            let result = self.live_avatar(AvatarVideo {
                audio_path: Some(audio),
                name: Some("traloi".into()),
                ..Default::default()
            });
            match result {
                Ok(id) => self.live.answer_job = Some(id),
                Err(error) => self.report_error(error.to_string()),
            }
        }
    }

    fn live_auto_broadcast(&mut self) {
        if self.live.obs.auto
            && self.backend.live_broadcast_status().is_some()
            && let Some(command) = answer_media(&self.live)
        {
            if self.live.pending.is_none() {
                self.live_submit(command);
            } else if let Err(error) =
                self.backend
                    .submit_live(&self.runtime, command, self.events.clone())
            {
                self.report_error(error.to_string());
            }
        }
    }

    fn live_avatar(&self, mut video: AvatarVideo) -> supermooo_core::AppResult<String> {
        let settings = self.backend.settings.get("lipsync")?;
        video.id = field(&settings, "AvatarId")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .ok_or("Hãy chọn avatar trong màn Avatar khớp môi.")?
            .into();
        video.voice_id = self.live.voice.clone();
        self.backend.submit_avatar_for(
            &self.runtime,
            AvatarCommand::Render {
                video: Box::new(video),
            },
            "screen:S20",
            self.events.clone(),
        )
    }

    pub(super) fn live_panel(&mut self, ui: &mut egui::Ui) {
        if self.live.pending.is_none() {
            if !self.live.loaded || std::mem::take(&mut self.live.read_products) {
                self.live.loaded = true;
                self.live_submit(LiveCommand::Products);
            } else if std::mem::take(&mut self.live.read_faqs) && !self.live.product.id.is_empty() {
                self.live_submit(LiveCommand::Faqs {
                    product_id: self.live.product.id.clone(),
                });
            }
        }
        let state = &mut self.live;
        let obs_status = self.backend.live_broadcast_status();
        let mut command = None;
        let mut render = None;
        let mut error = None;
        let initial_source = state.source.clone();
        let initial_speak = state.speak;
        let initial_voice = state.voice.clone();
        let initial_obs = state.obs.preferences();
        ui.add_enabled_ui(state.pending.is_none(), |ui| {
            ui.heading("Sản phẩm");
            ui.horizontal_wrapped(|ui| {
                let mut selected = state.product.id.clone();
                let options: Vec<_> = state
                    .products
                    .iter()
                    .map(|p| (p.id.as_str(), p.name.as_str()))
                    .collect();
                if super::ai_settings::select(
                    ui,
                    "live-product",
                    &mut selected,
                    &options,
                    &mut state.product_filter,
                ) && let Some(row) = state.products.iter().find(|row| row.id == selected)
                {
                    state.use_product(row.clone());
                }
                if ui.button("Sản phẩm mới").clicked() {
                    state.use_product(Product::default());
                }
                if ui.button("Làm mới").clicked() {
                    command = Some(LiveCommand::Products);
                }
            });
            edit(ui, &mut state.product.name, "Tên sản phẩm", 1);
            edit(
                ui,
                &mut state.product.facts,
                "Thông tin sản phẩm đã xác thực",
                3,
            );
            edit(ui, &mut state.product.script, "Lời giới thiệu", 3);
            clip_picker(ui, &mut state.product_clip, &mut error);
            ui.horizontal_wrapped(|ui| {
                if ui.button("Lưu sản phẩm").clicked() {
                    command = Some(LiveCommand::SaveProduct {
                        product: state.product.clone(),
                        clip: clip(&state.product_clip, state.product.clip_path.as_deref()),
                    });
                }
                if ui.button("Gợi ý lời thoại").clicked() {
                    command = Some(LiveCommand::Suggest {
                        product: state.product.name.clone(),
                        facts: state.product.facts.clone(),
                    });
                }
                ui.add_enabled_ui(!state.product.id.is_empty(), |ui| {
                    if ui.button("Dựng clip sản phẩm").clicked() {
                        render = Some((
                            "product",
                            state.product.id.clone(),
                            state.product.script.clone(),
                            None,
                        ));
                    }
                    if ui.button("Xoá sản phẩm").clicked() {
                        state.deleting = Some(LiveCommand::RemoveProduct {
                            id: state.product.id.clone(),
                        });
                    }
                });
            });

            ui.separator();
            ui.add_enabled_ui(!state.product.id.is_empty(), |ui| {
                ui.heading("FAQ");
                ui.horizontal_wrapped(|ui| {
                    let mut selected = state.faq.id.clone();
                    let options: Vec<_> = state
                        .faqs
                        .iter()
                        .map(|faq| (faq.id.as_str(), faq.question.as_str()))
                        .collect();
                    if super::ai_settings::select(
                        ui,
                        "live-faq",
                        &mut selected,
                        &options,
                        &mut state.faq_filter,
                    ) && let Some(row) = state.faqs.iter().find(|row| row.id == selected)
                    {
                        state.use_faq(row.clone());
                    }
                    if ui.button("FAQ mới").clicked() {
                        state.use_faq(Faq::default());
                    }
                });
                edit(ui, &mut state.faq.question, "Câu hỏi", 1);
                edit(ui, &mut state.faq.answer, "Câu trả lời", 2);
                clip_picker(ui, &mut state.faq_clip, &mut error);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Lưu FAQ").clicked() {
                        let faq = Faq {
                            product_id: state.product.id.clone(),
                            ..state.faq.clone()
                        };
                        command = Some(LiveCommand::SaveFaq {
                            faq,
                            clip: clip(&state.faq_clip, state.faq.clip_path.as_deref()),
                        });
                    }
                    ui.add_enabled_ui(!state.faq.id.is_empty(), |ui| {
                        if ui.button("Dựng clip FAQ").clicked() {
                            render = Some((
                                "faq",
                                state.faq.id.clone(),
                                state.faq.answer.clone(),
                                Some(state.product.id.clone()),
                            ));
                        }
                        if ui.button("Xoá FAQ").clicked() {
                            state.deleting = Some(LiveCommand::RemoveFaq {
                                product_id: state.product.id.clone(),
                                id: state.faq.id.clone(),
                            });
                        }
                    });
                });
                ui.collapsing("Nhập và xuất FAQ", |ui| {
                    edit(
                        ui,
                        &mut state.bulk,
                        "Mỗi dòng có dạng câu hỏi | câu trả lời",
                        4,
                    );
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Thêm mẫu").clicked() {
                            command = Some(LiveCommand::ImportFaqs {
                                product_id: state.product.id.clone(),
                                lines: SAMPLES.into(),
                            });
                        }
                        if ui.button("Nhập FAQ").clicked() {
                            command = Some(LiveCommand::ImportFaqs {
                                product_id: state.product.id.clone(),
                                lines: state.bulk.clone(),
                            });
                        }
                        if ui.button("Xuất FAQ").clicked() {
                            state.bulk = state
                                .faqs
                                .iter()
                                .map(|row| {
                                    format!(
                                        "{} | {}",
                                        row.question.replace(['\r', '\n'], " "),
                                        row.answer.replace(['\r', '\n'], " ")
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("\n");
                        }
                    });
                });
            });

            ui.separator();
            ui.heading("Trả lời bình luận");
            ui.checkbox(&mut state.speak, "Đọc thành tiếng");
            ui.add_enabled_ui(state.speak, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.voice)
                        .hint_text("Mã giọng đọc tiếng Việt"),
                );
                ui.checkbox(&mut state.lip_sync, "Dựng khẩu hình cho câu trả lời");
            });
            super::ai_settings::select(
                ui,
                "live-answer-source",
                &mut state.source,
                &[
                    ("local", "AI trên máy"),
                    ("auto", "Ưu tiên FAQ"),
                    ("cloud", "AI đám mây"),
                ],
                &mut state.source_filter,
            );
            edit(ui, &mut state.question, "Bình luận của khách", 2);
            if ui
                .add_enabled(
                    !state.question.trim().is_empty(),
                    egui::Button::new("Trả lời"),
                )
                .clicked()
            {
                if let Err(err) = platform::play_wav(None) {
                    error = Some(err.to_string());
                }
                state.answer = None;
                state.audio = None;
                state.answer_clip = None;
                state.answer_job = None;
                command = Some(LiveCommand::Answer {
                    product_id: (!state.product.id.is_empty()).then(|| state.product.id.clone()),
                    question: state.question.clone(),
                    source: Some(state.source.clone()),
                });
            }
            if let Some(answer) = &state.answer {
                ui.label(answer["liveAnswer"].as_str().unwrap_or_default());
                if let Some(source) = answer["provider"].as_str() {
                    ui.weak(if source == "faq" { "FAQ" } else { source });
                }
                if let Some(sources) = answer["sources"].as_array().filter(|v| !v.is_empty()) {
                    ui.collapsing("Nguồn tham khảo", |ui| {
                        for entry in sources {
                            ui.label(entry["text"].as_str().unwrap_or_default());
                        }
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    if let Some(audio) = &state.audio
                        && ui.button("Nghe lại").clicked()
                        && let Err(err) = platform::play_wav(Some(audio))
                    {
                        error = Some(err.to_string());
                    }
                    if let Some(clip) = &state.answer_clip
                        && ui.button("Xem clip trả lời").clicked()
                        && let Err(err) = platform::open_media_file(clip)
                    {
                        error = Some(err.to_string());
                    }
                    if obs_status.is_some()
                        && let Some(item) = answer_media(state)
                        && ui.button("Đưa lên OBS").clicked()
                    {
                        command = Some(item);
                    }
                });
            }
            ui.separator();
            obs_panel(ui, &mut state.obs, obs_status, &mut command, &mut error);
        });
        if let Some(deleting) = state.deleting.clone() {
            let product = matches!(deleting, LiveCommand::RemoveProduct { .. });
            egui::Modal::new(egui::Id::new("live-delete")).show(ui.ctx(), |ui| {
                ui.label(if product {
                    "Xoá sản phẩm và toàn bộ FAQ của sản phẩm này?"
                } else {
                    "Xoá FAQ đã chọn?"
                });
                ui.horizontal(|ui| {
                    if ui.button("Xoá").clicked() {
                        command = Some(deleting);
                        state.deleting = None;
                    }
                    if ui.button("Quay lại").clicked() {
                        state.deleting = None;
                    }
                });
            });
        }
        let mut preferences = state.obs.preferences();
        if preferences != initial_obs
            || state.source != initial_source
            || state.speak != initial_speak
            || state.voice != initial_voice
        {
            preferences["AnswerSource"] = json!(state.source);
            preferences["SpeakAnswers"] = json!(state.speak);
            preferences["VoiceId"] = json!(state.voice.trim());
            if let Err(err) = self.backend.save_screen_preferences(
                &self.runtime,
                "live",
                preferences,
                self.events.clone(),
            ) {
                error = Some(err.to_string());
            }
        }
        if let Some(command) = command {
            self.live_submit(command);
        }
        if let Some((kind, id, text, product)) = render {
            let result = self.live_avatar(AvatarVideo {
                text,
                live_kind: Some(kind.into()),
                live_id: Some(id),
                live_product_id: product,
                ..Default::default()
            });
            if let Err(err) = result {
                error = Some(err.to_string());
            }
        }
        if let Some(error) = error {
            self.report_error(error);
        }
        self.jobs(ui, Some("screen:S20"));
    }
}

fn answer_media(state: &State) -> Option<LiveCommand> {
    let text = state.answer.as_ref()?["liveAnswer"].as_str()?.to_owned();
    let (path, clip) = state
        .answer_clip
        .clone()
        .map(|path| (path, true))
        .or_else(|| state.audio.clone().map(|path| (path, false)))?;
    Some(LiveCommand::BroadcastEnqueue { path, clip, text })
}

fn obs_panel(
    ui: &mut egui::Ui,
    state: &mut Obs,
    status: Option<(u16, usize)>,
    command: &mut Option<LiveCommand>,
    error: &mut Option<String>,
) {
    ui.heading("Phát OBS");
    ui.horizontal_wrapped(|ui| {
        if super::ai_settings::select(
            ui,
            "live-platform",
            &mut state.platform,
            &[
                ("facebook", "Facebook"),
                ("youtube", "YouTube"),
                ("tiktok", "TikTok"),
            ],
            &mut state.filter[0],
        ) {
            state.apply_profile();
        }
        let mut changed = super::ai_settings::select(
            ui,
            "live-layout",
            &mut state.layout,
            &[("landscape", "Ngang 16:9"), ("portrait", "Dọc 9:16")],
            &mut state.filter[1],
        );
        changed |= super::ai_settings::select(
            ui,
            "live-fit",
            &mut state.fit,
            &[("contain", "Hiện đủ hình"), ("cover", "Lấp đầy khung")],
            &mut state.filter[2],
        );
        if changed {
            state.profiles[&state.platform] = json!({"Layout": state.layout, "Fit": state.fit});
        }
    });
    let before = state.loop_video.clone();
    clip_picker(ui, &mut state.loop_video, error);
    let path =
        (!state.loop_video.trim().is_empty()).then(|| PathBuf::from(state.loop_video.trim()));
    if status.is_some()
        && state.loop_video != before
        && (path.is_none() || path.as_ref().is_some_and(|file| file.is_file()))
    {
        *command = Some(LiveCommand::BroadcastLoop { path: path.clone() });
    }
    ui.horizontal_wrapped(|ui| {
        if let Some((port, queued)) = status {
            ui.label(format!("Đang chạy ở cổng {port} · {queued} mục chờ phát"));
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
            if ui.button("Tắt máy chủ phát").clicked() {
                *command = Some(LiveCommand::BroadcastStop);
            }
        } else {
            ui.add(
                egui::DragValue::new(&mut state.port)
                    .range(1024..=65535)
                    .prefix("Cổng "),
            );
            if ui.button("Bật máy chủ phát").clicked() {
                *command = Some(LiveCommand::BroadcastStart {
                    port: state.port,
                    loop_path: path,
                });
            }
        }
        ui.checkbox(&mut state.auto, "Tự đưa câu trả lời lên OBS");
    });
    let url = format!(
        "http://127.0.0.1:{}/broadcast?platform={}&layout={}&fit={}",
        status.map_or(state.port, |(port, _)| port),
        state.platform,
        state.layout,
        state.fit
    );
    let dimensions = if state.layout == "portrait" {
        "1080 × 1920"
    } else {
        "1920 × 1080"
    };
    ui.label(format!("OBS Browser Source · {dimensions}"));
    ui.horizontal_wrapped(|ui| {
        if ui.button("Sao chép URL").clicked() {
            ui.ctx().copy_text(url.clone());
        }
        if ui
            .add_enabled(status.is_some(), egui::Button::new("Mở trang phát"))
            .clicked()
            && let Err(err) = platform::open_url(&url)
        {
            *error = Some(err.to_string());
        }
        let (studio, help) = match state.platform.as_str() {
            "facebook" => (
                "https://www.facebook.com/live/producer",
                "https://www.facebookblueprint.com/student/page/239235-graphics-in-live-producer",
            ),
            "youtube" => (
                "https://studio.youtube.com",
                "https://support.google.com/youtube/answer/2907883?hl=vi",
            ),
            _ => (
                "https://www.tiktok.com/studio/live",
                "https://inapp.tiktokv.com/falcon/webcast_mt/page/obs_intro/index.html",
            ),
        };
        ui.hyperlink_to("Mở trang quản lý LIVE", studio);
        ui.hyperlink_to("Hướng dẫn nền tảng", help);
    });
}

fn clip(path: &str, saved: Option<&str>) -> Clip {
    let path = path.trim();
    if saved.unwrap_or_default() == path {
        Clip::Keep
    } else if path.is_empty() {
        Clip::Clear
    } else {
        Clip::Set(path.into())
    }
}

fn edit(ui: &mut egui::Ui, text: &mut String, hint: &str, rows: usize) {
    let input = if rows == 1 {
        egui::TextEdit::singleline(text)
    } else {
        egui::TextEdit::multiline(text).desired_rows(rows)
    };
    ui.add(input.hint_text(hint).desired_width(f32::INFINITY));
}

fn clip_picker(ui: &mut egui::Ui, clip: &mut String, error: &mut Option<String>) {
    ui.horizontal_wrapped(|ui| {
        ui.add(egui::TextEdit::singleline(clip).hint_text("Đường dẫn clip dựng sẵn"));
        if ui.button("Chọn clip").clicked() {
            match platform::pick_movie_files() {
                Ok(files) => {
                    if let Some(path) = files.first() {
                        *clip = path.display().to_string();
                    }
                }
                Err(err) => *error = Some(err.to_string()),
            }
        }
        if !clip.trim().is_empty()
            && ui.button("Xem clip").clicked()
            && let Err(err) = platform::open_media_file(&PathBuf::from(clip.trim()))
        {
            *error = Some(err.to_string());
        }
    });
}
