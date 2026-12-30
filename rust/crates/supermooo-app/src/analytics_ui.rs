use super::{NativeApp, combo, egui, platform};
use chrono::{DateTime, Days, Local, NaiveDate, TimeZone, Utc};
use std::time::Instant;
use supermooo_core::AppResult;
use supermooo_publishing::{
    analytics_country::CountryReport,
    analytics_report::{Breakdown, Chart, GroupBy, ReportRequest},
    analytics_store::PLATFORMS,
};

pub(super) struct CountryForm {
    destination: String,
    from: String,
    to: String,
    pub(super) loading: bool,
    pub(super) report: Option<CountryReport>,
}

impl Default for CountryForm {
    fn default() -> Self {
        let today = Local::now().date_naive();
        Self {
            destination: String::new(),
            from: (today - Days::new(28)).to_string(),
            to: today.to_string(),
            loading: false,
            report: None,
        }
    }
}

pub(super) struct AnalyticsForm {
    from: String,
    to: String,
    group: GroupBy,
    platform: Option<String>,
    campaign: Option<String>,
    source: Option<String>,
    pub(super) loading: bool,
    pub(super) chart: usize,
}

impl Default for AnalyticsForm {
    fn default() -> Self {
        let today = Local::now().date_naive();
        Self {
            from: (today - Days::new(29)).to_string(),
            to: today.to_string(),
            group: GroupBy::Platform,
            platform: None,
            campaign: None,
            source: None,
            loading: false,
            chart: 0,
        }
    }
}

impl AnalyticsForm {
    fn request(&self) -> AppResult<ReportRequest> {
        let start = NaiveDate::parse_from_str(self.from.trim(), "%Y-%m-%d")?;
        let end = NaiveDate::parse_from_str(self.to.trim(), "%Y-%m-%d")?;
        if end < start || (end - start).num_days() >= 400 {
            return Err("Chọn kỳ báo cáo từ 1 đến 400 ngày.".into());
        }
        let midnight = |day: NaiveDate| -> AppResult<DateTime<Utc>> {
            let time = day
                .and_hms_opt(0, 0, 0)
                .ok_or("Giờ báo cáo không hợp lệ.")?;
            Ok(Local
                .from_local_datetime(&time)
                .earliest()
                .ok_or("Ngày báo cáo ngoài phạm vi giờ máy.")?
                .with_timezone(&Utc))
        };
        let following = end.succ_opt().ok_or("Ngày kết thúc ngoài phạm vi.")?;
        Ok(ReportRequest {
            from: midnight(start)?,
            to: midnight(following)? - chrono::Duration::milliseconds(1),
            platform: self.platform.clone(),
            campaign: self.campaign.clone(),
            source: self.source.clone(),
            group_by: self.group,
        })
    }
}

impl NativeApp {
    pub(super) fn country_report_panel(&mut self, ui: &mut egui::Ui) {
        let form = &mut self.country_form;
        let choices: Vec<_> = self
            .publish_destinations
            .iter()
            .filter(|channel| channel.enabled && !channel.web && channel.platform == "YouTube")
            .map(|channel| (channel.id.clone(), channel.title.as_str()))
            .collect();
        if choices.is_empty() {
            ui.label("Thêm và kết nối kênh YouTube qua API ở màn Tài khoản & kênh.");
            return;
        }
        if !form.loading && !choices.iter().any(|(id, _)| *id == form.destination) {
            form.destination.clone_from(&choices[0].0);
            form.report = None;
        }
        let mut date_error = false;
        ui.add_enabled_ui(!form.loading, |ui| {
            ui.horizontal_wrapped(|ui| {
                let channel_changed = combo(
                    ui,
                    "country_destination",
                    &mut form.destination,
                    &choices,
                    self.filters.entry("country_destination").or_default(),
                );
                ui.label("Từ ngày");
                let from_changed = ui
                    .add(
                        egui::TextEdit::singleline(&mut form.from)
                            .desired_width(105.0)
                            .hint_text("YYYY-MM-DD"),
                    )
                    .changed();
                ui.label("Đến ngày");
                let to_changed = ui
                    .add(
                        egui::TextEdit::singleline(&mut form.to)
                            .desired_width(105.0)
                            .hint_text("YYYY-MM-DD"),
                    )
                    .changed();
                if channel_changed || from_changed || to_changed {
                    form.report = None;
                }
                if ui.button("Xem theo quốc gia").clicked() {
                    let start = NaiveDate::parse_from_str(form.from.trim(), "%Y-%m-%d");
                    let end = NaiveDate::parse_from_str(form.to.trim(), "%Y-%m-%d");
                    if let (Ok(start), Ok(end)) = (start, end)
                        && end >= start
                    {
                        form.loading = true;
                        form.report = None;
                        self.backend.load_country_report(
                            &self.runtime,
                            self.events.clone(),
                            form.destination.clone(),
                            start,
                            end,
                        );
                    } else {
                        date_error = true;
                    }
                }
            });
        });
        if form.loading {
            ui.spinner();
        }
        if let Some(report) = &form.report {
            if let Some(note) = &report.note {
                ui.label(note);
            } else if report.rows.is_empty() {
                ui.label("YouTube Analytics chưa có dữ liệu theo quốc gia trong khoảng này.");
            }
            if !report.rows.is_empty() {
                egui::Grid::new("youtube_country_rows")
                    .striped(true)
                    .show(ui, |ui| {
                        for title in [
                            "Mã quốc gia",
                            "Lượt xem",
                            "Phút xem",
                            "Doanh thu (USD)",
                            "RPM (USD)",
                        ] {
                            ui.strong(title);
                        }
                        ui.end_row();
                        for row in &report.rows {
                            let rpm = row
                                .revenue
                                .zip(row.views.filter(|views| *views > 0.0))
                                .map(|(revenue, views)| revenue / views * 1000.0);
                            ui.label(&row.country);
                            ui.label(number(row.views));
                            ui.label(number(row.minutes));
                            for amount in [row.revenue, rpm] {
                                ui.label(
                                    amount.map_or_else(
                                        || "—".into(),
                                        |amount| format!("{amount:.2}"),
                                    ),
                                );
                            }
                            ui.end_row();
                        }
                    });
            }
        }
        if date_error {
            self.report_error(
                "Nhập ngày theo YYYY-MM-DD và chọn ngày kết thúc từ ngày bắt đầu trở đi.".into(),
            );
        }
    }

    pub(super) fn analytics_report_panel(&mut self, ui: &mut egui::Ui) {
        let form = &mut self.analytics_form;
        ui.horizontal_wrapped(|ui| {
            ui.label("Từ ngày");
            ui.add(
                egui::TextEdit::singleline(&mut form.from)
                    .desired_width(105.0)
                    .hint_text("YYYY-MM-DD"),
            );
            ui.label("Đến ngày");
            ui.add(
                egui::TextEdit::singleline(&mut form.to)
                    .desired_width(105.0)
                    .hint_text("YYYY-MM-DD"),
            );
            combo(
                ui,
                "analytics_group",
                &mut form.group,
                &[
                    (GroupBy::Platform, "Theo nền tảng"),
                    (GroupBy::Channel, "Theo kênh"),
                    (GroupBy::Campaign, "Theo chiến dịch"),
                    (GroupBy::Source, "Theo nguồn"),
                    (GroupBy::Post, "Theo bài đăng"),
                ],
                self.filters.entry("analytics_group").or_default(),
            );
            let choices = std::iter::once((None, "Mọi nền tảng"))
                .chain(PLATFORMS.map(|name| (Some(name.to_owned()), name)))
                .collect::<Vec<_>>();
            combo(
                ui,
                "analytics_platform",
                &mut form.platform,
                &choices,
                self.filters.entry("analytics_platform").or_default(),
            );
            if let Some(report) = &self.analytics {
                for (id, all, selected, names) in [
                    (
                        "analytics_campaign",
                        "Mọi chiến dịch",
                        &mut form.campaign,
                        &report.breakdown.filters.campaigns,
                    ),
                    (
                        "analytics_source",
                        "Mọi nguồn",
                        &mut form.source,
                        &report.breakdown.filters.sources,
                    ),
                ] {
                    let choices = std::iter::once((None, all))
                        .chain(
                            names
                                .iter()
                                .map(|(id, name)| (Some(id.clone()), name.as_str())),
                        )
                        .collect::<Vec<_>>();
                    combo(
                        ui,
                        id,
                        selected,
                        &choices,
                        self.filters.entry(id).or_default(),
                    );
                }
            }
        });
        let mut error = None;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!form.loading, egui::Button::new("Tải báo cáo"))
                .clicked()
            {
                match form.request() {
                    Ok(request) => {
                        form.loading = true;
                        self.backend
                            .load_analytics(&self.runtime, self.events.clone(), request);
                    }
                    Err(err) => error = Some(format!("Không đọc được kỳ báo cáo. {err}")),
                }
            }
            if form.loading {
                ui.spinner();
            }
            if let Some(report) = &self.analytics
                && ui
                    .add_enabled(!form.loading, egui::Button::new("Xuất CSV"))
                    .clicked()
            {
                match platform::save_analytics_csv().and_then(|path| {
                    let Some(path) = path else { return Ok(None) };
                    std::fs::write(&path, report_csv(&report.breakdown))?;
                    Ok(Some(path))
                }) {
                    Ok(Some(path)) => {
                        self.toast = Some((format!("Đã xuất {}", path.display()), Instant::now()))
                    }
                    Ok(None) => {}
                    Err(err) => error = Some(err.to_string()),
                }
            }
        });
        if let Some(error) = error {
            self.report_error(error);
        }
        if let Some(report) = &self.analytics {
            let report = &report.breakdown;
            ui.label(format!(
                "Kỳ {} – {} (giờ máy)",
                report.request.from.with_timezone(&Local).format("%d/%m/%Y"),
                report.request.to.with_timezone(&Local).format("%d/%m/%Y")
            ));
            if !report.charts.is_empty() {
                let index = &mut self.analytics_form.chart;
                egui::ComboBox::from_id_salt("analytics_chart")
                    .selected_text(format!(
                        "{} · {}",
                        report.charts[*index].platform, report.charts[*index].metric
                    ))
                    .show_ui(ui, |ui| {
                        for (i, chart) in report.charts.iter().enumerate() {
                            ui.selectable_value(
                                index,
                                i,
                                format!("{} · {}", chart.platform, chart.metric),
                            );
                        }
                    });
                chart(ui, &report.charts[*index], report.request.from);
            }
            if report.rows.is_empty() {
                ui.label("Chưa có dữ liệu phù hợp với bộ lọc.");
            } else {
                egui::ScrollArea::both()
                    .id_salt("analytics_rows")
                    .max_height(420.0)
                    .show_rows(
                        ui,
                        ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y,
                        report.rows.len(),
                        |ui, range| {
                            egui::Grid::new("analytics_breakdown")
                                .striped(true)
                                .show(ui, |ui| {
                                    for header in [
                                        "Nền tảng",
                                        "Nhóm",
                                        "Chỉ số",
                                        "Hiện tại",
                                        "Kỳ trước",
                                        "Thay đổi",
                                        "Nguồn",
                                        "Lần lấy",
                                        "Có số liệu",
                                    ] {
                                        ui.strong(header);
                                    }
                                    ui.end_row();
                                    for row in &report.rows[range] {
                                        ui.label(&row.platform);
                                        ui.add(egui::Label::new(&row.group).truncate())
                                            .on_hover_text(&row.group);
                                        ui.label(&row.metric).on_hover_text(&row.unit);
                                        ui.label(number(row.value)).on_hover_text(
                                            row.detail.as_deref().unwrap_or(&row.status),
                                        );
                                        ui.label(number(row.previous));
                                        ui.label(number(row.delta));
                                        ui.label(row.source.as_deref().unwrap_or("—"));
                                        let time = row
                                            .captured_at
                                            .and_then(DateTime::from_timestamp_millis)
                                            .map(|at| {
                                                at.with_timezone(&Local)
                                                    .format("%d/%m/%Y %H:%M")
                                                    .to_string()
                                            });
                                        ui.label(time.as_deref().unwrap_or("—"));
                                        ui.label(format!("{}/{}", row.coverage.0, row.coverage.1));
                                        ui.end_row();
                                    }
                                });
                        },
                    );
            }
        }
    }
}

fn number(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |value| value.to_string())
}

fn chart(ui: &mut egui::Ui, chart: &Chart, from: DateTime<Utc>) {
    let min = chart.points.iter().flatten().copied().reduce(f64::min);
    let max = chart.points.iter().flatten().copied().reduce(f64::max);
    let (Some(min), Some(max)) = (min, max) else {
        ui.label("Chỉ số này chỉ có thể xem theo từng bài hoặc kênh.");
        return;
    };
    ui.label(format!("{} – {} · {} · UTC", min, max, chart.unit));
    let (response, painter) = ui.allocate_painter(
        egui::vec2(ui.available_width(), 105.0),
        egui::Sense::hover(),
    );
    let rect = response.rect.shrink(3.0);
    let width = chart.points.len().saturating_sub(1).max(1) as f32;
    let span = if max > min { max - min } else { 1.0 };
    let color = ui.visuals().selection.stroke.color;
    let mut previous = None;
    for (i, value) in chart.points.iter().enumerate() {
        if let Some(value) = value {
            let pos = egui::pos2(
                rect.left() + rect.width() * i as f32 / width,
                rect.bottom() - rect.height() * ((value - min) / span) as f32,
            );
            if let Some(last) = previous {
                painter.line_segment([last, pos], (1.5, color));
            }
            painter.circle_filled(pos, 2.5, color);
            previous = Some(pos);
        } else {
            previous = None;
        }
    }
    if let Some(mouse) = response.hover_pos() {
        let index =
            (((mouse.x - rect.left()) / rect.width()).clamp(0.0, 1.0) * width).round() as usize;
        if let Some(value) = chart.points.get(index) {
            let day = from.date_naive() + Days::new(index as u64);
            response.on_hover_text(format!("{day} UTC · {}", number(*value)));
        }
    }
}

fn report_csv(report: &Breakdown) -> String {
    let mut csv = "\u{feff}Nền tảng,Nhóm,Chỉ số,Đơn vị,Hiện tại,Kỳ trước,Thay đổi,Trạng thái,Nguồn,Thời điểm UTC,Có số liệu,Tổng,Ghi chú\r\n".to_owned();
    let text = |value: &str| {
        let prefix = if value.starts_with(['\t', '\r', '\n'])
            || value.trim_start().starts_with(['=', '+', '-', '@'])
        {
            "'"
        } else {
            ""
        };
        format!("\"{prefix}{}\"", value.replace('"', "\"\""))
    };
    for row in &report.rows {
        let time = row
            .captured_at
            .and_then(DateTime::from_timestamp_millis)
            .map(|at| at.to_rfc3339())
            .unwrap_or_default();
        csv.push_str(
            &[
                text(&row.platform),
                text(&row.group),
                text(&row.metric),
                text(&row.unit),
                row.value.map(|v| v.to_string()).unwrap_or_default(),
                row.previous.map(|v| v.to_string()).unwrap_or_default(),
                row.delta.map(|v| v.to_string()).unwrap_or_default(),
                text(&row.status),
                text(row.source.as_deref().unwrap_or_default()),
                text(&time),
                row.coverage.0.to_string(),
                row.coverage.1.to_string(),
                text(row.detail.as_deref().unwrap_or_default()),
            ]
            .join(","),
        );
        csv.push_str("\r\n");
    }
    csv
}
