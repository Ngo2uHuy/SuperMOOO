use super::{NativeApp, combo, egui, platform};
use crate::backend::{
    Backend,
    keyword_backend::{
        CATEGORIES, Command, FILTER_KEY, Filter, PERIODS, REGIONS, Result as Report, change,
    },
    trending_backend::{self, Report as TrendingReport, Request as TrendingRequest},
    viral_backend::{self, Period, Query as ViralQuery, Report as ViralReport, Source},
};
use chrono::Local;
use serde_json::{Value, json};
use std::time::Instant;
use supermooo_data::settings::field;

const PLATFORMS: [(&str, &str, &str); 13] = [
    ("youtube", "YouTube", ""),
    (
        "tiktok",
        "TikTok",
        "https://ads.tiktok.com/business/creativecenter/keyword-insights/pc/en",
    ),
    ("douyin", "Douyin", "https://www.douyin.com/hot"),
    (
        "bilibili",
        "Bilibili",
        "https://www.bilibili.com/v/popular/rank/all",
    ),
    ("facebook", "Facebook", "https://business.facebook.com/"),
    ("instagram", "Instagram", "https://www.instagram.com/"),
    ("xiaohongshu", "Xiaohongshu", "https://www.xiaohongshu.com/"),
    ("weibo", "Weibo", "https://weibo.com/"),
    ("kuaishou", "Kuaishou", "https://www.kuaishou.com/"),
    ("twitter", "Twitter / X", "https://twitter.com/"),
    ("threads", "Threads", "https://www.threads.net/"),
    ("hongguo", "Hongguo", "https://www.hongguoduanju.com/"),
    ("reelshort", "ReelShort", "https://www.reelshort.com/"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ViralTab {
    Overview,
    PlatformTrends,
    Charts,
    Keywords,
    Searches,
    Telegram,
}

pub(super) struct OverviewState {
    query: ViralQuery,
    report: Option<ViralReport>,
    pending: Option<String>,
    from: String,
    to: String,
}

impl OverviewState {
    pub(super) fn new(backend: &Backend) -> Self {
        let prefs = backend
            .settings
            .get(viral_backend::FILTER_KEY)
            .unwrap_or_default();
        let region = field(&prefs, "Region")
            .and_then(Value::as_str)
            .filter(|value| REGIONS.iter().any(|(id, _)| id == value))
            .unwrap_or("VN");
        let period = field(&prefs, "Period")
            .and_then(Value::as_str)
            .and_then(|saved| {
                Period::OPTIONS
                    .into_iter()
                    .map(|(period, _)| period)
                    .find(|period| period.key().eq_ignore_ascii_case(saved))
            })
            .unwrap_or_default();
        let platforms = field(&prefs, "Platforms")
            .and_then(Value::as_array)
            .map(|saved| {
                viral_backend::PLATFORMS
                    .iter()
                    .map(|(source, _)| *source)
                    .filter(|source| {
                        saved
                            .iter()
                            .filter_map(Value::as_str)
                            .any(|id| id.eq_ignore_ascii_case(source.id()))
                    })
                    .collect()
            })
            .unwrap_or_else(|| vec![Source::YouTube, Source::TikTok]);
        let today = Local::now().date_naive();
        Self {
            query: ViralQuery {
                period,
                region: region.into(),
                platforms,
                limit: 20,
                include_music: true,
                include_searches: true,
                from: None,
                to: None,
                refresh: false,
            },
            report: None,
            pending: None,
            from: (today - chrono::Days::new(6)).to_string(),
            to: today.to_string(),
        }
    }
}

pub(super) struct State {
    filter: Filter,
    report: Option<Report>,
    rising: bool,
    pending: Option<String>,
    loading: bool,
}

pub(super) struct TrendingState {
    region: String,
    limit: usize,
    report: Option<TrendingReport>,
    pending: Option<String>,
}

impl TrendingState {
    pub(super) fn new(backend: &Backend) -> Self {
        let prefs = backend
            .settings
            .get(trending_backend::FILTER_KEY)
            .unwrap_or_default();
        let region = field(&prefs, "Region")
            .and_then(Value::as_str)
            .filter(|value| REGIONS.iter().any(|(region, _)| region == value))
            .unwrap_or("VN");
        Self {
            region: region.into(),
            limit: 20,
            report: None,
            pending: None,
        }
    }
}

impl State {
    pub(super) fn new(backend: &Backend) -> Self {
        let prefs = backend.settings.get(FILTER_KEY).unwrap_or_default();
        let pref = |key| field(&prefs, key).and_then(Value::as_str);
        let platform = pref("Platform")
            .filter(|value| PLATFORMS.iter().any(|(id, ..)| id == value))
            .unwrap_or("youtube");
        let region = pref("Region")
            .filter(|value| value.is_empty() || REGIONS.iter().any(|(id, _)| id == value))
            .unwrap_or("VN");
        let period = pref("Period")
            .filter(|value| PERIODS.iter().any(|(id, _)| id == value))
            .unwrap_or(PERIODS[0].0);
        Self {
            filter: Filter {
                platform: platform.into(),
                keyword: String::new(),
                region: region.into(),
                period: period.into(),
                category: 0,
            },
            report: None,
            rising: false,
            pending: None,
            loading: false,
        }
    }
}

impl NativeApp {
    pub(super) fn keyword_visibility(&mut self, visible: bool) {
        let state = &mut self.keyword_analysis;
        if !visible
            && state.loading
            && let Some(id) = state.pending.take()
        {
            state.loading = false;
            self.backend.cancel(&id);
        }
    }

    pub(super) fn trending_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if self.trending_search.pending.as_deref() != Some(id) {
            return;
        }
        self.trending_search.pending = None;
        match result {
            Ok(value) => match serde_json::from_value(value.clone()) {
                Ok(report) => self.trending_search.report = Some(report),
                Err(error) => self.report_error(error.to_string()),
            },
            Err(error) => self.report_error(error.clone()),
        }
    }

    pub(super) fn overview_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if self.viral_overview.pending.as_deref() != Some(id) {
            return;
        }
        self.viral_overview.pending = None;
        match result {
            Ok(value) => match serde_json::from_value(value.clone()) {
                Ok(report) => self.viral_overview.report = Some(report),
                Err(error) => self.report_error(error.to_string()),
            },
            Err(error) => self.report_error(error.clone()),
        }
    }

    fn overview_panel(&mut self, ui: &mut egui::Ui) {
        let state = &mut self.viral_overview;
        let mut request = None;
        let mut error = None;
        let mut save = false;
        let regions = REGIONS.map(|(id, title)| (id.to_owned(), title));
        ui.add_enabled_ui(state.pending.is_none(), |ui| {
            ui.horizontal_wrapped(|ui| {
                let period_choices = Period::OPTIONS;
                save |= combo(
                    ui,
                    "viral_period",
                    &mut state.query.period,
                    &period_choices,
                    self.filters.entry("viral_period").or_default(),
                );
                save |= combo(
                    ui,
                    "viral_region",
                    &mut state.query.region,
                    &regions,
                    self.filters.entry("viral_region").or_default(),
                );
                ui.add(
                    egui::DragValue::new(&mut state.query.limit)
                        .range(1..=50)
                        .prefix("Top "),
                );
                if ui.button("Phân tích").clicked() {
                    state.query.refresh = false;
                    request = Some(state.query.clone());
                }
                if ui.button("Làm mới").clicked() {
                    state.query.refresh = true;
                    request = Some(state.query.clone());
                }
            });
            if state.query.period == Period::Custom {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Từ ngày");
                    ui.add(
                        egui::TextEdit::singleline(&mut state.from)
                            .desired_width(110.0)
                            .hint_text("YYYY-MM-DD"),
                    );
                    ui.label("Đến ngày");
                    ui.add(
                        egui::TextEdit::singleline(&mut state.to)
                            .desired_width(110.0)
                            .hint_text("YYYY-MM-DD"),
                    );
                });
            }
            ui.horizontal_wrapped(|ui| {
                for (source, label) in viral_backend::PLATFORMS {
                    let supported = source.supports(state.query.period);
                    let mut checked = supported && state.query.platforms.contains(&source);
                    if ui
                        .add_enabled(supported, egui::Checkbox::new(&mut checked, label))
                        .on_disabled_hover_text(source.hint())
                        .on_hover_text(source.hint())
                        .changed()
                    {
                        save = true;
                        if checked {
                            state.query.platforms.push(source);
                        } else {
                            state.query.platforms.retain(|item| *item != source);
                        }
                    }
                }
                ui.add_enabled(
                    state.query.period != Period::Custom,
                    egui::Checkbox::new(&mut state.query.include_music, "Nhạc Apple Music"),
                );
                ui.add_enabled(
                    state.query.period == Period::Today,
                    egui::Checkbox::new(&mut state.query.include_searches, "Tìm kiếm thịnh hành"),
                );
            });
        });
        if let Some(id) = &state.pending {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button("Dừng").clicked() {
                    self.backend.cancel(id);
                }
            });
        }
        if let Some(report) = &state.report {
            ui.label(format!(
                "{} · {} video · {} hashtag · {} chủ đề · {} tìm kiếm · {} bài nhạc · lấy {}",
                match report.query.period {
                    Period::Today => "Hôm nay",
                    Period::Week => "Tuần",
                    Period::Month => "Tháng",
                    Period::Custom => "Tùy chọn",
                },
                report.videos.len(),
                report.hashtags.len(),
                report.topics.len(),
                report.searches.len(),
                report.music.len(),
                report
                    .fetched_at
                    .with_timezone(&Local)
                    .format("%d/%m/%Y %H:%M")
            ));
            if !report.notes.is_empty() {
                ui.collapsing("Ghi chú nguồn", |ui| {
                    for note in &report.notes {
                        ui.label(format!("{}: {}", note.platform, note.message));
                    }
                });
            }
            if !report.videos.is_empty() {
                ui.collapsing("Top video", |ui| {
                    egui::Grid::new("viral_overview_videos")
                        .striped(true)
                        .show(ui, |ui| {
                            for title in [
                                "Nền tảng",
                                "Tiêu đề",
                                "Tác giả",
                                "Lượt xem",
                                "Xem/giờ",
                                "Tương tác",
                            ] {
                                ui.strong(title);
                            }
                            ui.end_row();
                            for video in &report.videos {
                                ui.label(video.platform.title());
                                if ui.button(&video.title).clicked() {
                                    let _ = platform::open_url(&video.url);
                                }
                                ui.label(&video.author);
                                ui.label(count(video.views));
                                let per_hour =
                                    video.views.zip(video.published_at).map(|(views, date)| {
                                        let elapsed =
                                            (report.fetched_at - date).num_seconds().max(3600);
                                        views as f64 * 3600.0 / elapsed as f64
                                    });
                                ui.label(
                                    per_hour
                                        .map_or_else(|| "—".into(), |value| format!("{value:.0}")),
                                );
                                let engagement = video.engagement.or_else(|| {
                                    let views = video.views.filter(|views| *views > 0)?;
                                    Some(
                                        video.likes?.saturating_add(video.comments?) as f64
                                            / views as f64,
                                    )
                                });
                                ui.label(engagement.map_or_else(
                                    || "—".into(),
                                    |value| format!("{:.2}%", value * 100.0),
                                ));
                                ui.end_row();
                            }
                        });
                });
            }
            if !report.hashtags.is_empty() {
                ui.collapsing("Top hashtag và từ khóa của nguồn", |ui| {
                    egui::Grid::new("viral_hashtag_list")
                        .striped(true)
                        .show(ui, |ui| {
                            for title in
                                ["Nguồn", "Hạng", "Tên", "Số bài", "Lượt xem / điểm độ hot"]
                            {
                                ui.strong(title);
                            }
                            ui.end_row();
                            for tag in &report.hashtags {
                                ui.label(tag.platform.title());
                                ui.label(tag.rank.to_string());
                                if ui.button(&tag.name).clicked() {
                                    let _ = platform::open_url(&tag.url);
                                }
                                ui.label(count(tag.posts));
                                ui.label(count(tag.views));
                                ui.end_row();
                            }
                        });
                });
            }
            if !report.topics.is_empty() {
                ui.collapsing("Chủ đề trong mẫu video", |ui| {
                    for topic in &report.topics {
                        ui.label(format!(
                            "{}{} · {} video · {} lượt xem",
                            if topic.is_hashtag { "#" } else { "" },
                            topic.keyword,
                            topic.videos,
                            topic.views
                        ));
                    }
                });
            }
            if !report.searches.is_empty() {
                ui.collapsing("Top tìm kiếm Google", |ui| {
                    for row in &report.searches {
                        ui.horizontal(|ui| {
                            if ui.button(&row.query).clicked() {
                                let _ = platform::open_url(&row.url);
                            }
                            ui.label(row.traffic.as_deref().unwrap_or("—"));
                        });
                    }
                });
            }
            if !report.music.is_empty() {
                ui.collapsing("Top nhạc", |ui| {
                    if let Some(source) = &report.music_source {
                        ui.label(source);
                    }
                    for row in &report.music {
                        ui.horizontal(|ui| {
                            ui.label(row.rank.to_string());
                            if ui.button(&row.title).clicked() {
                                let _ = platform::open_url(&row.url);
                            }
                            ui.label(&row.artist);
                        });
                    }
                });
            }
        }
        if save && let Err(err) = self.backend.save_screen_preferences(&self.runtime, viral_backend::FILTER_KEY,
            json!({"Region":state.query.region, "Period":state.query.period.key(), "Platforms":state.query.platforms}), self.events.clone()) { error = Some(err.to_string()); }
        if let Some(mut query) = request {
            query
                .platforms
                .retain(|source| source.supports(query.period));
            query.include_music &= query.period != Period::Custom;
            query.include_searches &= query.period == Period::Today;
            if query.period == Period::Custom {
                query.from = chrono::NaiveDate::parse_from_str(state.from.trim(), "%Y-%m-%d").ok();
                query.to = chrono::NaiveDate::parse_from_str(state.to.trim(), "%Y-%m-%d").ok();
            }
            let result =
                if query.platforms.is_empty() && !query.include_music && !query.include_searches {
                    Err("Chọn ít nhất một nguồn hỗ trợ kỳ đã chọn.".into())
                } else {
                    query.window(chrono::Utc::now()).and_then(|_| {
                        self.backend
                            .submit_viral_report(&self.runtime, query, self.events.clone())
                    })
                };
            match result {
                Ok(id) => {
                    state.pending = Some(id);
                    state.report = None;
                }
                Err(err) => error = Some(err.to_string()),
            }
        }
        if let Some(error) = error {
            self.report_error(error);
        }
    }

    fn trending_search_panel(&mut self, ui: &mut egui::Ui) {
        let state = &mut self.trending_search;
        let regions = REGIONS.map(|(id, title)| (id.to_owned(), title));
        let mut request = None;
        let mut open = None;
        let mut save = false;
        let mut error = None;
        ui.add_enabled_ui(state.pending.is_none(), |ui| {
            ui.horizontal_wrapped(|ui| {
                save = combo(
                    ui,
                    "trending_region",
                    &mut state.region,
                    &regions,
                    self.filters.entry("trending_region").or_default(),
                );
                let limit_changed = ui
                    .add(
                        egui::DragValue::new(&mut state.limit)
                            .range(1..=100)
                            .prefix("Top "),
                    )
                    .changed();
                if save || limit_changed {
                    state.report = None;
                }
                for (button, refresh) in [("Lấy dữ liệu", false), ("Làm mới", true)] {
                    if ui.button(button).clicked() {
                        request = Some(TrendingRequest {
                            region: state.region.clone(),
                            limit: state.limit,
                            refresh,
                        });
                    }
                }
                if ui.button("Mở nguồn").clicked() {
                    match trending_backend::source_url(&state.region) {
                        Ok(url) => open = Some(url),
                        Err(err) => error = Some(err.to_string()),
                    }
                }
            });
        });
        ui.label("Tìm kiếm Google thịnh hành trong 24 giờ qua. Lượng tìm kiếm là mức ước lượng do Google công bố.");
        if let Some(id) = &state.pending {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button("Dừng").clicked() {
                    self.backend.cancel(id);
                }
            });
        }
        if let Some(report) = &state.report {
            ui.label(format!(
                "{} · lấy {}{}",
                report.region,
                report
                    .fetched_at
                    .with_timezone(&Local)
                    .format("%d/%m/%Y %H:%M"),
                if report.from_cache {
                    " · Đã lưu tạm"
                } else {
                    ""
                }
            ));
            if report.rows.is_empty() {
                ui.label("Nguồn chưa có dữ liệu cho khu vực này.");
            }
            egui::ScrollArea::both()
                .max_height(480.0)
                .id_salt("trending_search_scroll")
                .show(ui, |ui| {
                    egui::Grid::new("trending_search_rows")
                        .striped(true)
                        .show(ui, |ui| {
                            for header in [
                                "Hạng",
                                "Truy vấn",
                                "Lượng tìm kiếm",
                                "Thời điểm",
                                "Tin liên quan",
                            ] {
                                ui.strong(header);
                            }
                            ui.end_row();
                            for (index, row) in report.rows.iter().enumerate() {
                                ui.label((index + 1).to_string());
                                if ui.button(&row.query).clicked() {
                                    open = Some(row.url.clone());
                                }
                                ui.label(row.traffic.as_deref().unwrap_or("—"));
                                ui.label(row.started_at.map_or_else(
                                    || "—".into(),
                                    |at| at.with_timezone(&Local).format("%d/%m %H:%M").to_string(),
                                ));
                                let title = row.news_title.as_deref().unwrap_or("—");
                                if let Some(url) = &row.news_url {
                                    if ui.button(title).clicked() {
                                        open = Some(url.clone());
                                    }
                                } else {
                                    ui.label(title);
                                }
                                ui.end_row();
                            }
                        });
                });
        }
        if save
            && let Err(err) = self.backend.save_screen_preferences(
                &self.runtime,
                trending_backend::FILTER_KEY,
                json!({"Region":state.region}),
                self.events.clone(),
            )
        {
            error = Some(err.to_string());
        }
        if let Some(request) = request {
            match self
                .backend
                .submit_trending_search(&self.runtime, request, self.events.clone())
            {
                Ok(id) => state.pending = Some(id),
                Err(err) => error = Some(err.to_string()),
            }
        }
        if let Some(url) = open
            && let Err(err) = platform::open_url(&url)
        {
            error = Some(err.to_string());
        }
        if let Some(error) = error {
            self.report_error(error);
        }
    }

    fn submit_keyword(&mut self, command: Command) {
        if self.keyword_analysis.pending.is_some() {
            return;
        }
        self.keyword_analysis.loading = matches!(command, Command::Load { .. });
        match self
            .backend
            .submit_keyword(&self.runtime, command, self.events.clone())
        {
            Ok(id) => {
                self.keyword_analysis.pending = Some(id);
            }
            Err(error) => {
                self.keyword_analysis.loading = false;
                self.report_error(error.to_string());
            }
        }
    }

    pub(super) fn keyword_finished(&mut self, id: &str, result: &Result<Value, String>) {
        let state = &mut self.keyword_analysis;
        if state.pending.as_deref() != Some(id) {
            return;
        }
        state.pending = None;
        let loading = std::mem::take(&mut state.loading);
        match result {
            Ok(value) if loading => match serde_json::from_value::<Report>(value.clone()) {
                Ok(value) => state.report = Some(value),
                Err(error) => self.report_error(error.to_string()),
            },
            Ok(value) => {
                if let Some(message) = value["message"].as_str() {
                    self.toast = Some((message.into(), Instant::now()));
                }
            }
            Err(error) => self.report_error(error.clone()),
        }
    }

    pub(super) fn viral_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Phân tích viral");
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.viral_tab, ViralTab::Overview, "Tổng quan");
            ui.selectable_value(&mut self.viral_tab, ViralTab::PlatformTrends, "Xu hướng");
            ui.selectable_value(&mut self.viral_tab, ViralTab::Charts, "Bảng xếp hạng nhạc");
            ui.selectable_value(&mut self.viral_tab, ViralTab::Keywords, "Phân tích từ khóa");
            ui.selectable_value(
                &mut self.viral_tab,
                ViralTab::Searches,
                "Tìm kiếm thịnh hành",
            );
            ui.selectable_value(&mut self.viral_tab, ViralTab::Telegram, "Báo cáo Telegram");
        });
        match self.viral_tab {
            ViralTab::Overview => self.overview_panel(ui),
            ViralTab::PlatformTrends => self.platform_trends_panel(ui),
            ViralTab::Charts => self.chart_panel(ui),
            ViralTab::Keywords => self.keyword_panel(ui),
            ViralTab::Searches => self.trending_search_panel(ui),
            ViralTab::Telegram => self.telegram_panel(ui),
        }
        self.jobs(ui, Some("screen:S26"));
    }

    fn keyword_panel(&mut self, ui: &mut egui::Ui) {
        let state = &mut self.keyword_analysis;
        let busy = state.pending.is_some();
        let mut save = false;
        let mut edited = false;
        let mut command = None;
        let mut open = None;
        let mut error = None;
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                save |= combo(ui, "keyword_platform", &mut state.filter.platform,
                    &PLATFORMS.map(|(id, title, _)| (id.to_owned(), title)), self.filters.entry("keyword_platform").or_default());
                let regions = std::iter::once((String::new(), "Toàn thế giới"))
                    .chain(REGIONS.map(|(code, label)| (code.to_owned(), label))).collect::<Vec<_>>();
                save |= combo(ui, "keyword_region", &mut state.filter.region, &regions, self.filters.entry("keyword_region").or_default());
                save |= combo(ui, "keyword_period", &mut state.filter.period,
                    &PERIODS.map(|(id, label)| (id.to_owned(), label)), self.filters.entry("keyword_period").or_default());
                edited |= combo(ui, "keyword_category", &mut state.filter.category, &CATEGORIES,
                    self.filters.entry("keyword_category").or_default());
            });
            let supported = state.filter.platform == "youtube";
            ui.horizontal_wrapped(|ui| {
                edited |= ui.add(egui::TextEdit::singleline(&mut state.filter.keyword).desired_width(320.0).hint_text("Từ khóa YouTube")).changed();
                for (label, refresh) in [("Phân tích", false), ("Làm mới", true)] {
                    if ui.add_enabled(supported, egui::Button::new(label)).clicked() {
                        match state.filter.validate() {
                            Ok(()) => command = Some(Command::Load { filter: state.filter.clone(), refresh }),
                            Err(err) => error = Some(err.to_string()),
                        }
                    }
                }
                if ui.button("Mở nguồn").clicked() {
                    let url = if supported { state.filter.source_url() }
                        else { Ok(PLATFORMS.iter().find(|(id, ..)| *id == state.filter.platform).map_or("", |row| row.2).into()) };
                    match url {
                        Ok(url) => open = Some(url),
                        Err(err) => error = Some(err.to_string()),
                    }
                }
            });
            if supported {
                ui.label("Mức quan tâm 0–100 là chỉ số tương đối. Tăng trưởng và nhãn Đột phá do nguồn công bố.");
            } else if state.filter.platform == "tiktok" {
                ui.label("Creative Center cung cấp dữ liệu từ khóa quảng cáo. Mở nguồn để xem.");
            } else {
                ui.label("Nguồn này chưa cung cấp báo cáo truy vấn liên quan trong app.");
            }
        });
        if save || edited {
            state.report = None;
        }
        if state.loading
            && let Some(id) = &state.pending
        {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button("Dừng phân tích").clicked() {
                    self.backend.cancel(id);
                }
            });
        }
        if let Some(report) = &state.report {
            ui.label(format!(
                "Google Trends · Tìm kiếm YouTube · {}{}",
                report
                    .fetched_at
                    .with_timezone(&Local)
                    .format("%d/%m/%Y %H:%M"),
                if report.from_cache {
                    " · Đã lưu tạm"
                } else {
                    ""
                }
            ));
            ui.horizontal(|ui| {
                ui.selectable_value(&mut state.rising, false, "Phổ biến nhất");
                ui.selectable_value(&mut state.rising, true, "Tăng nhanh");
            });
            let rows = if state.rising {
                &report.rising
            } else {
                &report.top
            };
            if rows.is_empty() {
                ui.label("Nguồn chưa có đủ dữ liệu cho bộ lọc này.");
            } else {
                ui.horizontal_wrapped(|ui| {
                    for (label, excel) in [("Xuất CSV", false), ("Xuất Excel", true)] {
                        if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                            match platform::save_keyword_report(excel) {
                                Ok(Some(path)) => {
                                    command = Some(Command::Export {
                                        result: Box::new(report.clone()),
                                        path,
                                        rising: state.rising,
                                    })
                                }
                                Ok(None) => {}
                                Err(err) => error = Some(err.to_string()),
                            }
                        }
                    }
                });
                egui::ScrollArea::both()
                    .id_salt("keyword_queries")
                    .max_height(450.0)
                    .show(ui, |ui| {
                        egui::Grid::new("keyword_rows")
                            .striped(true)
                            .show(ui, |ui| {
                                for label in [
                                    "Hạng",
                                    "Truy vấn",
                                    "Mức quan tâm",
                                    "Tăng trưởng",
                                    "Liên kết",
                                ] {
                                    ui.strong(label);
                                }
                                ui.end_row();
                                for (index, row) in rows.iter().enumerate() {
                                    ui.label((index + 1).to_string());
                                    ui.label(&row.query);
                                    ui.label(
                                        row.interest
                                            .map_or_else(|| "—".into(), |value| value.to_string()),
                                    );
                                    ui.label(change(row));
                                    if ui.button("Mở truy vấn").clicked() {
                                        let filter = Filter {
                                            keyword: row.query.clone(),
                                            ..report.filter.clone()
                                        };
                                        match filter.source_url() {
                                            Ok(url) => open = Some(url),
                                            Err(err) => error = Some(err.to_string()),
                                        }
                                    }
                                    ui.end_row();
                                }
                            });
                    });
            }
        }
        if save {
            let filter = &state.filter;
            if let Err(err) = self.backend.save_screen_preferences(
                &self.runtime,
                FILTER_KEY,
                json!({"Platform":filter.platform,"Region":filter.region,"Period":filter.period}),
                self.events.clone(),
            ) {
                error = Some(err.to_string());
            }
        }
        if let Some(command) = command {
            self.submit_keyword(command);
        }
        if let Some(url) = open
            && let Err(err) = platform::open_url(&url)
        {
            error = Some(err.to_string());
        }
        if let Some(error) = error {
            self.report_error(error);
        }
    }
}

fn count(value: Option<i64>) -> String {
    value.map_or_else(|| "—".into(), |count| count.to_string())
}
