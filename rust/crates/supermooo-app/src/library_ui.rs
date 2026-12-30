use super::{Instant, NativeApp, egui};
use crate::backend::{Action, LibraryCommand, MediaRequest};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use supermooo_core::platform;
use supermooo_data::{
    library::{Campaign, Comment, Entry, Filter, Labels, PAGE},
    media_files::MediaFileRecord,
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Library,
    History,
    Comments,
}

enum Confirm {
    Remove(Vec<i64>, bool),
    Restore(Vec<(String, PathBuf)>),
    Campaign(i64),
}

#[derive(Default)]
pub(super) struct State {
    tab: Tab,
    loaded: bool,
    filter: Filter,
    entries: Vec<Entry>,
    entry: Option<i64>,
    project: String,
    campaign: String,
    tags: String,
    favorite: bool,
    history: Vec<MediaFileRecord>,
    history_text: String,
    history_offset: usize,
    campaigns: Vec<Campaign>,
    active_campaign: Option<i64>,
    leads_only: bool,
    comments: Vec<Comment>,
    export_path: String,
    comment_url: String,
    comment_limit: u32,
    pending: Option<String>,
    redownloads: HashSet<String>,
    confirm: Option<Confirm>,
    platform_filter: String,
}

impl State {
    fn refresh(&self) -> LibraryCommand {
        match self.tab {
            Tab::Library => LibraryCommand::Search {
                filter: self.filter.clone(),
            },
            Tab::History => LibraryCommand::History {
                text: self.history_text.clone(),
                offset: self.history_offset,
            },
            Tab::Comments => LibraryCommand::Campaigns,
        }
    }
    fn select_entry(&mut self, id: i64) {
        if let Some(row) = self.entries.iter().find(|row| row.id == id) {
            self.entry = Some(id);
            self.project = row.project.clone().unwrap_or_default();
            self.campaign = row.campaign.clone().unwrap_or_default();
            self.tags = row.tags.join(", ");
            self.favorite = row.favorite;
        }
    }
}

impl NativeApp {
    pub(super) fn library_changed(&mut self) {
        self.library.loaded = false;
    }

    fn submit_library(&mut self, command: LibraryCommand) {
        match self
            .backend
            .submit_library(&self.runtime, command, self.events.clone())
        {
            Ok(id) => self.library.pending = Some(id),
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn library_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if self.library.redownloads.remove(id) {
            if self.library.redownloads.is_empty() && self.library.pending.is_none() {
                self.submit_library(self.library.refresh());
            }
            return;
        }
        if self.library.pending.as_deref() != Some(id) {
            return;
        }
        self.library.pending = None;
        let Ok(value) = result else {
            return;
        };
        let result = (|| -> Result<(), serde_json::Error> {
            let state = &mut self.library;
            if let Some(entries) = value.get("entries") {
                state.entries = serde_json::from_value(entries.clone())?;
                if state
                    .entry
                    .is_some_and(|id| !state.entries.iter().any(|row| row.id == id))
                {
                    state.entry = None;
                }
            } else if let Some(entry) = value.get("entry") {
                let entry: Entry = serde_json::from_value(entry.clone())?;
                if let Some(row) = state.entries.iter_mut().find(|row| row.id == entry.id) {
                    *row = entry;
                }
                self.toast = Some(("Đã lưu nhãn thư viện.".into(), Instant::now()));
                self.submit_library(self.library.refresh());
            } else if let Some(history) = value.get("history") {
                state.history = serde_json::from_value(history.clone())?;
            } else if let Some(campaigns) = value.get("campaigns") {
                state.campaigns = serde_json::from_value(campaigns.clone())?;
                if let Some(id) = state.active_campaign {
                    if state.campaigns.iter().any(|row| row.id == id) {
                        let leads_only = state.leads_only;
                        self.submit_library(LibraryCommand::Comments { id, leads_only });
                    } else {
                        state.active_campaign = None;
                        state.comments.clear();
                    }
                }
            } else if let Some(comments) = value.get("comments") {
                state.comments = serde_json::from_value(comments.clone())?;
            } else if let Some(id) = value["campaignCreated"].as_i64() {
                state.active_campaign = Some(id);
                state.comments.clear();
                self.toast = Some((
                    format!("Đã lưu {} bình luận.", value["rows"]),
                    Instant::now(),
                ));
                self.submit_library(LibraryCommand::Campaigns);
            } else if let Some(path) = value["exported"].as_str() {
                self.toast = Some((
                    format!("Đã xuất {} dòng vào {path}", value["rows"]),
                    Instant::now(),
                ));
            } else if value.get("saved").is_some() {
                self.toast = Some(("Đã lưu vào thư viện.".into(), Instant::now()));
            } else if value.get("removed").is_some() || value.get("campaignDeleted").is_some() {
                state.filter.offset = 0;
                if value.get("campaignDeleted").is_some() {
                    state.active_campaign = None;
                    state.comments.clear();
                }
                self.submit_library(self.library.refresh());
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.report_error(error.to_string());
        }
    }

    pub(super) fn library_panel(&mut self, ui: &mut egui::Ui) {
        if !self.library.loaded {
            self.library.loaded = true;
            self.submit_library(self.library.refresh());
        }
        let state = &mut self.library;
        let mut command = None;
        let mut open: Option<PathBuf> = None;
        let mut reveal = None;
        let mut restore = None;
        ui.add_enabled_ui(state.pending.is_none(), |ui| {
            let before = state.tab;
            ui.horizontal(|ui| {
                ui.selectable_value(&mut state.tab, Tab::Library, "Thư viện");
                ui.selectable_value(&mut state.tab, Tab::Comments, "Chiến dịch bình luận");
                ui.selectable_value(&mut state.tab, Tab::History, "Lịch sử tải");
                if ui.button("Làm mới").clicked() {
                    command = Some(state.refresh());
                }
            });
            if state.tab != before {
                command = Some(state.refresh());
            }
            match state.tab {
                Tab::Library => {
                    const PLATFORMS: &[(&str, &str)] = &[
                        ("", "Tất cả"),
                        ("youtube", "YouTube"),
                        ("tiktok", "TikTok"),
                        ("facebook", "Facebook"),
                        ("instagram", "Instagram"),
                        ("meta", "Meta"),
                        ("bilibili", "Bilibili"),
                        ("douyin", "Douyin"),
                        ("xiaohongshu", "Xiaohongshu"),
                        ("threads", "Threads"),
                        ("other", "Khác"),
                    ];
                    ui.horizontal_wrapped(|ui| {
                        let platform = super::ai_settings::select(
                            ui,
                            "library-platform",
                            &mut state.filter.platform,
                            PLATFORMS,
                            &mut state.platform_filter,
                        );
                        let input = ui.add(
                            egui::TextEdit::singleline(&mut state.filter.text)
                                .hint_text("Tiêu đề, tác giả hoặc URL"),
                        );
                        let favorite = ui
                            .checkbox(&mut state.filter.favorite, "Chỉ mục yêu thích")
                            .changed();
                        let missing = ui
                            .checkbox(&mut state.filter.missing, "Chỉ file thiếu")
                            .changed();
                        if ui.button("Tìm").clicked()
                            || platform
                            || favorite
                            || missing
                            || (input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                        {
                            state.filter.offset = 0;
                            command = Some(state.refresh());
                        }
                    });
                    let mut selected = None;
                    egui::ScrollArea::vertical()
                        .id_salt("library-list")
                        .max_height(300.0)
                        .show(ui, |ui| {
                            for row in state.entries.iter().take(PAGE) {
                                ui.push_id(row.id, |ui| {
                                    let title = row
                                        .title
                                        .as_deref()
                                        .or(row.url.as_deref())
                                        .unwrap_or("Mục thư viện");
                                    let file = if row.missing {
                                        "Thiếu file"
                                    } else if row.local_path.is_some() {
                                        "Có file"
                                    } else {
                                        "Chưa tải"
                                    };
                                    if ui
                                        .selectable_label(
                                            state.entry == Some(row.id),
                                            format!(
                                                "{} · {} · {file} {title}",
                                                row.platform,
                                                if row.favorite {
                                                    "★"
                                                } else {
                                                    row.author.as_deref().unwrap_or("")
                                                }
                                            ),
                                        )
                                        .clicked()
                                    {
                                        selected = Some(row.id);
                                    }
                                });
                            }
                        });
                    if let Some(id) = selected {
                        state.select_entry(id);
                    }
                    if pages(ui, &mut state.filter.offset, state.entries.len()) {
                        command = Some(state.refresh());
                    }
                    if let Some(row) = state.entries.iter().find(|row| Some(row.id) == state.entry)
                    {
                        text_field(ui, "Dự án", &mut state.project);
                        text_field(ui, "Chiến dịch", &mut state.campaign);
                        text_field(ui, "Nhãn, cách nhau bằng dấu phẩy", &mut state.tags);
                        ui.checkbox(&mut state.favorite, "Yêu thích");
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Lưu nhãn").clicked() {
                                command = Some(LibraryCommand::Update {
                                    id: row.id,
                                    labels: Labels {
                                        project: Some(state.project.trim().to_owned()),
                                        campaign: Some(state.campaign.trim().to_owned()),
                                        tags: state
                                            .tags
                                            .split(',')
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_owned)
                                            .collect(),
                                        favorite: state.favorite,
                                    },
                                });
                            }
                            if let Some(path) = row.local_path.as_ref().filter(|_| !row.missing)
                                && ui.button("Mở file").clicked()
                            {
                                open = Some(path.into());
                            }
                            if ui.button("Xoá khỏi thư viện").clicked() {
                                state.confirm = Some(Confirm::Remove(vec![row.id], false));
                            }
                        });
                    }
                    if state.filter.missing && !state.entries.is_empty() {
                        if ui.button("Xoá mục thiếu trên trang").clicked() {
                            state.confirm = Some(Confirm::Remove(
                                state.entries.iter().take(PAGE).map(|r| r.id).collect(),
                                true,
                            ));
                        }
                        if ui.button("Tải lại file thiếu trên trang").clicked() {
                            let mut picks = HashMap::new();
                            for row in state.entries.iter().take(PAGE) {
                                if let (Some(url), Some(path)) = (&row.url, &row.local_path)
                                    && let Some(folder) = Path::new(path)
                                        .parent()
                                        .filter(|p| !p.as_os_str().is_empty())
                                {
                                    picks
                                        .entry(url.clone())
                                        .or_insert_with(|| folder.to_owned());
                                }
                            }
                            if !picks.is_empty() {
                                state.confirm = Some(Confirm::Restore(picks.into_iter().collect()));
                            }
                        }
                    }
                }
                Tab::History => {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut state.history_text)
                                .hint_text("Tên file hoặc URL"),
                        );
                        if ui.button("Tìm").clicked() {
                            state.history_offset = 0;
                            command = Some(state.refresh());
                        }
                    });
                    egui::ScrollArea::vertical()
                        .id_salt("library-history")
                        .max_height(385.0)
                        .show(ui, |ui| {
                            for row in state.history.iter().take(PAGE) {
                                ui.push_id(row.id, |ui| {
                                    ui.label(&row.path);
                                    ui.horizontal_wrapped(|ui| {
                                        if ui.button("Mở file").clicked() {
                                            open = Some(PathBuf::from(&row.path));
                                        }
                                        if ui.button("Mở thư mục").clicked() {
                                            reveal = Some(PathBuf::from(&row.path));
                                        }
                                        if row.kind == "download"
                                            && ui.button("Lưu vào thư viện").clicked()
                                        {
                                            command =
                                                Some(LibraryCommand::SaveDownload { id: row.id });
                                        }
                                    });
                                });
                            }
                        });
                    if pages(ui, &mut state.history_offset, state.history.len()) {
                        command = Some(state.refresh());
                    }
                }
                Tab::Comments => {
                    if state.comment_limit == 0 {
                        state.comment_limit = 1000;
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut state.comment_url)
                                .hint_text("Liên kết video hoặc bài viết"),
                        );
                        ui.add(
                            egui::DragValue::new(&mut state.comment_limit)
                                .range(1..=5000)
                                .prefix("Tối đa "),
                        );
                        if ui
                            .add_enabled(
                                !state.comment_url.trim().is_empty(),
                                egui::Button::new("Quét bình luận"),
                            )
                            .clicked()
                        {
                            command = Some(LibraryCommand::CrawlComments {
                                url: state.comment_url.clone(),
                                limit: state.comment_limit as usize,
                            });
                        }
                    });
                    egui::ScrollArea::vertical()
                        .id_salt("library-campaigns")
                        .max_height(210.0)
                        .show(ui, |ui| {
                            for row in &state.campaigns {
                                if ui
                                    .selectable_label(
                                        state.active_campaign == Some(row.id),
                                        format!(
                                            "{} · {} · {} bình luận · {} lead",
                                            row.title, row.platform, row.comments, row.leads
                                        ),
                                    )
                                    .clicked()
                                {
                                    state.active_campaign = Some(row.id);
                                    state.comments.clear();
                                    command = Some(LibraryCommand::Comments {
                                        id: row.id,
                                        leads_only: state.leads_only,
                                    });
                                }
                            }
                        });
                    if let Some(id) = state.active_campaign {
                        if ui
                            .checkbox(&mut state.leads_only, "Chỉ hiện lead")
                            .changed()
                        {
                            command = Some(LibraryCommand::Comments {
                                id,
                                leads_only: state.leads_only,
                            });
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("library-comments")
                            .max_height(410.0)
                            .show(ui, |ui| {
                                for row in &state.comments {
                                    ui.group(|ui| {
                                        ui.label(format!(
                                            "{} · {} lượt thích · {}",
                                            row.author,
                                            row.likes,
                                            crate::backend::sentiment(&row.sentiment)
                                        ));
                                        ui.label(&row.text);
                                    });
                                }
                            });
                        text_field(ui, "File xuất CSV hoặc XLSX", &mut state.export_path);
                        if ui
                            .add_enabled(
                                !state.export_path.trim().is_empty(),
                                egui::Button::new("Xuất báo cáo"),
                            )
                            .clicked()
                        {
                            command = Some(LibraryCommand::ExportComments {
                                id,
                                leads_only: state.leads_only,
                                path: state.export_path.trim().into(),
                            });
                        }
                        if ui.button("Xoá chiến dịch").clicked() {
                            state.confirm = Some(Confirm::Campaign(id));
                        }
                    }
                }
            }
        });
        if let Some(confirm) = &state.confirm {
            let mut accept = false;
            let mut close = false;
            egui::Modal::new(egui::Id::new("library-confirm")).show(ui.ctx(), |ui| {
                ui.label(match confirm {
                    Confirm::Remove(ids, _) => format!(
                        "Xoá {} bản ghi thư viện? File trên đĩa được giữ.",
                        ids.len()
                    ),
                    Confirm::Restore(rows) => {
                        format!("Tải lại {} file vào thư mục đã lưu?", rows.len())
                    }
                    Confirm::Campaign(_) => "Xoá chiến dịch và toàn bộ bình luận đã lưu?".into(),
                });
                ui.horizontal(|ui| {
                    accept = ui.button("Xác nhận").clicked();
                    close = ui.button("Quay lại").clicked();
                });
            });
            if accept {
                match state.confirm.take() {
                    Some(Confirm::Remove(ids, missing_only)) => {
                        command = Some(LibraryCommand::Remove { ids, missing_only })
                    }
                    Some(Confirm::Campaign(id)) => {
                        command = Some(LibraryCommand::DeleteCampaign { id })
                    }
                    Some(Confirm::Restore(rows)) => restore = Some(rows),
                    None => {}
                }
            } else if close {
                state.confirm = None;
            }
        }
        if let Some(path) = open
            && let Err(error) = platform::open_media_file(&path)
        {
            self.report_error(error.to_string());
        }
        if let Some(path) = reveal
            && let Err(error) = platform::reveal_file(&path)
        {
            self.report_error(error.to_string());
        }
        if let Some(command) = command {
            self.submit_library(command);
        }
        if let Some(rows) = restore {
            for (url, folder) in rows {
                match self.backend.submit(
                    &self.runtime,
                    MediaRequest {
                        action: Action::Download,
                        url,
                        output_folder: Some(folder),
                        ..Default::default()
                    },
                    "S12",
                    self.events.clone(),
                ) {
                    Ok(id) => {
                        self.library.redownloads.insert(id);
                    }
                    Err(error) => self.report_error(error.to_string()),
                }
            }
        }
        self.jobs(ui, Some("screen:S12"));
    }
}

fn pages(ui: &mut egui::Ui, offset: &mut usize, count: usize) -> bool {
    ui.horizontal(|ui| {
        if ui
            .add_enabled(*offset > 0, egui::Button::new("Trang trước"))
            .clicked()
        {
            *offset = offset.saturating_sub(PAGE);
            return true;
        }
        ui.label(format!("Trang {}", *offset / PAGE + 1));
        if ui
            .add_enabled(count > PAGE, egui::Button::new("Trang sau"))
            .clicked()
        {
            *offset = offset.saturating_add(PAGE);
            return true;
        }
        false
    })
    .inner
}

fn text_field(ui: &mut egui::Ui, label: &str, text: &mut String) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.text_edit_singleline(text);
    });
}
