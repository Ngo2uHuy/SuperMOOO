use super::{Instant, NativeApp, egui};
use crate::backend::CampaignCommand;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use supermooo_publishing::campaigns::{
    Approval, Bulk, Campaign, Choice, Day, Plan, PlanResult, Rule, Slot, Summary, Window,
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    General,
    Rules,
    Schedule,
    Preview,
    Approvals,
}

#[derive(Default)]
pub(super) struct State {
    tab: Tab,
    plans: Vec<Summary>,
    sources: Vec<Choice>,
    destinations: Vec<Choice>,
    plan: Plan,
    saved: Plan,
    filter: HashMap<String, String>,
    pending: Option<String>,
    loaded: bool,
    refresh: bool,
    stale_approvals: bool,
    preview: Option<PlanResult>,
    approvals: Vec<Approval>,
    approve_selected: BTreeSet<String>,
    confirm: Option<(String, Option<CampaignCommand>)>,
    bulk_errors: Vec<String>,
    preset: usize,
}

impl NativeApp {
    fn campaign_submit(&mut self, command: CampaignCommand) {
        match self
            .backend
            .submit_campaign(&self.runtime, command, self.events.clone())
        {
            Ok(id) => self.campaigns.pending = Some(id),
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn campaigns_changed(&mut self) {
        self.campaigns.refresh = true;
        self.campaigns.stale_approvals = true;
        self.publishing_loaded = false;
    }

    pub(super) fn campaign_finished(&mut self, id: &str, result: &Result<Value, String>) {
        let state = &mut self.campaigns;
        if state.pending.as_deref() != Some(id) {
            return;
        }
        state.pending = None;
        let Ok(value) = result else {
            return;
        };
        let parsed = (|| -> Result<Option<String>, serde_json::Error> {
            if let Some(rows) = value.get("campaigns") {
                state.plans = serde_json::from_value(rows.clone())?;
                state.sources = serde_json::from_value(value["sources"].clone())?;
                state.destinations = serde_json::from_value(value["destinations"].clone())?;
                if let Some(row) = state
                    .plans
                    .iter()
                    .find(|r| r.campaign.id == state.plan.campaign.id)
                {
                    sync_status(&mut state.plan.campaign, &row.campaign);
                    sync_status(&mut state.saved.campaign, &row.campaign);
                }
            } else if let Some(plan) = value
                .get("campaignPlan")
                .or_else(|| value.get("campaignSaved"))
            {
                set_plan(state, serde_json::from_value(plan.clone())?);
                if value.get("campaignSaved").is_some() {
                    state.refresh = true;
                    return Ok(Some("Đã lưu chiến dịch.".into()));
                }
            } else if let Some(status) = value.get("campaignStatus") {
                let c: Campaign = serde_json::from_value(status.clone())?;
                if c.id == state.plan.campaign.id {
                    sync_status(&mut state.plan.campaign, &c);
                    sync_status(&mut state.saved.campaign, &c);
                }
                state.refresh = true;
                state.stale_approvals = true;
                self.publishing_loaded = false;
                return Ok(Some("Đã đổi trạng thái chiến dịch.".into()));
            } else if value.get("campaignRemoved").is_some() {
                set_plan(state, Plan::default());
                state.refresh = true;
                state.stale_approvals = true;
                self.publishing_loaded = false;
                return Ok(Some("Đã xoá chiến dịch.".into()));
            } else if let Some(count) = value["campaignPaused"].as_u64() {
                state.refresh = true;
                return Ok(Some(format!("Đã tạm dừng {count} chiến dịch.")));
            } else if let Some(preview) = value.get("campaignPreview") {
                state.preview = Some(serde_json::from_value(preview.clone())?);
            } else if let Some(run) = value.get("campaignRun") {
                let result: PlanResult = serde_json::from_value(run.clone())?;
                let message = format!(
                    "Đã xếp {} bài, chuyển {} bài sang đăng thủ công.",
                    result.created, result.assisted
                );
                state.preview = Some(result);
                state.refresh = true;
                state.stale_approvals = true;
                self.publishing_loaded = false;
                return Ok(Some(message));
            } else if let Some(approvals) = value.get("campaignApprovals") {
                state.approvals = serde_json::from_value(approvals.clone())?;
                state
                    .approve_selected
                    .retain(|id| state.approvals.iter().any(|row| row.id == *id));
            } else if let Some(decision) = value.get("campaignDecision") {
                let result: Bulk = serde_json::from_value(decision.clone())?;
                state.bulk_errors = result.errors;
                state.stale_approvals = true;
                state.refresh = true;
                self.publishing_loaded = false;
                return Ok(Some(format!("Đã xử lý {} bài.", result.succeeded.len())));
            }
            Ok(None)
        })();
        match parsed {
            Ok(Some(note)) => self.toast = Some((note, Instant::now())),
            Ok(None) => {}
            Err(error) => self.report_error(error.to_string()),
        }
    }

    pub(super) fn campaign_panel(&mut self, ui: &mut egui::Ui) {
        if self.campaigns.pending.is_none() {
            if !self.campaigns.loaded || std::mem::take(&mut self.campaigns.refresh) {
                self.campaigns.loaded = true;
                self.campaign_submit(CampaignCommand::List);
            } else if self.campaigns.tab == Tab::Approvals
                && std::mem::take(&mut self.campaigns.stale_approvals)
            {
                self.campaign_submit(CampaignCommand::Approvals { id: None });
            }
        }
        let state = &mut self.campaigns;
        let mut command = None;
        ui.add_enabled_ui(state.pending.is_none(), |ui| {
            let dirty = state.plan != state.saved;
            ui.horizontal_wrapped(|ui| {
                let mut selected = state.plan.campaign.id.clone();
                let options: Vec<_> = state
                    .plans
                    .iter()
                    .map(|row| (row.campaign.id.as_str(), row.campaign.name.as_str()))
                    .collect();
                if super::select(
                    ui,
                    "campaigns",
                    &mut selected,
                    &options,
                    state.filter.entry("campaigns".into()).or_default(),
                ) {
                    let get = CampaignCommand::Get { id: selected };
                    if dirty {
                        state.confirm = Some((
                            "Bỏ thay đổi chưa lưu và mở chiến dịch khác?".into(),
                            Some(get),
                        ));
                    } else {
                        command = Some(get);
                    }
                }
                if ui.button("Thêm chiến dịch").clicked() {
                    if dirty {
                        state.confirm =
                            Some(("Bỏ thay đổi chưa lưu và tạo chiến dịch mới?".into(), None));
                    } else {
                        set_plan(state, Plan::default());
                    }
                }
                if ui.button("Lưu chiến dịch").clicked() {
                    command = Some(CampaignCommand::Save {
                        plan: Box::new(state.plan.clone()),
                    });
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Lập lịch ngay").clicked() {
                    command = Some(CampaignCommand::Run);
                    state.tab = Tab::Preview;
                }
                if ui.button("Dừng tất cả").clicked() {
                    state.confirm = Some((
                        "Tạm dừng tất cả chiến dịch đang chạy?".into(),
                        Some(CampaignCommand::PauseAll),
                    ));
                }
                if ui.button("Làm mới").clicked() {
                    state.refresh = true;
                    state.stale_approvals = true;
                }
            });
            let c = &state.plan.campaign;
            if !c.id.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    let label = match c.status.as_str() {
                        "Active" => "Đang chạy",
                        "Stopped" => "Đã dừng hẳn",
                        _ => "Tạm dừng",
                    };
                    if let Some(row) = state.plans.iter().find(|row| row.campaign.id == c.id) {
                        ui.label(format!(
                            "{label} · {} bài · {} chờ duyệt · {} sắp đến",
                            row.total, row.awaiting, row.upcoming
                        ));
                    }
                    let (status, button) = if c.status == "Active" {
                        ("Paused", "Tạm dừng")
                    } else {
                        ("Active", "Bật")
                    };
                    if ui.button(button).clicked() {
                        command = Some(CampaignCommand::Status {
                            id: c.id.clone(),
                            status: status.into(),
                        });
                    }
                    if ui.button("Dừng hẳn").clicked() {
                        state.confirm = Some((
                            "Dừng chiến dịch và huỷ các bài chưa tải lên?".into(),
                            Some(CampaignCommand::Status {
                                id: c.id.clone(),
                                status: "Stopped".into(),
                            }),
                        ));
                    }
                    if ui.button("Xoá chiến dịch").clicked() {
                        state.confirm = Some((
                            "Xoá chiến dịch và huỷ các bài chưa tải lên?".into(),
                            Some(CampaignCommand::Remove { id: c.id.clone() }),
                        ));
                    }
                });
                if let Some(reason) = &c.status_reason {
                    ui.label(reason);
                }
            }
            if dirty {
                ui.weak("Có thay đổi chưa lưu.");
            }
            let previous = state.tab;
            ui.horizontal_wrapped(|ui| {
                for (tab, label) in [
                    (Tab::General, "Cấu hình"),
                    (Tab::Rules, "Quy tắc & kênh"),
                    (Tab::Schedule, "Lịch đăng"),
                    (Tab::Preview, "Xem trước 7 ngày"),
                    (Tab::Approvals, "Chờ duyệt"),
                ] {
                    ui.selectable_value(&mut state.tab, tab, label);
                }
            });
            if previous != state.tab && state.tab == Tab::Approvals {
                state.stale_approvals = true;
            }
            ui.separator();
            match state.tab {
                Tab::General => general(ui, state),
                Tab::Rules => rules(ui, state),
                Tab::Schedule => schedule(ui, state),
                Tab::Preview => {
                    if ui.button("Xem trước 7 ngày").clicked() {
                        command = Some(CampaignCommand::Preview {
                            plan: Box::new(state.plan.clone()),
                            days: 7,
                        });
                    }
                    if let Some(result) = &state.preview {
                        preview(ui, result);
                    }
                }
                Tab::Approvals => approvals(ui, state, &mut command),
            }
        });
        if state.pending.is_some() {
            ui.spinner();
        }
        if let Some((label, action)) = state.confirm.clone() {
            egui::Modal::new(egui::Id::new("campaign-confirm")).show(ui.ctx(), |ui| {
                ui.label(label);
                ui.horizontal(|ui| {
                    if ui.button("Tiếp tục").clicked() {
                        if action.is_none() {
                            set_plan(state, Plan::default());
                        } else {
                            command = action;
                        }
                        state.confirm = None;
                    }
                    if ui.button("Quay lại").clicked() {
                        state.confirm = None;
                    }
                });
            });
        }
        if let Some(command) = command {
            self.campaign_submit(command);
        }
        self.jobs(ui, Some("screen:S22"));
    }
}

fn sync_status(draft: &mut Campaign, current: &Campaign) {
    draft.status.clone_from(&current.status);
    draft.status_reason.clone_from(&current.status_reason);
    draft.status_changed_at = current.status_changed_at;
    draft.updated_at = current.updated_at;
}

fn set_plan(state: &mut State, plan: Plan) {
    state.plan = plan.clone();
    state.saved = plan;
    state.preview = None;
    state.filter.retain(|name, _| name == "campaigns");
}

fn text(ui: &mut egui::Ui, label: &str, value: &mut String, lines: usize) {
    ui.label(label);
    let edit = if lines == 1 {
        egui::TextEdit::singleline(value)
    } else {
        egui::TextEdit::multiline(value).desired_rows(lines)
    };
    ui.add(edit.desired_width(f32::INFINITY));
}

fn optional_number(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut Option<i32>,
    initial: i32,
    range: std::ops::RangeInclusive<i32>,
) {
    ui.horizontal(|ui| {
        let mut enabled = value.is_some();
        if ui.checkbox(&mut enabled, label).changed() {
            *value = enabled.then_some(initial);
        }
        if let Some(value) = value {
            ui.add(egui::DragValue::new(value).range(range));
        }
    });
}

fn general(ui: &mut egui::Ui, state: &mut State) {
    let c = &mut state.plan.campaign;
    text(ui, "Tên chiến dịch", &mut c.name, 1);
    text(ui, "Múi giờ IANA hoặc Windows", &mut c.time_zone_id, 1);
    let mut level = if c.suggest_only {
        "suggest".to_owned()
    } else {
        c.automation.clone()
    };
    if super::select(
        ui,
        "campaign-level",
        &mut level,
        &[
            ("suggest", "Chỉ gợi ý"),
            ("ManualApproval", "Cần duyệt"),
            ("AutoWithinLimits", "Tự động"),
        ],
        state.filter.entry("levels".into()).or_default(),
    ) {
        c.suggest_only = level == "suggest";
        c.automation = if c.suggest_only {
            "ManualApproval".into()
        } else {
            level
        };
    }
    ui.add(
        egui::DragValue::new(&mut c.weight)
            .range(0.01..=100.0)
            .speed(0.05)
            .prefix("Trọng số "),
    );
    optional_number(
        ui,
        "Hạn dùng nội dung (ngày)",
        &mut c.content_max_age_days,
        30,
        1..=3650,
    );
    optional_number(ui, "Ngân sách bài", &mut c.post_budget, 30, 1..=100_000);
    ui.add(
        egui::DragValue::new(&mut c.max_consecutive_failures)
            .range(1..=100)
            .prefix("Dừng sau số bài lỗi liên tiếp "),
    );
    ui.horizontal(|ui| {
        ui.checkbox(&mut c.evergreen, "Cho phép đăng lại (evergreen)");
        if c.evergreen {
            ui.add(
                egui::DragValue::new(&mut c.evergreen_min_days)
                    .range(1..=3650)
                    .suffix(" ngày"),
            );
        }
    });
    super::select(
        ui,
        "campaign-privacy",
        &mut c.privacy,
        &[
            ("Private", "Riêng tư"),
            ("Unlisted", "Không công khai"),
            ("Public", "Công khai"),
        ],
        state.filter.entry("privacy".into()).or_default(),
    );
    text(ui, "Mẫu tiêu đề", &mut c.title_template, 1);
    text(ui, "Mẫu mô tả", &mut c.description_template, 3);
    ui.weak("{title} {caption} {tags} {hashtags} {source} {language}");
}

fn rules(ui: &mut egui::Ui, state: &mut State) {
    if ui
        .add_enabled(
            state.plan.rules.len() < 50,
            egui::Button::new("Thêm quy tắc"),
        )
        .clicked()
    {
        state.plan.rules.push(Rule::default());
    }
    let mut remove = None;
    let sources: Vec<_> = std::iter::once(("", "Mọi nguồn"))
        .chain(
            state
                .sources
                .iter()
                .map(|row| (row.id.as_str(), row.name.as_str())),
        )
        .collect();
    let languages: Vec<_> = std::iter::once(("", "Mọi ngôn ngữ"))
        .chain(supermooo_core::languages::ALL.iter().copied())
        .collect();
    for (index, rule) in state.plan.rules.iter_mut().enumerate() {
        ui.push_id(index, |ui| {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(format!("Quy tắc {}", index + 1));
                    if ui.button("Bỏ quy tắc").clicked() {
                        remove = Some(index);
                    }
                });
                let mut source = rule.source_id.clone().unwrap_or_default();
                if super::select(
                    ui,
                    "source",
                    &mut source,
                    &sources,
                    state.filter.entry(format!("source{index}")).or_default(),
                ) {
                    rule.source_id = (!source.is_empty()).then_some(source);
                }
                let mut language = rule.language.clone().unwrap_or_default();
                if super::select(
                    ui,
                    "language",
                    &mut language,
                    &languages,
                    state.filter.entry(format!("language{index}")).or_default(),
                ) {
                    rule.language = (!language.is_empty()).then_some(language);
                }
                let tags_key = format!("tags{index}");
                let tags = state
                    .filter
                    .entry(tags_key)
                    .or_insert_with(|| rule.tags.join(", "));
                if ui
                    .add(
                        egui::TextEdit::singleline(tags)
                            .hint_text("Các nhãn, cách nhau bằng dấu phẩy"),
                    )
                    .changed()
                {
                    rule.tags = tags
                        .split(',')
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .map(str::to_owned)
                        .collect();
                }
                optional_number(
                    ui,
                    "Thời lượng tối thiểu (giây)",
                    &mut rule.min_duration_sec,
                    10,
                    0..=43_200,
                );
                optional_number(
                    ui,
                    "Thời lượng tối đa (giây)",
                    &mut rule.max_duration_sec,
                    180,
                    0..=43_200,
                );
                super::select(
                    ui,
                    "aspect",
                    &mut rule.aspect,
                    &[
                        ("Any", "Mọi tỷ lệ"),
                        ("Portrait", "Dọc"),
                        ("Landscape", "Ngang"),
                        ("Square", "Vuông"),
                    ],
                    state.filter.entry(format!("aspect{index}")).or_default(),
                );
                let filter = state.filter.entry(format!("channels{index}")).or_default();
                ui.add(egui::TextEdit::singleline(filter).hint_text("Tìm kênh đích"));
                let filter = filter.trim().to_lowercase();
                for target in state
                    .destinations
                    .iter()
                    .filter(|row| filter.is_empty() || row.name.to_lowercase().contains(&filter))
                {
                    let mut checked = rule.destination_ids.contains(&target.id);
                    if ui.checkbox(&mut checked, &target.name).changed() {
                        if checked {
                            rule.destination_ids.push(target.id.clone());
                        } else {
                            rule.destination_ids.retain(|id| id != &target.id);
                        }
                    }
                }
            })
        });
    }
    if let Some(index) = remove {
        state.plan.rules.remove(index);
        state.filter.clear();
    }
}

fn schedule(ui: &mut egui::Ui, state: &mut State) {
    let p = &mut state.plan.policy;
    let options = [
        (
            "Mỹ (Eastern)",
            "America/New_York",
            ["18:00", "20:00", "22:00"],
        ),
        ("Hàn Quốc", "Asia/Seoul", ["19:00", "21:00", "23:00"]),
        ("Đức", "Europe/Berlin", ["17:00", "19:00", "21:00"]),
        ("Việt Nam", "Asia/Ho_Chi_Minh", ["20:00", "21:30", "23:00"]),
    ];
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt("golden-hours")
            .selected_text(options[state.preset].0)
            .show_ui(ui, |ui| {
                for (i, (name, _, _)) in options.iter().enumerate() {
                    ui.selectable_value(&mut state.preset, i, *name);
                }
            });
        if ui.button("Áp dụng giờ vàng").clicked() {
            let (_, zone, times) = options[state.preset];
            state.plan.campaign.time_zone_id = zone.into();
            for day in Day::ALL {
                for time in times {
                    let slot = Slot {
                        day,
                        time: time.into(),
                        destination_id: None,
                    };
                    if p.slots.len() < 200 && !p.slots.contains(&slot) {
                        p.slots.push(slot);
                    }
                }
            }
        }
        if ui
            .add_enabled(p.slots.len() < 200, egui::Button::new("Thêm khung giờ"))
            .clicked()
        {
            p.slots.push(Slot {
                day: Day::Monday,
                time: "20:00".into(),
                destination_id: None,
            });
        }
    });
    let ids: BTreeSet<_> = state
        .plan
        .rules
        .iter()
        .flat_map(|rule| rule.destination_ids.iter().map(String::as_str))
        .collect();
    let channels: Vec<_> = std::iter::once(("", "Mọi kênh của chiến dịch"))
        .chain(
            state
                .destinations
                .iter()
                .filter(|row| ids.contains(row.id.as_str()))
                .map(|row| (row.id.as_str(), row.name.as_str())),
        )
        .collect();
    let mut remove = None;
    for (index, slot) in p.slots.iter_mut().enumerate() {
        ui.push_id(index, |ui| {
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt("weekday")
                    .selected_text(slot.day.label())
                    .show_ui(ui, |ui| {
                        for day in Day::ALL {
                            ui.selectable_value(&mut slot.day, day, day.label());
                        }
                    });
                ui.add(
                    egui::TextEdit::singleline(&mut slot.time)
                        .desired_width(55.0)
                        .hint_text("HH:mm"),
                );
                let mut destination = slot.destination_id.clone().unwrap_or_default();
                if super::select(
                    ui,
                    "slot-target",
                    &mut destination,
                    &channels,
                    state.filter.entry(format!("slot{index}")).or_default(),
                ) {
                    slot.destination_id = (!destination.is_empty()).then_some(destination);
                }
                if ui.button("Bỏ").clicked() {
                    remove = Some(index);
                }
            })
        });
    }
    if let Some(index) = remove {
        p.slots.remove(index);
    }
    ui.horizontal_wrapped(|ui| {
        ui.add(
            egui::DragValue::new(&mut p.max_per_day)
                .range(1..=50)
                .prefix("Bài/ngày/kênh "),
        );
        ui.add(
            egui::DragValue::new(&mut p.min_gap_minutes)
                .range(0..=1440)
                .prefix("Cách tối thiểu ")
                .suffix(" phút"),
        );
        ui.add(
            egui::DragValue::new(&mut p.jitter_minutes)
                .range(0..=120)
                .prefix("Lệch tối đa ")
                .suffix(" phút"),
        );
        ui.add(
            egui::DragValue::new(&mut p.horizon_days)
                .range(1..=28)
                .prefix("Xếp trước ")
                .suffix(" ngày"),
        );
    });
    if ui.button("Thêm giờ cấm").clicked() {
        p.forbidden.push(Window {
            start: "00:00".into(),
            end: "06:00".into(),
        });
    }
    let mut remove = None;
    for (index, window) in p.forbidden.iter_mut().enumerate() {
        ui.push_id(index, |ui| {
            ui.horizontal(|ui| {
                ui.label("Cấm từ");
                ui.add(egui::TextEdit::singleline(&mut window.start).desired_width(55.0));
                ui.label("đến");
                ui.add(egui::TextEdit::singleline(&mut window.end).desired_width(55.0));
                if ui.button("Bỏ").clicked() {
                    remove = Some(index);
                }
            })
        });
    }
    if let Some(index) = remove {
        p.forbidden.remove(index);
    }
    super::select(
        ui,
        "campaign-late",
        &mut p.late_mode,
        &[
            ("Skip", "Bỏ bài trễ"),
            ("Shift", "Dời sang khung giờ kế tiếp"),
            ("CatchUp", "Đăng bù"),
        ],
        state.filter.entry("late".into()).or_default(),
    );
    ui.add(
        egui::DragValue::new(&mut p.late_grace_minutes)
            .range(0..=1440)
            .prefix("Ân hạn ")
            .suffix(" phút"),
    );
    if p.late_mode == "CatchUp" {
        ui.add(
            egui::DragValue::new(&mut p.late_max_catch_up)
                .range(0..=50)
                .prefix("Tối đa ")
                .suffix(" bài đăng bù"),
        );
        ui.add(
            egui::DragValue::new(&mut p.late_max_lateness_minutes)
                .range(0..=10_080)
                .prefix("Trễ tối đa ")
                .suffix(" phút"),
        );
    }
}

fn preview(ui: &mut egui::Ui, result: &PlanResult) {
    if result.entries.is_empty() {
        ui.weak("Chưa có bài phù hợp trong thời gian đã chọn.");
    }
    for note in &result.notes {
        ui.label(note);
    }
    for entry in &result.entries {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong(&entry.title);
            let outcome = match entry.outcome.as_str() {
                "Blocked" => "Bị chặn",
                "AwaitingApproval" => "Chờ duyệt",
                "Scheduled" => "Xếp lịch",
                _ => "Gợi ý",
            };
            ui.label(format!(
                "{} · {} · {outcome}",
                entry.local, entry.destination
            ));
            for warning in &entry.warnings {
                ui.label(warning);
            }
        });
    }
}

fn approvals(ui: &mut egui::Ui, state: &mut State, command: &mut Option<CampaignCommand>) {
    ui.horizontal_wrapped(|ui| {
        if ui.button("Làm mới bài chờ duyệt").clicked() {
            *command = Some(CampaignCommand::Approvals { id: None });
        }
        if ui.button("Chọn tất cả").clicked() {
            state.approve_selected = state.approvals.iter().map(|row| row.id.clone()).collect();
        }
        if ui.button("Bỏ chọn").clicked() {
            state.approve_selected.clear();
        }
        let enabled = !state.approve_selected.is_empty();
        if ui
            .add_enabled(enabled, egui::Button::new("Duyệt"))
            .clicked()
        {
            *command = Some(CampaignCommand::Decide {
                ids: state.approve_selected.iter().cloned().collect(),
                approve: true,
            });
        }
        if ui
            .add_enabled(enabled, egui::Button::new("Từ chối"))
            .clicked()
        {
            state.confirm = Some((
                format!("Từ chối {} bài đã chọn?", state.approve_selected.len()),
                Some(CampaignCommand::Decide {
                    ids: state.approve_selected.iter().cloned().collect(),
                    approve: false,
                }),
            ));
        }
    });
    for error in &state.bulk_errors {
        ui.colored_label(egui::Color32::LIGHT_RED, error);
    }
    if state.approvals.is_empty() {
        ui.label("Chưa có bài chờ duyệt.");
    }
    for row in &state.approvals {
        let mut checked = state.approve_selected.contains(&row.id);
        let at = row
            .at
            .and_then(chrono::DateTime::from_timestamp_millis)
            .map(|at| {
                at.with_timezone(&chrono::FixedOffset::east_opt(7 * 3600).expect("UTC+7"))
                    .format("%d/%m/%Y %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        if ui
            .checkbox(
                &mut checked,
                format!(
                    "{} · {} · {} · {at}",
                    row.title, row.destination, row.campaign_name
                ),
            )
            .changed()
        {
            if checked {
                state.approve_selected.insert(row.id.clone());
            } else {
                state.approve_selected.remove(&row.id);
            }
        }
        if let Some(detail) = &row.detail {
            ui.weak(detail);
        }
    }
}
