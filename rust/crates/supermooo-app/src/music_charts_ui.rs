use super::{NativeApp, combo, egui, platform};
use crate::backend::{
    Backend,
    music_charts_backend::{
        COUNTRIES, Command, FILTER_SETTING, Filter, HistoryEntry, Outcome, PERIODS, SOURCES,
        Selection, Snapshot, https_url,
    },
};
use chrono::Local;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};
use supermooo_data::settings::field;

const REFRESH_INTERVAL: Duration = Duration::from_secs(30 * 60);

pub(super) struct State {
    filter: Filter,
    selection: Selection,
    import_date: String,
    source: String,
    snapshot: Option<Snapshot>,
    history: Vec<HistoryEntry>,
    pending: Option<String>,
    pending_fetch: bool,
    auto_refresh: bool,
    refresh_at: Option<Instant>,
    status: String,
}

impl State {
    pub(super) fn new(backend: &Backend) -> Self {
        let saved = backend.settings.get(FILTER_SETTING).unwrap_or_default();
        let option = |field_name, valid: &[(&str, &str)], default: &str| {
            field(&saved, field_name)
                .and_then(Value::as_str)
                .filter(|value| valid.iter().any(|(key, _)| key == value))
                .unwrap_or(default)
                .to_owned()
        };
        let sources = SOURCES.map(|(id, title, _, _)| (id, title));
        Self {
            filter: Filter {
                platform: option("Platform", &sources, "apple"),
                country: option("Region", &COUNTRIES, "VN"),
                period: option("Period", &PERIODS, "current"),
            },
            selection: Selection {
                query: String::new(),
                genre: String::new(),
                limit: 50,
            },
            import_date: Local::now().date_naive().to_string(),
            source: String::new(),
            snapshot: None,
            history: Vec::new(),
            pending: None,
            pending_fetch: false,
            auto_refresh: false,
            refresh_at: None,
            status: String::new(),
        }
    }
}

impl NativeApp {
    fn submit_chart(&mut self, command: Command) {
        if self.music_charts.pending.is_some() {
            return;
        }
        let fetch = matches!(command, Command::Load { .. });
        match self
            .backend
            .submit_music_charts(&self.runtime, command, self.events.clone())
        {
            Ok(id) => {
                self.music_charts.pending = Some(id);
                self.music_charts.pending_fetch = fetch;
                self.music_charts.status.clear();
            }
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn music_charts_finished(&mut self, id: &str, result: &Result<Value, String>) {
        let state = &mut self.music_charts;
        if state.pending.as_deref() != Some(id) {
            return;
        }
        state.pending = None;
        state.pending_fetch = false;
        match result {
            Ok(value) => match serde_json::from_value::<Outcome>(value.clone()) {
                Ok(outcome) => {
                    if let Some(snapshot) = outcome
                        .snapshot
                        .filter(|snapshot| snapshot.filter == state.filter)
                    {
                        state.snapshot = Some(snapshot);
                    }
                    if let Some(history) = outcome.history {
                        state.history = history;
                    }
                    state.status = outcome.message.clone();
                    self.toast = Some((outcome.message, Instant::now()));
                }
                Err(error) => {
                    self.report_error(format!("Không đọc được kết quả bảng nhạc: {error}"))
                }
            },
            Err(error) => self.report_error(error.clone()),
        }
    }

    pub(super) fn music_charts_visibility(&mut self, screen_visible: bool, tab_visible: bool) {
        if !tab_visible {
            self.music_charts.refresh_at = None;
        }
        if !screen_visible
            && self.music_charts.pending_fetch
            && let Some(id) = &self.music_charts.pending
        {
            self.music_charts.pending_fetch = false;
            self.backend.cancel(id);
        }
    }

    pub(super) fn chart_panel(&mut self, ui: &mut egui::Ui) {
        ui.strong("Bảng xếp hạng nhạc");
        let now = Instant::now();
        let state = &mut self.music_charts;
        let mut changed = false;
        let mut command = None;
        let mut error = None;
        let mut open = None;
        let busy = state.pending.is_some();
        let sources = SOURCES.map(|(id, title, _, _)| (id.to_owned(), title));
        let countries = COUNTRIES.map(|(id, title)| (id.to_owned(), title));
        let periods = PERIODS.map(|(id, title)| (id.to_owned(), title));
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                changed |= combo(
                    ui,
                    "music_chart_platform",
                    &mut state.filter.platform,
                    &sources,
                    self.filters.entry("music_chart_platform").or_default(),
                );
                changed |= combo(
                    ui,
                    "music_chart_country",
                    &mut state.filter.country,
                    &countries,
                    self.filters.entry("music_chart_country").or_default(),
                );
                changed |= combo(
                    ui,
                    "music_chart_period",
                    &mut state.filter.period,
                    &periods,
                    self.filters.entry("music_chart_period").or_default(),
                );
            });
            if changed {
                state.snapshot = None;
                state.history.clear();
                state.status.clear();
                state.refresh_at = Some(now + REFRESH_INTERVAL);
            }
            if let Ok(source) = state.filter.source() {
                ui.label(source.3);
            }
            ui.horizontal_wrapped(|ui| {
                for (label, refresh) in [("Lấy bảng xếp hạng", false), ("Làm mới", true)]
                {
                    if ui
                        .add_enabled(state.filter.live(), egui::Button::new(label))
                        .clicked()
                    {
                        command = Some(Command::Load {
                            filter: state.filter.clone(),
                            refresh,
                        });
                    }
                }
                if ui.button("Xem lịch sử").clicked() {
                    command = Some(Command::History {
                        filter: state.filter.clone(),
                    });
                }
                if ui.button("Mở nguồn").clicked() {
                    let url = state
                        .snapshot
                        .as_ref()
                        .map(|item| Ok(item.source_url.clone()))
                        .unwrap_or_else(|| state.filter.source_url());
                    match url {
                        Ok(url) => open = Some(url),
                        Err(err) => error = Some(err.to_string()),
                    }
                }
                if ui
                    .add_enabled(
                        state.filter.live(),
                        egui::Checkbox::new(&mut state.auto_refresh, "Tự làm mới mỗi 30 phút"),
                    )
                    .changed()
                {
                    state.refresh_at = Some(now + REFRESH_INTERVAL);
                }
            });
            ui.collapsing("Nhập CSV", |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Ngày bảng");
                    ui.add(
                        egui::TextEdit::singleline(&mut state.import_date)
                            .desired_width(105.0)
                            .hint_text("YYYY-MM-DD"),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut state.source)
                            .desired_width(325.0)
                            .hint_text("URL HTTPS của nguồn"),
                    );
                    if ui.button("Chọn và nhập CSV").clicked() {
                        let request = (|| -> supermooo_core::AppResult<_> {
                            let date = chrono::NaiveDate::parse_from_str(
                                state.import_date.trim(),
                                "%Y-%m-%d",
                            )
                            .map_err(|_| "Nhập ngày bảng theo YYYY-MM-DD.")?;
                            let source_url = https_url(&state.source)?;
                            Ok(
                                platform::pick_music_chart_csv()?.map(|path| Command::Import {
                                    filter: state.filter.clone(),
                                    path,
                                    date,
                                    source_url,
                                }),
                            )
                        })();
                        match request {
                            Ok(Some(request)) => command = Some(request),
                            Ok(None) => {}
                            Err(err) => error = Some(err.to_string()),
                        }
                    }
                });
            });
            if !state.history.is_empty() {
                let labels: Vec<_> = state
                    .history
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let date = item
                            .chart_date
                            .map(|date| date.format("%d/%m/%Y").to_string())
                            .unwrap_or_else(|| {
                                item.fetched_at
                                    .with_timezone(&Local)
                                    .format("%d/%m/%Y %H:%M")
                                    .to_string()
                            });
                        let kind = if item.imported {
                            "CSV nhập"
                        } else {
                            "Nguồn trực tiếp"
                        };
                        (
                            index,
                            format!("{date} · {kind} · {} bài · {}", item.count, item.source_url),
                        )
                    })
                    .collect();
                let choices = labels
                    .iter()
                    .map(|(index, title)| (*index, title.as_str()))
                    .collect::<Vec<_>>();
                let mut selected = state
                    .snapshot
                    .as_ref()
                    .map(HistoryEntry::from)
                    .and_then(|entry| state.history.iter().position(|item| *item == entry))
                    .unwrap_or(usize::MAX);
                if combo(
                    ui,
                    "music_chart_history",
                    &mut selected,
                    &choices,
                    self.filters.entry("music_chart_history").or_default(),
                ) {
                    command = Some(Command::Open {
                        filter: state.filter.clone(),
                        entry: state.history[selected].clone(),
                    });
                }
            }
        });
        let refresh_at = state.refresh_at.get_or_insert(now + REFRESH_INTERVAL);
        if state.auto_refresh && state.filter.live() {
            if now >= *refresh_at && !busy && command.is_none() {
                *refresh_at = now + REFRESH_INTERVAL;
                command = Some(Command::Load {
                    filter: state.filter.clone(),
                    refresh: true,
                });
            }
            if !busy {
                ui.ctx()
                    .request_repaint_after(refresh_at.saturating_duration_since(now));
            }
        }
        if let Some(id) = &state.pending {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button("Dừng tác vụ").clicked() {
                    self.backend.cancel(id);
                }
            });
        } else if !state.status.is_empty() {
            ui.label(&state.status);
        }
        if let Some(snapshot) = &state.snapshot {
            let rendered = chart_results(ui, snapshot, &mut state.selection, busy, &mut command);
            if let Some(url) = rendered.0 {
                open = Some(url);
            }
            if let Some(err) = rendered.1 {
                error = Some(err);
            }
        }
        if changed {
            let filter = &state.filter;
            if let Err(err) = self.backend.save_screen_preferences(
                &self.runtime,
                FILTER_SETTING,
                json!({"Platform":filter.platform,"Region":filter.country,"Period":filter.period}),
                self.events.clone(),
            ) {
                error = Some(err.to_string());
            }
        }
        if let Some(request) = command {
            self.submit_chart(request);
        }
        if let Some(url) = open
            && let Err(err) = https_url(&url).and_then(|url| platform::open_url(&url))
        {
            error = Some(err.to_string());
        }
        if let Some(error) = error {
            self.report_error(error);
        }
    }
}

fn chart_results(
    ui: &mut egui::Ui,
    snapshot: &Snapshot,
    selection: &mut Selection,
    busy: bool,
    command: &mut Option<Command>,
) -> (Option<String>, Option<String>) {
    let date = snapshot
        .chart_date
        .map(|date| date.format("%d/%m/%Y").to_string())
        .unwrap_or_else(|| "hiện tại".into());
    let pulled = snapshot
        .fetched_at
        .with_timezone(&Local)
        .format("%d/%m/%Y %H:%M");
    let source = if snapshot.imported {
        "CSV nhập"
    } else if snapshot.from_cache {
        "Đã lưu"
    } else {
        "Nguồn trực tiếp"
    };
    ui.label(format!(
        "{} · {} · {} · kỳ {date} · lấy {pulled}",
        snapshot.source_title, snapshot.filter.country, source
    ));
    if let Some(previous) = snapshot.compared_at {
        ui.label(format!("So với bảng ngày {}", previous.format("%d/%m/%Y")));
    }
    ui.horizontal_wrapped(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut selection.query).hint_text("Tìm bài hát hoặc nghệ sĩ"),
        );
        ui.add(egui::TextEdit::singleline(&mut selection.genre).hint_text("Thể loại"));
        egui::ComboBox::from_id_salt("music_chart_limit")
            .selected_text(format!("Top {}", selection.limit))
            .show_ui(ui, |ui| {
                for limit in [10, 50, 100, 500] {
                    ui.selectable_value(&mut selection.limit, limit, format!("Top {limit}"));
                }
            });
    });
    let rows = selection.rows(snapshot);
    let artists = rows
        .iter()
        .map(|row| row.artist.to_lowercase())
        .collect::<HashSet<_>>()
        .len();
    let up = rows
        .iter()
        .filter(|row| row.previous_rank.is_some_and(|old| old > row.rank))
        .count();
    let down = rows
        .iter()
        .filter(|row| row.previous_rank.is_some_and(|old| old < row.rank))
        .count();
    let unknown = rows
        .iter()
        .filter(|row| row.previous_rank.is_none())
        .count();
    ui.label(format!(
        "{}/{} bài · {artists} nghệ sĩ · tăng {up} · giảm {down} · chưa so sánh {unknown}",
        rows.len(),
        snapshot.rows.len()
    ));
    let mut error = None;
    ui.horizontal(|ui| {
        for (label, excel) in [("Xuất CSV", false), ("Xuất Excel", true)] {
            if ui
                .add_enabled(!busy && !rows.is_empty(), egui::Button::new(label))
                .clicked()
            {
                match platform::save_music_chart(excel) {
                    Ok(Some(path)) => {
                        *command = Some(Command::Export {
                            path,
                            snapshot: Box::new(snapshot.clone()),
                            selection: selection.clone(),
                        })
                    }
                    Ok(None) => {}
                    Err(err) => error = Some(err.to_string()),
                }
            }
        }
    });
    let metric = match snapshot.rows.first().map(|row| row.metric_kind.as_str()) {
        Some("streams") => "Lượt nghe",
        Some("views") => "Lượt xem",
        Some("videos") => "Số video sử dụng",
        _ => "Chỉ thứ hạng",
    };
    let mut open = None;
    if rows.is_empty() {
        ui.label("Không có bài khớp bộ lọc.");
    } else {
        egui::ScrollArea::both()
            .id_salt("music_chart_table")
            .max_height(480.0)
            .show(ui, |ui| {
                egui::Grid::new("music_chart_rows")
                    .striped(true)
                    .show(ui, |ui| {
                        for header in [
                            "Hạng",
                            "Bài hát",
                            "Nghệ sĩ",
                            "Thể loại",
                            metric,
                            "Biến động",
                            "Liên kết",
                        ] {
                            ui.strong(header);
                        }
                        ui.end_row();
                        for row in rows {
                            ui.label(row.rank.to_string());
                            ui.label(&row.title);
                            ui.label(&row.artist);
                            ui.label(&row.genre);
                            ui.label(
                                row.metric_value
                                    .map_or_else(|| "—".into(), |value| value.to_string()),
                            );
                            ui.label(row.change());
                            if ui
                                .add_enabled(!row.url.is_empty(), egui::Button::new("Mở"))
                                .clicked()
                            {
                                open = Some(row.url.clone());
                            }
                            ui.end_row();
                        }
                    });
            });
    }
    (open, error)
}
