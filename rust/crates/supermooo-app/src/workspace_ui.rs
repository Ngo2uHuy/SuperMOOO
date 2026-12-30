use super::{NativeApp, egui};
use crate::workspace_relocation::{self, Plan};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use supermooo_core::{AppResult, platform};
use tokio::task::JoinHandle;

pub(super) struct State {
    pointer: Option<PathBuf>,
    target: String,
    pending: Option<Plan>,
    proposal: Option<Plan>,
    selected: Vec<String>,
    keep_source: bool,
    last: Option<String>,
    estimate: Option<JoinHandle<AppResult<(Plan, u64)>>>,
    free_bytes: u64,
}

impl State {
    pub(super) fn new(pointer: Option<PathBuf>) -> Self {
        let (pending, last) = match pointer.as_deref().map(workspace_relocation::status) {
            Some(Ok(status)) => status,
            Some(Err(error)) => (None, Some(error.to_string())),
            None => (None, None),
        };
        Self {
            pointer,
            pending,
            last,
            target: String::new(),
            proposal: None,
            selected: Vec::new(),
            keep_source: true,
            estimate: None,
            free_bytes: 0,
        }
    }
}

impl NativeApp {
    pub(super) fn workspace_panel(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            let state = &mut self.workspace_settings;
            ui.label("Thư mục làm việc");
            if let Some(root) = &self.backend.paths.workspace {
                ui.label(root.display().to_string());
            }
            let Some(pointer) = state.pointer.clone() else { return };
            if state.estimate.as_ref().is_some_and(|task| task.is_finished())
                && let Some(task) = state.estimate.take()
            {
                match self.runtime.block_on(task) {
                    Ok(Ok((plan, free))) => {
                        state.selected = plan.moves.iter().map(|movement| movement.group.clone()).collect();
                        state.proposal = Some(plan);
                        state.free_bytes = free;
                    }
                    Ok(Err(error)) => state.last = Some(error.to_string()),
                    Err(error) => state.last = Some(error.to_string()),
                }
            }
            if let Some(last) = &state.last {
                ui.label(last);
            }
            if let Some(pending) = &state.pending {
                ui.label(format!("Đã hẹn chuyển sang {}. Thoát hẳn app rồi mở lại để chuyển.", pending.root.display()));
                if ui.button("Hủy lịch chuyển").clicked() {
                    match workspace_relocation::cancel(&pointer) {
                        Ok(()) => state.pending = None,
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
                return;
            }
            if state.estimate.is_some() {
                ui.spinner();
                ui.label("Đang đo dữ liệu cần chuyển…");
                ui.ctx().request_repaint_after(Duration::from_millis(100));
                return;
            }
            ui.horizontal(|ui| {
                if ui.text_edit_singleline(&mut state.target).changed() {
                    state.proposal = None;
                }
                if ui.button("Chọn thư mục…").clicked() {
                    match platform::pick_folder("Chọn thư mục làm việc") {
                        Ok(Some(folder)) => {
                            state.target = folder.to_string_lossy().into_owned();
                            state.proposal = None;
                        }
                        Ok(None) => {}
                        Err(error) => state.last = Some(error.to_string()),
                    }
                }
            });
            if ui.add_enabled(!state.target.trim().is_empty(), egui::Button::new("Xem dữ liệu cần chuyển")).clicked() {
                let paths = self.backend.paths.clone();
                let root = Path::new(state.target.trim()).to_owned();
                state.proposal = None;
                state.estimate = Some(self.runtime.spawn_blocking(move || {
                    let mut plan = Plan::prepare(&paths, &root)?;
                    let free = plan.estimate()?;
                    Ok((plan, free))
                }));
            }
            let Some(proposal) = &state.proposal else { return };
            if proposal.moves.is_empty() {
                ui.label("Không có dữ liệu cũ cần chuyển.");
            }
            for movement in &proposal.moves {
                let label = match movement.group.as_str() {
                    "Data" => "Cơ sở dữ liệu và cài đặt",
                    "Models" => "Model AI",
                    "Worker" => "Python worker",
                    "Tools" => "Công cụ",
                    "Browser" => "Trình duyệt Playwright",
                    "Output" => "Thành phẩm",
                    "Download" => "Tệp tải",
                    _ => &movement.group,
                };
                let mut selected = state.selected.contains(&movement.group);
                if ui.checkbox(&mut selected, format!("{label} · {}", size(movement.estimated_bytes)))
                    .on_hover_text(format!("{} → {}", movement.source.display(), movement.target.display()))
                    .changed()
                {
                    if selected {
                        state.selected.push(movement.group.clone());
                    } else {
                        state.selected.retain(|group| group != &movement.group);
                    }
                }
            }
            ui.checkbox(&mut state.keep_source, "Giữ bản cũ sau khi chuyển");
            let required = proposal.moves.iter().filter(|movement| state.selected.contains(&movement.group))
                .fold(0_u64, |sum, movement| sum.saturating_add(movement.estimated_bytes));
            ui.label(format!("Cần chép khoảng {}. Ổ đích còn trống {}.", size(required), size(state.free_bytes)));
            if required > state.free_bytes {
                ui.label("Ổ đích chưa đủ chỗ. Bỏ bớt nhóm hoặc chọn ổ khác.");
            }
            if !state.keep_source {
                ui.label("App sẽ xóa bản cũ của các nhóm được hỗ trợ sau khi đã chép và cập nhật vị trí thành công.");
            }
            if ui.add_enabled(required <= state.free_bytes, egui::Button::new("Hẹn chuyển khi mở lại app")).clicked()
                && let Some(mut plan) = state.proposal.take()
            {
                plan.select(&self.backend.paths, &state.selected, state.keep_source);
                match plan.schedule(&pointer) {
                    Ok(()) => {
                        state.pending = Some(plan);
                        self.toast = Some(("Đã hẹn chuyển thư mục làm việc.".into(), Instant::now()));
                    }
                    Err(error) => self.report_error(error.to_string()),
                }
            }
        });
    }
}

fn size(bytes: u64) -> String {
    format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}
