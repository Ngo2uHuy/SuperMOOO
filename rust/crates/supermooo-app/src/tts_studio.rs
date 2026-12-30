use super::ai_settings::select;
use super::{Instant, NativeApp, egui};
use crate::backend::{TtsAction, TtsCommand};
use std::{collections::HashSet, path::PathBuf};
use supermooo_ai::tts::{native::TtsRequest, service::VoiceTone, voices::VoiceInfo};
use supermooo_core::{languages, platform};

pub(super) struct TtsStudioState {
    attempted: bool,
    loading: bool,
    load_id: Option<String>,
    revision: u64,
    voices: Vec<VoiceInfo>,
    family: String,
    language: String,
    voice: String,
    text: String,
    tone: VoiceTone,
    pending: Option<String>,
    auto_play: bool,
    output: Option<PathBuf>,
    playback: Option<PathBuf>,
    audio: supermooo_workflows::audio_process::AudioProcessRequest,
    speech_regions: Vec<supermooo_ai::audio::SpeechRegion>,
    speech_seconds: Option<f64>,
    regions_path: Option<PathBuf>,
    clone_name: String,
    clone_audio: String,
    clone_text: String,
    delete_clone: Option<String>,
    studio_speed: f64,
    studio_voice_pitch: f64,
    studio_pitch: f64,
    studio_format: String,
    studio_effect: String,
    history: Vec<supermooo_data::media_files::MediaFileRecord>,
    history_loading: bool,
    history_revision: u64,
    history_filter: String,
    warnings: Vec<String>,
    batch_preparing: Option<String>,
    batch_jobs: HashSet<String>,
    early_finished: HashSet<String>,
    rvc_input: String,
    rvc_model: String,
    rvc_index: String,
    rvc_pitch: i32,
    rvc_available: Option<bool>,
    rvc_reason: String,
    rvc_models: Vec<(String, String, String)>,
    preferences_saved: Option<serde_json::Value>,
}
impl Default for TtsStudioState {
    fn default() -> Self {
        Self {
            attempted: false,
            loading: false,
            load_id: None,
            revision: 0,
            voices: Vec::new(),
            family: "vieneu".into(),
            language: "vi".into(),
            voice: "cpp_vieneu_minh_quan_pro".into(),
            text: "Xin chào, đây là bản đọc thử của SuperMOOO.".into(),
            tone: VoiceTone::default(),
            pending: None,
            auto_play: false,
            output: None,
            playback: None,
            audio: Default::default(),
            speech_regions: Vec::new(),
            speech_seconds: None,
            regions_path: None,
            clone_name: String::new(),
            clone_audio: String::new(),
            clone_text: String::new(),
            delete_clone: None,
            studio_speed: 1.0,
            studio_voice_pitch: 0.0,
            studio_pitch: 0.0,
            studio_format: "wav".into(),
            studio_effect: "None".into(),
            history: Vec::new(),
            history_loading: false,
            history_revision: 0,
            history_filter: String::new(),
            warnings: Vec::new(),
            batch_preparing: None,
            batch_jobs: HashSet::new(),
            early_finished: HashSet::new(),
            rvc_input: String::new(),
            rvc_model: String::new(),
            rvc_index: String::new(),
            rvc_pitch: 0,
            rvc_available: None,
            rvc_reason: String::new(),
            rvc_models: Vec::new(),
            preferences_saved: None,
        }
    }
}
impl TtsStudioState {
    fn busy(&self) -> bool {
        self.pending.is_some() || self.batch_preparing.is_some() || !self.batch_jobs.is_empty()
    }
    fn script_request(
        &self,
        output_path: PathBuf,
    ) -> supermooo_workflows::tts_studio::StudioRequest {
        supermooo_workflows::tts_studio::StudioRequest {
            text: self.text.clone(),
            voice_id: self.voice.clone(),
            language: (self.language != "auto").then(|| self.language.clone()),
            speed: self.studio_speed,
            pitch_semitones: self.studio_voice_pitch,
            effect_id: Some(self.studio_effect.clone()),
            effect_pitch_semitones: self.studio_pitch,
            format: self.studio_format.clone(),
            output_path,
            protect_output: false,
        }
    }
    fn preferences(&self) -> serde_json::Value {
        let engine = if self.family.is_empty() {
            "Tất cả".to_owned()
        } else if supermooo_ai::tts::routing::NATIVES
            .iter()
            .any(|p| p.strip_prefix("native.") == Some(self.family.as_str()))
        {
            format!("native.{}", self.family)
        } else {
            self.family.clone()
        };
        serde_json::json!({
            "Saved":true,"Language":if self.language=="auto"{""}else{&self.language},"Engine":engine,"VoiceId":self.voice,
            "Speed":self.studio_speed,"Pitch":self.studio_voice_pitch,"Effect":self.studio_effect,
            "EffectPitch":self.studio_pitch,"Format":self.studio_format,"DenoiseMode":self.audio.denoise_mode,
            "DoDenoise":self.audio.denoise,"DoDetect":self.audio.detect_speech,"DoTrim":self.audio.trim_silence,
            "RvcPitch":self.rvc_pitch
        })
    }
    fn apply_preferences(&mut self, value: &serde_json::Value) -> bool {
        use supermooo_data::settings::field;
        if field(value, "Saved").and_then(serde_json::Value::as_bool) != Some(true) {
            return false;
        }
        let text = |key: &str| field(value, key).and_then(serde_json::Value::as_str);
        if let Some(language) = text("Language") {
            if language.is_empty() || language == "auto" {
                self.language = "auto".into();
            } else if languages::ALL.iter().any(|l| l.0 == language) {
                self.language = language.into();
            }
        }
        if let Some(engine) = text("Engine") {
            self.family = if engine == "Tất cả" {
                ""
            } else {
                engine.strip_prefix("native.").unwrap_or(engine)
            }
            .into();
        }
        if let Some(voice) = text("VoiceId").filter(|voice| !voice.is_empty()) {
            self.voice = voice.into();
        }
        for (key, target, min, max) in [
            ("Speed", &mut self.studio_speed, 0.5, 2.0),
            ("Pitch", &mut self.studio_voice_pitch, -12.0, 12.0),
            ("EffectPitch", &mut self.studio_pitch, -12.0, 12.0),
        ] {
            if let Some(number) = field(value, key).and_then(serde_json::Value::as_f64) {
                *target = number.clamp(min, max);
            }
        }
        if let Some(effect) = text("Effect") {
            self.studio_effect = effect.into();
        }
        if let Some(format) = text("Format").filter(|v| ["wav", "mp3", "flac"].contains(v)) {
            self.studio_format = format.into();
        }
        if let Some(mode) = text("DenoiseMode")
            .filter(|v| v.eq_ignore_ascii_case("ai") || v.eq_ignore_ascii_case("fast"))
        {
            self.audio.denoise_mode = mode.into();
        }
        for (key, target) in [
            ("DoDenoise", &mut self.audio.denoise),
            ("DoDetect", &mut self.audio.detect_speech),
            ("DoTrim", &mut self.audio.trim_silence),
        ] {
            if let Some(flag) = field(value, key).and_then(serde_json::Value::as_bool) {
                *target = flag;
            }
        }
        if let Some(pitch) = field(value, "RvcPitch").and_then(serde_json::Value::as_i64) {
            self.rvc_pitch = pitch.clamp(-24, 24) as i32;
        }
        true
    }
}
impl NativeApp {
    pub(super) fn tts_batch_received(&mut self, id: &str, result: Result<Vec<String>, String>) {
        if self.tts_studio.batch_preparing.as_deref() != Some(id) {
            return;
        }
        self.tts_studio.batch_preparing = None;
        match result {
            Ok(ids) => {
                let count = ids.len();
                self.tts_studio.batch_jobs = ids
                    .into_iter()
                    .filter(|id| !self.tts_studio.early_finished.contains(id))
                    .collect();
                self.toast = Some((format!("Đã xếp hàng {count} kịch bản TXT."), Instant::now()));
                self.refresh_tts_history();
            }
            Err(error) => self.report_error(error),
        }
        self.tts_studio.early_finished.clear();
    }
    fn refresh_tts_history(&mut self) {
        self.tts_studio.history_revision = self.tts_studio.history_revision.wrapping_add(1);
        self.tts_studio.history_loading = true;
        self.backend.load_tts_history(
            &self.runtime,
            self.tts_studio.history_revision,
            self.events.clone(),
        );
    }
    pub(super) fn tts_history_received(
        &mut self,
        revision: u64,
        result: Result<Vec<supermooo_data::media_files::MediaFileRecord>, String>,
    ) {
        if revision != self.tts_studio.history_revision {
            return;
        }
        self.tts_studio.history_loading = false;
        match result {
            Ok(rows) => self.tts_studio.history = rows,
            Err(error) => self.report_error(error),
        }
    }
    fn refresh_tts_voices(&mut self) {
        if let Some(id) = self.tts_studio.load_id.take() {
            self.backend.cancel(&id);
        }
        self.tts_studio.revision = self.tts_studio.revision.wrapping_add(1);
        self.tts_studio.loading = true;
        let result = self.backend.load_tts_voices(
            &self.runtime,
            crate::backend::VoiceListOwner::Studio,
            self.tts_studio.revision,
            if self.tts_studio.family.is_empty() {
                None
            } else {
                Some(self.tts_studio.family.clone())
            },
            Some(self.tts_studio.language.clone()),
            self.events.clone(),
        );
        match result {
            Ok(id) => self.tts_studio.load_id = Some(id),
            Err(error) => {
                self.tts_studio.loading = false;
                self.report_error(error.to_string());
            }
        }
    }
    pub(super) fn tts_voices_received(
        &mut self,
        revision: u64,
        result: Result<Vec<VoiceInfo>, String>,
    ) {
        if revision != self.tts_studio.revision {
            return;
        }
        self.tts_studio.loading = false;
        self.tts_studio.load_id = None;
        match result {
            Ok(voices) => {
                self.tts_studio.voices = voices;
                if !self
                    .tts_studio
                    .voices
                    .iter()
                    .any(|voice| voice.id == self.tts_studio.voice)
                {
                    self.tts_studio.voice = self
                        .tts_studio
                        .voices
                        .first()
                        .map(|voice| voice.id.clone())
                        .unwrap_or_default();
                }
                self.tts_load_tone();
            }
            Err(error) => self.report_error(error),
        }
    }
    fn tts_load_tone(&mut self) {
        match self.backend.tts.tone(&self.tts_studio.voice) {
            Ok(tone) => self.tts_studio.tone = tone,
            Err(error) => self.report_error(error.to_string()),
        }
    }
    pub(super) fn tts_finished(&mut self, id: &str, result: &Result<serde_json::Value, String>) {
        let single = self.tts_studio.pending.as_deref() == Some(id);
        let batch = self.tts_studio.batch_jobs.remove(id);
        if !single && !batch {
            if self.tts_studio.batch_preparing.is_some() {
                self.tts_studio.early_finished.insert(id.into());
            }
            if self.tts_studio.attempted
                && result
                    .as_ref()
                    .ok()
                    .is_some_and(|value| value.get("path").is_some())
            {
                self.refresh_tts_history();
            }
            return;
        }
        if single {
            self.tts_studio.pending = None;
        }
        if let Ok(value) = result {
            if value
                .get("rvcImported")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
                && let Some(model) = value.get("model")
            {
                self.tts_studio.rvc_model = model
                    .get("modelPath")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .into();
                self.tts_studio.rvc_index = model
                    .get("indexPath")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .into();
                self.tts_studio.rvc_models.clear();
            }
            if let Some(available) = value
                .get("rvcAvailable")
                .and_then(serde_json::Value::as_bool)
            {
                self.tts_studio.rvc_available = Some(available);
                self.tts_studio.rvc_reason = value
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .into();
                self.tts_studio.rvc_models = value
                    .get("models")
                    .and_then(serde_json::Value::as_array)
                    .map(|models| {
                        models
                            .iter()
                            .filter_map(|m| {
                                Some((
                                    m.get("name")?.as_str()?.into(),
                                    m.get("modelPath")?.as_str()?.into(),
                                    m.get("indexPath")?.as_str()?.into(),
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            }
            if let Some(voice) = value
                .get("voice")
                .and_then(|voice| voice.get("id"))
                .and_then(serde_json::Value::as_str)
            {
                self.tts_studio.voice = voice.into();
                self.tts_studio.family = "omnivoice".into();
                self.refresh_tts_voices();
            }
            if value.get("deleted").is_some() {
                self.refresh_tts_voices();
            }
            if let Some(warnings) = value.get("warnings").and_then(serde_json::Value::as_array) {
                self.tts_studio.warnings = warnings
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect();
                for warning in warnings.iter().filter_map(serde_json::Value::as_str) {
                    self.toast = Some((warning.into(), Instant::now()));
                }
            }
        }
        if let Ok(value) = result
            && let Some(path) = value.get("path").and_then(serde_json::Value::as_str)
        {
            self.tts_studio.output = Some(PathBuf::from(path));
            self.refresh_tts_history();
            self.tts_studio.playback = if value.get("previewPath").is_some() {
                value
                    .get("previewPath")
                    .and_then(serde_json::Value::as_str)
                    .map(PathBuf::from)
            } else if std::path::Path::new(path)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
            {
                Some(PathBuf::from(path))
            } else {
                None
            };
            if self.tts_studio.auto_play
                && let Some(playback) = self.tts_studio.playback.as_deref()
                && let Err(error) = platform::play_wav(Some(playback))
            {
                self.report_error(error.to_string());
            }
        }
        if let Ok(value) = result
            && let Some(regions) = value.get("speechRegions")
        {
            match serde_json::from_value(regions.clone()) {
                Ok(regions) => self.tts_studio.speech_regions = regions,
                Err(error) => self.report_error(format!("Không đọc được mốc lời nói: {error}")),
            }
            self.tts_studio.speech_seconds = value
                .get("speechSeconds")
                .and_then(serde_json::Value::as_f64);
            self.tts_studio.regions_path = value
                .get("speechRegionsPath")
                .and_then(serde_json::Value::as_str)
                .map(PathBuf::from);
        }
    }
    pub(super) fn tts_studio_panel(&mut self, ui: &mut egui::Ui) {
        if !self.tts_studio.attempted {
            self.tts_studio.attempted = true;
            let loaded = match self.backend.settings.get("ui.s05") {
                Ok(value) => self.tts_studio.apply_preferences(&value),
                Err(error) => {
                    self.report_error(error.to_string());
                    false
                }
            };
            if !loaded {
                match self.backend.settings.get("ai.models").and_then(|value| {
                    Ok(serde_json::from_value::<
                        supermooo_ai::settings::AiModelsSettings,
                    >(value)?)
                }) {
                    Ok(settings) => {
                        if let Some(provider) =
                            supermooo_ai::tts::routing::provider_for(&settings.tts_voice)
                        {
                            self.tts_studio.voice = settings.tts_voice;
                            self.tts_studio.family =
                                provider.strip_prefix("native.").unwrap_or(provider).into();
                        }
                    }
                    Err(error) => self.report_error(error.to_string()),
                }
            }
            self.tts_studio.preferences_saved = Some(self.tts_studio.preferences());
            self.refresh_tts_voices();
            self.refresh_tts_history();
        }
        let mut refresh = false;
        let mut selected = false;
        let mut action = None;
        let mut history_preview = None;
        let mut choose_batch = false;
        let mut error = None;
        ui.add_enabled_ui(!self.tts_studio.busy(),|ui|{
            let state=&mut self.tts_studio;
            ui.label("Ngôn ngữ đọc");let mut language_choices=vec![("auto","Tự nhận diện")];language_choices.extend(languages::ALL.iter().copied());
            refresh|=select(ui,"tts_language",&mut state.language,&language_choices,self.filters.entry("tts_language").or_default());
            ui.label("Model");
            let mut models = vec![("", "Model local theo ngôn ngữ"), ("openai", "OpenAI TTS (Internet)"), ("gemini", "Gemini TTS (Internet)"), ("elevenlabs", "ElevenLabs (Internet)"), ("google", "Google Cloud TTS (Internet)")];
            if state.language == "auto" {
                models[0].1 = "Tất cả model native";
                models.extend([("vieneu", "Vina-TTS Micro · tiếng Việt"), ("omnivoice", "OmniVoice · đa ngôn ngữ"), ("qwen3", "Qwen3-TTS"), ("cosyvoice3", "CosyVoice3"), ("irodori", "Irodori"), ("chatterbox", "Chatterbox"), ("breeze", "Breeze TTS 2")]);
            }
            if !models.iter().any(|(id, _)| *id == state.family) {
                state.family.clear();
                refresh = true;
            }
            refresh|=select(ui,"tts_family",&mut state.family,&models,self.filters.entry("tts_family").or_default());
            ui.label("Giọng");let voices:Vec<_>=state.voices.iter().map(|voice|(voice.id.as_str(),voice.name.as_str())).collect();
            selected=select(ui,"tts_voice",&mut state.voice,&voices,self.filters.entry("tts_voice").or_default());
            if ui.button("Làm mới danh sách giọng").clicked(){refresh=true;}
            if state.loading{ui.spinner();}else if state.voices.is_empty(){ui.label("Chưa có giọng cho lựa chọn này; kiểm tra model và công cụ ở S16.");}
            ui.small("Chọn ngôn ngữ cụ thể để dùng model tương ứng và giữ giới tính giọng.");
            ui.collapsing("Chất giọng",|ui|{
                ui.add(egui::Slider::new(&mut state.tone.pitch_semitones,-6.0..=6.0).text("Cao độ (nửa cung)"));
                ui.add(egui::Slider::new(&mut state.tone.warmth,-6.0..=6.0).text("Độ ấm (dB)"));
                ui.add(egui::Slider::new(&mut state.tone.brightness,-6.0..=6.0).text("Độ sáng (dB)"));
                if ui.button("Lưu chất giọng").clicked(){action=Some(TtsAction::SaveTone);}
            });
            ui.horizontal(|ui|{
                if ui.button("Nạp câu mẫu").clicked(){match languages::sample_text(&state.language){Ok(text)=>state.text=text.into(),Err(cause)=>error=Some(cause.to_string())}}
                if ui.add_enabled(!state.loading&&!state.voice.is_empty(),egui::Button::new("Nghe thử giọng đang chọn")).clicked(){action=Some(TtsAction::Preview);}
            });
            ui.add(egui::TextEdit::multiline(&mut state.text).desired_rows(8).desired_width(f32::INFINITY).char_limit(20_000));
            ui.label(format!("{} / 20.000 ký tự",state.text.encode_utf16().count()));
            if ui.add_enabled(!state.loading&&!state.voice.is_empty()&&!state.text.trim().is_empty(),egui::Button::new("Xuất giọng đọc WAV…")).clicked(){action=Some(TtsAction::Synthesize);}
            ui.collapsing("Tạo audio từ kịch bản",|ui|{
                ui.label("Tốc độ đọc");ui.add(egui::Slider::new(&mut state.studio_speed,0.5..=2.0).step_by(0.05).suffix("×"));
                ui.label("Cao độ giọng");ui.add(egui::Slider::new(&mut state.studio_voice_pitch,-12.0..=12.0).step_by(0.1).suffix(" nửa cung"));
                ui.label("Cao độ hiệu ứng");ui.add(egui::Slider::new(&mut state.studio_pitch,-12.0..=12.0).step_by(0.1).suffix(" nửa cung"));
                select(ui,"tts_format",&mut state.studio_format,&[("wav","WAV"),("mp3","MP3 192 kb/s"),("flac","FLAC")],self.filters.entry("tts_format").or_default());
                select(ui,"tts_effect",&mut state.studio_effect,&[("None","Giữ nguyên"),("MaleToFemale","Nam sang nữ"),("FemaleToMale","Nữ sang nam"),("DeepVoice","Giọng trầm"),("Chipmunk","Giọng sóc chuột"),("Robot","Robot"),("Telephone","Điện thoại"),("Echo","Vang"),("Reverb","Hội trường"),("Bass","Tăng trầm")],self.filters.entry("tts_effect").or_default());
                ui.small("Văn bản được gộp theo khối khoảng 300 ký tự. Thẻ [nghỉ 1s] cắt khối và giữ khoảng nghỉ; tốc độ/hiệu ứng áp sau khi tổng hợp.");
                if ui.add_enabled(!state.loading&&!state.voice.is_empty()&&!state.text.trim().is_empty(),egui::Button::new("Tạo audio từ kịch bản…")).clicked(){action=Some(TtsAction::Studio);}
                if ui.add_enabled(!state.loading&&!state.voice.is_empty(),egui::Button::new("Đọc hàng loạt (.txt)…")).clicked(){choose_batch=true;}
                ui.small("Mỗi file TXT là một tác vụ; kết quả vào TtsStudio trong thư mục thành phẩm. File trùng tên được thêm số, giữ nguyên file đã có.");
            });
            ui.collapsing("Xử lý audio AI",|ui|{
                let audio=&mut state.audio;
                ui.label("Audio hoặc video nguồn");
                ui.horizontal(|ui|{
                    let mut source=audio.source_path.to_string_lossy().into_owned();
                    if ui.text_edit_singleline(&mut source).changed(){audio.source_path=PathBuf::from(source);}
                    if ui.button("Chọn audio nguồn…").clicked(){match platform::pick_media_file(){Ok(Some(path))=>audio.source_path=path,Ok(None)=>{},Err(cause)=>error=Some(cause.to_string())}}
                });
                ui.checkbox(&mut audio.denoise,"Khử nhiễu");
                if audio.denoise {
                    select(ui,"audio_denoise_mode",&mut audio.denoise_mode,&[("Ai","AI · model ONNX"),("Fast","Nhanh · bộ lọc FFmpeg")],self.filters.entry("audio_denoise_mode").or_default());
                    if audio.denoise_mode=="Ai" {ui.add(egui::Slider::new(&mut audio.strength,0.0..=1.0).text("Mức khử nhiễu"));}
                }
                ui.checkbox(&mut audio.detect_speech,"Tìm lời nói (VAD)");
                ui.checkbox(&mut audio.trim_silence,"Cắt khoảng lặng");
                if audio.trim_silence {ui.add(egui::Slider::new(&mut audio.pad_ms,0..=2000).text("Đệm quanh lời nói (ms)"));}
                if audio.detect_speech || audio.trim_silence {
                    ui.collapsing("Tuỳ chọn Silero VAD",|ui|{
                        ui.add(egui::Slider::new(&mut audio.vad.threshold,0.0..=0.95).text("Ngưỡng (0: tự động)"));
                        ui.add(egui::Slider::new(&mut audio.vad.min_speech_ms,0..=2000).text("Lời nói tối thiểu (ms; 0: mặc định)"));
                        ui.add(egui::Slider::new(&mut audio.vad.min_silence_ms,0..=2000).text("Khoảng lặng tối thiểu (ms; 0: mặc định)"));
                        ui.add(egui::Slider::new(&mut audio.vad.speech_pad_ms,0..=2000).text("Đệm VAD (ms; 0: mặc định)"));
                    });
                }
                if audio.denoise || audio.trim_silence {
                    select(ui,"audio_output_format",&mut audio.format,&[("wav","WAV"),("mp3","MP3 192 kb/s"),("flac","FLAC")],self.filters.entry("audio_output_format").or_default());
                }
                ui.small("Chỉ tìm lời nói sẽ xuất JSON. Cắt khoảng lặng giữ các vùng Silero VAD phát hiện; AI cần worker và model khử nhiễu đã cài.");
                if ui.add_enabled(!audio.source_path.as_os_str().is_empty()&&(audio.denoise||audio.trim_silence||audio.detect_speech),egui::Button::new("Xử lý audio…")).clicked(){action=Some(TtsAction::ProcessAudio);}
            });
            ui.collapsing("Clone giọng",|ui|{
                ui.label("Tên giọng (1–80 ký tự)");ui.text_edit_singleline(&mut state.clone_name);
                ui.label("Audio mẫu 3–30 giây");ui.horizontal(|ui|{ui.text_edit_singleline(&mut state.clone_audio);if ui.button("Chọn audio mẫu…").clicked(){match platform::pick_media_file(){Ok(Some(path))=>state.clone_audio=path.to_string_lossy().into_owned(),Ok(None)=>{},Err(cause)=>error=Some(cause.to_string())}}});
                ui.label("Nhập đúng lời nói trong audio mẫu");ui.add(egui::TextEdit::multiline(&mut state.clone_text).desired_rows(3).desired_width(f32::INFINITY));
                ui.small("Mẫu dùng ngôn ngữ đang chọn ở trên. Clone tiếng Việt cần Vina-TTS Micro đã cài ở S16.");
                if ui.add_enabled(!state.clone_name.trim().is_empty()&&!state.clone_audio.trim().is_empty()&&!state.clone_text.trim().is_empty(),egui::Button::new("Tạo giọng clone")).clicked(){action=Some(TtsAction::Clone);}
                let cloned=state.voice.strip_prefix("cpp_omni_clone_").or_else(||state.voice.strip_prefix("cpp_vieneu_clone_"));
                if let Some(suffix)=cloned&&ui.button("Xoá giọng clone đang chọn…").clicked(){state.delete_clone=Some(format!("cpp_omni_clone_{suffix}"));}
            });
        });
        ui.collapsing("Chuyển giọng RVC", |ui| {
            let busy = self.tts_studio.busy();
            ui.add_enabled_ui(!busy, |ui| {
                if ui.button("Kiểm tra RVC / tải model đã cài").clicked() {
                    action = Some(TtsAction::RvcStatus);
                }
                if self.tts_studio.rvc_available == Some(false) {
                    ui.label(format!("RVC chưa khả dụng: {}", self.tts_studio.rvc_reason));
                }
                let choices = self
                    .tts_studio
                    .rvc_models
                    .iter()
                    .map(|m| (m.1.as_str(), m.0.as_str()))
                    .collect::<Vec<_>>();
                if !choices.is_empty()
                    && select(
                        ui,
                        "rvc-model",
                        &mut self.tts_studio.rvc_model,
                        &choices,
                        self.filters.entry("rvc-model").or_default(),
                    )
                    && let Some(model) = self
                        .tts_studio
                        .rvc_models
                        .iter()
                        .find(|m| m.1 == self.tts_studio.rvc_model)
                {
                    self.tts_studio.rvc_index = model.2.clone();
                }
                ui.label("Audio nguồn");
                ui.text_edit_singleline(&mut self.tts_studio.rvc_input);
                ui.label("Model RVC (.pth)");
                ui.text_edit_singleline(&mut self.tts_studio.rvc_model);
                ui.label("Index RVC (.index, tuỳ chọn)");
                ui.text_edit_singleline(&mut self.tts_studio.rvc_index);
                if ui
                    .add_enabled(
                        !self.tts_studio.rvc_model.trim().is_empty(),
                        egui::Button::new("Nhập model vào thư mục làm việc"),
                    )
                    .clicked()
                {
                    action = Some(TtsAction::RvcImport);
                }
                ui.add(
                    egui::Slider::new(&mut self.tts_studio.rvc_pitch, -24..=24)
                        .text("Cao độ RVC (nửa cung)"),
                );
                ui.small(
                "Cần AI worker có voice conversion và model RVC đã cài; Rust không tự tải model.",
            );
                if ui
                    .add_enabled(
                        self.tts_studio.rvc_available == Some(true)
                            && !self.tts_studio.rvc_input.trim().is_empty()
                            && !self.tts_studio.rvc_model.trim().is_empty(),
                        egui::Button::new("Chuyển giọng RVC…"),
                    )
                    .clicked()
                {
                    action = Some(TtsAction::RvcConvert);
                }
            });
        });
        if refresh {
            self.refresh_tts_voices();
        } else if selected {
            self.tts_load_tone();
        }
        if self.tts_studio.preferences_saved.is_none()
            || self.tts_studio.preferences_saved.as_ref() != Some(&self.tts_studio.preferences())
        {
            let value = self.tts_studio.preferences();
            if let Err(error) = self.backend.save_screen_preferences(
                &self.runtime,
                "ui.s05",
                value.clone(),
                self.events.clone(),
            ) {
                self.report_error(error.to_string());
            }
            self.tts_studio.preferences_saved = Some(value);
        }
        if let Some(id) = self.tts_studio.pending.clone() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Đang xử lý giọng / audio…");
                if ui.button("Huỷ tác vụ giọng / audio").clicked() {
                    self.backend.cancel(&id);
                }
            });
        }
        if self.tts_studio.batch_preparing.is_some() || !self.tts_studio.batch_jobs.is_empty() {
            ui.horizontal(|ui| {
                ui.spinner();
                if self.tts_studio.batch_preparing.is_some() {
                    ui.label("Đang đọc và kiểm tra kịch bản TXT…");
                } else {
                    ui.label(format!(
                        "Còn {} tác vụ trong batch.",
                        self.tts_studio.batch_jobs.len()
                    ));
                }
                if ui.button("Huỷ batch TXT").clicked() {
                    if let Some(id) = &self.tts_studio.batch_preparing {
                        self.backend.cancel(id);
                    }
                    for id in &self.tts_studio.batch_jobs {
                        self.backend.cancel(id);
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    self.tts_studio.playback.is_some(),
                    egui::Button::new("Nghe audio vừa tạo"),
                )
                .clicked()
                && let Err(cause) = platform::play_wav(self.tts_studio.playback.as_deref())
            {
                error = Some(cause.to_string());
            }
            if ui.button("Dừng nghe").clicked()
                && let Err(cause) = platform::play_wav(None)
            {
                error = Some(cause.to_string());
            }
        });
        if let Some(output) = &self.tts_studio.output {
            ui.label(output.display().to_string());
            if ui.button("Mở thư mục audio").clicked()
                && let Err(cause) = platform::reveal_file(output)
            {
                error = Some(cause.to_string());
            }
        }
        for warning in &self.tts_studio.warnings {
            ui.colored_label(ui.visuals().warn_fg_color, warning);
        }
        if let Some(seconds) = self.tts_studio.speech_seconds {
            ui.label(format!(
                "{} vùng lời nói · tổng {:.3} giây",
                self.tts_studio.speech_regions.len(),
                seconds
            ));
            if let Some(path) = &self.tts_studio.regions_path {
                ui.label(path.display().to_string());
            }
            ui.collapsing("Mốc lời nói trong audio nguồn", |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("audio_speech_regions")
                    .max_height(180.0)
                    .show(ui, |ui| {
                        for (index, region) in self.tts_studio.speech_regions.iter().enumerate() {
                            ui.label(format!(
                                "{}: {:.3} → {:.3} giây",
                                index + 1,
                                region.start,
                                region.end
                            ));
                        }
                    });
            });
        }
        ui.collapsing("Lịch sử giọng / audio", |ui| {
            if ui.button("Làm mới lịch sử audio").clicked() {
                self.refresh_tts_history();
            }
            if self.tts_studio.history_loading {
                ui.spinner();
            }
            ui.text_edit_singleline(&mut self.tts_studio.history_filter);
            let filter = self.tts_studio.history_filter.trim().to_lowercase();
            egui::ScrollArea::vertical()
                .id_salt("tts_history")
                .max_height(260.0)
                .show(ui, |ui| {
                    for row in &self.tts_studio.history {
                        if !filter.is_empty()
                            && !row.path.to_lowercase().contains(&filter)
                            && !row
                                .operation
                                .as_deref()
                                .unwrap_or_default()
                                .contains(&filter)
                        {
                            continue;
                        }
                        ui.push_id(row.id, |ui| {
                            let path = std::path::Path::new(&row.path);
                            ui.horizontal(|ui| {
                                let audio = path.is_file()
                                    && !path
                                        .extension()
                                        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
                                if ui
                                    .add_enabled(
                                        audio && !self.tts_studio.busy(),
                                        egui::Button::new("Nghe"),
                                    )
                                    .clicked()
                                {
                                    history_preview = Some(PathBuf::from(&row.path));
                                }
                                if ui.button("Mở thư mục").clicked()
                                    && let Err(cause) = platform::reveal_file(path)
                                {
                                    error = Some(cause.to_string());
                                }
                                ui.label(path.file_name().unwrap_or_default().to_string_lossy());
                                ui.small(format!(
                                    "{} · {:.1} MB",
                                    match row.operation.as_deref() {
                                        Some("tts") => "Giọng đọc",
                                        Some("voice") => "Đổi giọng",
                                        _ => "Xử lý audio",
                                    },
                                    row.size_bytes.unwrap_or(0) as f64 / 1048576.0
                                ));
                            });
                            ui.small(&row.path);
                        });
                    }
                });
            if self.tts_studio.history.is_empty() {
                ui.label("Chưa có audio đã tạo trong lịch sử.");
            }
        });
        if history_preview.is_some() {
            action = Some(TtsAction::PreviewFile);
        }
        if let Some(action) = action {
            let output = if matches!(
                action,
                TtsAction::Synthesize
                    | TtsAction::Studio
                    | TtsAction::ProcessAudio
                    | TtsAction::RvcConvert
            ) {
                let format = if matches!(action, TtsAction::RvcConvert) {
                    "wav"
                } else if matches!(action, TtsAction::ProcessAudio) {
                    if self.tts_studio.audio.denoise || self.tts_studio.audio.trim_silence {
                        self.tts_studio.audio.format.as_str()
                    } else {
                        "json"
                    }
                } else if matches!(action, TtsAction::Studio) {
                    self.tts_studio.studio_format.as_str()
                } else {
                    "wav"
                };
                match platform::save_audio_file(format) {
                    Ok(path) => path,
                    Err(cause) => {
                        error = Some(cause.to_string());
                        None
                    }
                }
            } else {
                Some(PathBuf::new())
            };
            if let Some(output) = output {
                let state = &self.tts_studio;
                let command = TtsCommand {
                    source_path: if matches!(action, TtsAction::RvcConvert) {
                        Some(PathBuf::from(self.tts_studio.rvc_input.trim()))
                    } else {
                        history_preview
                    },
                    rvc_model_path: if matches!(
                        action,
                        TtsAction::RvcConvert | TtsAction::RvcImport
                    ) {
                        Some(PathBuf::from(self.tts_studio.rvc_model.trim()))
                    } else {
                        None
                    },
                    rvc_index_path: if matches!(
                        action,
                        TtsAction::RvcConvert | TtsAction::RvcImport
                    ) && !self.tts_studio.rvc_index.trim().is_empty()
                    {
                        Some(PathBuf::from(self.tts_studio.rvc_index.trim()))
                    } else {
                        None
                    },
                    rvc_pitch: self.tts_studio.rvc_pitch,
                    audio_request: if matches!(action, TtsAction::ProcessAudio) {
                        Some(supermooo_workflows::audio_process::AudioProcessRequest {
                            output_path: output.clone(),
                            ..state.audio.clone()
                        })
                    } else {
                        None
                    },
                    studio_request: if matches!(action, TtsAction::Studio) {
                        Some(state.script_request(output.clone()))
                    } else {
                        None
                    },
                    clone_request: if matches!(action, TtsAction::Clone) {
                        Some(supermooo_ai::tts::cloning::VoiceCloneRequest {
                            name: state.clone_name.clone(),
                            reference_audio_path: PathBuf::from(state.clone_audio.trim()),
                            reference_text: state.clone_text.clone(),
                            language: (state.language != "auto").then(|| state.language.clone()),
                        })
                    } else {
                        None
                    },
                    action,
                    voice_id: Some(state.voice.clone()),
                    language: (state.language != "auto").then(|| state.language.clone()),
                    tone: Some(state.tone),
                    request: TtsRequest {
                        text: state.text.clone(),
                        pitch_semitones: state.studio_voice_pitch,
                        voice_id: state.voice.clone(),
                        language: (state.language != "auto").then(|| state.language.clone()),
                        output_path: output,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                match self
                    .backend
                    .submit_tts(&self.runtime, command, "S05", self.events.clone())
                {
                    Ok(id) => {
                        self.active_job = Some(id.clone());
                        self.tts_studio.pending = Some(id);
                        self.tts_studio.warnings.clear();
                        self.tts_studio.auto_play = matches!(
                            action,
                            TtsAction::Preview
                                | TtsAction::Studio
                                | TtsAction::PreviewFile
                                | TtsAction::RvcConvert
                        );
                        if matches!(action, TtsAction::ProcessAudio) {
                            self.tts_studio.speech_regions.clear();
                            self.tts_studio.speech_seconds = None;
                            self.tts_studio.regions_path = None;
                        }
                        self.toast =
                            Some(("Đã bắt đầu tác vụ giọng / audio.".into(), Instant::now()));
                    }
                    Err(cause) => error = Some(cause.to_string()),
                }
            }
        }
        if let Some(voice) = self.tts_studio.delete_clone.clone() {
            let mut confirm = false;
            let mut dismiss = false;
            egui::Window::new("Xác nhận xoá giọng clone").collapsible(false).resizable(false).show(ui.ctx(),|ui|{
                ui.label("Xoá hồ sơ, audio mẫu và codes/embedding của giọng clone đã chọn? Thao tác này không hoàn tác được.");
                ui.horizontal(|ui|{confirm=ui.add_enabled(!self.tts_studio.busy(),egui::Button::new("Xoá giọng clone")).clicked();dismiss=ui.button("Giữ lại giọng").clicked();});
            });
            if confirm {
                self.tts_studio.delete_clone = None;
                match self.backend.submit_tts(
                    &self.runtime,
                    TtsCommand {
                        action: TtsAction::DeleteClone,
                        voice_id: Some(voice),
                        ..Default::default()
                    },
                    "S05",
                    self.events.clone(),
                ) {
                    Ok(id) => {
                        self.active_job = Some(id.clone());
                        self.tts_studio.pending = Some(id);
                        self.tts_studio.auto_play = false;
                    }
                    Err(cause) => error = Some(cause.to_string()),
                }
            } else if dismiss {
                self.tts_studio.delete_clone = None;
            }
        }
        if let Some(error) = error {
            self.report_error(error);
        }
        if choose_batch {
            match platform::pick_script_files() {
                Ok(files) if !files.is_empty() => {
                    let request = crate::backend::TtsBatchRequest {
                        files,
                        template: self.tts_studio.script_request(PathBuf::new()),
                        output_folder: None,
                    };
                    match self
                        .backend
                        .submit_tts_batch(&self.runtime, request, self.events.clone())
                    {
                        Ok(id) => {
                            self.tts_studio.batch_preparing = Some(id);
                            self.tts_studio.early_finished.clear();
                            self.tts_studio.auto_play = false;
                            self.tts_studio.warnings.clear();
                        }
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
                Ok(_) => {}
                Err(error) => self.report_error(error.to_string()),
            }
        }
        ui.add_space(12.0);
        self.jobs(ui, Some("screen:S05"));
        ui.small("Đóng gói dự án và chuyển giọng RVC đang được chuyển tiếp.");
    }
}
