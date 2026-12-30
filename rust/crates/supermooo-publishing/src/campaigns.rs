use crate::campaign_time::TimeZone;
use chrono::NaiveTime;
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params, types::Type};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use supermooo_core::{AppResult, now_ms, platform};
use supermooo_data::Database;

#[path = "campaign_planner.rs"]
mod planner;
pub use planner::reup_delivery;
pub use planner::{PlanEntry, PlanResult};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Campaign {
    pub id: String,
    pub name: String,
    pub status: String,
    pub time_zone_id: String,
    pub weight: f64,
    pub automation: String,
    pub suggest_only: bool,
    pub content_max_age_days: Option<i32>,
    pub post_budget: Option<i32>,
    pub max_consecutive_failures: i32,
    pub title_template: String,
    pub description_template: String,
    pub privacy: String,
    pub evergreen: bool,
    pub evergreen_min_days: i32,
    pub status_reason: Option<String>,
    pub status_changed_at: i64,
    pub platform_settings_json: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Default for Campaign {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            status: "Paused".into(),
            time_zone_id: "UTC".into(),
            weight: 1.0,
            automation: "ManualApproval".into(),
            suggest_only: false,
            content_max_age_days: None,
            post_budget: None,
            max_consecutive_failures: 3,
            title_template: "{title}".into(),
            description_template: "{caption}".into(),
            privacy: "Private".into(),
            evergreen: false,
            evergreen_min_days: 30,
            status_reason: None,
            status_changed_at: 0,
            platform_settings_json: None,
            created_at: 0,
            updated_at: 0,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Rule {
    pub id: String,
    pub source_id: Option<String>,
    pub tags: Vec<String>,
    pub language: Option<String>,
    pub min_duration_sec: Option<i32>,
    pub max_duration_sec: Option<i32>,
    pub aspect: String,
    pub destination_ids: Vec<String>,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            id: String::new(),
            source_id: None,
            tags: Vec::new(),
            language: None,
            min_duration_sec: None,
            max_duration_sec: None,
            aspect: "Any".into(),
            destination_ids: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum Day {
    Sunday,
    #[default]
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
}

impl Day {
    pub const ALL: [Self; 7] = [
        Self::Monday,
        Self::Tuesday,
        Self::Wednesday,
        Self::Thursday,
        Self::Friday,
        Self::Saturday,
        Self::Sunday,
    ];
    pub const fn label(self) -> &'static str {
        match self {
            Self::Monday => "Thứ Hai",
            Self::Tuesday => "Thứ Ba",
            Self::Wednesday => "Thứ Tư",
            Self::Thursday => "Thứ Năm",
            Self::Friday => "Thứ Sáu",
            Self::Saturday => "Thứ Bảy",
            Self::Sunday => "Chủ nhật",
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct Slot {
    #[serde(alias = "Day")]
    pub day: Day,
    #[serde(alias = "Time")]
    pub time: String,
    #[serde(default, alias = "DestinationId")]
    pub destination_id: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    #[serde(alias = "Start")]
    pub start: String,
    #[serde(alias = "End")]
    pub end: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Policy {
    pub slots: Vec<Slot>,
    pub max_per_day: i32,
    pub min_gap_minutes: i32,
    pub forbidden: Vec<Window>,
    pub jitter_minutes: i32,
    pub late_mode: String,
    pub late_grace_minutes: i32,
    pub late_max_catch_up: i32,
    pub late_max_lateness_minutes: i32,
    pub horizon_days: i32,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            max_per_day: 3,
            min_gap_minutes: 120,
            forbidden: Vec::new(),
            jitter_minutes: 0,
            late_mode: "Skip".into(),
            late_grace_minutes: 15,
            late_max_catch_up: 1,
            late_max_lateness_minutes: 360,
            horizon_days: 7,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Plan {
    pub campaign: Campaign,
    pub rules: Vec<Rule>,
    pub policy: Policy,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub campaign: Campaign,
    pub total: i64,
    pub awaiting: i64,
    pub upcoming: i64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    pub id: String,
    pub campaign_id: String,
    pub campaign_name: String,
    pub destination: String,
    pub title: String,
    pub at: Option<i64>,
    pub detail: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Bulk {
    pub succeeded: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Clone)]
pub struct Store(pub Database);

const COLUMNS: &str = "c.id,c.name,c.status,c.time_zone_id,c.weight,c.automation,c.suggest_only,c.content_max_age_days,c.post_budget,c.max_consecutive_failures,c.title_template,c.description_template,c.privacy,c.evergreen,c.evergreen_min_days,c.status_reason,c.status_changed_at,c.platform_settings_json,c.created_at,c.updated_at";

fn campaign(row: &Row<'_>) -> rusqlite::Result<Campaign> {
    Ok(Campaign {
        id: row.get(0)?,
        name: row.get(1)?,
        status: row.get(2)?,
        time_zone_id: row.get(3)?,
        weight: row.get(4)?,
        automation: row.get(5)?,
        suggest_only: row.get(6)?,
        content_max_age_days: row.get(7)?,
        post_budget: row.get(8)?,
        max_consecutive_failures: row.get(9)?,
        title_template: row.get(10)?,
        description_template: row.get(11)?,
        privacy: row.get(12)?,
        evergreen: row.get(13)?,
        evergreen_min_days: row.get(14)?,
        status_reason: row.get(15)?,
        status_changed_at: row.get(16)?,
        platform_settings_json: row.get(17)?,
        created_at: row.get(18)?,
        updated_at: row.get(19)?,
    })
}

fn json_col<T: serde::de::DeserializeOwned>(row: &Row<'_>, index: usize) -> rusqlite::Result<T> {
    serde_json::from_str(&row.get::<_, String>(index)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(index, Type::Text, Box::new(error))
    })
}

fn all(cx: &Connection) -> AppResult<Vec<Campaign>> {
    let mut query = cx.prepare(&format!(
        "SELECT {COLUMNS} FROM pub_campaigns c ORDER BY c.name COLLATE NOCASE,c.id"
    ))?;
    Ok(query.query_map([], campaign)?.collect::<Result<_, _>>()?)
}

fn get(cx: &Connection, id: &str) -> AppResult<Plan> {
    let campaign = cx
        .query_row(
            &format!("SELECT {COLUMNS} FROM pub_campaigns c WHERE c.id=?"),
            [id],
            campaign,
        )
        .optional()?
        .ok_or("Không tìm thấy chiến dịch.")?;
    plan_for(cx, campaign)
}

fn plan_for(cx: &Connection, campaign: Campaign) -> AppResult<Plan> {
    let mut query = cx.prepare("SELECT id,source_id,tags_json,language,min_duration_sec,max_duration_sec,aspect,destination_ids_json FROM pub_campaign_rules WHERE campaign_id=? ORDER BY position,id")?;
    let rules = query
        .query_map([&campaign.id], |r| {
            Ok(Rule {
                id: r.get(0)?,
                source_id: r.get(1)?,
                tags: json_col(r, 2)?,
                language: r.get(3)?,
                min_duration_sec: r.get(4)?,
                max_duration_sec: r.get(5)?,
                aspect: r.get(6)?,
                destination_ids: json_col(r, 7)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    let policy = cx.query_row("SELECT slots_json,max_per_day,min_gap_minutes,forbidden_json,jitter_minutes,late_mode,late_grace_minutes,late_max_catch_up,late_max_lateness_minutes,horizon_days FROM pub_schedule_policies WHERE campaign_id=?", [&campaign.id], |r| Ok(Policy {
        slots: json_col(r, 0)?, max_per_day: r.get(1)?, min_gap_minutes: r.get(2)?, forbidden: json_col(r, 3)?, jitter_minutes: r.get(4)?,
        late_mode: r.get(5)?, late_grace_minutes: r.get(6)?, late_max_catch_up: r.get(7)?, late_max_lateness_minutes: r.get(8)?, horizon_days: r.get(9)?,
    })).optional()?.unwrap_or_default();
    Ok(Plan {
        campaign,
        rules,
        policy,
    })
}

impl Store {
    pub fn list(&self) -> AppResult<Vec<Summary>> {
        let cx = self.0.open_read_only()?;
        let mut counts = cx.prepare("SELECT count(CASE WHEN status<>'Draft' THEN 1 END),count(CASE WHEN status='AwaitingApproval' THEN 1 END),count(CASE WHEN status IN ('Scheduled','AwaitingApproval') AND scheduled_at>=?2 THEN 1 END) FROM pub_publications WHERE campaign_id=?1")?;
        all(&cx)?
            .into_iter()
            .map(|campaign| {
                let (total, awaiting, upcoming) = counts
                    .query_row(params![campaign.id, now_ms()], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })?;
                Ok(Summary {
                    campaign,
                    total,
                    awaiting,
                    upcoming,
                })
            })
            .collect()
    }

    pub fn get(&self, id: &str) -> AppResult<Plan> {
        get(&self.0.open_read_only()?, id)
    }

    pub fn choices(&self) -> AppResult<(Vec<Choice>, Vec<Choice>)> {
        let cx = self.0.open_read_only()?;
        Ok((
            choices(
                &cx,
                "SELECT id,name FROM pub_content_sources ORDER BY name COLLATE NOCASE,id",
            )?,
            choices(
                &cx,
                "SELECT id,title FROM pub_destinations ORDER BY title COLLATE NOCASE,id",
            )?,
        ))
    }

    pub fn save(&self, mut draft: Plan) -> AppResult<Plan> {
        let mut cx = self.0.open()?;
        let tx = cx.transaction_with_behavior(TransactionBehavior::Immediate)?;
        normalize(&tx, &mut draft)?;
        let c = &mut draft.campaign;
        let now = now_ms();
        if c.id.is_empty() {
            c.id = platform::new_id()?;
        }
        tx.execute("INSERT INTO pub_campaigns(id,name,status,time_zone_id,weight,automation,suggest_only,content_max_age_days,post_budget,max_consecutive_failures,title_template,description_template,privacy,evergreen,evergreen_min_days,status_changed_at,platform_settings_json,created_at,updated_at) VALUES (?1,?2,'Paused',?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?15,?15) ON CONFLICT(id) DO UPDATE SET name=excluded.name,time_zone_id=excluded.time_zone_id,weight=excluded.weight,automation=excluded.automation,suggest_only=excluded.suggest_only,content_max_age_days=excluded.content_max_age_days,post_budget=excluded.post_budget,max_consecutive_failures=excluded.max_consecutive_failures,title_template=excluded.title_template,description_template=excluded.description_template,privacy=excluded.privacy,evergreen=excluded.evergreen,evergreen_min_days=excluded.evergreen_min_days,platform_settings_json=excluded.platform_settings_json,updated_at=excluded.updated_at",
            params![c.id,c.name,c.time_zone_id,c.weight,c.automation,c.suggest_only,c.content_max_age_days,c.post_budget,c.max_consecutive_failures,c.title_template,c.description_template,c.privacy,c.evergreen,c.evergreen_min_days,now,c.platform_settings_json])?;
        tx.execute(
            "DELETE FROM pub_campaign_rules WHERE campaign_id=?",
            [&c.id],
        )?;
        for (index, rule) in draft.rules.iter_mut().enumerate() {
            if rule.id.is_empty() {
                rule.id = platform::new_id()?;
            }
            tx.execute("INSERT INTO pub_campaign_rules(id,campaign_id,position,source_id,tags_json,language,min_duration_sec,max_duration_sec,aspect,destination_ids_json) VALUES(?,?,?,?,?,?,?,?,?,?)",
                params![rule.id,c.id,index as i64+1,rule.source_id,serde_json::to_string(&rule.tags)?,rule.language,rule.min_duration_sec,rule.max_duration_sec,rule.aspect,serde_json::to_string(&rule.destination_ids)?])?;
        }
        let p = &draft.policy;
        tx.execute("INSERT INTO pub_schedule_policies(campaign_id,slots_json,max_per_day,min_gap_minutes,forbidden_json,jitter_minutes,late_mode,late_grace_minutes,late_max_catch_up,late_max_lateness_minutes,horizon_days) VALUES(?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(campaign_id) DO UPDATE SET slots_json=excluded.slots_json,max_per_day=excluded.max_per_day,min_gap_minutes=excluded.min_gap_minutes,forbidden_json=excluded.forbidden_json,jitter_minutes=excluded.jitter_minutes,late_mode=excluded.late_mode,late_grace_minutes=excluded.late_grace_minutes,late_max_catch_up=excluded.late_max_catch_up,late_max_lateness_minutes=excluded.late_max_lateness_minutes,horizon_days=excluded.horizon_days",
            params![c.id,serde_json::to_string(&p.slots)?,p.max_per_day,p.min_gap_minutes,serde_json::to_string(&p.forbidden)?,p.jitter_minutes,p.late_mode,p.late_grace_minutes,p.late_max_catch_up,p.late_max_lateness_minutes,p.horizon_days])?;
        audit(&tx, "ui", "campaign.upsert", &c.id, &c.name, now)?;
        let saved = get(&tx, &c.id)?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn set_status(&self, id: &str, status: &str) -> AppResult<()> {
        let mut cx = self.0.open()?;
        let tx = cx.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let plan = get(&tx, id)?;
        if status == plan.campaign.status {
            return Ok(());
        }
        let reason = match status {
            "Active" => {
                if plan
                    .rules
                    .iter()
                    .all(|rule| rule.destination_ids.is_empty())
                    || plan.policy.slots.is_empty()
                {
                    return Err(
                        "Cần quy tắc có kênh đích và ít nhất một khung giờ trước khi bật.".into(),
                    );
                }
                None
            }
            "Paused" => Some("Người dùng tạm dừng."),
            "Stopped" => Some("Người dùng dừng hẳn."),
            _ => return Err("Trạng thái chiến dịch không hợp lệ.".into()),
        };
        let now = now_ms();
        change_status(&tx, id, status, reason, now)?;
        if status == "Active" {
            resolve(&tx, "CampaignPaused", id, now)?;
        }
        if status == "Stopped" {
            cancel_pending(&tx, id, "Chiến dịch đã dừng hẳn.", now)?;
        }
        audit(&tx, "ui", "campaign.status", id, status, now)?;
        tx.commit()?;
        Ok(())
    }

    pub fn pause_all(&self) -> AppResult<usize> {
        let mut cx = self.0.open()?;
        let tx = cx.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_ms();
        let count = tx.execute("UPDATE pub_campaigns SET status='Paused',status_reason='Người dùng bấm Dừng tất cả.',status_changed_at=?1,updated_at=?1 WHERE status='Active'", [now])?;
        if count > 0 {
            audit(
                &tx,
                "ui",
                "campaign.pause_all",
                "*",
                &format!("count={count}"),
                now,
            )?;
        }
        tx.commit()?;
        Ok(count)
    }

    pub fn remove(&self, id: &str) -> AppResult<()> {
        let mut cx = self.0.open()?;
        let tx = cx.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_ms();
        cancel_pending(&tx, id, "Chiến dịch đã bị xóa.", now)?;
        if tx.execute("DELETE FROM pub_campaigns WHERE id=?", [id])? == 0 {
            return Err("Không tìm thấy chiến dịch.".into());
        }
        for kind in ["CampaignPaused", "CampaignPlanBlocked", "ProductionBlocked"] {
            resolve(&tx, kind, id, now)?;
        }
        audit(&tx, "ui", "campaign.remove", id, "", now)?;
        tx.commit()?;
        Ok(())
    }

    pub fn approvals(&self, campaign_id: Option<&str>) -> AppResult<Vec<Approval>> {
        let cx = self.0.open_read_only()?;
        let mut query = cx.prepare("SELECT p.id,p.campaign_id,c.name,d.title,p.title,p.scheduled_at,a.detail FROM pub_publications p JOIN pub_campaigns c ON c.id=p.campaign_id JOIN pub_destinations d ON d.id=p.destination_id LEFT JOIN action_item a ON a.kind='PublishAwaitingApproval' AND a.ref_id=p.id AND a.resolved_at IS NULL WHERE p.status='AwaitingApproval' AND (?1 IS NULL OR p.campaign_id=?1) ORDER BY p.scheduled_at,p.id LIMIT 200")?;
        Ok(query
            .query_map([campaign_id], |r| {
                Ok(Approval {
                    id: r.get(0)?,
                    campaign_id: r.get(1)?,
                    campaign_name: r.get(2)?,
                    destination: r.get(3)?,
                    title: r.get(4)?,
                    at: r.get(5)?,
                    detail: r.get(6)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }
}

fn choices(cx: &Connection, sql: &str) -> AppResult<Vec<Choice>> {
    Ok(cx
        .prepare(sql)?
        .query_map([], |r| {
            Ok(Choice {
                id: r.get(0)?,
                name: r.get(1)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

fn normalize(cx: &Connection, draft: &mut Plan) -> AppResult<()> {
    let c = &mut draft.campaign;
    c.name = c.name.trim().into();
    c.time_zone_id = c.time_zone_id.trim().into();
    c.title_template = c.title_template.trim().into();
    if c.name.is_empty() || c.name.encode_utf16().count() > 200 {
        return Err("Tên chiến dịch phải có từ 1 đến 200 ký tự.".into());
    }
    TimeZone::open(&c.time_zone_id)?;
    if !(c.weight > 0.0 && c.weight <= 100.0)
        || c.content_max_age_days
            .is_some_and(|days| !(1..=3650).contains(&days))
        || c.post_budget.is_some_and(|budget| budget <= 0)
        || !(1..=100).contains(&c.max_consecutive_failures)
        || !(1..=3650).contains(&c.evergreen_min_days)
    {
        return Err(
            "Trọng số, hạn nội dung, ngân sách hoặc ngưỡng dừng chiến dịch không hợp lệ.".into(),
        );
    }
    if c.title_template.is_empty()
        || c.title_template.encode_utf16().count() > 500
        || c.description_template.encode_utf16().count() > 5000
        || !matches!(c.automation.as_str(), "ManualApproval" | "AutoWithinLimits")
        || !matches!(c.privacy.as_str(), "Private" | "Unlisted" | "Public")
    {
        return Err("Mẫu tiêu đề, mô tả, mức tự động hoặc quyền riêng tư không hợp lệ.".into());
    }
    if let Some(value) = c
        .platform_settings_json
        .as_ref()
        .filter(|v| !v.trim().is_empty())
    {
        let parsed: serde_json::Value = serde_json::from_str(value)?;
        let mode = supermooo_data::settings::field(&parsed, "TikTok")
            .and_then(|v| supermooo_data::settings::field(v, "Mode"))
            .and_then(serde_json::Value::as_str);
        if mode.is_some_and(|v| !matches!(v, "Inbox" | "DirectPost")) {
            return Err("Chế độ đăng TikTok không hợp lệ.".into());
        }
    }
    let source_ids: BTreeSet<_> = choices(cx, "SELECT id,name FROM pub_content_sources")?
        .into_iter()
        .map(|row| row.id)
        .collect();
    let known: BTreeSet<_> = choices(cx, "SELECT id,title FROM pub_destinations")?
        .into_iter()
        .map(|row| row.id)
        .collect();
    if draft.rules.len() > 50 {
        return Err("Chiến dịch có tối đa 50 quy tắc.".into());
    }
    let mut targets = BTreeSet::new();
    for (index, rule) in draft.rules.iter_mut().enumerate() {
        trim_option(&mut rule.source_id);
        trim_option(&mut rule.language);
        let mut unique = BTreeSet::new();
        rule.tags
            .iter_mut()
            .for_each(|tag| *tag = tag.trim().into());
        rule.tags
            .retain(|tag| !tag.is_empty() && unique.insert(tag.to_lowercase()));
        unique.clear();
        rule.destination_ids
            .retain(|id| !id.trim().is_empty() && unique.insert(id.clone()));
        if rule.destination_ids.is_empty()
            || rule.destination_ids.iter().any(|id| !known.contains(id))
            || rule
                .source_id
                .as_ref()
                .is_some_and(|id| !source_ids.contains(id))
            || rule.min_duration_sec.is_some_and(|v| v < 0)
            || rule
                .max_duration_sec
                .is_some_and(|v| v < 0 || rule.min_duration_sec.is_some_and(|min| min > v))
            || !matches!(
                rule.aspect.as_str(),
                "Any" | "Landscape" | "Portrait" | "Square"
            )
        {
            return Err(format!(
                "Quy tắc {} có nguồn, kênh đích, thời lượng hoặc tỷ lệ khung không hợp lệ.",
                index + 1
            )
            .into());
        }
        targets.extend(rule.destination_ids.iter().cloned());
    }
    let p = &mut draft.policy;
    if p.slots.len() > 200
        || !(1..=50).contains(&p.max_per_day)
        || !(0..=1440).contains(&p.min_gap_minutes)
        || !(0..=120).contains(&p.jitter_minutes)
        || !(0..=1440).contains(&p.late_grace_minutes)
        || !(0..=50).contains(&p.late_max_catch_up)
        || !(0..=10080).contains(&p.late_max_lateness_minutes)
        || !(1..=28).contains(&p.horizon_days)
        || !matches!(p.late_mode.as_str(), "Skip" | "Shift" | "CatchUp")
    {
        return Err("Khung giờ, giới hạn đăng hoặc chính sách trễ không hợp lệ.".into());
    }
    for slot in &mut p.slots {
        slot.time = wall_clock(&slot.time)?.format("%H:%M").to_string();
        trim_option(&mut slot.destination_id);
        if slot
            .destination_id
            .as_ref()
            .is_some_and(|id| !targets.contains(id))
        {
            return Err("Kênh của khung giờ phải thuộc một quy tắc chiến dịch.".into());
        }
    }
    let mut unique = std::collections::HashSet::new();
    p.slots.retain(|slot| unique.insert(slot.clone()));
    for window in &mut p.forbidden {
        window.start = wall_clock(&window.start)?.format("%H:%M").to_string();
        window.end = wall_clock(&window.end)?.format("%H:%M").to_string();
    }
    Ok(())
}

fn wall_clock(text: &str) -> AppResult<NaiveTime> {
    NaiveTime::parse_from_str(text.trim(), "%H:%M")
        .map_err(|_| format!("Giờ {text} không hợp lệ. Dùng định dạng HH:mm.").into())
}

fn trim_option(value: &mut Option<String>) {
    *value = value
        .take()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
}

fn change_status(
    cx: &Connection,
    id: &str,
    status: &str,
    reason: Option<&str>,
    now: i64,
) -> AppResult<()> {
    cx.execute("UPDATE pub_campaigns SET status=?2,status_reason=?3,status_changed_at=?4,updated_at=?4 WHERE id=?1", params![id,status,reason,now])?;
    Ok(())
}

pub(crate) fn audit(
    cx: &Connection,
    source: &str,
    action: &str,
    id: &str,
    detail: &str,
    now: i64,
) -> AppResult<()> {
    cx.execute(
        "INSERT INTO audit_log(source,action,target,status,created_at) VALUES(?1,?2,?3,?4,?5)",
        params![format!("publishing:{source}"), action, id, detail, now],
    )?;
    Ok(())
}

pub(crate) fn auto_pause(
    cx: &Connection,
    id: &str,
    name: &str,
    reason: &str,
    now: i64,
) -> AppResult<bool> {
    let changed = cx.execute(
        "UPDATE pub_campaigns SET status='Paused',status_reason=?2,status_changed_at=?3,updated_at=?3
         WHERE id=?1 AND status='Active'",
        params![id, reason, now],
    )?;
    if changed == 0 {
        return Ok(false);
    }
    raise(
        cx,
        "CampaignPaused",
        id,
        &format!("Chiến dịch \"{name}\" đã tự dừng"),
        &format!("{reason} Xử lý nguyên nhân rồi bật lại chiến dịch."),
        now,
    )?;
    audit(cx, "planner", "campaign.autopause", id, reason, now)?;
    Ok(true)
}

pub(crate) fn resolve(cx: &Connection, kind: &str, id: &str, now: i64) -> AppResult<()> {
    cx.execute(
        "UPDATE action_item SET resolved_at=?3 WHERE kind=?1 AND ref_id=?2 AND resolved_at IS NULL",
        params![kind, id, now],
    )?;
    Ok(())
}

pub(crate) fn raise(
    cx: &Connection,
    kind: &str,
    id: &str,
    title: &str,
    detail: &str,
    now: i64,
) -> AppResult<()> {
    cx.execute("INSERT INTO action_item(id,kind,ref_id,title,detail,created_at) VALUES(?,?,?,?,?,?) ON CONFLICT(kind,ref_id) WHERE resolved_at IS NULL DO UPDATE SET title=excluded.title,detail=excluded.detail", params![platform::new_id()?,kind,id,title,detail,now])?;
    Ok(())
}

fn cancel_pending(cx: &Connection, id: &str, reason: &str, now: i64) -> AppResult<()> {
    let mut query = cx.prepare("UPDATE pub_publications SET status='Cancelled',last_error=?2,blocked_reason=NULL,next_check_at=NULL,updated_at=?3 WHERE campaign_id=?1 AND status IN ('Scheduled','AwaitingApproval') AND upload_session_uri IS NULL AND remote_id IS NULL AND final_chunk_sent_at IS NULL RETURNING id")?;
    let ids = query
        .query_map(params![id, reason, now], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for id in ids {
        resolve(cx, "PublishAwaitingApproval", &id, now)?;
    }
    Ok(())
}
