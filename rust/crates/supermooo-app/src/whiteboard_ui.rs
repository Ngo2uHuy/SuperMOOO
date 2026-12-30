use super::{NativeApp, egui};
use crate::backend::{WhiteboardCommand, WhiteboardScene};
use serde_json::Value;
use std::path::PathBuf;
use supermooo_media::whiteboard::{DrawingOptions, Hand};

#[derive(Default)]
pub(super) struct State {
    topics: String,
    voice: String,
    aspect: String,
    output: String,
    scene_count: String,
    watermark: String,
    watermark_position: String,
    logo_path: String,
    logo_position: String,
    drawing: DrawingOptions,
    hand_path: String,
    manifest_path: String,
    manifests: Vec<String>,
    loaded_manifest: Option<PathBuf>,
    scenes: Vec<WhiteboardScene>,
    selected_scene: usize,
    needs_rebuild: bool,
    repair_prompt: String,
    repair_narration: String,
    pending: Option<String>,
    status: String,
}

impl State {
    fn select_scene(&mut self, index: usize) {
        self.selected_scene = index;
        if let Some(scene) = self.scenes.get(index) {
            self.repair_prompt.clone_from(&scene.image_prompt);
            self.repair_narration.clone_from(&scene.narration);
        }
    }
}

impl NativeApp {
    fn whiteboard_submit(&mut self, command: WhiteboardCommand) {
        match self
            .backend
            .submit_whiteboard(&self.runtime, command, self.events.clone())
        {
            Ok(id) => self.whiteboard.pending = Some(id),
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn whiteboard_finished(&mut self, id: &str, outcome: &Result<Value, String>) {
        if self.whiteboard.pending.as_deref() != Some(id) {
            return;
        }
        self.whiteboard.pending = None;
        let mut load = None;
        self.whiteboard.status = match outcome {
            Ok(value) => {
                if let Some(rows) = value["whiteboardManifests"].as_array() {
                    let paths: Vec<_> = rows
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect();
                    if let Some(first) = paths.first() {
                        self.whiteboard.manifest_path.clone_from(first);
                        load = Some(PathBuf::from(first));
                    }
                    self.whiteboard.manifests = paths;
                }
                if let (Some(path), Ok(scenes)) = (
                    value["manifest"].as_str(),
                    serde_json::from_value::<Vec<WhiteboardScene>>(value["scenes"].clone()),
                ) {
                    if value["whiteboardRepair"].as_str() == Some("import") {
                        self.whiteboard.manifest_path = path.to_owned();
                    }
                    let path = PathBuf::from(path);
                    let same_project = self.whiteboard.loaded_manifest.as_ref() == Some(&path);
                    let index = if same_project {
                        self.whiteboard
                            .selected_scene
                            .min(scenes.len().saturating_sub(1))
                    } else {
                        0
                    };
                    self.whiteboard.loaded_manifest = Some(path);
                    self.whiteboard.scenes = scenes;
                    self.whiteboard.needs_rebuild =
                        value["needsRebuild"].as_bool().unwrap_or(false);
                    self.whiteboard.select_scene(index);
                }
                match value["whiteboardRepair"].as_str() {
                    Some("import") => format!(
                        "Đã nhập {} cảnh từ dự án WPF.",
                        self.whiteboard.scenes.len()
                    ),
                    Some("load") => format!("Đã mở {} cảnh.", self.whiteboard.scenes.len()),
                    Some("lock") => "Đã cập nhật khóa cảnh.".into(),
                    Some("image") => "Đã tạo lại ảnh cảnh.".into(),
                    Some("voice") => "Đã đọc lại lời cảnh.".into(),
                    Some("rebuild") => "Đã dựng lại video.".into(),
                    _ => format!("Đã dựng {} video.", value["count"].as_u64().unwrap_or(0)),
                }
            }
            Err(error) => error.clone(),
        };
        if let Some(manifest) = load {
            self.whiteboard_submit(WhiteboardCommand::Load { manifest });
        }
    }

    pub(super) fn whiteboard_panel(&mut self, ui: &mut egui::Ui) {
        let busy = self.whiteboard.pending.is_some();
        if self.whiteboard.aspect.is_empty() {
            self.whiteboard.aspect = "16:9".into();
        }
        if self.whiteboard.voice.is_empty() {
            self.whiteboard.voice = "cpp_vieneu_ngoc_huyen".into();
        }
        if self.whiteboard.scene_count.is_empty() {
            self.whiteboard.scene_count = "6".into();
        }
        if self.whiteboard.watermark_position.is_empty() {
            self.whiteboard.watermark_position = "TL".into();
        }
        if self.whiteboard.logo_position.is_empty() {
            self.whiteboard.logo_position = "TR".into();
        }
        ui.heading("Video vẽ tay AI");
        ui.label("Chủ đề (mỗi dòng một video)");
        ui.text_edit_multiline(&mut self.whiteboard.topics);
        ui.horizontal(|ui| {
            ui.label("Watermark");
            ui.text_edit_singleline(&mut self.whiteboard.watermark);
            ui.label("Vị trí TL/TR/BL/BR");
            ui.text_edit_singleline(&mut self.whiteboard.watermark_position);
        });
        ui.horizontal(|ui| {
            ui.label("Logo PNG");
            ui.text_edit_singleline(&mut self.whiteboard.logo_path);
            ui.label("Vị trí TL/TR/BL/BR");
            ui.text_edit_singleline(&mut self.whiteboard.logo_position);
        });
        ui.collapsing("Hiệu ứng vẽ tay", |ui| {
            let drawing = &mut self.whiteboard.drawing;
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Slider::new(&mut drawing.draw_speed, 0.5..=3.0).text("Tốc độ vẽ"));
                ui.add(
                    egui::Slider::new(&mut drawing.color_fade_sec, 0.0..=3.0)
                        .text("Chuyển màu (giây)"),
                );
                ui.add(
                    egui::Slider::new(&mut drawing.tail_hold_sec, 0.0..=2.0)
                        .text("Giữ khung cuối (giây)"),
                );
            });
            let hand_label = match drawing.hand {
                Hand::None => "Không hiện tay",
                Hand::GoldPen => "Bút máy mạ vàng",
                Hand::Custom => "Ảnh tay tùy chỉnh",
            };
            egui::ComboBox::from_id_salt("whiteboard_hand")
                .selected_text(hand_label)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut drawing.hand, Hand::GoldPen, "Bút máy mạ vàng");
                    ui.selectable_value(&mut drawing.hand, Hand::None, "Không hiện tay");
                    ui.selectable_value(&mut drawing.hand, Hand::Custom, "Ảnh tay tùy chỉnh");
                });
            if drawing.hand == Hand::Custom {
                ui.horizontal(|ui| {
                    ui.label("Ảnh tay PNG");
                    ui.text_edit_singleline(&mut self.whiteboard.hand_path);
                });
            }
        });
        ui.horizontal(|ui| {
            ui.label("Voice ID");
            ui.text_edit_singleline(&mut self.whiteboard.voice);
            ui.label("Tỉ lệ");
            ui.text_edit_singleline(&mut self.whiteboard.aspect);
            ui.label("Số cảnh");
            ui.text_edit_singleline(&mut self.whiteboard.scene_count);
            ui.label("Thư mục xuất");
            ui.text_edit_singleline(&mut self.whiteboard.output);
            if ui
                .add_enabled(!busy, egui::Button::new("Bắt đầu"))
                .clicked()
            {
                let mut drawing = self.whiteboard.drawing.clone();
                if drawing.hand == Hand::Custom && !self.whiteboard.hand_path.trim().is_empty() {
                    drawing.custom_hand_path =
                        Some(PathBuf::from(self.whiteboard.hand_path.trim()));
                }
                self.whiteboard_submit(WhiteboardCommand::Start {
                    topics: self
                        .whiteboard
                        .topics
                        .lines()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .collect(),
                    voice_id: self.whiteboard.voice.clone(),
                    aspect: self.whiteboard.aspect.clone(),
                    fps: 30,
                    output_folder: (!self.whiteboard.output.trim().is_empty())
                        .then(|| PathBuf::from(self.whiteboard.output.trim())),
                    scene_count: self
                        .whiteboard
                        .scene_count
                        .trim()
                        .parse()
                        .unwrap_or(6)
                        .clamp(1, 30),
                    script_provider: None,
                    script_model: None,
                    image_provider: None,
                    watermark_text: self.whiteboard.watermark.clone(),
                    watermark_position: self.whiteboard.watermark_position.clone(),
                    logo_path: (!self.whiteboard.logo_path.trim().is_empty())
                        .then(|| PathBuf::from(self.whiteboard.logo_path.trim())),
                    logo_position: self.whiteboard.logo_position.clone(),
                    drawing,
                });
            }
        });
        ui.label(format!("Trạng thái: {}", self.whiteboard.status));
        ui.separator();
        ui.heading("Sửa cảnh");
        let mut open = false;
        ui.add_enabled_ui(!busy, |ui| {
            if self.whiteboard.manifests.len() > 1 {
                egui::ComboBox::from_id_salt("whiteboard_recent")
                    .selected_text("Video vừa dựng")
                    .show_ui(ui, |ui| {
                        for path in &self.whiteboard.manifests {
                            let name = PathBuf::from(path);
                            let label = name.file_stem().unwrap_or_default().to_string_lossy();
                            if ui
                                .selectable_label(self.whiteboard.manifest_path == *path, label)
                                .clicked()
                            {
                                self.whiteboard.manifest_path.clone_from(path);
                                open = true;
                            }
                        }
                    });
            }
            ui.horizontal(|ui| {
                ui.label("Tệp .whiteboard.json hoặc repair/state.json");
                ui.text_edit_singleline(&mut self.whiteboard.manifest_path);
                open |= ui
                    .add_enabled(
                        !self.whiteboard.manifest_path.trim().is_empty(),
                        egui::Button::new("Mở danh sách cảnh"),
                    )
                    .clicked();
            });
        });
        let manifest = PathBuf::from(self.whiteboard.manifest_path.trim());
        if open {
            let command = if manifest
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("state.json"))
            {
                WhiteboardCommand::ImportLegacy { state: manifest }
            } else {
                WhiteboardCommand::Load { manifest }
            };
            self.whiteboard_submit(command);
        } else if self.whiteboard.loaded_manifest.as_ref() == Some(&manifest) {
            self.whiteboard_scene_editor(ui, manifest);
        }
        ui.add_space(16.0);
        self.jobs(ui, Some("screen:S18"));
    }

    fn whiteboard_scene_editor(&mut self, ui: &mut egui::Ui, manifest: PathBuf) {
        let state = &mut self.whiteboard;
        let mut command = None;
        ui.add_enabled_ui(state.pending.is_none(), |ui| {
            let mut selected = state.selected_scene;
            egui::ComboBox::from_id_salt("whiteboard_scene")
                .selected_text(format!("Cảnh {}", selected + 1))
                .show_ui(ui, |ui| {
                    for (index, scene) in state.scenes.iter().enumerate() {
                        let suffix = if scene.locked { " · Đã khóa" } else { "" };
                        ui.selectable_value(
                            &mut selected,
                            index,
                            format!("Cảnh {}{suffix}", index + 1),
                        );
                    }
                });
            if selected != state.selected_scene {
                state.select_scene(selected);
            }
            let Some(scene) = state.scenes.get(selected) else {
                return;
            };
            let number = selected + 1;
            let locked = scene.locked;
            ui.add_enabled_ui(!locked, |ui| {
                ui.label("Prompt ảnh");
                ui.text_edit_multiline(&mut state.repair_prompt);
                if ui
                    .add_enabled(
                        !state.repair_prompt.trim().is_empty(),
                        egui::Button::new("Sửa ảnh"),
                    )
                    .clicked()
                {
                    command = Some(WhiteboardCommand::RepairImage {
                        manifest: manifest.clone(),
                        scene: number,
                        prompt: state.repair_prompt.clone(),
                    });
                }
                ui.label("Lời đọc");
                ui.text_edit_multiline(&mut state.repair_narration);
                if ui
                    .add_enabled(
                        !state.repair_narration.trim().is_empty(),
                        egui::Button::new("Đọc lại lời cảnh"),
                    )
                    .clicked()
                {
                    command = Some(WhiteboardCommand::RewriteVoice {
                        manifest: manifest.clone(),
                        scene: number,
                        narration: state.repair_narration.clone(),
                    });
                }
            });
            ui.horizontal(|ui| {
                if ui
                    .button(if locked {
                        "Mở khóa cảnh"
                    } else {
                        "Khóa cảnh"
                    })
                    .clicked()
                {
                    command = Some(WhiteboardCommand::SetLocked {
                        manifest: manifest.clone(),
                        scene: number,
                        locked: !locked,
                    });
                }
                if ui.button("Dựng lại video").clicked() {
                    command = Some(WhiteboardCommand::Rebuild { manifest });
                }
                if state.needs_rebuild {
                    ui.label("Có thay đổi chờ dựng lại.");
                }
            });
        });
        if let Some(command) = command {
            self.whiteboard_submit(command);
        }
    }
}
