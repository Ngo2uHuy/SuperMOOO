use super::{NativeApp, egui};
use crate::backend::LibraryCommand;
use serde_json::Value;
use std::time::Instant;
use supermooo_core::platform;

pub(super) struct State {
    limit: usize,
    crawl: Option<String>,
    export: Option<String>,
    campaigns: Vec<i64>,
    fresh_campaigns: Vec<i64>,
    fresh_rows: usize,
    cancelling: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            limit: 5_000,
            crawl: None,
            export: None,
            campaigns: Vec::new(),
            fresh_campaigns: Vec::new(),
            fresh_rows: 0,
            cancelling: false,
        }
    }
}

impl State {
    pub(super) fn is_busy(&self) -> bool {
        self.crawl.is_some()
    }
}

impl NativeApp {
    pub(super) fn download_comment_controls(&mut self, ui: &mut egui::Ui, urls: Vec<String>) {
        let mut start = false;
        let mut export = false;
        let state = &mut self.download_comments;
        let enabled = !urls.is_empty() && !state.is_busy();
        ui.horizontal_wrapped(|ui| {
            ui.label("Bình luận tối đa mỗi video");
            ui.add_enabled(
                !state.is_busy(),
                egui::DragValue::new(&mut state.limit)
                    .range(1..=crate::backend::MAX_COMMENTS_PER_VIDEO),
            );
            start = ui
                .add_enabled(enabled, egui::Button::new("Lấy bình luận"))
                .clicked();
            export = ui
                .add_enabled(
                    state.export.is_none() && !state.is_busy() && !state.campaigns.is_empty(),
                    egui::Button::new("Xuất bình luận…"),
                )
                .clicked();
            if let Some(id) = &state.crawl {
                ui.label(format!("Đã lưu {} bình luận", state.fresh_rows));
                if ui
                    .add_enabled(!state.cancelling, egui::Button::new("Huỷ lấy bình luận"))
                    .clicked()
                {
                    state.cancelling = true;
                    self.backend.cancel(id);
                }
            }
        });
        if start {
            self.start_download_comments(urls);
        }
        if export {
            self.export_download_comments();
        }
    }

    pub(super) fn start_download_comments(&mut self, urls: Vec<String>) {
        let state = &mut self.download_comments;
        if state.is_busy() || urls.is_empty() {
            return;
        }
        match self.backend.submit_library_for(
            &self.runtime,
            LibraryCommand::CrawlCommentBatch {
                urls,
                limit: state.limit,
            },
            "screen:S09",
            self.events.clone(),
        ) {
            Ok(id) => {
                state.crawl = Some(id);
                state.fresh_campaigns.clear();
                state.fresh_rows = 0;
                state.cancelling = false;
            }
            Err(error) => self.report_error(error.to_string()),
        }
    }

    fn export_download_comments(&mut self) {
        let path = match platform::save_video_comments() {
            Ok(Some(path)) => path,
            Ok(None) => return,
            Err(error) => {
                self.report_error(error.to_string());
                return;
            }
        };
        let command = LibraryCommand::ExportCommentBatch {
            ids: self.download_comments.campaigns.clone(),
            path,
        };
        match self.backend.submit_library_for(
            &self.runtime,
            command,
            "screen:S09",
            self.events.clone(),
        ) {
            Ok(id) => self.download_comments.export = Some(id),
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn download_comment_saved(&mut self, job: &str, campaign: i64, rows: usize) {
        if self.download_comments.crawl.as_deref() == Some(job) {
            self.download_comments.fresh_campaigns.push(campaign);
            self.download_comments.fresh_rows += rows;
        }
    }

    pub(super) fn download_comments_finished(
        &mut self,
        id: &str,
        result: &Result<Value, String>,
    ) -> bool {
        let state = &mut self.download_comments;
        if state.export.as_deref() == Some(id) {
            state.export = None;
            if let Ok(value) = result {
                self.toast = Some((
                    format!("Đã xuất {} bình luận.", value["commentExported"]),
                    Instant::now(),
                ));
            }
            return false;
        }
        if state.crawl.as_deref() != Some(id) {
            return false;
        }
        state.crawl = None;
        let cancelling = std::mem::take(&mut state.cancelling);
        let videos = state.fresh_campaigns.len();
        let rows = state.fresh_rows;
        if rows > 0 {
            state.campaigns = std::mem::take(&mut state.fresh_campaigns);
        }
        if videos > 0 {
            self.library_changed();
        }
        if result.is_ok() || cancelling {
            let status = if cancelling {
                "Đã dừng"
            } else {
                "Đã lấy bình luận"
            };
            self.toast = Some((
                format!("{status}. Đã lưu {rows} bình luận từ {videos} video."),
                Instant::now(),
            ));
        }
        if let Ok(value) = result
            && let Some(errors) = value["errors"].as_array()
        {
            let report = errors
                .iter()
                .filter_map(Value::as_str)
                .take(5)
                .collect::<Vec<_>>()
                .join("\n");
            if !report.is_empty() {
                self.report_error(report);
            }
        }
        cancelling
    }
}
