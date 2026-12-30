use super::{NativeApp, egui, select};
use crate::backend::{AudiobookAction, AudiobookCommand, VoiceListOwner};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    time::Instant,
};
use supermooo_ai::tts::voices::VoiceInfo;
use supermooo_core::{AppResult, platform};
use supermooo_workflows::audiobook::{self, Project, Silence};

#[derive(Default)]
pub(super) struct State {
    book: Option<Project>,
    path: Option<PathBuf>,
    selected: usize,
    dirty: bool,
    pending: Option<String>,
    confirm_remove: bool,
    confirm_clean: Option<(usize, u64)>,
    silence: Silence,
    preview: Option<PathBuf>,
    voices: Vec<VoiceInfo>,
    voice_family: String,
    voice_revision: u64,
    voice_request: Option<String>,
}

enum Intent {
    New,
    Open,
    Save,
    Add,
    Import(Vec<PathBuf>),
    ReviewCleanup,
    Job(AudiobookAction, bool),
}

impl NativeApp {
    fn audiobook_load_voices(&mut self) -> AppResult<()> {
        let state = &mut self.audiobook;
        let Some(book) = &state.book else {
            return Ok(());
        };
        if let Some(id) = state.voice_request.take() {
            self.backend.cancel(&id);
        }
        state.voice_revision = state.voice_revision.wrapping_add(1);
        let language = if book.options.mode == "keep" {
            &book.options.source_language
        } else {
            &book.options.target_language
        };
        state.voice_request = Some(self.backend.load_tts_voices(
            &self.runtime,
            VoiceListOwner::Audiobook,
            state.voice_revision,
            (!state.voice_family.is_empty()).then(|| state.voice_family.clone()),
            Some(language.clone()),
            self.events.clone(),
        )?);
        Ok(())
    }

    pub(super) fn audiobook_voices_received(
        &mut self,
        revision: u64,
        result: Result<Vec<VoiceInfo>, String>,
    ) {
        let state = &mut self.audiobook;
        if revision != state.voice_revision {
            return;
        }
        state.voice_request = None;
        match result {
            Ok(voices) => state.voices = voices,
            Err(error) => self.report_error(error),
        }
    }

    pub(super) fn audiobook_finished(&mut self, id: &str, result: &Result<Value, String>) {
        let state = &mut self.audiobook;
        if state.pending.as_deref() != Some(id) {
            return;
        }
        state.pending = None;
        if let Some(path) = &state.path {
            match audiobook::load(path) {
                Ok(book) => {
                    state.selected = state.selected.min(book.chapters.len().saturating_sub(1));
                    state.book = Some(book);
                }
                Err(error) => {
                    self.report_error(error.to_string());
                    return;
                }
            }
        }
        let Ok(value) = result else { return };
        if let (Some(files), Some(bytes)) = (
            value["removedFiles"].as_u64(),
            value["removedBytes"].as_u64(),
        ) {
            self.toast = Some((
                format!(
                    "Đã dọn {files} file tạm ({:.1} MB).",
                    bytes as f64 / 1_048_576.0
                ),
                Instant::now(),
            ));
        } else if let Some(path) = value["preview"].as_str() {
            state.preview = Some(path.into());
            if let Err(error) = platform::play_wav(state.preview.as_deref()) {
                self.report_error(error.to_string());
            }
        } else {
            let warnings = value["warnings"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            let message = match value["audiobook"].as_str() {
                Some("prepare") => "Đã chuẩn bị lời từng chương.",
                Some("render") => "Đã xuất sách nói.",
                Some("split") => "Đã tách chương.",
                _ => "Đã thêm chương.",
            };
            self.toast = Some((
                if warnings.is_empty() {
                    message.into()
                } else {
                    format!("{message} {}", warnings.join(" "))
                },
                Instant::now(),
            ));
        }
    }

    pub(super) fn audiobook_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Sách nói");
        let state = &mut self.audiobook;
        let mut intent = None;
        let mut error = None;
        let mut load_voices = false;
        ui.add_enabled_ui(state.pending.is_none(), |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Dự án mới").clicked() { intent = Some(Intent::New); }
                if ui.button("Mở dự án…").clicked() { intent = Some(Intent::Open); }
                if ui.add_enabled(state.book.is_some(),egui::Button::new("Lưu dự án")).clicked() { intent = Some(Intent::Save); }
                if let Some(path) = &state.path { ui.label(path.display().to_string()); }
            });
            let Some(book) = &mut state.book else { return };
            ui.horizontal_wrapped(|ui| {
                ui.label("Tên sách");
                state.dirty |= ui.text_edit_singleline(&mut book.title).changed();
                ui.label("Tác giả");
                state.dirty |= ui.text_edit_singleline(&mut book.author).changed();
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if ui.button("Thêm file…").clicked() { intent = Some(Intent::Add); }
                if ui.add_enabled(book.chapters.len()>1,egui::Button::new("Sắp theo tên")).clicked() {
                    let selected = book.chapters.get(state.selected).map(|chapter|chapter.id.clone());
                    book.chapters.sort_by(|a,b|audiobook::natural_compare(&a.title,&b.title));
                    state.selected = book.chapters.iter().position(|c| Some(&c.id) == selected.as_ref()).unwrap_or_default();
                    state.dirty = true;
                }
                state.dirty |= ui.checkbox(&mut book.options.merge_chapters,"Gộp tất cả thành 1 mốc chương").changed();
            });
            let files = ui.input(|input| input.raw.dropped_files.iter().filter_map(|file|file.path.clone()).collect::<Vec<_>>());
            if !files.is_empty() { intent = Some(Intent::Import(files)); }
            ui.push_id("audiobook_chapters", |ui| egui::ScrollArea::vertical().max_height(175.0).show(ui, |ui| {
                for (index, chapter) in book.chapters.iter().enumerate() {
                    let label = format!("{} · {}{}",index+1,chapter.title,if chapter.duration_seconds > 0.0 { format!(" ({:.1} s)",chapter.duration_seconds) } else { String::new() });
                    if ui.selectable_label(state.selected==index,label).clicked() { state.selected=index; }
                }
            }));
            if state.selected < book.chapters.len() {
                ui.horizontal_wrapped(|ui| {
                    for (label,index) in [("Chuyển lên",state.selected.checked_sub(1)),("Chuyển xuống",(state.selected+1<book.chapters.len()).then_some(state.selected+1))] {
                        if ui.add_enabled(index.is_some(),egui::Button::new(label)).clicked() && let Some(index) = index {
                            book.chapters.swap(state.selected,index);
                            state.selected=index;
                            state.dirty=true;
                        }
                    }
                    if ui.button("Bỏ chương").clicked() { state.confirm_remove = true; }
                    if state.selected > 0 {
                        let (before, after) = book.chapters.split_at_mut(state.selected);
                        let previous = &mut before[state.selected-1];
                        let chapter = &after[0];
                        let adjacent = !chapter.is_text && !previous.is_text && chapter.source_path == previous.source_path
                            && matches!((previous.clip_end,chapter.clip_start),(Some(end),Some(start)) if (end-start).abs()<0.002);
                        if ui.add_enabled(adjacent,egui::Button::new("Gộp với chương trước")).clicked() {
                            previous.clip_end=chapter.clip_end;
                            previous.source_text.clear();
                            previous.text.clear();
                            previous.prepared_key=None;
                            previous.duration_seconds=0.0;
                            book.chapters.remove(state.selected);
                            state.selected-=1;
                            state.dirty=true;
                        }
                    }
                });
                if let Some(chapter) = book.chapters.get_mut(state.selected) {
                    ui.label("Tên chương");
                    state.dirty |= ui.text_edit_singleline(&mut chapter.title).changed();
                    if let Some(source) = &chapter.source_path { ui.small(source.display().to_string()); }
                    ui.collapsing("Lời gốc", |ui| {
                        state.dirty |= ui.add(egui::TextEdit::multiline(&mut chapter.source_text).desired_rows(4).desired_width(f32::INFINITY)).changed();
                    });
                    ui.label("Lời đọc");
                    state.dirty |= ui.add(egui::TextEdit::multiline(&mut chapter.text).desired_rows(6).desired_width(f32::INFINITY)).changed();
                    state.dirty |= path_control(ui,"Ảnh riêng cho chương",&mut chapter.image_path,|| Ok(platform::pick_image_files()?.into_iter().next()),&mut error);
                    if !chapter.is_text {
                        ui.collapsing("Tách theo khoảng lặng", |ui| {
                            drag(ui,"Ngưỡng (dB)",&mut state.silence.threshold_db,-70.0..=-5.0);
                            drag(ui,"Khoảng lặng (giây)",&mut state.silence.min_seconds,0.1..=180.0);
                            drag(ui,"Chương tối thiểu (giây)",&mut state.silence.chapter_seconds,0.1..=7200.0);
                            if ui.button("Tách chương đã chọn").clicked() { intent=Some(Intent::Job(AudiobookAction::Split,true)); }
                        });
                    }
                }
            }

            let outputs = book.files().cloned().collect::<Vec<_>>();
            let o = &mut book.options;
            ui.collapsing("Chế độ lời và giọng đọc", |ui| {
                state.dirty |= select(ui,"book-mode",&mut o.mode,&[("keep","Giữ nguyên audio gốc"),("translate","Dịch sang ngôn ngữ khác"),("retell","Kể lại bằng AI")],self.filters.entry("book-mode").or_default());
                let mut source = vec![("auto","Tự nhận diện")];
                source.extend(supermooo_core::languages::ALL.iter().copied().filter(|(code,_)|*code!="auto"));
                ui.label("Ngôn ngữ nguồn");
                state.dirty |= select(ui,"book-source-lang",&mut o.source_language,&source,self.filters.entry("book-source-lang").or_default());
                if o.mode != "keep" {
                    ui.label("Ngôn ngữ đích");
                    state.dirty |= select(ui,"book-target-lang",&mut o.target_language,&source[1..],self.filters.entry("book-target-lang").or_default());
                    if o.mode == "translate" {
                        ui.label("Ngữ cảnh dịch");
                        state.dirty |= ui.text_edit_singleline(&mut o.translation_context).changed();
                    } else {
                        state.dirty |= select(ui,"book-style",&mut o.retell_style,&[("summary","Tóm tắt ngắn"),("retell","Kể lại đầy đủ"),("keypoints","Tóm tắt ý chính")],self.filters.entry("book-style").or_default());
                        state.dirty |= option_text(ui,"Nhà cung cấp LLM (trống dùng S16)",&mut o.llm_provider);
                        state.dirty |= option_text(ui,"Model LLM (tuỳ chọn)",&mut o.llm_model);
                        ui.label("Yêu cầu thêm");
                        state.dirty |= ui.text_edit_multiline(&mut o.retell_extra).changed();
                    }
                    if ui.button("Chuẩn bị lời (pha 1)").clicked() { intent=Some(Intent::Job(AudiobookAction::Prepare,false)); }
                    if ui.add_enabled(state.selected<book.chapters.len(),egui::Button::new("Chuẩn bị lại chương này")).clicked() { intent=Some(Intent::Job(AudiobookAction::Prepare,true)); }
                }
                ui.label("Giọng đọc");
                select(ui,"book-voice-family",&mut state.voice_family,&[("","Tất cả model native"),("edge","Microsoft Edge"),("openai","OpenAI TTS"),("gemini","Gemini TTS"),("elevenlabs","ElevenLabs"),("google","Google Cloud TTS")],self.filters.entry("book-voice-family").or_default());
                if ui.button("Tải danh sách giọng").clicked() { load_voices = true; }
                if state.voice_request.is_some() { ui.spinner(); }
                if !state.voices.is_empty() {
                    let voices: Vec<_> = state.voices.iter().map(|voice| (voice.id.as_str(), voice.name.as_str())).collect();
                    state.dirty |= select(ui,"book-voice",&mut o.voice_id,&voices,self.filters.entry("book-voice").or_default());
                }
                ui.collapsing("Nhập ID giọng", |ui| {
                    state.dirty |= ui.text_edit_singleline(&mut o.voice_id).changed();
                });
                state.dirty |= drag(ui,"Tốc độ",&mut o.speed,0.5..=2.0);
                if ui.add_enabled(!o.voice_id.trim().is_empty() && state.selected<book.chapters.len(),egui::Button::new("Nghe thử lời chương")).clicked() { intent=Some(Intent::Job(AudiobookAction::Preview,true)); }
                if state.preview.is_some() && ui.button("Dừng nghe thử").clicked() && let Err(cause) = platform::play_wav(None) { error=Some(cause.to_string()); }
            });
            ui.collapsing("Âm thanh", |ui| {
                state.dirty |= select(ui,"book-loudness",&mut o.loudness,&[("youtube","YouTube/podcast · -16 LUFS"),("acx","ACX · -19 LUFS")],self.filters.entry("book-loudness").or_default());
                state.dirty |= drag(ui,"Nghỉ giữa chương (giây)",&mut o.chapter_gap_seconds,0.0..=10.0);
                state.dirty |= ui.checkbox(&mut o.clean_voice,"Làm sạch giọng gốc").changed();
                state.dirty |= ui.checkbox(&mut o.reuse_cache,"Dùng lại chương đã đọc").changed();
                state.dirty |= path_control(ui,"Nhạc nền có sẵn",&mut o.bgm_path,platform::pick_media_file,&mut error);
                state.dirty |= ui.add(egui::Slider::new(&mut o.bgm_volume,0.0..=1.0).text("Âm lượng nền")).changed();
            });
            ui.collapsing("Hình (video)", |ui| {
                state.dirty |= select(ui,"book-bg",&mut o.background,&[("color","Màu"),("image","Ảnh"),("video","Video lặp")],self.filters.entry("book-bg").or_default());
                if o.background=="color" {
                    ui.label("Màu nền (#RRGGBB)");
                    state.dirty |= ui.text_edit_singleline(&mut o.background_color).changed();
                } else {
                    state.dirty |= path_control(ui,"File nền",&mut o.background_path,|| Ok(platform::pick_creator_slides()?.into_iter().next()),&mut error);
                }
                state.dirty |= select(ui,"book-visualizer",&mut o.visualizer,&[("none","Tắt"),("waves","Sóng âm"),("cqt","Phổ âm")],self.filters.entry("book-visualizer").or_default());
                state.dirty |= ui.checkbox(&mut o.show_chapter_title,"Hiện tiêu đề chương").changed();
                if o.show_chapter_title { state.dirty |= drag(ui,"Hiện tiêu đề (giây)",&mut o.title_seconds,0.0..=30.0); }
                state.dirty |= ui.checkbox(&mut o.subtitles,"Phụ đề lời đọc").changed();
                let mut export = o.export.clone().unwrap_or_default();
                let mut changed = select(ui,"book-export-target",&mut export.target,supermooo_media::export::TARGETS,self.filters.entry("book-export-target").or_default());
                if export.target == "original" {
                    ui.horizontal(|ui| {
                        changed |= ui.radio_value(&mut o.height,720,"720p").changed();
                        changed |= ui.radio_value(&mut o.height,1080,"1080p").changed();
                    });
                } else {
                    changed |= select(ui,"book-export-quality",&mut export.quality,&[("draft","Nháp"),("standard","Chuẩn"),("high","Cao"),("4k","4K")],self.filters.entry("book-export-quality").or_default());
                    changed |= select(ui,"book-export-fit",&mut export.fit,&[("blur","Nền mờ"),("crop","Cắt giữa"),("bars","Viền đen")],self.filters.entry("book-export-fit").or_default());
                }
                if changed { o.export=Some(export); state.dirty=true; }
            });
            ui.collapsing("Xuất sách nói", |ui| {
                ui.horizontal_wrapped(|ui| {
                    state.dirty |= ui.checkbox(&mut o.export_video,"MP4").changed();
                    state.dirty |= ui.checkbox(&mut o.export_m4b,"M4B").changed();
                    state.dirty |= ui.checkbox(&mut o.export_mp3,"MP3").changed();
                    state.dirty |= ui.checkbox(&mut o.export_chapter_list,"Mốc chương .txt").changed();
                });
                state.dirty |= path_control(ui,"Thư mục xuất",&mut book.output_folder,||platform::pick_folder("Chọn thư mục xuất sách nói"),&mut error);
                state.dirty |= ui.checkbox(&mut o.auto_clean_temp,"Tự dọn file tạm sau khi xuất xong").changed();
                if ui.button("Dọn file tạm").clicked() { intent = Some(Intent::ReviewCleanup); }
                if ui.add_enabled(!book.chapters.is_empty(),egui::Button::new("Đọc & dựng (pha 2)")).clicked() { intent=Some(Intent::Job(AudiobookAction::Render,false)); }
                if let Some(file) = book.output_video_path.as_ref().or(book.output_m4b_path.as_ref()).or(book.output_mp3_path.as_ref()) {
                    ui.horizontal(|ui| {
                        if ui.button("Phát kết quả").clicked() && let Err(cause) = platform::open_media_file(file) { error=Some(cause.to_string()); }
                        if ui.button("Mở thư mục kết quả").clicked() && let Err(cause) = platform::reveal_file(file) { error=Some(cause.to_string()); }
                    });
                }
                for path in &outputs { ui.small(path.display().to_string()); }
            });
        });
        if state.confirm_remove {
            egui::Modal::new(egui::Id::new("audiobook_confirm_remove")).show(ui.ctx(), |ui| {
                ui.label("Bỏ chương đã chọn khỏi dự án? File nguồn vẫn nằm trên đĩa.");
                ui.horizontal(|ui| {
                    if ui.button("Giữ chương").clicked() {
                        state.confirm_remove = false;
                    }
                    if ui.button("Bỏ chương").clicked() {
                        state.confirm_remove = false;
                        if let Some(book) = &mut state.book
                            && state.selected < book.chapters.len()
                        {
                            book.chapters.remove(state.selected);
                            state.selected =
                                state.selected.min(book.chapters.len().saturating_sub(1));
                            state.dirty = true;
                        }
                    }
                });
            });
        }
        if let Some((files, bytes)) = state.confirm_clean {
            egui::Modal::new(egui::Id::new("audiobook_confirm_clean")).show(ui.ctx(), |ui| {
                ui.label(format!(
                    "Xoá {files} file trung gian ({:.1} MB) trong thư mục render?",
                    bytes as f64 / 1_048_576.0
                ));
                ui.horizontal(|ui| {
                    if ui.button("Huỷ").clicked() {
                        state.confirm_clean = None;
                    }
                    if ui.button("Dọn file tạm").clicked() {
                        state.confirm_clean = None;
                        intent = Some(Intent::Job(AudiobookAction::CleanTemp, false));
                    }
                });
            });
        }
        if state.dirty {
            ui.small("Có thay đổi chưa lưu.");
        }
        if let Some(intent) = intent
            && let Err(cause) = self.audiobook_intent(intent)
        {
            error = Some(cause.to_string());
        }
        if load_voices && let Err(cause) = self.audiobook_load_voices() {
            error = Some(cause.to_string());
        }
        if let Some(error) = error {
            self.report_error(error);
        }
        self.jobs(ui, Some("screen:S28"));
    }

    fn audiobook_intent(&mut self, intent: Intent) -> AppResult<()> {
        let state = &mut self.audiobook;
        match intent {
            Intent::New | Intent::Open => {
                if state.dirty && !save_current(state)? {
                    return Ok(());
                }
                let create = matches!(intent, Intent::New);
                let Some(path) = platform::pick_audiobook_file(create)? else {
                    return Ok(());
                };
                let book = if create {
                    let mut book = Project::new()?;
                    audiobook::save(&mut book, &path)?;
                    book
                } else {
                    audiobook::load(&path)?
                };
                state.path = Some(path);
                state.book = Some(book);
                state.selected = 0;
                state.dirty = false;
                state.preview = None;
                if let Some(id) = state.voice_request.take() {
                    self.backend.cancel(&id);
                }
                state.voice_revision = state.voice_revision.wrapping_add(1);
                state.voices.clear();
            }
            Intent::Save => {
                if save_current(state)? {
                    self.toast = Some(("Đã lưu dự án sách nói.".into(), Instant::now()));
                }
            }
            Intent::Add => {
                let files = platform::pick_audiobook_sources()?;
                if !files.is_empty() {
                    return self.audiobook_intent(Intent::Import(files));
                }
            }
            Intent::ReviewCleanup => {
                if save_current(state)? {
                    let path = state.path.as_deref().ok_or("Lưu dự án trước.")?;
                    let book = state.book.as_ref().ok_or("Mở dự án trước.")?;
                    let usage = audiobook::temp_usage(path, book)?;
                    if usage.0 == 0 {
                        self.toast = Some(("Không có file tạm để dọn.".into(), Instant::now()));
                    } else {
                        state.confirm_clean = Some(usage);
                    }
                }
            }
            Intent::Import(files) => {
                if save_current(state)? {
                    let command = AudiobookCommand {
                        action: AudiobookAction::Import,
                        project_path: state.path.clone().ok_or("Lưu dự án trước.")?,
                        files,
                        ..Default::default()
                    };
                    state.pending = Some(self.backend.submit_audiobook(
                        &self.runtime,
                        command,
                        self.events.clone(),
                    )?);
                }
            }
            Intent::Job(action, selected) => {
                if !save_current(state)? {
                    return Ok(());
                }
                let chapter_id = if selected {
                    Some(
                        state
                            .book
                            .as_ref()
                            .and_then(|book| book.chapters.get(state.selected))
                            .ok_or("Chọn chương trước.")?
                            .id
                            .clone(),
                    )
                } else {
                    None
                };
                let command = AudiobookCommand {
                    action,
                    project_path: state.path.clone().ok_or("Lưu dự án trước.")?,
                    chapter_id,
                    silence: state.silence,
                    ..Default::default()
                };
                state.pending = Some(self.backend.submit_audiobook(
                    &self.runtime,
                    command,
                    self.events.clone(),
                )?);
            }
        }
        Ok(())
    }
}

fn save_current(state: &mut State) -> AppResult<bool> {
    let book = state
        .book
        .as_mut()
        .ok_or("Tạo hoặc mở dự án sách nói trước.")?;
    if state.path.is_none() {
        state.path = platform::pick_audiobook_file(true)?;
    }
    let Some(path) = &state.path else {
        return Ok(false);
    };
    if state.dirty || !path.is_file() {
        audiobook::save(book, path)?;
        state.dirty = false;
    }
    Ok(true)
}

fn drag(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::DragValue::new(value).range(range).speed(0.1))
            .changed()
    })
    .inner
}

fn option_text(ui: &mut egui::Ui, label: &str, target: &mut Option<String>) -> bool {
    ui.label(label);
    let mut text = target.clone().unwrap_or_default();
    if ui.text_edit_singleline(&mut text).changed() {
        *target = (!text.is_empty()).then_some(text);
        true
    } else {
        false
    }
}

fn path_control(
    ui: &mut egui::Ui,
    label: &str,
    target: &mut Option<PathBuf>,
    pick: impl FnOnce() -> AppResult<Option<PathBuf>>,
    error: &mut Option<String>,
) -> bool {
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        let mut text = target
            .as_deref()
            .map(Path::display)
            .map(|value| value.to_string())
            .unwrap_or_default();
        let mut changed = ui.text_edit_singleline(&mut text).changed();
        if ui.button("Chọn…").clicked() {
            match pick() {
                Ok(Some(path)) => {
                    *target = Some(path);
                    return true;
                }
                Ok(None) => {}
                Err(cause) => *error = Some(cause.to_string()),
            }
        }
        if target.is_some() && ui.button("Bỏ chọn").clicked() {
            text.clear();
            changed = true;
        }
        if changed {
            *target = (!text.is_empty()).then(|| PathBuf::from(text));
        }
        changed
    })
    .inner
}
