use super::{Instant, NativeApp, egui};
use crate::backend::{AvatarCommand, AvatarVideo, VoiceListOwner};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf};
use supermooo_ai::tts::voices::VoiceInfo;
use supermooo_core::platform;
use supermooo_data::avatars::Avatar;
use supermooo_workflows::avatar::{AUDIO_EXTENSIONS, VIDEO_EXTENSIONS};

#[derive(Default)]
pub(super) struct State {
    rows: Vec<Avatar>,
    loaded: bool,
    list_job: Option<String>,
    first_selection: bool,
    dirty: bool,
    ready: bool,
    runtime: String,
    id: String,
    avatar_filter: String,
    voice: String,
    voice_filter: String,
    voices: Vec<VoiceInfo>,
    voices_requested: bool,
    script: String,
    product: String,
    facts: String,
    split: bool,
    audio_mode: bool,
    audio: Vec<PathBuf>,
    audio_info: HashMap<PathBuf, f64>,
    speed: Option<f64>,
    face_seconds: Option<u32>,
    remove: Option<String>,
    batch: Vec<AvatarVideo>,
    estimate: Option<(String, f64, String)>,
    output: Option<PathBuf>,
    setup_status: Option<String>,
    setup_confirm: bool,
    setup_python: String,
    setup_job: Option<String>,
}

impl NativeApp {
    fn avatar_submit(&mut self, command: AvatarCommand) {
        let listing = matches!(command, AvatarCommand::List);
        let setup = matches!(
            command,
            AvatarCommand::Install { .. } | AvatarCommand::ImportAiLive { .. }
        );
        match self
            .backend
            .submit_avatar(&self.runtime, command, self.events.clone())
        {
            Ok(id) if listing => self.avatar.list_job = Some(id),
            Ok(id) if setup => self.avatar.setup_job = Some(id),
            Ok(_) => {}
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn avatar_voices(&mut self, result: Result<Vec<VoiceInfo>, String>) {
        match result {
            Ok(voices) => self.avatar.voices = voices,
            Err(error) => self.report_error(error),
        }
    }

    pub(super) fn avatar_finished(&mut self, id: &str, result: &Result<Value, String>) {
        let listing = self.avatar.list_job.as_deref() == Some(id);
        if listing {
            self.avatar.list_job = None;
        }
        if self.avatar.setup_job.as_deref() == Some(id) {
            self.avatar.setup_job = None;
            self.avatar.setup_status = Some(self.backend.avatar_runtime_status());
            self.avatar.dirty = true;
        }
        let Ok(value) = result else {
            if self
                .snapshot
                .jobs
                .iter()
                .any(|job| job.id == id && job.job_type == "rust.avatar")
            {
                self.avatar.dirty = true;
            }
            return;
        };
        let state = &mut self.avatar;
        if let Some(message) = value["avatarSetup"].as_str() {
            state.setup_status = Some(self.backend.avatar_runtime_status());
            state.dirty = true;
            self.toast = Some((message.into(), Instant::now()));
        } else if listing {
            match serde_json::from_value::<Vec<Avatar>>(value["avatars"].clone()) {
                Ok(rows) => state.rows = rows,
                Err(error) => {
                    self.report_error(error.to_string());
                    return;
                }
            }
            state.ready = value["ready"].as_bool().unwrap_or_default();
            state.runtime = value["runtime"].as_str().unwrap_or_default().into();
            if !state.first_selection {
                state.id = value["avatarId"].as_str().unwrap_or_default().into();
                state.voice = value["voiceId"].as_str().unwrap_or_default().into();
                state.first_selection = true;
            }
            if !state.rows.iter().any(|row| row.id == state.id) {
                state.id = state
                    .rows
                    .first()
                    .map(|row| row.id.clone())
                    .unwrap_or_default();
            }
            if value["avatarId"].as_str().unwrap_or_default() != state.id
                && let Err(error) = self.backend.save_screen_preferences(
                    &self.runtime,
                    "lipsync",
                    json!({"AvatarId": state.id, "VoiceId": state.voice}),
                    self.events.clone(),
                )
            {
                self.report_error(error.to_string());
            }
        } else if value.get("preparedAvatar").is_some()
            || value.get("avatarRemoved").is_some()
            || value.get("avatarAdded").is_some()
        {
            if let Some(new_id) = value["avatarAdded"]["id"].as_str() {
                state.id = new_id.into();
                self.toast = Some(("Đã thêm avatar.".into(), Instant::now()));
            }
            state.dirty = true;
            state.estimate = None;
        } else if let Some(text) = value["avatarScript"].as_str() {
            state.script = text.into();
            self.toast = Some((
                "Đã tạo gợi ý lời thoại. Hãy đọc lại trước khi dùng.".into(),
                Instant::now(),
            ));
        } else if let Some(path) = value["avatarVideo"].as_str() {
            state.output = Some(path.into());
            state.estimate = None;
            self.toast = Some(("Đã dựng video avatar.".into(), Instant::now()));
        } else if let (Some(path), Some(seconds)) = (
            value["avatarAudio"].as_str(),
            value["audioSeconds"].as_f64(),
        ) {
            state.audio_info.insert(path.into(), seconds);
        }
    }

    pub(super) fn avatar_panel(&mut self, ui: &mut egui::Ui) {
        if self.avatar.list_job.is_none() && (!self.avatar.loaded || self.avatar.dirty) {
            self.avatar.loaded = true;
            self.avatar.dirty = false;
            self.avatar_submit(AvatarCommand::List);
        }
        if !self.avatar.voices_requested {
            self.avatar.voices_requested = true;
            if let Err(error) = self.backend.load_tts_voices(
                &self.runtime,
                VoiceListOwner::Avatar,
                1,
                None,
                Some("vi".into()),
                self.events.clone(),
            ) {
                self.report_error(error.to_string());
            }
        }

        let mut error = None;
        let mut commands = Vec::new();
        let state = &mut self.avatar;
        let initial = (state.id.clone(), state.voice.clone());
        if state.voice.is_empty()
            && let Some(voice) = state.voices.first()
        {
            state.voice = voice.id.clone();
        }
        let drops: Vec<_> = ui.ctx().input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect()
        });
        let mut audio = Vec::new();
        for path in drops {
            let ext = path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if VIDEO_EXTENSIONS.contains(&ext.as_str()) {
                commands.push(AvatarCommand::Add { path, name: None });
            } else if AUDIO_EXTENSIONS.contains(&ext.as_str()) {
                audio.push(path);
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(&state.runtime);
            if ui
                .add_enabled(state.list_job.is_none(), egui::Button::new("Làm mới"))
                .clicked()
            {
                commands.push(AvatarCommand::List);
                state.voices_requested = false;
            }
            if ui.button("Thêm video").clicked() {
                match platform::pick_movie_files() {
                    Ok(paths) => commands.extend(
                        paths
                            .into_iter()
                            .map(|path| AvatarCommand::Add { path, name: None }),
                    ),
                    Err(err) => error = Some(err.to_string()),
                }
            }
        });
        ui.separator();
        let choices: Vec<_> = state
            .rows
            .iter()
            .map(|avatar| (avatar.id.as_str(), avatar.name.as_str()))
            .collect();
        super::ai_settings::select(
            ui,
            "avatar-library",
            &mut state.id,
            &choices,
            &mut state.avatar_filter,
        );
        let selected = state.rows.iter().find(|row| row.id == state.id);
        if let Some(row) = selected {
            ui.horizontal_wrapped(|ui| {
                ui.label(match row.face_status.as_str() {
                    "ready" => format!("Đã dò mặt cho {} giây lời thoại", row.face_seconds),
                    "failed" => "Dò mặt thất bại".into(),
                    _ => "Chưa dò mặt".into(),
                });
                let seconds = state.face_seconds.get_or_insert(10);
                egui::ComboBox::from_id_salt("face-duration")
                    .selected_text(format!("{seconds} giây"))
                    .show_ui(ui, |ui| {
                        for choice in [5, 10, 20, 40] {
                            ui.selectable_value(seconds, choice, format!("{choice} giây"));
                        }
                    });
                if ui
                    .add_enabled(state.ready, egui::Button::new("Dò mặt trước"))
                    .clicked()
                {
                    commands.push(AvatarCommand::Prepare {
                        id: row.id.clone(),
                        seconds: *seconds,
                    });
                }
                if ui.button("Xoá avatar").clicked() {
                    state.remove = Some(row.id.clone());
                }
            });
        }

        ui.separator();
        ui.horizontal(|ui| {
            ui.selectable_value(&mut state.audio_mode, false, "Đọc lời thoại bằng TTS");
            ui.selectable_value(&mut state.audio_mode, true, "Dùng file audio");
        });
        if state.audio_mode {
            if ui.button("Chọn audio").clicked() {
                match platform::pick_avatar_audio() {
                    Ok(files) => audio.extend(files),
                    Err(err) => error = Some(err.to_string()),
                }
            }
        } else {
            ui.add(
                egui::TextEdit::multiline(&mut state.script)
                    .hint_text("Lời thoại")
                    .desired_rows(6)
                    .desired_width(f32::INFINITY),
            );
            ui.checkbox(
                &mut state.split,
                "Mỗi đoạn cách nhau một dòng trống là một video",
            );
            let voices: Vec<_> = state
                .voices
                .iter()
                .map(|voice| (voice.id.as_str(), voice.name.as_str()))
                .collect();
            super::ai_settings::select(
                ui,
                "avatar-voice",
                &mut state.voice,
                &voices,
                &mut state.voice_filter,
            );
            ui.add(egui::Slider::new(state.speed.get_or_insert(1.0), 0.5..=2.0).text("Tốc độ đọc"));
            ui.collapsing("Gợi ý lời thoại bán hàng", |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.product)
                        .hint_text("Tên sản phẩm")
                        .desired_width(f32::INFINITY),
                );
                ui.add(
                    egui::TextEdit::multiline(&mut state.facts)
                        .hint_text("Thông tin sản phẩm đã xác thực")
                        .desired_width(f32::INFINITY),
                );
                if ui
                    .add_enabled(
                        !state.product.trim().is_empty() && !state.facts.trim().is_empty(),
                        egui::Button::new("Gợi ý lời thoại"),
                    )
                    .clicked()
                {
                    commands.push(AvatarCommand::Suggest {
                        product: state.product.clone(),
                        facts: state.facts.clone(),
                    });
                }
            });
        }
        if !audio.is_empty() {
            state.audio_mode = true;
            audio.sort();
            audio.dedup();
            state.audio = audio;
            state.audio_info.clear();
            commands.extend(
                state
                    .audio
                    .iter()
                    .map(|path| AvatarCommand::AudioInfo { path: path.clone() }),
            );
        }
        if state.audio_mode {
            for path in &state.audio {
                ui.label(path.display().to_string());
            }
        }
        let speed = state.speed.unwrap_or(1.0);
        let seconds = if state.audio_mode {
            state
                .audio
                .iter()
                .filter_map(|path| state.audio_info.get(path).copied())
                .fold(0.0_f64, f64::max)
        } else {
            state.script.trim().encode_utf16().count() as f64 / 14.0 / speed
        };
        if let Some(row) = selected
            && seconds > 0.0
        {
            if state
                .estimate
                .as_ref()
                .is_none_or(|(id, prior, _)| id != &row.id || (seconds - prior).abs() > 0.001)
            {
                let label = self.backend.estimate_avatar(&row.normalized_path, seconds).map_or_else(|err| err.to_string(), |(eta, detect)| {
                    let face = if detect { " · gồm dò mặt lần đầu" } else { "" };
                    format!("Lời thoại ~{seconds:.0} giây · ước tính ~{:.0} phút trên CPU{face}", (eta / 60.0).round().max(1.0))
                });
                state.estimate = Some((row.id.clone(), seconds, label));
            }
            if let Some((_, _, label)) = &state.estimate {
                ui.label(label);
            }
        }
        let has_audio = if state.audio_mode {
            !state.audio.is_empty()
                && state
                    .audio
                    .iter()
                    .all(|path| state.audio_info.contains_key(path))
        } else {
            !state.script.trim().is_empty() && !state.voice.is_empty()
        };
        if ui
            .add_enabled(
                state.ready && selected.is_some() && has_audio,
                egui::Button::new("Tạo video"),
            )
            .clicked()
        {
            let request = AvatarVideo {
                id: state.id.clone(),
                voice_id: state.voice.clone(),
                speed,
                ..Default::default()
            };
            let mut requests = if state.audio_mode {
                state
                    .audio
                    .iter()
                    .map(|path| AvatarVideo {
                        audio_path: Some(path.clone()),
                        ..request.clone()
                    })
                    .collect::<Vec<_>>()
            } else {
                let paragraphs = if state.split {
                    split_paragraphs(&state.script)
                } else {
                    vec![state.script.trim().to_owned()]
                };
                paragraphs
                    .into_iter()
                    .map(|text| AvatarVideo {
                        text,
                        ..request.clone()
                    })
                    .collect()
            };
            if requests.iter().any(|request| {
                request.text.encode_utf16().count() > 2500
                    || request.text.encode_utf16().count() as f64 / 14.0 / speed > 180.0
            }) {
                error = Some("Có đoạn lời thoại quá 2500 ký tự hoặc dài hơn 3 phút. Hãy tách thành các đoạn ngắn hơn.".into());
            } else if let [request] = requests.as_mut_slice() {
                commands.push(AvatarCommand::Render {
                    video: Box::new(std::mem::take(request)),
                });
            } else if let Some(row) = selected {
                for (index, request) in requests.iter_mut().enumerate() {
                    request.name = Some(format!("{}_{:02}", row.name, index + 1));
                }
                state.batch = requests;
            }
        }
        if !state.batch.is_empty() {
            egui::Modal::new(egui::Id::new("avatar-batch")).show(ui.ctx(), |ui| {
                ui.label(format!(
                    "Xếp {} video avatar? Mỗi video chạy lần lượt trên CPU.",
                    state.batch.len()
                ));
                ui.horizontal(|ui| {
                    if ui.button("Xếp tác vụ").clicked() {
                        commands.extend(state.batch.drain(..).map(|video| AvatarCommand::Render {
                            video: Box::new(video),
                        }));
                    }
                    if ui.button("Quay lại").clicked() {
                        state.batch.clear();
                    }
                });
            });
        }
        if let Some(output) = &state.output {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Xem video vừa dựng").clicked()
                    && let Err(err) = platform::open_media_file(output)
                {
                    error = Some(err.to_string());
                }
                if ui.button("Mở thư mục kết quả").clicked()
                    && let Err(err) = platform::reveal_file(output)
                {
                    error = Some(err.to_string());
                }
            });
        }
        if let Some(id) = state.remove.clone() {
            egui::Modal::new(egui::Id::new("avatar-delete")).show(ui.ctx(), |ui| {
                ui.label("Xoá video trong thư viện và toạ độ mặt đã dò?");
                ui.horizontal(|ui| {
                    if ui.button("Xoá avatar").clicked() {
                        commands.push(AvatarCommand::Remove { id });
                        state.remove = None;
                    }
                    if ui.button("Quay lại").clicked() {
                        state.remove = None;
                    }
                });
            });
        }
        if state.first_selection
            && initial != (state.id.clone(), state.voice.clone())
            && let Err(err) = self.backend.save_screen_preferences(
                &self.runtime,
                "lipsync",
                json!({"AvatarId": state.id, "VoiceId": state.voice}),
                self.events.clone(),
            )
        {
            error = Some(err.to_string());
        }
        if let Some(error) = error {
            self.report_error(error);
        }
        for command in commands {
            self.avatar_submit(command);
        }
        self.jobs(ui, Some("screen:S19"));
    }

    pub(super) fn avatar_setup_panel(&mut self, ui: &mut egui::Ui) {
        ui.collapsing("Avatar khớp môi", |ui| {
            let state = &mut self.avatar;
            if state.setup_status.is_none() {
                state.setup_status = Some(self.backend.avatar_runtime_status());
                match self.backend.settings.get("lipsync") {
                    Ok(value) => state.setup_python = supermooo_data::settings::field(&value, "Python310").and_then(Value::as_str).unwrap_or_default().into(),
                    Err(error) => self.events.send(super::Event::Error(error.to_string())),
                }
            }
            ui.label(state.setup_status.as_deref().unwrap_or_default());
            let mut command = None;
            ui.add_enabled_ui(state.setup_job.is_none(), |ui| {
                if ui.add(egui::TextEdit::singleline(&mut state.setup_python).hint_text("Python 3.10 · để trống để tự tìm").desired_width(f32::INFINITY)).changed()
                    && let Err(error) = self.backend.save_screen_preferences(&self.runtime, "lipsync", json!({"Python310": state.setup_python.trim()}), self.events.clone()) {
                    self.events.send(super::Event::Error(error.to_string()));
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Làm mới").clicked() { state.setup_status = Some(self.backend.avatar_runtime_status()); }
                    if ui.button("Cài MuseTalk").clicked() { state.setup_confirm = true; }
                    if ui.button("Nhập từ AILive").clicked() {
                        match platform::pick_folder("Chọn thư mục AILive đã cài MuseTalk") {
                            Ok(Some(folder)) => command = Some(AvatarCommand::ImportAiLive { folder }),
                            Ok(None) => {},
                            Err(error) => self.events.send(super::Event::Error(error.to_string())),
                        }
                    }
                });
            });
            if state.setup_confirm {
                egui::Modal::new(egui::Id::new("musetalk-setup")).show(ui.ctx(), |ui| {
                    ui.label("Cài hoặc sửa MuseTalk? App có thể tải khoảng 5,8 GB dữ liệu và tạo venv Python 3.10 riêng.");
                    ui.horizontal(|ui| {
                        if ui.button("Cài").clicked() {
                            let python = state.setup_python.trim();
                            command = Some(AvatarCommand::Install { python: (!python.is_empty()).then(|| python.into()) });
                            state.setup_confirm = false;
                        }
                        if ui.button("Quay lại").clicked() { state.setup_confirm = false; }
                    });
                });
            }
            if let Some(command) = command { self.avatar_submit(command); }
            self.jobs(ui, Some("screen:S16"));
        });
    }
}

fn split_paragraphs(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = Vec::new();
    for line in text.lines().chain(std::iter::once("")) {
        if line.trim().is_empty() {
            if !current.is_empty() {
                result.push(current.join("\n"));
                current.clear();
            }
        } else {
            current.push(line.trim());
        }
    }
    result
}
