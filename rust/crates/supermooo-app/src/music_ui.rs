use super::{NativeApp, combo, egui, platform, ui_style};
use crate::backend::{MusicCommand, MusicProject, MusicTrack};
use serde_json::Value;
use std::path::PathBuf;

#[path = "music_suno_ui.rs"]
mod suno_ui;

#[derive(Default)]
pub(super) struct State {
    path: String,
    title: String,
    theme: String,
    files: String,
    suno: suno_ui::State,
    destinations: std::collections::HashSet<String>,
    destination_search: String,
    post_title: String,
    description: String,
    schedule_privacy: String,
    schedule_delay_minutes: i64,
    schedule_spacing_minutes: Option<i64>,
    schedule_daily_limit: Option<usize>,
    schedule_mode: String,
    schedule_confirmation: Option<MusicCommand>,
    selected_track: usize,
    playlist_description: String,
    provider_search: String,
    plan_count: usize,
    plan_provider: String,
    plan_model: String,
    plan_provider_search: String,
    image_provider: String,
    image_provider_search: String,
    ace_step_url: Option<String>,
    project: Option<MusicProject>,
    pending: Option<(String, Option<PathBuf>)>,
    status: String,
    pub(super) preview: crate::media_preview::MediaPreview,
}

impl NativeApp {
    fn music_draft(&self) -> Option<Box<MusicProject>> {
        let mut project = self.music.project.clone()?;
        project.title = self.music.title.trim().chars().take(200).collect();
        project.theme = self.music.theme.trim().chars().take(4000).collect();
        project.description = self
            .music
            .playlist_description
            .trim()
            .chars()
            .take(10000)
            .collect();
        Some(Box::new(project))
    }

    fn music_submit(&mut self, command: MusicCommand) {
        let reload = match &command {
            MusicCommand::Plan { path, .. }
            | MusicCommand::GenerateImages { path, .. }
            | MusicCommand::Generate { path, .. } => Some(path.clone()),
            _ => None,
        };
        match self
            .backend
            .submit_music(&self.runtime, command, self.events.clone())
        {
            Ok(id) => self.music.pending = Some((id, reload)),
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn music_finished(&mut self, id: &str, outcome: &Result<Value, String>) {
        if self
            .music
            .pending
            .as_ref()
            .is_none_or(|(pending, _)| pending != id)
        {
            return;
        }
        let reload = self.music.pending.take().and_then(|(_, path)| path);
        match outcome {
            Ok(value) => {
                if let Some(project) = value
                    .get("musicProject")
                    .and_then(|v| serde_json::from_value::<MusicProject>(v.clone()).ok())
                {
                    if self
                        .music
                        .project
                        .as_ref()
                        .is_some_and(|old| old.id != project.id)
                        && let Err(error) = self.music.preview.clear()
                    {
                        self.report_error(error.to_string());
                    }
                    self.music.title.clone_from(&project.title);
                    self.music.theme.clone_from(&project.theme);
                    self.music
                        .playlist_description
                        .clone_from(&project.description);
                    self.music.selected_track = self
                        .music
                        .selected_track
                        .min(project.tracks.len().saturating_sub(1));
                    self.music.project = Some(project);
                }
                self.music.status = if value.get("saved").and_then(Value::as_bool) == Some(true) {
                    "Đã lưu dự án.".into()
                } else if value.get("imported").is_some() {
                    "Đã nhập nhạc vào playlist.".into()
                } else if value.get("audio").is_some() {
                    let warnings = value["warnings"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>();
                    if warnings.is_empty() {
                        "Đã dựng playlist.".into()
                    } else {
                        format!("Đã dựng playlist. {}", warnings.join(" "))
                    }
                } else if let Some(count) = value["generated"].as_u64() {
                    if count == 0 {
                        "Nhạc hiện có đã được dùng lại.".into()
                    } else {
                        format!("Đã cập nhật nhạc cho {count} bài.")
                    }
                } else if let Some(count) = value["planned"].as_u64() {
                    format!("Đã thêm {count} bài vào kế hoạch playlist.")
                } else if let Some(count) = value["generatedImages"].as_u64() {
                    if count == 0 {
                        "Ảnh nền hiện có đã được dùng lại.".into()
                    } else {
                        format!("Đã tạo {count} ảnh nền playlist.")
                    }
                } else if let Some(status) = value["musicStatus"].as_str() {
                    self.toast = Some((status.into(), std::time::Instant::now()));
                    status.into()
                } else if let Some(rows) = value["publicationIds"].as_array() {
                    self.publishing_loaded = false;
                    let count = rows.len();
                    if count == 0 {
                        "Video đã có trong lịch của các kênh được chọn.".into()
                    } else if value["mode"] == "automatic" {
                        format!("Đã xếp lịch tự động cho {count} kênh.")
                    } else if let Some(quality) = value["quality"].as_str() {
                        format!("Đã lưu {count} bài chờ duyệt do lỗi chất lượng: {quality}")
                    } else {
                        format!("Đã lưu {count} bài chờ duyệt.")
                    }
                } else {
                    "Đã tải dự án.".into()
                };
            }
            Err(error) => {
                self.music.status = error.clone();
                self.report_error(error.clone());
                if let Some(path) = reload
                    && let Some(project) = &self.music.project
                {
                    self.music_submit(MusicCommand::Load {
                        path,
                        expected_id: Some(project.id.clone()),
                    });
                }
            }
        }
    }

    pub(super) fn music_panel(&mut self, ui: &mut egui::Ui) {
        let busy = self.music.pending.is_some();
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(ui_style::title("Dự án playlist", 20.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(project) = &self.music.project {
                        ui_style::pill(
                            ui,
                            &format!("{} bài", project.tracks.len()),
                            ui.visuals().hyperlink_color,
                        );
                    }
                });
            });
            ui.add_enabled_ui(!busy, |ui| {
                ui.columns(2, |columns| {
                    columns[0].weak("Tên playlist");
                    columns[0].add(
                        egui::TextEdit::singleline(&mut self.music.title)
                            .hint_text("Nhập tên playlist")
                            .desired_width(f32::INFINITY),
                    );
                    columns[1].weak("Tệp dự án");
                    columns[1].add(
                        egui::TextEdit::singleline(&mut self.music.path)
                            .hint_text("Đường dẫn tệp .music.json")
                            .desired_width(f32::INFINITY),
                    );
                });
                ui.collapsing("Chủ đề và mô tả", |ui| {
                    ui.weak("Chủ đề / phong cách");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.music.theme)
                            .hint_text("Ví dụ: ambient điện ảnh, ấm áp, hoài niệm")
                            .desired_width(f32::INFINITY),
                    );
                    ui.weak("Mô tả playlist");
                    ui.add(
                        egui::TextEdit::multiline(&mut self.music.playlist_description)
                            .hint_text("Mô tả playlist")
                            .desired_rows(2)
                            .desired_width(f32::INFINITY),
                    );
                });
                if let Some(project) = &self.music.project {
                    let remaining = 100 - project.tracks.len();
                    ui.collapsing("Lập kế hoạch bằng AI", |ui| {
                        let providers = std::iter::once((String::new(), "Theo cài đặt"))
                            .chain(
                                supermooo_ai::llm::SPECS
                                    .iter()
                                    .map(|item| (item.id.to_owned(), item.name)),
                            )
                            .collect::<Vec<_>>();
                        if self.music.plan_count == 0 {
                            self.music.plan_count = 5;
                        }
                        self.music.plan_count = self.music.plan_count.min(remaining.max(1));
                        ui.horizontal_wrapped(|ui| {
                            combo(
                                ui,
                                "music-plan-provider",
                                &mut self.music.plan_provider,
                                &providers,
                                &mut self.music.plan_provider_search,
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.music.plan_model)
                                    .hint_text("Model mặc định")
                                    .desired_width(150.0)
                                    .char_limit(512),
                            );
                            ui.add(
                                egui::DragValue::new(&mut self.music.plan_count)
                                    .range(1..=remaining.max(1))
                                    .suffix(" bài"),
                            );
                            if ui
                                .add_enabled(
                                    remaining > 0 && !self.music.theme.trim().is_empty(),
                                    ui_style::primary("Lập kế hoạch bằng AI"),
                                )
                                .clicked()
                            {
                                self.music_submit(MusicCommand::Plan {
                                    path: PathBuf::from(self.music.path.trim()),
                                    count: self.music.plan_count,
                                    provider: (!self.music.plan_provider.is_empty())
                                        .then(|| self.music.plan_provider.clone()),
                                    model: (!self.music.plan_model.trim().is_empty())
                                        .then(|| self.music.plan_model.trim().to_owned()),
                                    draft: self.music_draft(),
                                });
                            }
                        });
                        if self.music.theme.trim().is_empty() {
                            ui.weak("Nhập chủ đề playlist ở trên.");
                        }
                    });
                }
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!busy, ui_style::primary("Dự án mới"))
                    .clicked()
                {
                    self.music_open_project(true);
                }
                if ui.add_enabled(!busy, egui::Button::new("Mở")).clicked() {
                    self.music_open_project(false);
                }
                if ui
                    .add_enabled(!busy, egui::Button::new("Chọn tệp…"))
                    .clicked()
                {
                    match platform::pick_playlist_file(false) {
                        Ok(Some(path)) => self.music.path = path.to_string_lossy().into_owned(),
                        Ok(None) => (),
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
                if ui
                    .add_enabled(
                        !busy && self.music.project.is_some(),
                        egui::Button::new("Lưu"),
                    )
                    .clicked()
                    && let Some(project) = self.music_draft()
                {
                    self.music_submit(MusicCommand::Save {
                        path: PathBuf::from(self.music.path.trim()),
                        project,
                    });
                }
            });
        });
        ui.add_space(12.0);
        if ui.available_width() >= 750.0 {
            ui.columns(2, |columns| {
                self.music_tracks(&mut columns[0]);
                self.music_source(&mut columns[1], busy);
                columns[1].add_space(12.0);
                self.music_output(&mut columns[1], busy);
            });
        } else {
            self.music_tracks(ui);
            ui.add_space(12.0);
            self.music_source(ui, busy);
            ui.add_space(12.0);
            self.music_output(ui, busy);
        }
        ui.add_space(14.0);
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("Tác vụ của màn này");
            self.jobs(ui, Some("screen:S25"));
        });
        if self.music.schedule_confirmation.is_some() {
            let dialog =
                egui::Modal::new(egui::Id::new("music-schedule-confirm")).show(ui.ctx(), |ui| {
                    ui.heading("Xếp lịch tự động");
                    ui.label("Video playlist sẽ được đăng lên các kênh đã chọn khi đến lịch.");
                    ui.horizontal(|ui| {
                        if ui.add(ui_style::primary("Xếp lịch")).clicked()
                            && let Some(command) = self.music.schedule_confirmation.take()
                        {
                            self.music_submit(command);
                        }
                        if ui.button("Quay lại").clicked() {
                            self.music.schedule_confirmation = None;
                        }
                    });
                });
            if dialog.should_close() {
                self.music.schedule_confirmation = None;
            }
        }
    }

    pub(super) fn music_preview_panel(&mut self, context: &egui::Context) {
        if !self.music.preview.has_source() {
            return;
        }
        let occluded = self.show_help
            || self.confirm_exit
            || !self.errors.is_empty()
            || self.confirm_retry.is_some()
            || self.confirm_restart.is_some()
            || self.music.schedule_confirmation.is_some();
        let error = egui::SidePanel::right("music-preview")
            .default_width(370.0)
            .min_width(280.0)
            .max_width(470.0)
            .resizable(true)
            .show(context, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Nghe / xem trước");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Đóng").clicked()
                            && let Err(error) = self.music.preview.clear()
                        {
                            self.report_error(error.to_string());
                        }
                    });
                });
                if let Some(path) = self.music.preview.source_path() {
                    ui.add(
                        egui::Label::new(path.file_name().unwrap_or_default().to_string_lossy())
                            .truncate(),
                    )
                    .on_hover_text(path.display().to_string());
                }
                self.music.preview.show(ui, occluded)
            })
            .inner;
        if let Some(error) = error {
            self.report_error(error);
        }
    }

    fn music_open_project(&mut self, create: bool) {
        let path = if create || self.music.path.trim().is_empty() {
            match platform::pick_playlist_file(create) {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(error) => {
                    self.report_error(error.to_string());
                    return;
                }
            }
        } else {
            PathBuf::from(self.music.path.trim())
        };
        self.music.path = path.to_string_lossy().into_owned();
        self.music_submit(if create {
            MusicCommand::New {
                path,
                title: self.music.title.clone(),
            }
        } else {
            MusicCommand::Load {
                path,
                expected_id: None,
            }
        });
    }

    fn music_source(&mut self, ui: &mut egui::Ui, busy: bool) {
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("Nguồn nhạc");
            ui.add(
                egui::TextEdit::multiline(&mut self.music.files)
                    .hint_text("Mỗi dòng một đường dẫn tệp audio")
                    .desired_rows(3)
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new("Chọn audio…"))
                    .clicked()
                {
                    match platform::pick_playlist_audio() {
                        Ok(files) if !files.is_empty() => {
                            self.music.files = files
                                .iter()
                                .map(|p| p.to_string_lossy())
                                .collect::<Vec<_>>()
                                .join("\n");
                        }
                        Ok(_) => (),
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
                if ui
                    .add_enabled(!busy, egui::Button::new("Nhập nhạc"))
                    .clicked()
                {
                    let files = self
                        .music
                        .files
                        .lines()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from)
                        .collect();
                    self.music_submit(MusicCommand::Import {
                        path: PathBuf::from(self.music.path.trim()),
                        files,
                        draft: self.music_draft(),
                    });
                }
                if ui
                    .add_enabled(
                        !busy
                            && self.music.project.as_ref().is_some_and(|project| {
                                project
                                    .tracks
                                    .iter()
                                    .any(|track| track.provider_id != "import")
                            }),
                        egui::Button::new("Tạo nhạc playlist"),
                    )
                    .clicked()
                {
                    self.music_submit(MusicCommand::Generate {
                        path: PathBuf::from(self.music.path.trim()),
                        track_index: None,
                        draft: self.music_draft(),
                    });
                }
            });
            ui.separator();
            ui.collapsing("Ảnh nền playlist", |ui| {
                let choices = [
                    (String::new(), "Theo bài hoặc cài đặt"),
                    ("pollinations".into(), "Pollinations"),
                    ("openai".into(), "OpenAI"),
                    ("gemini".into(), "Gemini"),
                    ("sdwebui".into(), "Stable Diffusion WebUI"),
                ];
                ui.horizontal_wrapped(|ui| {
                    combo(
                        ui,
                        "music-image-provider",
                        &mut self.music.image_provider,
                        &choices,
                        &mut self.music.image_provider_search,
                    );
                    if ui
                        .add_enabled(
                            !busy
                                && self.music.project.as_ref().is_some_and(|project| {
                                    project
                                        .tracks
                                        .iter()
                                        .any(|track| !track.image_prompt.trim().is_empty())
                                }),
                            egui::Button::new("Tạo ảnh nền playlist"),
                        )
                        .clicked()
                    {
                        self.music_submit(MusicCommand::GenerateImages {
                            path: PathBuf::from(self.music.path.trim()),
                            provider: (!self.music.image_provider.is_empty())
                                .then(|| self.music.image_provider.clone()),
                            draft: self.music_draft(),
                        });
                    }
                });
            });
            ui.separator();
            ui.collapsing("ACE-Step trên máy cá nhân", |ui| {
                let url = self.music.ace_step_url.get_or_insert_with(|| {
                    self.backend
                        .settings
                        .get("ai.music")
                        .ok()
                        .and_then(|settings| {
                            supermooo_data::settings::field(&settings, "AceStepUrl")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        })
                        .unwrap_or_else(|| "http://127.0.0.1:8001".into())
                });
                ui.label("URL API server");
                ui.add(egui::TextEdit::singleline(url).desired_width(f32::INFINITY));
                if ui
                    .add_enabled(!busy, egui::Button::new("Lưu URL ACE-Step"))
                    .clicked()
                {
                    let url = url.clone();
                    self.music_submit(MusicCommand::SaveAceUrl { url });
                }
            });
            ui.separator();
            ui.collapsing("Suno", |ui| self.suno_panel(ui, busy));
        });
    }

    fn music_output(&mut self, ui: &mut egui::Ui, busy: bool) {
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("Xuất playlist");
            let mut can_render = false;
            if let Some(project) = &mut self.music.project {
                ui.add_enabled_ui(!busy, |ui| {
                    ui.checkbox(&mut project.render.audio_only, "Chỉ dựng audio");
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Chuyển bài");
                        ui.add(
                            egui::DragValue::new(&mut project.render.crossfade_seconds)
                                .range(0.0..=30.0)
                                .speed(0.5)
                                .suffix(" giây"),
                        );
                        ui.label("Âm lượng");
                        ui.add(
                            egui::DragValue::new(&mut project.render.target_lufs)
                                .range(-30.0..=-9.0)
                                .speed(0.5)
                                .suffix(" LUFS"),
                        );
                    });
                    if !project.render.audio_only {
                        super::auto_reup_ui::export_picker(ui, &mut project.render.export);
                        if project.render.export.is_none() {
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Chiều cao video");
                                for height in [720, 1080] {
                                    ui.selectable_value(
                                        &mut project.render.height,
                                        height,
                                        format!("{height}p"),
                                    );
                                }
                            });
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut project.render.slow_pan, "Ảnh di chuyển chậm");
                            ui.checkbox(&mut project.render.waveform, "Hiện sóng âm");
                            ui.checkbox(&mut project.render.show_title, "Hiện tên bài");
                            ui.checkbox(
                                &mut project.render.export_individual_videos,
                                "Xuất video từng bài",
                            );
                        });
                    }
                });
                can_render = !project.tracks.is_empty()
                    && project.tracks.iter().all(|track| {
                        track.audio_path.is_some()
                            && (project.render.audio_only || track.image_path.is_some())
                    });
                if !can_render && !project.tracks.is_empty() {
                    ui.weak(if project.render.audio_only {
                        "Cần có audio cho từng bài."
                    } else {
                        "Cần có audio và ảnh nền cho từng bài để dựng video."
                    });
                }
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!busy && can_render, ui_style::primary("Dựng playlist"))
                    .clicked()
                {
                    self.music_submit(MusicCommand::Render {
                        path: PathBuf::from(self.music.path.trim()),
                        audio_only: false,
                        draft: self.music_draft(),
                    });
                }
                if busy {
                    ui.spinner();
                }
            });
            let output = self
                .music
                .project
                .as_ref()
                .and_then(|project| {
                    if project.render.audio_only {
                        project.output_audio_path.as_ref()
                    } else {
                        project.output_video_path.as_ref()
                    }
                })
                .cloned();
            if let Some(path) = output {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Phát kết quả").clicked()
                        && let Err(error) = self.music.preview.open(&self.backend.paths, &path)
                    {
                        self.report_error(error.to_string());
                    }
                    if ui.button("Mở thư mục kết quả").clicked()
                        && let Err(error) = platform::reveal_file(&path)
                    {
                        self.report_error(error.to_string());
                    }
                });
            }
            if !self.music.status.is_empty() {
                ui.label(&self.music.status);
            }
            ui.separator();
            ui.collapsing("Lịch đăng playlist", |ui| self.music_schedule(ui, busy));
        });
    }

    fn music_schedule(&mut self, ui: &mut egui::Ui, busy: bool) {
        if !self.publishing_loaded && !self.publishing_loading {
            self.publishing_loaded = true;
            self.publishing_loading = true;
            self.publishing_revision = self.publishing_revision.wrapping_add(1);
            self.backend.load_publishing(
                &self.runtime,
                self.publishing_revision,
                self.events.clone(),
            );
        }
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.weak("Kênh đích");
                if self.publishing_loading {
                    ui.spinner();
                }
                if ui
                    .add_enabled(!self.publishing_loading, egui::Button::new("Làm mới kênh"))
                    .clicked()
                {
                    self.publishing_loaded = false;
                }
            });
            let eligible = self
                .publish_destinations
                .iter()
                .filter(|row| row.enabled && !row.web);
            self.music
                .destinations
                .retain(|id| eligible.clone().any(|row| &row.id == id));
            if eligible.clone().next().is_none() && !self.publishing_loading {
                ui.weak("Chưa có kênh API khả dụng. Kết nối tài khoản ở S23.");
            } else {
                ui.add(
                    egui::TextEdit::singleline(&mut self.music.destination_search)
                        .hint_text("Tìm kênh")
                        .desired_width(f32::INFINITY),
                );
                let search = self.music.destination_search.trim().to_lowercase();
                egui::ScrollArea::vertical()
                    .id_salt("music-schedule-choices")
                    .max_height(125.0)
                    .show(ui, |ui| {
                        for row in eligible {
                            let label = format!("{} · {}", row.title, row.platform);
                            if !label.to_lowercase().contains(&search) {
                                continue;
                            }
                            let mut checked = self.music.destinations.contains(&row.id);
                            if ui
                                .add_enabled(
                                    checked || self.music.destinations.len() < 50,
                                    egui::Checkbox::new(&mut checked, label),
                                )
                                .changed()
                            {
                                if checked {
                                    self.music.destinations.insert(row.id.clone());
                                } else {
                                    self.music.destinations.remove(&row.id);
                                }
                            }
                        }
                    });
            }
            ui.weak("Tiêu đề đăng");
            ui.add(
                egui::TextEdit::singleline(&mut self.music.post_title)
                    .hint_text("Mặc định dùng tên playlist")
                    .char_limit(100)
                    .desired_width(f32::INFINITY),
            );
            ui.weak("Mô tả đăng");
            ui.add(
                egui::TextEdit::multiline(&mut self.music.description)
                    .hint_text("Mặc định dùng mô tả playlist và mốc bài")
                    .char_limit(5000)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            if self.music.schedule_mode.is_empty() {
                self.music.schedule_mode = "review".into();
            }
            if self.music.schedule_privacy.is_empty() {
                self.music.schedule_privacy = "Private".into();
            }
            ui.horizontal_wrapped(|ui| {
                for (mode, label) in [("review", "Chờ duyệt"), ("automatic", "Tự động theo lịch")]
                {
                    ui.selectable_value(&mut self.music.schedule_mode, mode.to_owned(), label);
                }
                let privacy = [
                    ("Private".to_owned(), "Riêng tư"),
                    ("Unlisted".to_owned(), "Không công khai"),
                    ("Public".to_owned(), "Công khai"),
                ];
                combo(
                    ui,
                    "music-schedule-privacy",
                    &mut self.music.schedule_privacy,
                    &privacy,
                    self.filters.entry("music-schedule-privacy").or_default(),
                );
            });
            let spacing = self.music.schedule_spacing_minutes.get_or_insert(10);
            let daily_limit = self.music.schedule_daily_limit.get_or_insert(20);
            ui.horizontal_wrapped(|ui| {
                ui.label("Đăng sau");
                ui.add(
                    egui::DragValue::new(&mut self.music.schedule_delay_minutes)
                        .range(0..=10080)
                        .suffix(" phút"),
                );
                ui.label("Cách bài trước");
                ui.add(
                    egui::DragValue::new(spacing)
                        .range(1..=10080)
                        .suffix(" phút"),
                );
                ui.label("Bài/ngày mỗi kênh");
                ui.add(egui::DragValue::new(daily_limit).range(1..=1000));
            });
            let can_publish = self.music.project.as_ref().is_some_and(|project| {
                !project.render.audio_only && project.output_video_path.is_some()
            });
            if !can_publish {
                ui.weak("Dựng video playlist trước khi xếp lịch.");
            }
            if ui
                .add_enabled(
                    can_publish && !self.music.destinations.is_empty(),
                    ui_style::primary("Xếp lịch đăng"),
                )
                .clicked()
            {
                let mut destinations = self.music.destinations.iter().cloned().collect::<Vec<_>>();
                destinations.sort_unstable();
                let command = MusicCommand::Schedule {
                    path: PathBuf::from(self.music.path.trim()),
                    destination: String::new(),
                    destinations,
                    title: self.music.post_title.clone(),
                    description: self.music.description.clone(),
                    privacy: self.music.schedule_privacy.clone(),
                    mode: self.music.schedule_mode.clone(),
                    scheduled_at: None,
                    delay_minutes: self.music.schedule_delay_minutes,
                    spacing_minutes: *spacing,
                    daily_limit: *daily_limit,
                    draft: self.music_draft(),
                };
                if self.music.schedule_mode == "automatic" {
                    self.music.schedule_confirmation = Some(command);
                } else {
                    self.music_submit(command);
                }
            }
        });
    }

    fn music_tracks(&mut self, ui: &mut egui::Ui) {
        let mut file_error = None;
        let mut check_provider = None;
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("Danh sách bài");
            let state = &mut self.music;
            let Some(project) = state.project.as_mut() else {
                ui.weak("Tạo hoặc mở dự án để thêm bài.");
                return;
            };
            let busy = state.pending.is_some();
            let tracks = &mut project.tracks;
            let selected = &mut state.selected_track;
            ui.add_enabled_ui(!busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(tracks.len() < 100, egui::Button::new("Thêm bài"))
                        .clicked()
                    {
                        tracks.push(MusicTrack {
                            provider_id: "elevenlabs".into(),
                            ..Default::default()
                        });
                        *selected = tracks.len() - 1;
                    }
                    if ui
                        .add_enabled(*selected > 0, egui::Button::new("Chuyển lên"))
                        .clicked()
                    {
                        tracks.swap(*selected, *selected - 1);
                        *selected -= 1;
                    }
                    if ui
                        .add_enabled(
                            *selected + 1 < tracks.len(),
                            egui::Button::new("Chuyển xuống"),
                        )
                        .clicked()
                    {
                        tracks.swap(*selected, *selected + 1);
                        *selected += 1;
                    }
                    if ui
                        .add_enabled(!tracks.is_empty(), egui::Button::new("Xoá khỏi playlist"))
                        .clicked()
                    {
                        tracks.remove(*selected);
                        *selected = (*selected).min(tracks.len().saturating_sub(1));
                    }
                });
                if tracks.is_empty() {
                    ui.weak("Thêm bài hoặc nhập audio từ mục Nguồn nhạc.");
                    return;
                }
                egui::ScrollArea::vertical()
                    .id_salt("playlist-tracks")
                    .max_height(240.0)
                    .show(ui, |ui| {
                        for (index, track) in tracks.iter().enumerate() {
                            let mut detail = if track.duration_seconds > 0.0 {
                                format!("{:.1} giây", track.duration_seconds)
                            } else if track.audio_path.is_some() {
                                "Có audio".into()
                            } else {
                                "Chưa có audio".into()
                            };
                            if track.image_path.is_some() {
                                detail.push_str(" · Có ảnh");
                            }
                            let row = ui.add(
                                egui::Button::selectable(*selected == index, &track.title)
                                    .right_text(detail)
                                    .truncate()
                                    .min_size(egui::vec2(ui.available_width(), 34.0)),
                            );
                            if row.clicked() {
                                *selected = index;
                            }
                            if let Some(path) = &track.audio_path {
                                row.on_hover_text(path.display().to_string());
                            }
                        }
                    });
                let track = &mut tracks[*selected];
                ui.add_space(6.0);
                ui.separator();
                ui.heading("Bài đang chọn");
                ui.weak("Tên bài");
                ui.add(
                    egui::TextEdit::singleline(&mut track.title)
                        .char_limit(200)
                        .desired_width(f32::INFINITY),
                );
                ui.weak("Nhà cung cấp");
                let providers = [
                    ("import".into(), "Nhạc đã nhập"),
                    ("elevenlabs".into(), "Eleven Music"),
                    ("stability".into(), "Stable Audio"),
                    ("ace-step".into(), "ACE-Step"),
                ];
                combo(
                    ui,
                    "music-provider",
                    &mut track.provider_id,
                    &providers,
                    &mut state.provider_search,
                );
                if track.provider_id != "import"
                    && ui.button("Kiểm tra nhà cung cấp của bài").clicked()
                {
                    check_provider = Some(track.provider_id.clone());
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label("Model");
                    let mut model = track.model.clone().unwrap_or_default();
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut model)
                                .hint_text("Mặc định")
                                .desired_width(150.0),
                        )
                        .changed()
                    {
                        let model = model.trim();
                        track.model = (!model.is_empty()).then(|| model.to_owned());
                    }
                    ui.add(
                        egui::DragValue::new(&mut track.requested_duration_seconds)
                            .range(1.0..=3600.0)
                            .suffix(" giây"),
                    );
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label("Mức biến đổi");
                    ui.add(
                        egui::DragValue::new(&mut track.strength)
                            .range(0.0..=1.0)
                            .speed(0.05),
                    );
                    let mut set_seed = track.seed.is_some();
                    if ui.checkbox(&mut set_seed, "Seed").changed() {
                        track.seed = set_seed.then_some(0);
                    }
                    if let Some(seed) = &mut track.seed {
                        ui.add(egui::DragValue::new(seed).range(0..=i64::from(i32::MAX)));
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Chọn nhạc tham chiếu…").clicked() {
                        match platform::pick_playlist_audio() {
                            Ok(files) if files.len() == 1 => {
                                track.source_audio_path = files.into_iter().next();
                                track.generation_key = None;
                            }
                            Ok(files) if files.len() > 1 => {
                                file_error =
                                    Some("Chọn một file nhạc tham chiếu cho bài đang chọn.".into());
                            }
                            Ok(_) => {}
                            Err(error) => file_error = Some(error.to_string()),
                        }
                    }
                    if track.source_audio_path.is_some() && ui.button("Bỏ tham chiếu").clicked()
                    {
                        track.source_audio_path = None;
                        track.generation_key = None;
                    }
                });
                if let Some(reference) = &track.source_audio_path {
                    ui.add(
                        egui::Label::new(format!("Tham chiếu: {}", reference.display())).truncate(),
                    )
                    .on_hover_text(reference.display().to_string());
                    if track.provider_id == "elevenlabs" {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            "Bỏ tham chiếu hoặc chọn Stable Audio / ACE-Step.",
                        );
                    }
                }
                ui.weak("Mô tả nhạc");
                ui.add(
                    egui::TextEdit::multiline(&mut track.prompt)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                ui.checkbox(&mut track.instrumental, "Nhạc không lời");
                if !track.instrumental {
                    ui.weak("Lời nhạc");
                    ui.add(
                        egui::TextEdit::multiline(&mut track.lyrics)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    );
                }
                ui.separator();
                ui.weak("Ảnh nền");
                ui.add(
                    egui::TextEdit::multiline(&mut track.image_prompt)
                        .hint_text("Mô tả ảnh nền để tạo bằng AI")
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .char_limit(4000),
                );
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Chọn ảnh nền…").clicked() {
                        match platform::pick_image_files() {
                            Ok(files) if files.len() == 1 => {
                                track.image_path = files.into_iter().next();
                                track.image_prompt.clear();
                                track.image_generation_key = None;
                                track.image_model = None;
                                track.image_provider_id = None;
                            }
                            Ok(files) if !files.is_empty() => {
                                file_error = Some("Chọn một ảnh cho bài đang chọn.".into());
                            }
                            Ok(_) => {}
                            Err(error) => file_error = Some(error.to_string()),
                        }
                    }
                    if track.image_path.is_some() && ui.button("Bỏ ảnh nền").clicked() {
                        track.image_path = None;
                        track.image_generation_key = None;
                    }
                    if let Some(audio) = &track.audio_path
                        && ui.button("Nghe bài đã chọn").clicked()
                        && let Err(error) = state.preview.open(&self.backend.paths, audio)
                    {
                        file_error = Some(error.to_string());
                    }
                });
                if let Some(image) = &track.image_path {
                    let name = image.file_name().unwrap_or_default().to_string_lossy();
                    ui.add(egui::Label::new(name).truncate())
                        .on_hover_text(image.display().to_string());
                }
            });
        });
        if let Some(error) = file_error {
            self.report_error(error);
        }
        if let Some(provider) = check_provider {
            self.music_submit(MusicCommand::CheckProvider { provider });
        }
    }
}
