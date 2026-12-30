use super::ai_settings::select;
use super::{Instant, NativeApp, egui};
use crate::backend::{TtsAction, TtsCommand, VoiceListOwner};
use std::collections::HashSet;
use std::path::PathBuf;
use supermooo_ai::tts::voices::VoiceInfo;
use supermooo_workflows::talkshow::{self, ScriptRequest, TalkshowRequest};

#[derive(Default)]
pub(super) struct TalkshowState {
    request: TalkshowRequest,
    script_request: ScriptRequest,
    script_models: Vec<String>,
    attempted: bool,
    revision: u64,
    loading: bool,
    voices: Vec<VoiceInfo>,
    family: String,
    filters: [String; 12],
    lesson_channels: Vec<(String, String)>,
    lessons_info: String,
    projects: Vec<(String, String)>,
    project_folder: String,
    pending: Option<String>,
    preview: bool,
    output: Option<PathBuf>,
    warnings: Vec<String>,
    batch_folder: String,
    batch_preparing: Option<String>,
    batch_jobs: HashSet<String>,
    early_finished: HashSet<String>,
}
impl NativeApp {
    pub(super) fn talkshow_batch_received(
        &mut self,
        id: &str,
        result: Result<Vec<String>, String>,
    ) {
        if self.talkshow.batch_preparing.as_deref() != Some(id) {
            return;
        }
        self.talkshow.batch_preparing = None;
        match result {
            Ok(ids) => {
                self.talkshow.batch_jobs = ids
                    .into_iter()
                    .filter(|id| !self.talkshow.early_finished.contains(id))
                    .collect();
            }
            Err(error) => self.report_error(error),
        }
        self.talkshow.early_finished.clear();
    }
    fn talkshow_load_voices(&mut self) {
        self.talkshow.revision += 1;
        let result = self.backend.load_tts_voices(
            &self.runtime,
            VoiceListOwner::Talkshow,
            self.talkshow.revision,
            (!self.talkshow.family.is_empty()).then(|| self.talkshow.family.clone()),
            self.talkshow.request.language.clone(),
            self.events.clone(),
        );
        match result {
            Ok(_) => self.talkshow.loading = true,
            Err(error) => self.report_error(error.to_string()),
        }
    }
    pub(super) fn talkshow_voices_received(
        &mut self,
        revision: u64,
        result: Result<Vec<VoiceInfo>, String>,
    ) {
        if revision != self.talkshow.revision {
            return;
        }
        self.talkshow.loading = false;
        match result {
            Ok(voices) => self.talkshow.voices = voices,
            Err(error) => self.report_error(error),
        }
    }
    pub(super) fn talkshow_finished(
        &mut self,
        id: &str,
        result: &Result<serde_json::Value, String>,
    ) {
        let batch = self.talkshow.batch_jobs.remove(id);
        if self.talkshow.batch_preparing.is_some() {
            self.talkshow.early_finished.insert(id.into());
        }
        if self.talkshow.pending.as_deref() != Some(id) && !batch {
            return;
        }
        self.talkshow.pending = None;
        if let Ok(value) = result {
            if let Some(channels) = value
                .get("lessonChannels")
                .and_then(serde_json::Value::as_array)
            {
                self.talkshow.lesson_channels = channels
                    .iter()
                    .filter_map(|c| {
                        Some((
                            c.get("id")?.as_str()?.into(),
                            format!(
                                "{} · {}",
                                c.get("platform")?.as_str()?,
                                c.get("title")?.as_str()?
                            ),
                        ))
                    })
                    .collect();
                self.talkshow.lessons_info =
                    match value.get("lessonPrompt").filter(|p| !p.is_null()) {
                        Some(prompt)
                            if prompt.get("count").and_then(serde_json::Value::as_u64)
                                == Some(0) =>
                        {
                            "Chưa có bài học đã duyệt cho lựa chọn này.".into()
                        }
                        Some(prompt) => format!(
                            "Đang áp dụng {} bài học của kênh {}.",
                            prompt
                                .get("count")
                                .and_then(serde_json::Value::as_u64)
                                .unwrap_or(0),
                            prompt
                                .get("channels")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("")
                        ),
                        None => "Không áp dụng bài học từ kênh.".into(),
                    };
            }
            if let Some(projects) = value
                .get("talkshowProjects")
                .and_then(serde_json::Value::as_array)
            {
                self.talkshow.projects = projects
                    .iter()
                    .filter_map(|p| {
                        Some((
                            p.get("folder")?.as_str()?.into(),
                            p.get("name")?.as_str()?.into(),
                        ))
                    })
                    .collect();
                if self.talkshow.project_folder.is_empty()
                    && let Some(first) = self.talkshow.projects.first()
                {
                    self.talkshow.project_folder = first.0.clone();
                }
            }
            if let Some(request) = value.get("talkshowRequest") {
                match serde_json::from_value::<TalkshowRequest>(request.clone()) {
                    Ok(mut request) => {
                        request.script = talkshow::format_script(&request.turns);
                        let metadata = serde_json::Value::Object(request.project_metadata.clone());
                        if let Some(topic) = supermooo_data::settings::field(&metadata, "Topic")
                            .and_then(serde_json::Value::as_str)
                        {
                            self.talkshow.script_request.topic = topic.into();
                        }
                        if let Some(prompt) = supermooo_data::settings::field(&metadata, "Prompt")
                            .and_then(serde_json::Value::as_str)
                        {
                            self.talkshow.script_request.prompt = prompt.into();
                        }
                        self.talkshow.request = request;
                        self.talkshow.output = None;
                        self.talkshow.warnings.clear();
                        self.talkshow_load_voices();
                    }
                    Err(error) => {
                        self.report_error(format!("Không đọc được dự án Talkshow: {error}"))
                    }
                }
            }
            if let Some(script) = value
                .get("talkshowScript")
                .and_then(serde_json::Value::as_str)
            {
                self.talkshow.request.script = script.into();
                self.talkshow.request.turns.clear();
            }
            if let Some(models) = value
                .get("talkshowModels")
                .and_then(serde_json::Value::as_array)
            {
                self.talkshow.script_models = models
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect();
            }
            if self.talkshow.preview && !batch {
                if let Some(path) = value.get("previewPath").and_then(serde_json::Value::as_str)
                    && let Err(error) =
                        supermooo_core::platform::open_media_file(std::path::Path::new(path))
                {
                    self.report_error(error.to_string());
                }
            } else {
                if let Some(path) = value.get("path").and_then(serde_json::Value::as_str) {
                    self.talkshow.output = Some(PathBuf::from(path));
                }
                self.talkshow.warnings = value
                    .get("warnings")
                    .and_then(serde_json::Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
            }
        }
    }
    pub(super) fn talkshow_panel(&mut self, ui: &mut egui::Ui) {
        if !self.talkshow.attempted {
            self.talkshow.attempted = true;
            self.talkshow_load_voices();
        }
        ui.heading("Video YouTube & Talkshow");
        ui.label(
            "Talkshow: kịch bản MC / khách, hai giọng, sân khấu màn xanh, nhạc nền và phụ đề.",
        );
        let busy = self.talkshow.pending.is_some()
            || self.talkshow.batch_preparing.is_some()
            || !self.talkshow.batch_jobs.is_empty();
        let mut reload = false;
        let mut start = false;
        let mut preview = false;
        let mut browse = false;
        let mut batch = false;
        let mut ai_action = None;
        ui.add_enabled_ui(!busy,|ui|{
            ui.horizontal(|ui|{
                if ui.button("Tải dự án Talkshow").clicked(){ai_action=Some(TtsAction::TalkshowProjects);}
                if ui.add_enabled(!self.talkshow.project_folder.is_empty(),egui::Button::new("Mở dự án đã chọn")).clicked(){ai_action=Some(TtsAction::TalkshowOpen);}
            });
            if !self.talkshow.projects.is_empty(){let choices=self.talkshow.projects.iter().map(|p|(p.0.as_str(),p.1.as_str())).collect::<Vec<_>>();select(ui,"talkshow-project",&mut self.talkshow.project_folder,&choices,&mut self.talkshow.filters[10]);}
            ui.collapsing("AI viết kịch bản",|ui|{
                let script=&mut self.talkshow.script_request;
                if ui.checkbox(&mut script.apply_lessons,"Áp dụng bài học từ kênh").changed(){ai_action=Some(TtsAction::TalkshowLessons);}
                if script.apply_lessons {
                    let mut choices=vec![("","Tất cả kênh")];choices.extend(self.talkshow.lesson_channels.iter().map(|c|(c.0.as_str(),c.1.as_str())));
                    let mut channel=script.lesson_destination_id.clone().unwrap_or_default();
                    if select(ui,"talkshow-lesson-channel",&mut channel,&choices,&mut self.talkshow.filters[11]){script.lesson_destination_id=(!channel.is_empty()).then_some(channel);ai_action=Some(TtsAction::TalkshowLessons);}
                    if ui.button("Tải bài học đã duyệt").clicked(){ai_action=Some(TtsAction::TalkshowLessons);}
                }
                if !self.talkshow.lessons_info.is_empty(){ui.small(&self.talkshow.lessons_info);}
                ui.label("Chủ đề");select(ui,"talkshow-topic",&mut script.topic,talkshow::TOPICS,&mut self.talkshow.filters[7]);
                ui.label("Yêu cầu của bạn");ui.add(egui::TextEdit::multiline(&mut script.prompt).desired_rows(3).desired_width(f32::INFINITY));
                ui.add(egui::Slider::new(&mut script.minutes,1..=90).text("Thời lượng (phút)"));
                let mut provider=script.provider.clone().unwrap_or_default();
                let mut providers=vec![("","Theo Cài đặt")];providers.extend(supermooo_ai::llm::SPECS.iter().map(|p|(p.id,p.name)));
                ui.label("Nhà cung cấp AI");if select(ui,"talkshow-ai-provider",&mut provider,&providers,&mut self.talkshow.filters[8]){script.provider=(!provider.is_empty()).then_some(provider);script.model=None;self.talkshow.script_models.clear();}
                ui.label("Model AI (trống = theo cấu hình)");
                let mut model=script.model.clone().unwrap_or_default();ui.text_edit_singleline(&mut model);
                let models=self.talkshow.script_models.iter().map(|s|(s.as_str(),s.as_str())).collect::<Vec<_>>();
                if !models.is_empty(){select(ui,"talkshow-ai-model",&mut model,&models,&mut self.talkshow.filters[9]);}
                script.model=(!model.trim().is_empty()).then(||model.trim().into());
                ui.horizontal(|ui|{
                    if ui.button("Tải danh sách model AI").clicked(){ai_action=Some(TtsAction::TalkshowModels);}
                    if ui.button("AI viết kịch bản").clicked(){ai_action=Some(TtsAction::TalkshowScript);}
                });
                ui.small("AI viết theo từng phần tối đa 3 phút và nối ngữ cảnh. Kết quả thay nội dung ô kịch bản; hãy lưu nội dung đang sửa trước khi tạo.");
            });
            ui.label("Tên chương trình");ui.text_edit_singleline(&mut self.talkshow.request.title);
            ui.horizontal(|ui|{
                if ui.button("Nạp kịch bản mẫu").clicked(){self.talkshow.request.script="MC: Xin chào, hôm nay bạn muốn chia sẻ điều gì?\n\nKHÁCH: Tôi muốn kể về niềm vui khi dành thời gian bên gia đình.\n\nMC: Cảm ơn bạn đã chia sẻ câu chuyện của mình.".into();self.talkshow.request.turns.clear();}
                browse=ui.button("Nạp kịch bản TXT…").clicked();
            });
            ui.label("Mỗi lượt bắt đầu bằng MC: hoặc KHÁCH:. Dòng xuống hàng tiếp tục lượt trước.");
            if ui.add(egui::TextEdit::multiline(&mut self.talkshow.request.script).desired_rows(10).desired_width(f32::INFINITY)).changed(){self.talkshow.request.turns.clear();}
            if !self.talkshow.request.turns.is_empty(){ui.small("Đang giữ khoảng nghỉ từng lượt của dự án. Sửa lời thoại hoặc thanh nghỉ sẽ áp dụng khoảng nghỉ chung.");}
            match talkshow::parse(&self.talkshow.request.script,f64::from(self.talkshow.request.pause_ms)/1000.0){Ok(turns)=>{ui.label(format!("{} lượt thoại",turns.len()));},Err(error)=>{ui.label(error.to_string());}}
            let mut language=self.talkshow.request.language.clone().unwrap_or_else(||"auto".into());
            ui.label("Ngôn ngữ đọc");
            if select(ui,"talkshow-language",&mut language,supermooo_core::languages::ALL,&mut self.talkshow.filters[0]){self.talkshow.request.language=(language!="auto").then_some(language);reload=true;}
            ui.label("Danh sách giọng");
            reload|=select(ui,"talkshow-provider",&mut self.talkshow.family,&[("","Tất cả giọng local"),("elevenlabs","ElevenLabs"),("openai","OpenAI"),("gemini","Gemini"),("google","Google Cloud")],&mut self.talkshow.filters[1]);
            reload|=ui.add_enabled(!self.talkshow.loading,egui::Button::new("Tải danh sách giọng")).clicked();
            let choices=self.talkshow.voices.iter().map(|v|(v.id.as_str(),v.name.as_str())).collect::<Vec<_>>();
            ui.label("Giọng MC");select(ui,"talkshow-host",&mut self.talkshow.request.voice_a,&choices,&mut self.talkshow.filters[2]);
            ui.add(egui::Slider::new(&mut self.talkshow.request.speed_a,0.7..=1.4).text("Tốc độ MC"));
            ui.label("Giọng khách");select(ui,"talkshow-guest",&mut self.talkshow.request.voice_b,&choices,&mut self.talkshow.filters[3]);
            ui.add(egui::Slider::new(&mut self.talkshow.request.speed_b,0.7..=1.4).text("Tốc độ khách"));
            if ui.add(egui::Slider::new(&mut self.talkshow.request.pause_ms,0..=3000).text("Nghỉ giữa lượt (ms)")).changed(){self.talkshow.request.turns.clear();}
            path_field(ui,"Ảnh sân khấu (trống = ảnh mẫu)",&mut self.talkshow.request.stage_path);
            path_field(ui,"Phông cảnh ảnh/video (trống = phông mẫu)",&mut self.talkshow.request.scenery_path);
            let mut music=self.talkshow.request.music_path.clone().unwrap_or_default();path_field(ui,"Nhạc nền (tuỳ chọn)",&mut music);self.talkshow.request.music_path=(!music.as_os_str().is_empty()).then_some(music);
            ui.add(egui::Slider::new(&mut self.talkshow.request.music_volume,0.0..=0.5).text("Âm lượng nhạc nền"));
            ui.add(egui::Slider::new(&mut self.talkshow.request.height,720..=1080).text("Độ cao sân khấu"));
            ui.horizontal(|ui|{ui.checkbox(&mut self.talkshow.request.captions,"Phụ đề");ui.checkbox(&mut self.talkshow.request.screen_key,"Key màn xanh");});
            let export=self.talkshow.request.export.get_or_insert_with(Default::default);
            ui.label("Xuất cho");select(ui,"talkshow-target",&mut export.target,supermooo_media::export::TARGETS,&mut self.talkshow.filters[4]);
            ui.label("Chất lượng");select(ui,"talkshow-quality",&mut export.quality,&[("draft","Nháp (720p, nhanh)"),("standard","Chuẩn (1080p)"),("high","Cao (1080p)"),("4k","4K (YouTube ngang)")],&mut self.talkshow.filters[5]);
            ui.label("Khớp khung");select(ui,"talkshow-fit",&mut export.fit,&[("blur","Nền mờ"),("crop","Cắt giữa"),("pad","Viền đen")],&mut self.talkshow.filters[6]);
            path_field(ui,"File MP4 xuất (tên mới)",&mut self.talkshow.request.output_path);
            ui.horizontal(|ui|{preview=ui.button("Xem trước sân khấu").clicked();start=ui.button("Dựng talkshow").clicked();});
            ui.label("Thư mục dựng hàng loạt (trống = thư mục Talkshow)");ui.text_edit_singleline(&mut self.talkshow.batch_folder);
            batch=ui.button("Dựng hàng loạt…").clicked();
        });
        if self.talkshow.batch_preparing.is_some() || !self.talkshow.batch_jobs.is_empty() {
            ui.label(format!(
                "Còn {} tác vụ Talkshow trong batch.",
                self.talkshow.batch_jobs.len()
            ));
            if ui.button("Huỷ batch Talkshow").clicked() {
                if let Some(id) = &self.talkshow.batch_preparing {
                    self.backend.cancel(id);
                }
                for id in &self.talkshow.batch_jobs {
                    self.backend.cancel(id);
                }
            }
        }
        if batch {
            match supermooo_core::platform::pick_script_files() {
                Ok(files) if !files.is_empty() => {
                    let folder = self.talkshow.batch_folder.trim();
                    match self.backend.submit_talkshow_batch(
                        &self.runtime,
                        crate::backend::TalkshowBatchRequest {
                            files,
                            template: self.talkshow.request.clone(),
                            output_folder: (!folder.is_empty()).then(|| PathBuf::from(folder)),
                        },
                        self.events.clone(),
                    ) {
                        Ok(id) => {
                            self.talkshow.batch_preparing = Some(id);
                            self.talkshow.early_finished.clear();
                        }
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
                Ok(_) => {}
                Err(error) => self.report_error(error.to_string()),
            }
        }
        if reload {
            self.talkshow_load_voices();
        }
        if let Some(action) = ai_action {
            let mut request = self.talkshow.script_request.clone();
            request.language = self
                .talkshow
                .request
                .language
                .clone()
                .unwrap_or_else(|| "vi".into());
            match self.backend.submit_tts(
                &self.runtime,
                TtsCommand {
                    action,
                    talkshow_script: Some(request),
                    source_path: matches!(action, TtsAction::TalkshowOpen)
                        .then(|| PathBuf::from(&self.talkshow.project_folder)),
                    ..Default::default()
                },
                "S03",
                self.events.clone(),
            ) {
                Ok(id) => {
                    self.active_job = Some(id.clone());
                    self.talkshow.pending = Some(id);
                    self.talkshow.preview = false;
                    self.toast = Some(("Đã xếp hàng yêu cầu AI Talkshow.".into(), Instant::now()));
                }
                Err(error) => self.report_error(error.to_string()),
            }
        }
        if browse {
            match supermooo_core::platform::pick_script_files() {
                Ok(paths) if paths.len() == 1 => {
                    match supermooo_workflows::subtitles::read_text(&paths[0]) {
                        Ok(text) => {
                            self.talkshow.request.script = text;
                            self.talkshow.request.turns.clear();
                        }
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
                Ok(paths) if paths.len() > 1 => {
                    self.report_error("Chọn một kịch bản TXT cho bản dựng này.".into())
                }
                Ok(_) => {}
                Err(error) => self.report_error(error.to_string()),
            }
        }
        if start || preview {
            let mut request = self.talkshow.request.clone();
            if !request.turns.is_empty() {
                request.script.clear();
            }
            for (name, value) in [
                ("topic", self.talkshow.script_request.topic.clone()),
                ("prompt", self.talkshow.script_request.prompt.clone()),
            ] {
                let key = request
                    .project_metadata
                    .keys()
                    .find(|key| key.eq_ignore_ascii_case(name))
                    .cloned()
                    .unwrap_or_else(|| name.into());
                request.project_metadata.insert(key, value.into());
            }
            let checked = if preview {
                Ok(())
            } else {
                talkshow::validate(&request).map(|_| ())
            };
            match checked.and_then(|()| {
                self.backend.submit_tts(
                    &self.runtime,
                    TtsCommand {
                        action: if preview {
                            TtsAction::TalkshowPreview
                        } else {
                            TtsAction::Talkshow
                        },
                        title: Some(format!("Talkshow: {}", request.title)),
                        talkshow_request: Some(request),
                        ..Default::default()
                    },
                    "S03",
                    self.events.clone(),
                )
            }) {
                Ok(id) => {
                    self.active_job = Some(id.clone());
                    self.talkshow.pending = Some(id);
                    self.talkshow.preview = preview;
                    self.toast = Some(("Đã xếp hàng Talkshow.".into(), Instant::now()));
                }
                Err(error) => self.report_error(error.to_string()),
            }
        }
        for warning in &self.talkshow.warnings {
            ui.colored_label(egui::Color32::YELLOW, warning);
        }
        if let Some(path) = self.talkshow.output.clone() {
            ui.label(path.display().to_string());
            if ui.button("Mở video").clicked()
                && let Err(error) = supermooo_core::platform::open_media_file(&path)
            {
                self.report_error(error.to_string());
            }
        }
        self.jobs(ui, Some("screen:S03"));
    }
}
fn path_field(ui: &mut egui::Ui, label: &str, path: &mut PathBuf) {
    ui.label(label);
    let mut value = path.to_string_lossy().into_owned();
    if ui.text_edit_singleline(&mut value).changed() {
        *path = PathBuf::from(value.trim().trim_matches('"'));
    }
}
