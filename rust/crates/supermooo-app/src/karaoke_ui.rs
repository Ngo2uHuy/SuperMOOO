use super::{Instant, NativeApp, egui};
use crate::backend::{KaraokeAction, KaraokeCommand};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use supermooo_core::{languages, platform};
use supermooo_media::export::TARGETS;
use supermooo_workflows::karaoke::{Background, Options, ReviewLine};

#[derive(Default)]
pub(super) struct State {
    loaded: bool,
    source: String,
    lyrics_file: String,
    background_path: String,
    output_folder: String,
    prepared: String,
    ready: bool,
    options: Options,
    lines: Vec<ReviewLine>,
    warnings: Vec<String>,
    output: Option<Value>,
    pub(super) preview: crate::media_preview::MediaPreview,
    pending: Option<(String, KaraokeAction)>,
    filters: [String; 4],
}

fn optional(text: &str) -> Option<PathBuf> {
    let text = text.trim().trim_matches('"');
    (!text.is_empty()).then(|| text.into())
}

impl State {
    fn options(&self) -> Options {
        let mut options = self.options.clone();
        options.lyrics_file = optional(&self.lyrics_file);
        options.background_path = optional(&self.background_path);
        options.output_folder = optional(&self.output_folder);
        options
    }

    fn load(&mut self, value: &Value) {
        if let Ok(options) = serde_json::from_value::<Options>(value["options"].clone()) {
            self.background_path = options
                .background_path
                .as_deref()
                .map_or_else(String::new, |p| p.to_string_lossy().into_owned());
            self.output_folder = options
                .output_folder
                .as_deref()
                .map_or_else(String::new, |p| p.to_string_lossy().into_owned());
            self.options = options;
        }
        self.prepared = value["prepared"].as_str().unwrap_or_default().to_owned();
    }
}

impl NativeApp {
    pub(super) fn karaoke_preview_panel(&mut self, context: &egui::Context) {
        if !self.karaoke.preview.has_source() {
            return;
        }
        let occluded = self.show_help
            || self.confirm_exit
            || !self.errors.is_empty()
            || self.confirm_retry.is_some()
            || self.confirm_restart.is_some();
        if let Some(error) = egui::SidePanel::right("karaoke-preview")
            .min_width(280.0)
            .default_width(400.0)
            .resizable(true)
            .show(context, |ui| self.karaoke.preview.show(ui, occluded))
            .inner
        {
            self.report_error(error);
        }
    }
    fn submit_karaoke(&mut self, action: KaraokeAction) {
        if self.karaoke.pending.is_some() {
            return;
        }
        let state = &self.karaoke;
        let command = KaraokeCommand {
            action,
            source: optional(&state.source).unwrap_or_default(),
            prepared: optional(&state.prepared).unwrap_or_default(),
            options: if action == KaraokeAction::ReadPrepared {
                Options::default()
            } else {
                state.options()
            },
        };
        match self
            .backend
            .submit_karaoke(&self.runtime, command, self.events.clone())
        {
            Ok(id) => {
                self.karaoke.pending = Some((id, action));
                if action != KaraokeAction::ReadPrepared {
                    self.remember_karaoke();
                }
            }
            Err(error) => self.report_error(error.to_string()),
        }
    }

    fn remember_karaoke(&mut self) {
        let mut options = self.karaoke.options();
        options.lyrics.clear();
        options.lyrics_file = None;
        let value = json!({"options":options,"prepared":self.karaoke.prepared});
        if let Err(error) = self.backend.save_screen_preferences(
            &self.runtime,
            "ui.s27.rust",
            value,
            self.events.clone(),
        ) {
            self.report_error(error.to_string());
        }
    }

    pub(super) fn karaoke_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if !self
            .karaoke
            .pending
            .as_ref()
            .is_some_and(|(pending, _)| pending == id)
        {
            return;
        }
        let (_, action) = self.karaoke.pending.take().unwrap();
        let Ok(result) = result else {
            return;
        };
        self.karaoke.warnings = result["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        if action == KaraokeAction::Render {
            self.karaoke.output = Some(result.clone());
            if self.selected == "S27"
                && let Some(path) = result["path"].as_str()
                && let Err(error) = self
                    .karaoke
                    .preview
                    .open(&self.backend.paths, Path::new(path))
            {
                self.report_error(error.to_string());
            }
            self.toast = Some((
                "Đã dựng video karaoke và các file đi kèm.".into(),
                Instant::now(),
            ));
            return;
        }
        let state = &mut self.karaoke;
        state.prepared = result["prepared"].as_str().unwrap_or_default().into();
        state.source = result["source"].as_str().unwrap_or_default().into();
        state.lines = match serde_json::from_value(result["lines"].clone()) {
            Ok(lines) => lines,
            Err(error) => {
                self.report_error(error.to_string());
                return;
            }
        };
        state.ready = true;
        if state.options.background == Background::Source && result["hasVideo"] == false {
            state.options.background = Background::Color;
        }
        state.options.lyrics = if result["lyricsSource"] == "asr" {
            state
                .lines
                .iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            result["lyrics"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n")
        };
        state.lyrics_file.clear();
        self.remember_karaoke();
        self.toast = Some(("Đã nạp lời karaoke để duyệt.".into(), Instant::now()));
    }

    pub(super) fn karaoke_panel(&mut self, ui: &mut egui::Ui) {
        if !self.karaoke.loaded {
            self.karaoke.loaded = true;
            match self.backend.settings.get("ui.s27.rust") {
                Ok(mut value) => {
                    if value["options"].is_null()
                        && let Ok(legacy) = self.backend.settings.get("ui.s27")
                    {
                        value = legacy_preferences(&legacy);
                    }
                    self.karaoke.load(&value);
                    if Path::new(&self.karaoke.prepared).is_file() {
                        self.submit_karaoke(KaraokeAction::ReadPrepared);
                    }
                }
                Err(error) => self.report_error(error.to_string()),
            }
        }
        ui.heading("Video karaoke");
        let mut submit = None;
        let mut error = None;
        let state = &mut self.karaoke;
        ui.add_enabled_ui(state.pending.is_none(), |ui| {
            ui.horizontal(|ui| {
                ui.label("Bài hát");
                let changed = ui.text_edit_singleline(&mut state.source).changed();
                let picked = if ui.button("Chọn video hoặc audio…").clicked() {
                    set_path(&mut state.source, platform::pick_media_file(), &mut error)
                } else {
                    false
                };
                if changed || picked {
                    state.ready = false;
                }
            });
            ui.horizontal(|ui| {
                ui.label("Ngôn ngữ");
                let choices = std::iter::once(("auto", "Tự nhận diện"))
                    .chain(languages::ALL.iter().copied())
                    .collect::<Vec<_>>();
                super::ai_settings::select(
                    ui,
                    "karaoke-lang",
                    &mut state.options.language,
                    &choices,
                    &mut state.filters[0],
                );
                super::ai_settings::select(
                    ui,
                    "karaoke-model",
                    &mut state.options.separation_quality,
                    &[
                        ("roformer", "Tách giọng chất lượng cao"),
                        ("mdx", "Tách giọng nhanh"),
                    ],
                    &mut state.filters[1],
                );
            });
            ui.label("Lời bài hát, mỗi dòng một câu");
            ui.add(
                egui::TextEdit::multiline(&mut state.options.lyrics)
                    .desired_rows(8)
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal(|ui| {
                ui.label("File TXT hoặc LRC (khi ô lời trống)");
                ui.text_edit_singleline(&mut state.lyrics_file);
                if ui.button("Chọn file lời…").clicked()
                    && set_path(
                        &mut state.lyrics_file,
                        platform::pick_karaoke_lyrics(),
                        &mut error,
                    )
                {
                    state.options.lyrics.clear();
                }
            });
            if ui
                .add_enabled(
                    Path::new(&state.source).is_file(),
                    egui::Button::new("Chuẩn bị lời"),
                )
                .clicked()
            {
                submit = Some(KaraokeAction::Prepare);
            }
            ui.horizontal(|ui| {
                ui.label("Lời đã chuẩn bị (.json)");
                if ui.text_edit_singleline(&mut state.prepared).changed() {
                    state.ready = false;
                }
                if ui.button("Chọn file…").clicked()
                    && set_path(
                        &mut state.prepared,
                        platform::pick_subtitle_file(false, true),
                        &mut error,
                    )
                {
                    state.ready = false;
                    submit = Some(KaraokeAction::ReadPrepared);
                }
                if ui
                    .add_enabled(
                        Path::new(&state.prepared).is_file(),
                        egui::Button::new("Mở lời"),
                    )
                    .clicked()
                {
                    submit = Some(KaraokeAction::ReadPrepared);
                }
            });
            if state.ready {
                ui.collapsing("Mốc lời và từ cần soát", |ui| {
                    egui::ScrollArea::vertical().max_height(210.0).show_rows(
                        ui,
                        ui.spacing().interact_size.y,
                        state.lines.len(),
                        |ui, range| {
                            for line in &state.lines[range] {
                                ui.horizontal(|ui| {
                                    ui.monospace(format!("{:.2}–{:.2}", line.start, line.end));
                                    ui.label(&line.text);
                                    if !line.doubtful.is_empty() {
                                        ui.label(line.doubtful.join(", "));
                                    }
                                });
                            }
                        },
                    );
                });
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label("Nền");
                for (value, label) in [
                    (Background::Source, "Video nguồn"),
                    (Background::Video, "Video khác"),
                    (Background::Image, "Ảnh"),
                    (Background::Color, "Màu"),
                ] {
                    ui.selectable_value(&mut state.options.background, value, label);
                }
            });
            match state.options.background {
                Background::Video | Background::Image => {
                    ui.horizontal(|ui| {
                        ui.text_edit_singleline(&mut state.background_path);
                        if ui.button("Chọn nền…").clicked() {
                            let picked = if state.options.background == Background::Image {
                                platform::pick_image_files()
                            } else {
                                platform::pick_movie_files()
                            };
                            set_path(
                                &mut state.background_path,
                                picked.map(|paths| paths.into_iter().next()),
                                &mut error,
                            );
                        }
                        if state.options.background == Background::Image {
                            ui.checkbox(&mut state.options.zoom, "Phóng chậm ảnh nền");
                        }
                    });
                }
                Background::Color => {
                    color_field(ui, "Màu nền", &mut state.options.background_color)
                }
                _ => {}
            }
            ui.horizontal_wrapped(|ui| {
                color_field(ui, "Màu chữ", &mut state.options.text_color);
                color_field(ui, "Màu đã hát", &mut state.options.sung_color);
                ui.label("Font (trống = tự chọn)");
                ui.text_edit_singleline(&mut state.options.font_name);
            });
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::DragValue::new(&mut state.options.vocal_volume)
                        .range(0.0..=0.30)
                        .speed(0.01)
                        .prefix("Giữ giọng gốc "),
                );
                ui.add(
                    egui::DragValue::new(&mut state.options.pitch_semitones)
                        .range(-6..=6)
                        .prefix("Tone ")
                        .suffix(" bán cung"),
                );
                ui.add(
                    egui::DragValue::new(&mut state.options.tempo_percent)
                        .range(80..=120)
                        .prefix("Tốc độ ")
                        .suffix("%"),
                );
                ui.add(
                    egui::DragValue::new(&mut state.options.lyrics_offset)
                        .range(-1.0..=1.0)
                        .speed(0.02)
                        .prefix("Lệch lời ")
                        .suffix(" giây"),
                );
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut state.options.show_title, "Hiện tên bài");
                ui.add_enabled(
                    state.options.show_title,
                    egui::TextEdit::singleline(&mut state.options.title).hint_text("Tên bài"),
                );
            });
            ui.horizontal(|ui| {
                ui.label("Xuất cho");
                let mut export = state.options.export.clone().unwrap_or_default();
                let changed = super::ai_settings::select(
                    ui,
                    "karaoke-export",
                    &mut export.target,
                    TARGETS,
                    &mut state.filters[2],
                );
                let quality = super::ai_settings::select(
                    ui,
                    "karaoke-quality",
                    &mut export.quality,
                    &[
                        ("draft", "Nháp"),
                        ("standard", "Tiêu chuẩn"),
                        ("high", "Cao"),
                        ("4k", "4K"),
                    ],
                    &mut state.filters[3],
                );
                if changed || quality {
                    state.options.export = (export.target != "original").then_some(export);
                }
            });
            ui.horizontal(|ui| {
                ui.label("Thư mục xuất");
                ui.text_edit_singleline(&mut state.output_folder);
                if ui.button("Chọn thư mục…").clicked() {
                    set_path(
                        &mut state.output_folder,
                        platform::pick_folder("Chọn thư mục xuất karaoke"),
                        &mut error,
                    );
                }
            });
            if ui
                .add_enabled(state.ready, egui::Button::new("Dựng video karaoke"))
                .clicked()
            {
                submit = Some(KaraokeAction::Render);
            }
        });
        if let Some(error) = error {
            self.report_error(error);
        }
        if let Some(action) = submit {
            self.submit_karaoke(action);
        }
        for warning in &self.karaoke.warnings {
            ui.label(warning);
        }
        if let Some(output) = &self.karaoke.output {
            let mut error = None;
            for (key, label) in [
                ("path", "Xem video"),
                ("outputAudio", "Nghe nhạc không lời"),
                ("assFile", "Mở thư mục file ASS/LRC"),
            ] {
                if let Some(path) = output[key].as_str()
                    && ui.button(label).clicked()
                {
                    let path = Path::new(path);
                    let result = if key == "path" {
                        self.karaoke.preview.open(&self.backend.paths, path)
                    } else if key == "assFile" {
                        platform::reveal_file(path)
                    } else {
                        platform::open_media_file(path)
                    };
                    if let Err(e) = result {
                        error = Some(e.to_string());
                    }
                }
            }
            if let Some(error) = error {
                self.report_error(error);
            }
        }
        ui.collapsing("Gắn phụ đề SRT/ASS có sẵn", |ui| {
            self.karaoke_burn_panel(ui)
        });
        self.jobs(ui, Some("screen:S27"));
    }
}

fn legacy_preferences(value: &Value) -> Value {
    use supermooo_data::settings::field;
    let mut options = serde_json::to_value(Options::default()).unwrap_or_default();
    let from = |key| field(value, key);
    for (old, new) in [
        ("Language", "language"),
        ("SeparationQuality", "separationQuality"),
        ("BackgroundColor", "backgroundColor"),
        ("TextColor", "textColor"),
        ("SungColor", "sungColor"),
        ("FontName", "fontName"),
        ("ShowTitle", "showTitle"),
        ("Zoom", "zoom"),
        ("OutputFolder", "outputFolder"),
        ("Export", "export"),
        ("LyricsOffset", "lyricsOffset"),
    ] {
        if let Some(old) = from(old).filter(|v| !v.is_null() && v.as_str() != Some("")) {
            options[new] = old.clone();
        }
    }
    if let Some(percent) = from("VocalPercent").and_then(Value::as_f64) {
        options["vocalVolume"] = json!((percent / 100.0).clamp(0.0, 0.3));
    }
    if let Some(kind) = from("AudioBackground").and_then(Value::as_str) {
        let path_key = match kind {
            "image" => Some("BackgroundImage"),
            "video" => Some("BackgroundVideo"),
            _ => None,
        };
        if let Some(path) = path_key
            .and_then(from)
            .and_then(Value::as_str)
            .filter(|p| Path::new(p).is_file())
        {
            options["background"] = json!(kind);
            options["backgroundPath"] = json!(path);
        } else if kind == "color" {
            options["background"] = json!("color");
        }
    }
    json!({"options":options,"prepared":from("PreparedFile").and_then(Value::as_str)})
}

fn color_field(ui: &mut egui::Ui, label: &str, value: &mut String) {
    ui.label(label);
    let mut color = egui::Color32::from_hex(value)
        .unwrap_or(egui::Color32::WHITE)
        .to_array();
    let mut rgb = [color[0], color[1], color[2]];
    if ui.color_edit_button_srgb(&mut rgb).changed() {
        color[..3].copy_from_slice(&rgb);
        *value = format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2]);
    }
}

fn set_path(
    target: &mut String,
    result: supermooo_core::AppResult<Option<PathBuf>>,
    error: &mut Option<String>,
) -> bool {
    match result {
        Ok(Some(path)) => {
            *target = path.to_string_lossy().into_owned();
            true
        }
        Ok(None) => false,
        Err(e) => {
            *error = Some(e.to_string());
            false
        }
    }
}
