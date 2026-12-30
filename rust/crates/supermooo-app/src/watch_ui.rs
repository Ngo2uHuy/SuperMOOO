use super::{Instant, NativeApp, egui};
use crate::backend::WatchCommand;
use serde_json::Value;
use std::collections::HashSet;
use supermooo_data::watch::{Audit, Entity, METRICS, Quota, Sample, Target, TargetInput};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Targets,
    Metrics,
    Audit,
    Lessons,
}

#[derive(Default)]
pub(super) struct State {
    tab: Tab,
    input: TargetInput,
    targets: Vec<Target>,
    entities: Vec<Entity>,
    selection: Option<(String, String)>,
    metric: String,
    samples: Vec<Sample>,
    audit: Vec<Audit>,
    quota: Vec<Quota>,
    filters: [String; 4],
    lesson_filter: String,
    channels: Vec<supermooo_data::channel_lessons::LessonChannel>,
    channel: String,
    lessons: Vec<supermooo_data::channel_lessons::Lesson>,
    report: Option<supermooo_publishing::channel_learning::Report>,
    note: String,
    local_findings: bool,
    checks: HashSet<String>,
    pending: Option<String>,
    loaded: bool,
    dirty: bool,
    removal: Option<i64>,
}

impl State {
    fn refresh(&self) -> WatchCommand {
        match self.tab {
            Tab::Targets => WatchCommand::List,
            Tab::Metrics => WatchCommand::Entities,
            Tab::Audit => WatchCommand::Audit,
            Tab::Lessons => WatchCommand::Channels,
        }
    }
    fn chart(&self) -> Option<WatchCommand> {
        let (platform, key) = self.selection.clone()?;
        Some(WatchCommand::Chart {
            platform,
            key,
            metric: self.metric.clone(),
        })
    }
}

impl NativeApp {
    fn submit_watch(&mut self, command: WatchCommand) {
        let check = matches!(command, WatchCommand::Check { .. });
        match self
            .backend
            .submit_watch(&self.runtime, command, self.events.clone())
        {
            Ok(id) if check => {
                self.watch.checks.insert(id);
            }
            Ok(id) => self.watch.pending = Some(id),
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn watch_finished(&mut self, id: &str, result: &Result<Value, String>) {
        if self.watch.checks.remove(id)
            || result.as_ref().is_ok_and(|v| v.get("watchId").is_some())
            || self.snapshot.jobs.iter().any(|job| {
                job.id == id
                    && job
                        .owner
                        .as_deref()
                        .is_some_and(|owner| owner.starts_with("watch:"))
            })
        {
            self.watch.dirty = true;
        }
        if self.watch.pending.as_deref() != Some(id) {
            return;
        }
        self.watch.pending = None;
        let Ok(value) = result else {
            return;
        };
        let parsed = (|| -> Result<(), serde_json::Error> {
            let state = &mut self.watch;
            if let Some(targets) = value.get("targets") {
                state.targets = serde_json::from_value(targets.clone())?;
            } else if let Some(entities) = value.get("entities") {
                state.entities = serde_json::from_value(entities.clone())?;
                if let Some(cmd) = state.chart() {
                    self.submit_watch(cmd);
                }
            } else if let Some(samples) = value.get("samples") {
                state.samples = serde_json::from_value(samples.clone())?;
            } else if let Some(audit) = value.get("audit") {
                state.audit = serde_json::from_value(audit.clone())?;
                state.quota = serde_json::from_value(value["quota"].clone())?;
            } else if let Some(channels) = value.get("channels") {
                state.channels = serde_json::from_value(channels.clone())?;
                if state.channels.iter().any(|c| c.id == state.channel) {
                    let destination = state.channel.clone();
                    self.submit_watch(WatchCommand::Lessons { destination });
                }
            } else if let Some(lessons) = value.get("lessons") {
                state.lessons = serde_json::from_value(lessons.clone())?;
                if let Some(report) = value.get("report") {
                    state.report = Some(serde_json::from_value(report.clone())?);
                    state.note = value["note"].as_str().unwrap_or_default().into();
                    self.toast = Some(("Đã phân tích số liệu của kênh.".into(), Instant::now()));
                }
            } else if value.get("added").is_some() || value.get("removed").is_some() {
                if value.get("added").is_some() {
                    state.input.name.clear();
                    state.input.url.clear();
                    self.toast = Some(("Đã thêm mục theo dõi.".into(), Instant::now()));
                }
                state.dirty = true;
            }
            Ok(())
        })();
        if let Err(error) = parsed {
            self.report_error(error.to_string());
        }
    }

    pub(super) fn watch_panel(&mut self, ui: &mut egui::Ui) {
        if self.watch.pending.is_none() && (!self.watch.loaded || self.watch.dirty) {
            self.watch.dirty = false;
            self.watch.loaded = true;
            self.submit_watch(self.watch.refresh());
        }
        if self.watch.metric.is_empty() {
            self.watch.metric = "views".into();
        }
        let state = &mut self.watch;
        let mut command = None;
        ui.add_enabled_ui(state.pending.is_none(), |ui| {
            let previous = state.tab;
            ui.horizontal(|ui| {
                ui.selectable_value(&mut state.tab, Tab::Targets, "Theo dõi");
                ui.selectable_value(&mut state.tab, Tab::Metrics, "Chỉ số");
                ui.selectable_value(&mut state.tab, Tab::Audit, "Nhật ký API");
                ui.selectable_value(&mut state.tab, Tab::Lessons, "Bài học từ kênh");
                if previous != state.tab || ui.button("Làm mới").clicked() {
                    command = Some(state.refresh());
                }
            });
            match state.tab {
                Tab::Targets => target_panel(ui, state, &mut command),
                Tab::Metrics => metrics_panel(ui, state, &mut command),
                Tab::Audit => audit_panel(ui, state),
                Tab::Lessons => lessons_panel(ui, state, &mut command),
            }
        });
        if state.pending.is_some() {
            ui.spinner();
        }
        if let Some(id) = state.removal {
            egui::Modal::new(egui::Id::new("watch-delete")).show(ui.ctx(), |ui| {
                ui.label("Bỏ mục này khỏi danh sách theo dõi?");
                ui.horizontal(|ui| {
                    if ui.button("Bỏ theo dõi").clicked() {
                        command = Some(WatchCommand::Remove { id });
                        state.removal = None;
                    }
                    if ui.button("Quay lại").clicked() {
                        state.removal = None;
                    }
                });
            });
        }
        if let Some(command) = command {
            self.submit_watch(command);
        }
        self.jobs(ui, Some("screen:S11"));
    }
}

fn lessons_panel(ui: &mut egui::Ui, state: &mut State, command: &mut Option<WatchCommand>) {
    let choices = state
        .channels
        .iter()
        .map(|c| (c.id.as_str(), c.title.as_str()))
        .collect::<Vec<_>>();
    ui.horizontal_wrapped(|ui| {
        if super::ai_settings::select(
            ui,
            "watch-lesson-channel",
            &mut state.channel,
            &choices,
            &mut state.lesson_filter,
        ) {
            state.lessons.clear();
            state.report = None;
            state.note.clear();
            *command = Some(WatchCommand::Lessons {
                destination: state.channel.clone(),
            });
        }
        ui.checkbox(&mut state.local_findings, "Chỉ dùng số liệu");
        if ui
            .add_enabled(!state.channel.is_empty(), egui::Button::new("Phân tích"))
            .clicked()
        {
            *command = Some(WatchCommand::Analyze {
                destination: state.channel.clone(),
                use_ai: !state.local_findings,
            });
        }
    });
    if let Some(report) = &state.report {
        ui.label(&report.message);
        ui.collapsing("Số liệu so sánh", |ui| {
            for finding in &report.findings {
                ui.label(finding);
            }
        });
    }
    if !state.note.is_empty() {
        ui.label(&state.note);
    }
    egui::ScrollArea::vertical()
        .id_salt("watch-lessons")
        .max_height(470.0)
        .show(ui, |ui| {
            for lesson in &state.lessons {
                ui.push_id(&lesson.id, |ui| {
                    ui.group(|ui| {
                        ui.strong(&lesson.text);
                        if !lesson.evidence.is_empty() && lesson.evidence != lesson.text {
                            ui.label(&lesson.evidence);
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.label(match lesson.status.as_str() {
                                "Approved" => "Đã duyệt",
                                "Rejected" => "Đã bỏ",
                                _ => "Đề xuất",
                            });
                            ui.small(format!("{} video", lesson.sample_count));
                            for (status, label) in [
                                ("Approved", "Duyệt"),
                                ("Rejected", "Bỏ"),
                                ("Proposed", "Đưa về đề xuất"),
                            ] {
                                if ui
                                    .add_enabled(lesson.status != status, egui::Button::new(label))
                                    .clicked()
                                {
                                    *command = Some(WatchCommand::LessonStatus {
                                        id: lesson.id.clone(),
                                        destination: state.channel.clone(),
                                        status: status.into(),
                                    });
                                }
                            }
                        });
                    });
                });
            }
        });
}

fn target_panel(ui: &mut egui::Ui, state: &mut State, command: &mut Option<WatchCommand>) {
    use super::ai_settings::select;
    let input = &mut state.input;
    ui.horizontal_wrapped(|ui| {
        ui.add(egui::TextEdit::singleline(&mut input.name).hint_text("Tên gợi nhớ"));
        ui.add(
            egui::TextEdit::singleline(&mut input.url)
                .hint_text("Liên kết kênh hoặc từ khoá")
                .desired_width(230.0),
        );
        select(
            ui,
            "watch-platform",
            &mut input.platform,
            &[
                ("youtube", "YouTube"),
                ("tiktok", "TikTok"),
                ("facebook", "Facebook"),
                ("instagram", "Instagram"),
                ("douyin", "Douyin"),
                ("xiaohongshu", "Xiaohongshu"),
                ("weibo", "Weibo"),
                ("bilibili", "Bilibili"),
                ("kuaishou", "Kuaishou"),
            ],
            &mut state.filters[0],
        );
        select(
            ui,
            "watch-kind",
            &mut input.target_type,
            &[
                ("channel", "Kênh"),
                ("profile", "Hồ sơ"),
                ("hashtag", "Hashtag"),
                ("search", "Từ khoá"),
            ],
            &mut state.filters[1],
        );
        ui.add(
            egui::DragValue::new(&mut input.frequency_hours)
                .range(1..=8760)
                .prefix("Mỗi ")
                .suffix(" giờ"),
        );
        if ui
            .add_enabled(!input.url.trim().is_empty(), egui::Button::new("Thêm"))
            .clicked()
        {
            *command = Some(WatchCommand::Add {
                target: input.clone(),
            });
        }
    });
    if state.targets.is_empty() {
        ui.label("Chưa có mục theo dõi.");
    }
    egui::ScrollArea::vertical()
        .id_salt("watch-targets")
        .max_height(470.0)
        .show(ui, |ui| {
            for row in &state.targets {
                ui.push_id(row.id, |ui| {
                    ui.group(|ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(&row.input.name);
                            ui.label(format!(
                                "{} · mỗi {} giờ",
                                row.input.platform, row.input.frequency_hours
                            ));
                            ui.label(
                                row.last_checked_at
                                    .map_or_else(|| "Chưa kiểm tra".into(), date),
                            );
                            let active = row.status == "active";
                            if !active {
                                ui.label(&row.status);
                            }
                            if ui.button("Kiểm tra ngay").clicked() {
                                *command = Some(WatchCommand::Check { id: row.id });
                            }
                            if ui.button("Bỏ theo dõi").clicked() {
                                state.removal = Some(row.id);
                            }
                        });
                        ui.label(&row.input.url);
                    });
                });
            }
        });
}

fn metrics_panel(ui: &mut egui::Ui, state: &mut State, command: &mut Option<WatchCommand>) {
    let selected = state
        .entities
        .iter()
        .find(|e| {
            state
                .selection
                .as_ref()
                .is_some_and(|(p, k)| *p == e.platform && *k == e.key)
        })
        .map_or_else(|| "Chọn thực thể".into(), |e| e.title.clone());
    let mut refresh = false;
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt("watch-entity")
            .selected_text(selected)
            .show_ui(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.filters[2])
                        .hint_text("Tìm kênh hoặc video"),
                );
                let filter = state.filters[2].to_lowercase();
                for entity in &state.entities {
                    if !filter.is_empty()
                        && !entity.title.to_lowercase().contains(&filter)
                        && !entity.key.to_lowercase().contains(&filter)
                    {
                        continue;
                    }
                    let item = (entity.platform.clone(), entity.key.clone());
                    if ui
                        .selectable_value(
                            &mut state.selection,
                            Some(item),
                            format!("{} · {}", entity.title, entity.platform),
                        )
                        .changed()
                    {
                        refresh = true;
                    }
                }
            });
        if super::ai_settings::select(
            ui,
            "watch-metric",
            &mut state.metric,
            METRICS,
            &mut state.filters[3],
        ) || ui.button("Xem biểu đồ").clicked()
        {
            refresh = true;
        }
    });
    if refresh {
        state.samples.clear();
        *command = state.chart();
    }
    if state.samples.is_empty() {
        ui.label("Chưa có dữ liệu chỉ số.");
        return;
    }
    chart(ui, &state.samples);
    egui::ScrollArea::vertical()
        .id_salt("watch-series")
        .max_height(275.0)
        .show(ui, |ui| {
            for sample in state.samples.iter().rev() {
                ui.label(format!("{} · {:.0}", date(sample.at), sample.value));
            }
        });
}

fn chart(ui: &mut egui::Ui, samples: &[Sample]) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(80.0), 165.0),
        egui::Sense::hover(),
    );
    let plot = rect.shrink(12.0);
    let max = samples.iter().map(|s| s.value).fold(1.0_f64, f64::max);
    let min = samples.iter().map(|s| s.value).fold(max, f64::min).max(0.0);
    let range = (max - min).max(1.0);
    let span = (samples.last().unwrap().at as f64 - samples[0].at as f64).max(1.0);
    let points = samples
        .iter()
        .map(|s| {
            egui::pos2(
                plot.left() + plot.width() * ((s.at as f64 - samples[0].at as f64) / span) as f32,
                plot.bottom() - plot.height() * ((s.value - min) / range) as f32,
            )
        })
        .collect::<Vec<_>>();
    let painter = ui.painter();
    painter.rect_filled(rect, 5.0, ui.visuals().extreme_bg_color);
    let color = ui.visuals().selection.stroke.color;
    for segment in points.windows(2) {
        painter.line_segment([segment[0], segment[1]], (2.0, color));
    }
    for point in points {
        painter.circle_filled(point, 3.0, color);
    }
}

fn audit_panel(ui: &mut egui::Ui, state: &State) {
    for quota in &state.quota {
        ui.label(format!(
            "{} · {} đơn vị hôm nay",
            quota.platform, quota.units
        ));
    }
    if state.audit.is_empty() {
        ui.label("Chưa có nhật ký API.");
    }
    egui::ScrollArea::vertical()
        .id_salt("watch-audit")
        .max_height(500.0)
        .show(ui, |ui| {
            for row in &state.audit {
                ui.group(|ui| {
                    ui.label(format!(
                        "{} · {} · {} · {}",
                        date(row.at),
                        row.source,
                        row.action,
                        row.status
                    ));
                    if let Some(target) = &row.target {
                        ui.label(target);
                    }
                    if let Some(count) = row.records {
                        ui.small(format!("{count} bản ghi"));
                    }
                });
            }
        });
}

fn date(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map_or_else(
        || "Mốc giờ không hợp lệ".into(),
        |t| {
            t.with_timezone(&chrono::Local)
                .format("%d/%m/%Y %H:%M")
                .to_string()
        },
    )
}
