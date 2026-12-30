use crate::{
    native_player::{Player, PlayerState},
    native_surface::Surface,
};
use eframe::egui;
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicI32, Ordering},
    time::Duration,
};
use supermooo_core::{AppResult, paths::AppPaths};
static SESSION_VOLUME: AtomicI32 = AtomicI32::new(80);
pub struct MediaPreview {
    player: Option<Player>,
    surface: Option<Surface>,
    paths: Option<AppPaths>,
    source: Option<PathBuf>,
    image: bool,
    hidden: bool,
    resume_at: f64,
    expanded: bool,
    was_maximized: bool,
    seek: f64,
    seeking: bool,
    pending_seek: Option<f64>,
    volume: i32,
    last_error: Option<String>,
}
impl Default for MediaPreview {
    fn default() -> Self {
        Self {
            player: None,
            surface: None,
            paths: None,
            source: None,
            image: false,
            hidden: true,
            resume_at: 0.0,
            expanded: false,
            was_maximized: false,
            seek: 0.0,
            seeking: false,
            pending_seek: None,
            volume: SESSION_VOLUME.load(Ordering::Relaxed),
            last_error: None,
        }
    }
}
impl MediaPreview {
    pub fn has_source(&self) -> bool {
        self.source.is_some()
    }
    pub fn source_path(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    pub fn position(&self) -> Option<f64> {
        self.pending_seek.or_else(|| {
            let status = self.player.as_ref()?.state();
            (status.source.is_some() && status.duration_seconds > 0.0)
                .then_some(status.time_seconds)
        })
    }
    pub fn open(&mut self, paths: &AppPaths, path: &Path) -> AppResult<()> {
        if !path.is_file() {
            return Err("Không tìm thấy media xem trước.".into());
        }
        self.paths = Some(paths.clone());
        self.source = Some(std::path::absolute(path)?);
        self.image = path.extension().is_some_and(|s| {
            ["png", "jpg", "jpeg", "bmp", "webp"]
                .iter()
                .any(|e| s.eq_ignore_ascii_case(e))
        });
        self.resume_at = 0.0;
        self.seek = 0.0;
        self.seeking = false;
        self.pending_seek = None;
        self.last_error = None;
        if !self.hidden {
            self.start(true)?;
        }
        Ok(())
    }
    fn start(&mut self, play: bool) -> AppResult<()> {
        if self.surface.is_none() {
            self.surface = Some(Surface::for_app()?);
        }
        if self.player.as_ref().is_none_or(Player::is_closed) {
            self.player = Some(Player::new(
                self.paths.clone().ok_or("Thiếu cấu hình xem trước.")?,
            )?);
        }
        if let (Some(player), Some(surface), Some(source)) =
            (&self.player, &self.surface, &self.source)
        {
            player.open(source, surface.handle(), play, self.resume_at)?;
            player.volume(self.volume)?;
        }
        Ok(())
    }
    pub fn visible(&mut self, visible: bool) -> AppResult<()> {
        if self.hidden != visible {
            return Ok(());
        }
        self.hidden = !visible;
        if !visible {
            self.seeking = false;
            self.pending_seek = None;
            if let Some(surface) = &mut self.surface {
                surface.hide();
            }
            if let Some(player) = &self.player
                && !player.is_closed()
            {
                self.resume_at = player.state().time_seconds;
                player.stop()?;
            }
        } else if self.source.is_some() {
            self.start(false)?;
        }
        Ok(())
    }
    pub fn clear(&mut self) -> AppResult<()> {
        if let Some(player) = &self.player
            && !player.is_closed()
        {
            player.stop()?;
        }
        if let Some(surface) = &mut self.surface {
            surface.hide();
        }
        self.source = None;
        self.resume_at = 0.0;
        self.pending_seek = None;
        Ok(())
    }
    pub fn shutdown(&mut self) {
        if let Some(surface) = &mut self.surface {
            surface.hide();
        }
        if let Some(player) = &mut self.player {
            player.shutdown();
        }
    }
    pub fn is_closed(&self) -> bool {
        self.player.as_ref().is_none_or(Player::is_closed)
    }
    pub fn show(&mut self, ui: &mut egui::Ui, occluded: bool) -> Option<String> {
        if !self.has_source() {
            return None;
        }
        let state = self.player.as_ref().map(Player::state).unwrap_or_default();
        let mut error = None;
        if let Some(message) = &state.error
            && self.last_error.as_ref() != Some(message)
        {
            self.last_error = Some(message.clone());
            error = Some(message.clone());
        }
        if !self.is_closed() && state.error.is_none() {
            let moving =
                !self.image && state.playing || state.width == 0 || self.pending_seek.is_some();
            ui.ctx()
                .request_repaint_after(Duration::from_millis(if moving { 40 } else { 200 }));
        }
        if !self.expanded
            && let Err(e) = self.draw(ui, &state, occluded)
        {
            error = Some(e.to_string());
        }
        if self.expanded {
            let mut opened = true;
            let ctx = ui.ctx().clone();
            let rect = ctx.content_rect();
            let mut close = false;
            egui::Window::new("Xem trước · SuperMOOO")
                .id(egui::Id::new("native-media-expanded"))
                .open(&mut opened)
                .collapsible(false)
                .resizable(false)
                .fixed_pos(rect.min + egui::vec2(6.0, 6.0))
                .fixed_size(rect.size() - egui::vec2(12.0, 48.0))
                .show(&ctx, |ui| {
                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        close = true;
                    }
                    if let Err(e) = self.draw(ui, &state, occluded) {
                        error = Some(e.to_string());
                    }
                });
            if !opened || close {
                self.expanded = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(self.was_maximized));
            }
        }
        error
    }
    fn draw(&mut self, ui: &mut egui::Ui, state: &PlayerState, occluded: bool) -> AppResult<()> {
        let height = if self.expanded {
            (ui.available_height() - 100.0).max(100.0)
        } else {
            ui.available_height().clamp(160.0, 440.0)
        };
        let (outer, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), height),
            egui::Sense::click(),
        );
        ui.painter().rect_filled(outer, 6.0, egui::Color32::BLACK);
        let aspect = if state.width > 0 && state.height > 0 {
            state.width as f32 / state.height as f32
        } else {
            16.0 / 9.0
        };
        let width = outer.width().min(outer.height() * aspect);
        let image = egui::Rect::from_center_size(outer.center(), egui::vec2(width, width / aspect));
        let scale = ui.ctx().pixels_per_point();
        let clip = ui.clip_rect();
        if let Some(surface) = &mut self.surface {
            surface.place(
                [
                    (image.min.x * scale).round() as i32,
                    (image.min.y * scale).round() as i32,
                    (image.width() * scale).round() as i32,
                    (image.height() * scale).round() as i32,
                ],
                [
                    (clip.min.x * scale).ceil() as i32,
                    (clip.min.y * scale).ceil() as i32,
                    (clip.max.x * scale).floor() as i32,
                    (clip.max.y * scale).floor() as i32,
                ],
                !occluded && !egui::Popup::is_any_open(ui.ctx()) && state.error.is_none(),
            )?;
        }
        if response.clicked() {
            response.request_focus();
        }
        if response.has_focus() && !self.image {
            if ui.input(|i| i.key_pressed(egui::Key::Space)) {
                self.pause(state.playing)?;
            }
            let direction = ui.input(|i| {
                if i.key_pressed(egui::Key::ArrowLeft) {
                    -5.0
                } else if i.key_pressed(egui::Key::ArrowRight) {
                    5.0
                } else {
                    0.0
                }
            });
            if direction != 0.0 {
                self.seek_to(
                    (state.time_seconds + direction).clamp(0.0, state.duration_seconds.max(0.0)),
                )?;
            }
        }
        let mut failure = None;
        ui.horizontal_wrapped(|ui| {
            if !self.image
                && ui
                    .add_enabled(
                        state.source.is_some(),
                        egui::Button::new(if state.playing {
                            "Tạm dừng"
                        } else {
                            "Phát"
                        }),
                    )
                    .clicked()
                && let Err(e) = self.pause(state.playing)
            {
                failure = Some(e);
            }
            if ui
                .button(if self.expanded {
                    "Thu nhỏ"
                } else {
                    "Phóng to"
                })
                .clicked()
            {
                if self.expanded {
                    self.expanded = false;
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(self.was_maximized));
                } else {
                    self.was_maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                    self.expanded = true;
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(true));
                }
            }
            if ui.button("Đóng xem trước").clicked() {
                if self.expanded {
                    self.expanded = false;
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(self.was_maximized));
                }
                if let Err(e) = self.clear() {
                    failure = Some(e);
                }
            }
        });
        if !self.image {
            if self
                .pending_seek
                .is_some_and(|at| (at - state.time_seconds).abs() < 0.5)
            {
                self.pending_seek = None;
            }
            if !self.seeking && self.pending_seek.is_none() {
                self.seek = state.time_seconds;
            }
            let slider = ui.add_enabled(
                state.seekable || state.ended,
                egui::Slider::new(&mut self.seek, 0.0..=state.duration_seconds.max(0.01))
                    .show_value(false),
            );
            if slider.drag_started() {
                self.seeking = true;
            }
            if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                self.seeking = false;
                if let Err(e) = self.seek_to(self.seek) {
                    failure = Some(e);
                }
            }
            ui.horizontal(|ui| {
                ui.label(format!(
                    "{} / {}",
                    clock(self.seek),
                    clock(state.duration_seconds)
                ));
                ui.label("Âm lượng");
                if ui
                    .add(egui::Slider::new(&mut self.volume, 0..=100).suffix("%"))
                    .changed()
                {
                    SESSION_VOLUME.store(self.volume, Ordering::Relaxed);
                    if let Some(player) = &self.player
                        && let Err(e) = player.volume(self.volume)
                    {
                        failure = Some(e);
                    }
                }
            });
        }
        if state.source.is_none() {
            ui.label("Đang mở media…");
        }
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(())
    }
    fn pause(&self, paused: bool) -> AppResult<()> {
        if let Some(player) = &self.player {
            player.pause(paused)?;
        }
        Ok(())
    }
    pub fn seek_to(&mut self, at: f64) -> AppResult<()> {
        if let Some(player) = &self.player {
            player.seek(at)?;
            self.pending_seek = Some(at);
            self.seek = at;
        }
        Ok(())
    }
}
fn clock(seconds: f64) -> String {
    let n = seconds.max(0.0).floor() as u64;
    if n >= 3600 {
        format!("{}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60)
    } else {
        format!("{:02}:{:02}", n / 60, n % 60)
    }
}
