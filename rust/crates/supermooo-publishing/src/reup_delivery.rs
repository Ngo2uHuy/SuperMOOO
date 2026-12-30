use super::{
    Catalog, DAY, MINUTE, PlanEntry, channel_block, media_block, qa_errors, risk_block,
    tiktok_issues,
};
use crate::{
    campaign_time::TimeZone,
    drafts::{FileIdentity, LibraryMetadata, ingest},
    resilience::CircuitBreaker,
};
use chrono::{DateTime, Datelike, Days, Local, NaiveDateTime, NaiveTime, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, path::Path};
use supermooo_core::{AppResult, now_ms, platform, publishing::SocialPlatform};
use supermooo_data::{
    Database,
    auto_reup::{Item, Rule, Store},
    settings::{SettingsStore, field},
};
use supermooo_infrastructure::cancellation::Cancellation;

const MIN_LEAD: i64 = 30_000;
const ORIGIN: &str = "auto_reup";
const WORKFLOW_ORIGIN: &str = "auto_workflow";

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub destination_ids: Vec<String>,
    pub destinations: Vec<Destination>,
    pub title_template: String,
    pub caption_template: String,
    pub privacy: String,
    pub delay_minutes: i64,
    pub spacing_minutes: i64,
    pub daily_limit: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            destination_ids: Vec::new(),
            destinations: Vec::new(),
            title_template: "{title}".into(),
            caption_template: "{title}\nNguồn: {url}".into(),
            privacy: "private".into(),
            delay_minutes: 0,
            spacing_minutes: 10,
            daily_limit: 20,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Destination {
    pub destination_id: String,
    pub enabled: bool,
    pub market_profile_id: Option<String>,
    pub overrides: Value,
}

impl Default for Destination {
    fn default() -> Self {
        Self {
            destination_id: String::new(),
            enabled: true,
            market_profile_id: None,
            overrides: Value::Null,
        }
    }
}

#[derive(Clone, Deserialize)]
struct Window {
    #[serde(alias = "Start")]
    start: String,
    #[serde(alias = "End")]
    end: String,
}

#[derive(Clone)]
struct MarketSchedule {
    zone: String,
    windows: Vec<(NaiveTime, NaiveTime)>,
    days: Vec<u64>,
}

#[derive(Clone)]
pub struct Target {
    pub id: String,
    pub name: String,
    pub profile: String,
    pub title_template: String,
    pub caption_template: String,
    pub hashtags: String,
    pub translate_to: Option<String>,
    privacy: String,
    delay: i64,
    spacing: i64,
    daily_limit: usize,
    schedule: Option<MarketSchedule>,
    pub warning: Option<String>,
}

pub struct Post {
    pub target: Target,
    pub title: String,
    pub caption: String,
}

pub struct Delivery<'a> {
    pub rule: &'a Rule,
    pub item: &'a Item,
    pub video: &'a Value,
    pub path: &'a Path,
    pub plan_key: &'a str,
    pub posts: &'a [Post],
    pub automatic: bool,
    pub notes: &'a [String],
    pub metadata: LibraryMetadata,
}

pub struct VideoDelivery<'a> {
    pub path: &'a Path,
    pub project_id: &'a str,
    pub destinations: &'a [String],
    pub metadata: LibraryMetadata,
    pub privacy: &'a str,
    pub automatic: bool,
    pub earliest: Option<i64>,
    pub delay_minutes: i64,
    pub spacing_minutes: i64,
    pub daily_limit: usize,
}

pub fn schedule_playlist(
    database: &Database,
    plan: VideoDelivery<'_>,
    breaker: &CircuitBreaker,
    cancel: &Cancellation,
) -> AppResult<serde_json::Value> {
    schedule_video(database, plan, None, breaker, cancel)
}

pub fn schedule_workflow(
    database: &Database,
    plan: VideoDelivery<'_>,
    slot: usize,
    breaker: &CircuitBreaker,
    cancel: &Cancellation,
) -> AppResult<serde_json::Value> {
    schedule_video(database, plan, Some(slot), breaker, cancel)
}

pub fn validate_workflow_destinations(
    database: &Database,
    destinations: &[String],
) -> AppResult<()> {
    let catalog = Catalog::read(&database.open_read_only()?, database)?;
    for id in destinations {
        validate_destination(&catalog, id)?;
    }
    Ok(())
}

fn validate_destination<'a>(catalog: &'a Catalog, id: &str) -> AppResult<&'a super::Channel> {
    let channel = catalog
        .channels
        .get(id)
        .ok_or("Không tìm thấy kênh đích.")?;
    if channel.web {
        return Err(format!(
            "{} dùng phiên web. Chọn kênh đã kết nối API ở S23.",
            channel.title
        )
        .into());
    }
    if let Some(error) = channel_block(channel, catalog.media_host_ready) {
        return Err(format!("{}: {error}", channel.title).into());
    }
    Ok(channel)
}

fn schedule_video(
    database: &Database,
    plan: VideoDelivery<'_>,
    workflow_slot: Option<usize>,
    breaker: &CircuitBreaker,
    cancel: &Cancellation,
) -> AppResult<Value> {
    let destinations = plan
        .destinations
        .iter()
        .map(|id| id.trim())
        .filter(|id| !id.is_empty());
    let mut seen = HashSet::new();
    let destinations = destinations
        .filter(|id| seen.insert(*id))
        .collect::<Vec<_>>();
    if !(1..=50).contains(&destinations.len()) {
        return Err("Chọn từ 1 đến 50 kênh đích.".into());
    }
    if !(0..=10080).contains(&plan.delay_minutes)
        || !(1..=10080).contains(&plan.spacing_minutes)
        || !(1..=1000).contains(&plan.daily_limit)
    {
        return Err("Kiểm tra độ trễ, khoảng cách bài hoặc giới hạn ngày.".into());
    }
    let privacy = privacy(&plan.privacy.to_ascii_lowercase())?;
    if plan.metadata.title.trim().is_empty() {
        return Err("Nhập tiêu đề bài đăng.".into());
    }
    let file = FileIdentity::read(database, plan.path, Some(cancel))?;
    let sha = file.sha256().to_ascii_lowercase();
    let quality = plan
        .automatic
        .then(|| qa_errors(&plan.path.to_string_lossy()))
        .flatten();
    let automatic = plan.automatic && quality.is_none();
    let status = if automatic { "Scheduled" } else { "Draft" };
    let mut db = database.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let content = ingest(&tx, &file, &plan.metadata)?;
    let catalog = Catalog::read(&tx, database)?;
    let now = now_ms();
    let mut ids = Vec::new();
    let origin = if workflow_slot.is_some() {
        WORKFLOW_ORIGIN
    } else {
        "music_studio"
    };
    for id in destinations {
        cancel.check()?;
        let channel = validate_destination(&catalog, id)?;
        let legacy = workflow_slot.map(|slot| format!("wf:{slot}:{id}"));
        let key = match workflow_slot {
            Some(slot) => format!("wf:{}:{slot}:{id}", plan.project_id),
            None => format!("music:{sha}:{id}"),
        };
        let existing: Option<String> = tx
            .query_row(
                "SELECT id FROM pub_publications WHERE plan_key=?1
             OR (origin='auto_workflow' AND origin_ref=?2 AND plan_key=?3) LIMIT 1",
                params![key, plan.project_id, legacy],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(existing) = existing {
            if workflow_slot.is_some() {
                ids.push(existing);
            }
            continue;
        }
        if duplicate(&tx, &content, id, "")? {
            continue;
        }
        let target = Target {
            id: id.into(),
            name: channel.title.clone(),
            profile: String::new(),
            title_template: String::new(),
            caption_template: String::new(),
            hashtags: String::new(),
            translate_to: None,
            privacy: privacy.into(),
            delay: plan.delay_minutes,
            spacing: plan.spacing_minutes,
            daily_limit: plan.daily_limit,
            schedule: None,
            warning: None,
        };
        let at = next_due(&tx, &target, now, automatic, plan.earliest)?;
        let entry = PlanEntry {
            id: platform::new_id()?,
            campaign_id: String::new(),
            destination_id: target.id,
            destination: target.name,
            content_id: content.clone(),
            title: limit(plan.metadata.title.trim(), 100),
            description: limit(plan.metadata.caption.as_deref().unwrap_or_default(), 5000),
            at,
            local: String::new(),
            outcome: String::new(),
            warnings: Vec::new(),
            key,
            tags: Vec::new(),
            privacy: target.privacy,
            ai: plan.metadata.ai,
            platform_settings: None,
        };
        check(&catalog, &entry, automatic, breaker)?;
        tx.execute(
            "INSERT INTO pub_publications(id,content_item_id,destination_id,title,description,privacy,scheduled_at,dispatch_at,status,idempotency_key,plan_key,origin,origin_ref,created_at,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?14)",
            params![entry.id, entry.content_id, entry.destination_id, entry.title, entry.description, entry.privacy,
                entry.at, automatic.then_some(entry.at), status,
                format!("{}:{}", if workflow_slot.is_some() { "wf" } else { "music" }, entry.id),
                entry.key, origin, plan.project_id, now],
        )?;
        ids.push(entry.id);
    }
    cancel.check()?;
    tx.commit()?;
    Ok(
        serde_json::json!({"publicationDraft": ids.first(), "publicationIds": ids, "mode": if automatic {"automatic"} else {"review"}, "quality": quality}),
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Publication {
    id: String,
    destination: String,
    status: String,
    scheduled_at: Option<i64>,
    error: Option<String>,
}

fn template_valid(template: &str) -> bool {
    let mut rest = template;
    while let Some((prefix, tail)) = rest.split_once('{') {
        let Some((field, next)) = tail.split_once('}') else {
            return false;
        };
        if prefix.contains('}')
            || !matches!(
                field,
                "title" | "url" | "author" | "id" | "platform" | "hashtags"
            )
        {
            return false;
        }
        rest = next;
    }
    !rest.contains('}')
}

fn privacy(value: &str) -> AppResult<&'static str> {
    match value {
        "private" => Ok("Private"),
        "unlisted" => Ok("Unlisted"),
        "public" => Ok("Public"),
        _ => Err("Chọn mức riêng tư hợp lệ.".into()),
    }
}

impl Settings {
    pub fn validate(&mut self, requires_targets: bool) -> AppResult<()> {
        let mut seen = HashSet::new();
        self.destinations
            .retain(|d| !d.destination_id.is_empty() && seen.insert(d.destination_id.clone()));
        seen.clear();
        self.destination_ids.retain(|id| {
            !id.is_empty()
                && seen.insert(id.clone())
                && !self
                    .destinations
                    .iter()
                    .any(|d| &d.destination_id == id && !d.enabled)
        });
        if requires_targets && self.destination_ids.is_empty() {
            return Err("Chọn ít nhất một kênh đích hoặc chọn Chỉ tải/xử lý.".into());
        }
        if !(0..=10080).contains(&self.delay_minutes)
            || !(1..=10080).contains(&self.spacing_minutes)
            || !(1..=1000).contains(&self.daily_limit)
        {
            return Err("Kiểm tra độ trễ, khoảng cách bài hoặc giới hạn ngày.".into());
        }
        privacy(&self.privacy)?;
        validate_text(&self.title_template, &self.caption_template)?;
        for dest in &self.destinations {
            let overrides = &dest.overrides;
            validate_text(
                text(overrides, "titleTemplate").unwrap_or_default(),
                text(overrides, "captionTemplate").unwrap_or_default(),
            )?;
            if let Some(value) = text(overrides, "privacy") {
                privacy(value)?;
            }
            market_schedule(None, overrides)?;
            if let Some(limit) = field(overrides, "dailyLimit").filter(|v| !v.is_null())
                && !limit.as_u64().is_some_and(|n| (1..=1000).contains(&n))
            {
                return Err("Giới hạn bài/ngày của kênh phải từ 1 đến 1000.".into());
            }
        }
        Ok(())
    }
}

fn validate_text(title: &str, caption: &str) -> AppResult<()> {
    if title.encode_utf16().count() > 500
        || caption.encode_utf16().count() > 5000
        || !template_valid(title)
        || !template_valid(caption)
    {
        return Err("Mẫu tiêu đề/mô tả chỉ dùng {title}, {url}, {author}, {id}, {platform}, {hashtags} và tối đa 500/5.000 ký tự.".into());
    }
    Ok(())
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    field(value, key).and_then(Value::as_str)
}

fn prefer<'a>(profile: Option<&'a Value>, overrides: &'a Value, key: &str) -> Option<&'a Value> {
    field(overrides, key)
        .filter(|v| !v.is_null())
        .or_else(|| profile.and_then(|p| field(p, key)).filter(|v| !v.is_null()))
}

fn market_schedule(
    profile: Option<&Value>,
    overrides: &Value,
) -> AppResult<Option<MarketSchedule>> {
    let get = |key| prefer(profile, overrides, key);
    let zone = get("timeZoneId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    if !zone.is_empty() && text(overrides, "timeZoneId").is_some() {
        TimeZone::open(&zone)?;
    }
    let windows: Vec<Window> = get("windows")
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()?
        .unwrap_or_default();
    let days: Vec<u64> = get("days")
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()?
        .unwrap_or_default();
    if profile.is_none() && zone.is_empty() && windows.is_empty() && days.is_empty() {
        return Ok(None);
    }
    if days.iter().any(|&d| d > 6) {
        return Err("Ngày trong tuần phải từ 0 (Chủ nhật) đến 6 (Thứ bảy).".into());
    }
    let mut windows = windows
        .into_iter()
        .map(|w| {
            let start = super::wall_clock(&w.start)?;
            let end = super::wall_clock(&w.end)?;
            if start == end {
                return Err("Giờ bắt đầu và kết thúc bị trùng.".into());
            }
            Ok((start, end))
        })
        .collect::<AppResult<Vec<_>>>()?;
    windows.sort_unstable();
    windows.dedup();
    if windows.is_empty() {
        windows.push((NaiveTime::MIN, NaiveTime::MIN));
    }
    Ok(Some(MarketSchedule {
        zone,
        windows,
        days,
    }))
}

pub fn resolve_targets(
    database: &Database,
    settings: &Settings,
    key: Option<&str>,
) -> AppResult<Vec<Target>> {
    let markets = SettingsStore::new(database.clone()).get("publish.markets")?;
    let profiles = field(&markets, "profiles").and_then(Value::as_array);
    let accounts = field(&markets, "accounts");
    let db = database.open_read_only()?;
    let mut channel = db.prepare("SELECT title,connection_id FROM pub_destinations WHERE id=?1 AND enabled=1 AND removed_at IS NULL")?;
    let mut existing =
        db.prepare("SELECT EXISTS(SELECT 1 FROM pub_publications WHERE plan_key=?1)")?;
    let mut targets = Vec::new();
    for id in &settings.destination_ids {
        if let Some(key) = key
            && existing.query_row([format!("{key}:{id}")], |row| row.get::<_, bool>(0))?
        {
            continue;
        }
        let options = settings
            .destinations
            .iter()
            .find(|d| &d.destination_id == id);
        if options.is_some_and(|d| !d.enabled) {
            continue;
        }
        use rusqlite::OptionalExtension;
        let (name, account): (String, String) = channel
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or("Kênh đích đã tắt hoặc bị xoá.")?;
        let selected = options.and_then(|o| match o.market_profile_id.as_deref() {
            Some("" | "none") => None,
            Some(id) => Some(id),
            None => accounts
                .and_then(|a| a.get(&account))
                .and_then(Value::as_str),
        });
        let profile = selected.and_then(|id| profiles?.iter().find(|p| text(p, "id") == Some(id)));
        let warning = (selected.is_some() && profile.is_none())
            .then(|| "Hồ sơ đã bị xoá, đang dùng cài đặt chung".into());
        let overrides = options.map(|o| &o.overrides).unwrap_or(&Value::Null);
        let get = |key| prefer(profile, overrides, key);
        let string = |key, fallback: &str| {
            get(key)
                .and_then(Value::as_str)
                .unwrap_or(fallback)
                .to_owned()
        };
        let lang = string("language", "");
        let translate = get("translateText")
            .and_then(Value::as_bool)
            .unwrap_or_default();
        let limit = get("dailyLimit")
            .and_then(Value::as_u64)
            .unwrap_or(settings.daily_limit as u64)
            .clamp(1, 1000);
        let hashtag_raw = string("hashtags", "");
        let mut seen = HashSet::new();
        let hashtags = hashtag_raw
            .split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ';'))
            .map(|s| s.trim_start_matches('#'))
            .filter(|s| !s.is_empty() && seen.insert(s.to_lowercase()))
            .map(|s| format!("#{s}"))
            .collect::<Vec<_>>()
            .join(" ");
        let title_template = string("titleTemplate", &settings.title_template);
        let caption_template = string("captionTemplate", &settings.caption_template);
        validate_text(&title_template, &caption_template)?;
        targets.push(Target {
            id: id.clone(),
            name,
            profile: profile
                .and_then(|p| text(p, "name"))
                .unwrap_or("Cài đặt chung")
                .into(),
            title_template,
            caption_template,
            hashtags,
            translate_to: (translate && !lang.is_empty()).then_some(lang),
            privacy: privacy(&string("privacy", &settings.privacy))?.into(),
            delay: settings.delay_minutes,
            spacing: settings.spacing_minutes,
            daily_limit: limit as usize,
            schedule: market_schedule(profile, overrides)?,
            warning,
        });
    }
    Ok(targets)
}

enum Clock {
    Local,
    Market(TimeZone),
}

impl Clock {
    fn local(&mut self, at: i64) -> AppResult<NaiveDateTime> {
        match self {
            Self::Market(zone) => zone.local(at),
            Self::Local => DateTime::<Utc>::from_timestamp_millis(at)
                .map(|d| d.with_timezone(&Local).naive_local())
                .ok_or_else(|| "Giờ đăng không hợp lệ.".into()),
        }
    }
    fn utc(&mut self, mut local: NaiveDateTime) -> AppResult<i64> {
        for _ in 0..=180 {
            let at = match self {
                Self::Market(zone) => zone.utc(local)?,
                Self::Local => local
                    .and_local_timezone(Local)
                    .earliest()
                    .map(|d| d.timestamp_millis()),
            };
            if let Some(at) = at {
                return Ok(at);
            }
            local += chrono::Duration::minutes(1);
        }
        Err("Không tìm được thời điểm hợp lệ trong múi giờ đăng.".into())
    }
}

impl MarketSchedule {
    fn clock(&self) -> Clock {
        TimeZone::open(&self.zone).map_or(Clock::Local, Clock::Market)
    }
    fn fit(&self, clock: &mut Clock, at: i64) -> AppResult<i64> {
        let local = clock.local(at)?;
        let mut best = None;
        for delta in -1..=9 {
            let day = local.date() + chrono::Duration::days(delta);
            if !self.days.is_empty()
                && !self
                    .days
                    .contains(&u64::from(day.weekday().num_days_from_sunday()))
            {
                continue;
            }
            for &(s, e) in &self.windows {
                let start = day.and_time(s);
                let end = (if e > s { day } else { day + Days::new(1) }).and_time(e);
                let wall = local.max(start);
                if wall < end {
                    let candidate = if wall == local {
                        at
                    } else {
                        clock.utc(wall)?.max(at)
                    };
                    if clock.local(candidate)? < end {
                        best = Some(best.map_or(candidate, |found: i64| found.min(candidate)));
                    }
                }
            }
            if let Some(best) = best {
                return Ok(best);
            }
        }
        Err("Không tìm được khung giờ đăng phù hợp.".into())
    }
}

fn next_due(
    cx: &Connection,
    target: &Target,
    now: i64,
    automatic: bool,
    earliest: Option<i64>,
) -> AppResult<i64> {
    let mut query=cx.prepare("SELECT scheduled_at FROM pub_publications WHERE destination_id=?1 AND scheduled_at>=?2 AND status NOT IN ('Cancelled','Failed') ORDER BY scheduled_at LIMIT 1000")?;
    let taken = query
        .query_map(params![target.id, now - DAY], |r| r.get::<_, i64>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut due = (now + target.delay * MINUTE).max(earliest.unwrap_or(now));
    if let Some(last) = taken.last() {
        due = due.max(last.saturating_add(target.spacing * MINUTE));
    }
    if automatic {
        due = due.max(now + MIN_LEAD);
    }
    if let Some(schedule) = &target.schedule {
        let mut clock = schedule.clock();
        let taken = taken
            .into_iter()
            .map(|at| Ok(clock.local(at)?.date()))
            .collect::<AppResult<Vec<_>>>()?;
        for _ in 0..400 {
            due = schedule.fit(&mut clock, due)?;
            let day = clock.local(due)?.date();
            if taken.iter().filter(|&&d| d == day).count() < target.daily_limit {
                return Ok(due);
            }
            due = clock.utc((day + Days::new(1)).and_time(NaiveTime::MIN))?;
        }
    } else {
        for _ in 0..400 {
            let mut window = taken
                .iter()
                .copied()
                .filter(|&at| at > due - DAY && at <= due);
            let first = window.next();
            if first.is_none() || window.count() + 1 < target.daily_limit {
                return Ok(due);
            }
            due = first.unwrap_or(due).saturating_add(DAY + 1000);
        }
    }
    Err("Không tìm được lịch đăng trong giới hạn số bài mỗi ngày.".into())
}

pub fn preview(database: &Database, posts: &[Post], automatic: bool) -> AppResult<Value> {
    let db = database.open_read_only()?;
    let now = now_ms();
    let mut rows = Vec::new();
    for post in posts {
        let target = &post.target;
        let at = next_due(&db, target, now, automatic, None)?;
        let market = target
            .schedule
            .as_ref()
            .map_or(Clock::Local, MarketSchedule::clock)
            .local(at)?;
        let local = Clock::Local.local(at)?;
        rows.push(serde_json::json!({"destination":target.name,"profile":target.profile,"title":post.title,
            "caption":post.caption,"at":at,"local":local.format("%d/%m %H:%M").to_string(),
            "market":market.format("%d/%m %H:%M").to_string()}));
    }
    Ok(rows.into())
}

fn duplicate(cx: &Connection, content: &str, target: &str, self_id: &str) -> AppResult<bool> {
    Ok(cx.query_row("SELECT EXISTS(SELECT 1 FROM pub_publications p JOIN pub_content_items existing ON existing.id=p.content_item_id
        JOIN pub_content_items incoming ON incoming.id=?1
        WHERE p.destination_id=?2 AND p.id<>?3 AND p.status NOT IN ('Cancelled','Failed')
        AND (p.content_item_id=?1 OR (incoming.video_sha256 IS NOT NULL AND upper(existing.video_sha256)=upper(incoming.video_sha256))))",
        params![content,target,self_id],|r|r.get(0))?)
}

fn check(
    catalog: &Catalog,
    entry: &PlanEntry,
    submit: bool,
    breaker: &CircuitBreaker,
) -> AppResult<()> {
    let channel = catalog
        .channels
        .get(&entry.destination_id)
        .ok_or("Không tìm thấy kênh đích.")?;
    let content = catalog
        .contents
        .get(&entry.content_id)
        .ok_or("Không tìm thấy video trong kho.")?;
    let error = media_block(content, channel, entry).or_else(|| {
        (!channel.web && channel.platform == SocialPlatform::Instagram && entry.privacy != "Public")
            .then_some("Instagram chỉ hỗ trợ bài công khai.")
    });
    if let Some(error) = error {
        return Err(format!("{}: {error}", channel.title).into());
    }
    if submit {
        let mut issues = risk_block(entry, catalog, &[], breaker);
        issues.extend(tiktok_issues(entry, channel, &catalog.settings));
        if let Some(error) = channel_block(channel, catalog.media_host_ready) {
            issues.push(error.into());
        }
        if !issues.is_empty() {
            return Err(format!("{}: {}", channel.title, issues.join(" | ")).into());
        }
    }
    Ok(())
}

pub fn finish(
    database: &Database,
    plan: Delivery<'_>,
    breaker: &CircuitBreaker,
    cancel: &Cancellation,
) -> AppResult<bool> {
    let file = FileIdentity::read(database, plan.path, Some(cancel))?;
    let quality = plan
        .automatic
        .then(|| qa_errors(&plan.path.to_string_lossy()))
        .flatten();
    let automatic = plan.automatic && quality.is_none();
    let now = now_ms();
    let mut db = database.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !Store::rule_unchanged(&tx, plan.rule)? {
        return Ok(false);
    }
    let content = ingest(&tx, &file, &plan.metadata)?;
    let catalog = Catalog::read(&tx, database)?;
    let mut count = 0;
    for post in plan.posts {
        cancel.check()?;
        let target = &post.target;
        let key = format!("{}:{}", plan.plan_key, target.id);
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pub_publications WHERE plan_key=?1)",
            [&key],
            |r| r.get(0),
        )?;
        if exists || duplicate(&tx, &content, &target.id, "")? {
            continue;
        }
        let entry = PlanEntry {
            id: platform::new_id()?,
            campaign_id: String::new(),
            destination_id: target.id.clone(),
            destination: target.name.clone(),
            content_id: content.clone(),
            title: limit(&post.title, 100),
            description: limit(&post.caption, 5000),
            at: next_due(&tx, target, now, automatic, None)?,
            local: String::new(),
            outcome: String::new(),
            warnings: Vec::new(),
            key,
            tags: Vec::new(),
            privacy: target.privacy.clone(),
            ai: false,
            platform_settings: None,
        };
        check(&catalog, &entry, automatic, breaker)?;
        let status = if automatic { "Scheduled" } else { "Draft" };
        tx.execute("INSERT INTO pub_publications(id,content_item_id,destination_id,title,description,privacy,scheduled_at,dispatch_at,status,idempotency_key,plan_key,origin,origin_ref,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?14)",
            params![entry.id,entry.content_id,entry.destination_id,entry.title,entry.description,entry.privacy,
                entry.at,automatic.then_some(entry.at),status,format!("reup:{}",entry.id),entry.key,ORIGIN,plan.item.id,now])?;
        count += 1;
    }
    let mut notes = plan.notes.to_vec();
    if count == 0 {
        notes.push("Video và kênh đích đã có trong một luồng khác hoặc đã đăng trên kênh.".into());
    }
    if let Some(quality) = quality {
        notes.push(format!(
            "Kiểm tra thành phẩm có lỗi, bài cần duyệt: {quality}"
        ));
    }
    let message = limit(&notes.join(" "), 1000);
    let changed = Store::update_on(
        &tx,
        plan.item,
        if count == 0 { "duplicate" } else { "ready" },
        plan.item.attempts,
        None,
        (!message.is_empty()).then_some(message.as_str()),
        plan.video,
    )?;
    if changed {
        cancel.check()?;
        tx.commit()?;
    }
    Ok(changed)
}

fn limit(value: &str, max: usize) -> String {
    let mut size = 0;
    value
        .chars()
        .take_while(|ch| {
            size += ch.len_utf16();
            size <= max
        })
        .collect()
}

pub fn approve(
    database: &Database,
    id: &str,
    whole_item: bool,
    acknowledged: bool,
    breaker: &CircuitBreaker,
) -> AppResult<usize> {
    approve_drafts(database, ORIGIN, id, whole_item, acknowledged, breaker)
}

pub fn approve_workflow(
    database: &Database,
    id: &str,
    acknowledged: bool,
    breaker: &CircuitBreaker,
) -> AppResult<usize> {
    approve_drafts(database, WORKFLOW_ORIGIN, id, false, acknowledged, breaker)
}

fn approve_drafts(
    database: &Database,
    origin: &str,
    id: &str,
    whole_item: bool,
    acknowledged: bool,
    breaker: &CircuitBreaker,
) -> AppResult<usize> {
    if !acknowledged {
        return Err("Xác nhận quyền sử dụng video trước khi duyệt đăng.".into());
    }
    let mut db = database.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = now_ms();
    let catalog = Catalog::read(&tx, database)?;
    let entries = {
        let mut query=tx.prepare("SELECT id,destination_id,content_item_id,title,description,COALESCE(scheduled_at,?2),privacy,platform_settings_json
                                  FROM pub_publications WHERE origin=?3 AND (CASE WHEN ?4 THEN origin_ref ELSE id END)=?1
                                  AND status='Draft' ORDER BY id")?;
        query
            .query_map(params![id, now, origin, whole_item], |r| {
                Ok(PlanEntry {
                    id: r.get(0)?,
                    campaign_id: String::new(),
                    destination_id: r.get(1)?,
                    destination: String::new(),
                    content_id: r.get(2)?,
                    title: r.get(3)?,
                    description: r.get(4)?,
                    at: r.get::<_, i64>(5)?.max(now),
                    local: String::new(),
                    outcome: String::new(),
                    warnings: Vec::new(),
                    key: String::new(),
                    tags: Vec::new(),
                    privacy: r.get(6)?,
                    ai: false,
                    platform_settings: r.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    let mut changed = 0;
    for entry in entries {
        if origin == WORKFLOW_ORIGIN {
            validate_destination(&catalog, &entry.destination_id)?;
        }
        if duplicate(&tx, &entry.content_id, &entry.destination_id, &entry.id)? {
            return Err("Đã có bài từ video này trên kênh đích.".into());
        }
        check(&catalog, &entry, true, breaker)?;
        changed+=tx.execute("UPDATE pub_publications SET status='Scheduled',scheduled_at=?2,dispatch_at=?2,last_error=NULL,blocked_reason=NULL,updated_at=?3 WHERE id=?1 AND status='Draft' AND job_id IS NULL AND remote_id IS NULL AND final_chunk_sent_at IS NULL",
            params![entry.id,entry.at,now])?;
    }
    if changed == 0 {
        return Err("Video không có bài chờ duyệt.".into());
    }
    tx.commit()?;
    Ok(changed)
}

pub fn list(
    database: &Database,
    item_ids: &[&str],
) -> AppResult<std::collections::BTreeMap<String, Vec<Publication>>> {
    let db = database.open_read_only()?;
    let mut query=db.prepare("SELECT p.origin_ref,p.id,d.title,p.status,p.scheduled_at,p.last_error FROM pub_publications p
        JOIN pub_destinations d ON d.id=p.destination_id WHERE p.origin=?1
        AND p.origin_ref IN (SELECT value FROM json_each(?2)) ORDER BY p.origin_ref,d.title,p.id")?;
    let rows = query.query_map(params![ORIGIN, serde_json::to_string(item_ids)?], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Publication {
                id: r.get(1)?,
                destination: r.get(2)?,
                status: r.get(3)?,
                scheduled_at: r.get(4)?,
                error: r.get(5)?,
            },
        ))
    })?;
    let mut grouped = std::collections::BTreeMap::<String, Vec<Publication>>::new();
    for row in rows {
        let (item, publication) = row?;
        grouped.entry(item).or_default().push(publication);
    }
    Ok(grouped)
}
