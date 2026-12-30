use super::{NativeApp, combo, egui, platform};
use crate::backend::platform_trends::{self, Job, Mode, Query, Report};
use crate::backend::viral_backend::{Period, Source};
use crate::backend::{Backend, WatchCommand, keyword_backend::REGIONS};
use chrono::{Days, Local, NaiveDate};
use eframe::egui::Color32;
use serde_json::{Value, json};
use supermooo_data::{settings::field, watch::TargetInput};

pub(super) struct State {
    pub query: Query,
    pub report: Option<Report>,
    pub pending: Option<String>,
    export: Option<String>,
    from: String,
    to: String,
}

const FILTER_KEY: &str = "viral.filter.trends";

impl State {
    pub(super) fn new(backend: &Backend) -> Self {
        let settings = backend.settings.get(FILTER_KEY).unwrap_or_default();
        let saved = |key| field(&settings, key).and_then(Value::as_str);
        let mut query = Query::default();
        if let Some(source) = saved("Platform")
            .and_then(|value| {
                platform_trends::SOURCES
                    .into_iter()
                    .find(|(source, _)| source.id().eq_ignore_ascii_case(value))
            })
            .map(|(source, _)| source)
        {
            query.source = source;
        }
        if let Some(mode) = saved("Mode").and_then(|value| {
            Mode::OPTIONS
                .into_iter()
                .map(|(mode, _)| mode)
                .find(|mode| mode.key().eq_ignore_ascii_case(value))
        }) {
            query.mode = mode;
        }
        query.period = saved("Period").and_then(|value| {
            Period::OPTIONS
                .into_iter()
                .map(|(period, _)| period)
                .find(|period| period.key().eq_ignore_ascii_case(value))
        });
        if let Some(region) = saved("Region")
            .map(str::to_ascii_uppercase)
            .filter(|region| platform_trends::region_supported(query.source, query.mode, region))
        {
            query.region = region;
        }
        let today = Local::now().date_naive();
        let mut state = Self {
            query,
            report: None,
            pending: None,
            export: None,
            from: (today - Days::new(6)).to_string(),
            to: today.to_string(),
        };
        state.update_options();
        state
    }

    fn update_options(&mut self) {
        let query = &mut self.query;
        if !platform_trends::supported(query.source, query.mode, None)
            && let Some((mode, _)) = Mode::OPTIONS
                .into_iter()
                .find(|(mode, _)| platform_trends::supported(query.source, *mode, None))
        {
            query.mode = mode;
        }
        if !platform_trends::supported(query.source, query.mode, query.period) {
            query.period = None;
        }
        if !query.topic.is_empty()
            && !platform_trends::topics(query.source, query.mode)
                .iter()
                .any(|(key, _)| *key == query.topic)
        {
            query.topic.clear();
        }
    }
}

impl NativeApp {
    pub(super) fn platform_trends_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if self.platform_trends.export.as_deref() == Some(id) {
            self.platform_trends.export = None;
            match result {
                Ok(_) => {
                    self.toast = Some(("Đã xuất bảng xu hướng.".into(), std::time::Instant::now()))
                }
                Err(error) => self.report_error(error.clone()),
            }
            return;
        }
        if self.platform_trends.pending.as_deref() != Some(id) {
            return;
        }
        self.platform_trends.pending = None;
        match result {
            Ok(value) => match serde_json::from_value::<Report>(value.clone()) {
                Ok(report) => self.platform_trends.report = Some(report),
                Err(error) => self.report_error(error.to_string()),
            },
            Err(error) => self.report_error(error.clone()),
        }
    }

    pub(super) fn platform_trends_panel(&mut self, ui: &mut egui::Ui) {
        let state = &mut self.platform_trends;
        let mut save = false;
        let mut fetch = false;
        let mut error = None;
        let mut open = None;
        let mut watch = None;
        let mut export = None;
        ui.horizontal_wrapped(|ui| {
            if combo(
                ui,
                "s26_platform",
                &mut state.query.source,
                &platform_trends::SOURCES,
                self.filters.entry("s26_platform").or_default(),
            ) {
                state.update_options();
                save = true;
            }
            let modes: Vec<_> = Mode::OPTIONS
                .into_iter()
                .filter(|(mode, _)| platform_trends::supported(state.query.source, *mode, None))
                .collect();
            if !modes.is_empty()
                && combo(
                    ui,
                    "s26_mode",
                    &mut state.query.mode,
                    &modes,
                    self.filters.entry("s26_mode").or_default(),
                )
            {
                state.update_options();
                save = true;
            }
            let periods: Vec<_> = std::iter::once((None, "Đang thịnh hành"))
                .chain(
                    Period::OPTIONS
                        .into_iter()
                        .map(|(period, label)| (Some(period), label)),
                )
                .filter(|(period, _)| {
                    platform_trends::supported(state.query.source, state.query.mode, *period)
                })
                .collect();
            if periods.len() > 1
                && combo(
                    ui,
                    "s26_period",
                    &mut state.query.period,
                    &periods,
                    self.filters.entry("s26_period").or_default(),
                )
            {
                save = true;
            }
        });
        ui.horizontal_wrapped(|ui| {
            if platform_trends::region_supported(state.query.source, state.query.mode, "VN") {
                ui.label("Khu vực");
                let choices: Vec<_> = REGIONS
                    .into_iter()
                    .filter(|(region, _)| {
                        state.query.source != Source::TikTok
                            || state.query.mode != Mode::Videos
                            || state.query.period != Some(Period::Week)
                            || ["US", "JP", "VN", "TH", "ID"].contains(region)
                    })
                    .map(|(key, label)| (key.to_owned(), label))
                    .collect();
                if !choices.iter().any(|(key, _)| *key == state.query.region) {
                    state.query.region = "VN".into();
                    save = true;
                }
                save |= combo(
                    ui,
                    "s26_region",
                    &mut state.query.region,
                    &choices,
                    self.filters.entry("s26_region").or_default(),
                );
            }
            let topics = platform_trends::topics(state.query.source, state.query.mode);
            if !topics.is_empty() {
                ui.label("Chủ đề");
                let choices: Vec<_> = std::iter::once((String::new(), "Tất cả"))
                    .chain(topics.iter().map(|(key, label)| (key.to_string(), *label)))
                    .collect();
                combo(
                    ui,
                    "s26_topic",
                    &mut state.query.topic,
                    &choices,
                    self.filters.entry("s26_topic").or_default(),
                );
            }
            ui.label(
                if state.query.mode == Mode::HashtagVideos && state.query.source != Source::Bilibili
                {
                    "Hashtag"
                } else {
                    "Từ khóa"
                },
            );
            ui.text_edit_singleline(&mut state.query.keyword);
            ui.add(
                egui::DragValue::new(&mut state.query.limit)
                    .range(1..=200)
                    .prefix("Số mục "),
            );
            ui.checkbox(&mut state.query.refresh, "Làm mới");
        });
        if state.query.period == Some(Period::Custom) {
            ui.horizontal(|ui| {
                ui.label("Từ ngày");
                ui.add(
                    egui::TextEdit::singleline(&mut state.from)
                        .desired_width(105.0)
                        .hint_text("yyyy-mm-dd"),
                );
                ui.label("Đến ngày");
                ui.add(
                    egui::TextEdit::singleline(&mut state.to)
                        .desired_width(105.0)
                        .hint_text("yyyy-mm-dd"),
                );
            });
        }
        let supported =
            platform_trends::supported(state.query.source, state.query.mode, state.query.period);
        if !supported {
            ui.colored_label(Color32::YELLOW, state.query.source.hint());
        }
        if state.query.source == Source::Instagram {
            ui.label("Dùng token Instagram hoặc Meta ở Cài đặt → Nền tảng. Trang Meta cần liên kết tài khoản Instagram doanh nghiệp hoặc nhà sáng tạo.");
        }
        if ui
            .add_enabled(
                supported
                    && state.pending.is_none()
                    && (state.query.mode != Mode::HashtagVideos
                        || !state.query.keyword.trim().is_empty()),
                egui::Button::new("Lấy dữ liệu"),
            )
            .clicked()
        {
            fetch = true;
        }
        if let Some(id) = &state.pending {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button("Dừng").clicked() {
                    self.backend.cancel(id);
                }
            });
        }
        if let Some(report) = &state.report {
            ui.small(format!(
                "{} · {} · cập nhật {}{}",
                report.source_label,
                report.query.period_label(),
                report
                    .fetched_at
                    .with_timezone(&chrono::Local)
                    .format("%d/%m/%Y %H:%M"),
                if report.from_cache {
                    " · cache 30 phút"
                } else {
                    ""
                }
            ));
            for note in &report.notes {
                ui.colored_label(
                    if note.is_error {
                        Color32::RED
                    } else {
                        Color32::GRAY
                    },
                    format!("{}: {}", note.platform, note.message),
                );
            }
            ui.add_enabled_ui(state.export.is_none(), |ui| {
                ui.horizontal(|ui| {
                    for (excel, label) in [(false, "Xuất CSV…"), (true, "Xuất Excel…")] {
                        if ui.button(label).clicked() {
                            match platform::save_trends_report(excel) {
                                Ok(Some(path)) => {
                                    export = Some(Job::Export {
                                        report: Box::new(report.clone()),
                                        path,
                                    })
                                }
                                Ok(None) => {}
                                Err(cause) => error = Some(cause.to_string()),
                            }
                        }
                    }
                })
            });
            if !report.videos.is_empty() {
                let now = chrono::Utc::now();
                egui::Grid::new("s26_platform_videos")
                    .striped(true)
                    .show(ui, |ui| {
                        ui.strong("Video");
                        ui.strong("Kênh");
                        ui.strong("Lượt xem");
                        ui.strong("Thích");
                        ui.strong("Bình luận");
                        ui.strong("Ngày đăng");
                        ui.strong("Xem/giờ");
                        ui.strong("Tương tác");
                        ui.strong("Liên kết");
                        ui.end_row();
                        for video in &report.videos {
                            ui.label(&video.title);
                            ui.label(&video.author);
                            ui.label(
                                video
                                    .views
                                    .map_or_else(String::new, |value| value.to_string()),
                            );
                            ui.label(metric(video.likes));
                            ui.label(metric(video.comments));
                            ui.label(video.published_at.map_or_else(String::new, |date| {
                                date.with_timezone(&chrono::Local)
                                    .format("%d/%m/%Y %H:%M")
                                    .to_string()
                            }));
                            ui.label(
                                platform_trends::views_per_hour(video, now)
                                    .map_or_else(String::new, |value| format!("{value:.0}")),
                            );
                            ui.label(
                                platform_trends::engagement_percent(video)
                                    .map_or_else(String::new, |value| format!("{value:.2}%")),
                            );
                            if ui.link("Mở").clicked() {
                                open = Some(video.url.clone());
                            }
                            ui.end_row();
                        }
                    });
            }
            if !report.hashtags.is_empty() {
                egui::Grid::new("s26_platform_hashtags")
                    .striped(true)
                    .show(ui, |ui| {
                        ui.strong("Hạng");
                        ui.strong("Hashtag");
                        ui.strong("Số bài");
                        ui.strong("Độ hot");
                        ui.strong("Xu hướng");
                        ui.strong("Thao tác");
                        ui.end_row();
                        for tag in &report.hashtags {
                            ui.label(tag.rank.to_string());
                            ui.label(&tag.name);
                            ui.label(
                                tag.posts
                                    .map_or_else(String::new, |value| value.to_string()),
                            );
                            ui.label(
                                tag.views
                                    .map_or_else(String::new, |value| value.to_string()),
                            );
                            ui.label(tag.trend.as_deref().unwrap_or_default());
                            ui.horizontal_wrapped(|ui| {
                                if ui.link("Mở").clicked() {
                                    open = Some(tag.url.clone());
                                }
                                if ui
                                    .add_enabled(
                                        state.pending.is_none()
                                            && platform_trends::supported(
                                                tag.platform,
                                                Mode::HashtagVideos,
                                                None,
                                            ),
                                        egui::Button::new("Xem video"),
                                    )
                                    .clicked()
                                {
                                    state.query.source = tag.platform;
                                    state.query.mode = Mode::HashtagVideos;
                                    state.query.keyword.clone_from(&tag.name);
                                    state.query.period = None;
                                    state.query.topic.clear();
                                    fetch = true;
                                    save = true;
                                }
                                if matches!(
                                    tag.platform,
                                    Source::YouTube | Source::Bilibili | Source::TikTok
                                ) && ui.button("Theo dõi").clicked()
                                {
                                    let youtube = tag.platform == Source::YouTube;
                                    watch = Some(TargetInput {
                                        name: tag.name.clone(),
                                        url: if youtube {
                                            tag.name.clone()
                                        } else {
                                            tag.url.clone()
                                        },
                                        platform: tag.platform.id().into(),
                                        target_type: if youtube { "search" } else { "hashtag" }
                                            .into(),
                                        ..Default::default()
                                    });
                                }
                            });
                            ui.end_row();
                        }
                    });
            }
            if !report.creators.is_empty() {
                egui::Grid::new("s26_platform_creators")
                    .striped(true)
                    .show(ui, |ui| {
                        ui.strong("Kênh");
                        ui.strong("Video");
                        ui.strong("Lượt xem");
                        ui.strong("Theo dõi");
                        ui.strong("Thao tác");
                        ui.end_row();
                        for creator in &report.creators {
                            ui.label(&creator.name);
                            ui.label(creator.videos.to_string());
                            ui.label(creator.total_views.to_string());
                            ui.label(
                                creator
                                    .followers
                                    .map_or_else(String::new, |value| value.to_string()),
                            );
                            ui.horizontal_wrapped(|ui| {
                                if let Some(url) = &creator.url {
                                    if ui.link("Mở").clicked() {
                                        open = Some(url.clone());
                                    }
                                    if ui.button("Theo dõi kênh").clicked() {
                                        watch = Some(TargetInput {
                                            name: creator.name.clone(),
                                            url: url.clone(),
                                            platform: report.query.source.id().into(),
                                            target_type: "channel".into(),
                                            ..Default::default()
                                        });
                                    }
                                }
                            });
                            ui.end_row();
                        }
                    });
            }
        }
        if save && let Err(cause)=self.backend.save_screen_preferences(&self.runtime,FILTER_KEY,json!({"Platform":state.query.source.id(),"Region":state.query.region,"Mode":state.query.mode.key(),"Period":state.query.period.map(Period::key)}),self.events.clone()){error=Some(cause.to_string());}
        if fetch {
            let mut query = state.query.clone();
            query.from = NaiveDate::parse_from_str(state.from.trim(), "%Y-%m-%d").ok();
            query.to = NaiveDate::parse_from_str(state.to.trim(), "%Y-%m-%d").ok();
            match self.backend.submit_platform_trends(
                &self.runtime,
                Job::Fetch { query },
                self.events.clone(),
            ) {
                Ok(id) => state.pending = Some(id),
                Err(cause) => error = Some(cause.to_string()),
            }
        }
        if let Some(job) = export {
            match self
                .backend
                .submit_platform_trends(&self.runtime, job, self.events.clone())
            {
                Ok(id) => state.export = Some(id),
                Err(cause) => error = Some(cause.to_string()),
            }
        }
        if let Some(target) = watch
            && let Err(cause) = self.backend.submit_watch(
                &self.runtime,
                WatchCommand::Add { target },
                self.events.clone(),
            )
        {
            error = Some(cause.to_string());
        }
        if let Some(url) = open
            && let Err(cause) = platform::open_url(&url)
        {
            error = Some(cause.to_string());
        }
        if let Some(error) = error {
            self.report_error(error);
        }
    }
}

fn metric(value: Option<i64>) -> String {
    value.map_or_else(|| "—".into(), |value| value.to_string())
}
