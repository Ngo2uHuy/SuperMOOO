use super::{
    Bulk, Plan, Policy, Store, all, audit, auto_pause, normalize, plan_for, raise, resolve,
    wall_clock,
};
use crate::{
    campaign_time::TimeZone, connections::read_publish_settings, perceptual_hash::VideoSignature,
    platform_limits, resilience::CircuitBreaker,
};
use chrono::{DateTime, Datelike, Days, Local, NaiveTime, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::Path,
};
use supermooo_core::{AppResult, now_ms, platform, publishing::SocialPlatform};
use supermooo_data::{Database, settings::field};
use supermooo_infrastructure::cancellation::Cancellation;

const MINUTE: i64 = 60_000;
const DAY: i64 = 24 * 60 * MINUTE;
const EPSILON: f64 = 1e-9;

#[path = "reup_delivery.rs"]
pub mod reup_delivery;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEntry {
    pub id: String,
    pub campaign_id: String,
    pub destination_id: String,
    pub destination: String,
    pub content_id: String,
    pub title: String,
    pub description: String,
    pub at: i64,
    pub local: String,
    pub outcome: String,
    pub warnings: Vec<String>,
    #[serde(skip)]
    key: String,
    #[serde(skip)]
    tags: Vec<String>,
    #[serde(skip)]
    privacy: String,
    #[serde(skip)]
    ai: bool,
    #[serde(skip)]
    platform_settings: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanResult {
    pub entries: Vec<PlanEntry>,
    pub notes: Vec<String>,
    pub created: usize,
    pub assisted: usize,
    pub paused: usize,
    pub late: usize,
}

struct Channel {
    title: String,
    platform: SocialPlatform,
    platform_name: String,
    connection: String,
    account: String,
    api_status: String,
    enabled: bool,
    scopes: String,
    attributes: Value,
    route: Option<String>,
    maximum: Option<i32>,
    gap: Option<i32>,
    web: bool,
}

struct Content {
    id: String,
    source_id: Option<String>,
    source: Option<String>,
    title: String,
    caption: Option<String>,
    language: Option<String>,
    tags: Vec<String>,
    milliseconds: Option<i64>,
    width: Option<i32>,
    height: Option<i32>,
    imported: i64,
    original: String,
    ai: bool,
    reupload: bool,
    request_campaign: Option<String>,
    asset: Option<String>,
    signature: Option<VideoSignature>,
}

struct History {
    id: String,
    channel: String,
    content: String,
    at: i64,
    key: Option<String>,
    description: String,
}

struct State<'a> {
    plan: &'a Plan,
    zone: TimeZone,
    forbidden: Vec<(NaiveTime, NaiveTime)>,
    candidates: VecDeque<&'a Content>,
}

type Deficits = BTreeMap<String, BTreeMap<String, f64>>;

struct Catalog {
    channels: BTreeMap<String, Channel>,
    contents: BTreeMap<String, Content>,
    history: Vec<History>,
    settings: Value,
    media_host_ready: bool,
    vpn_down: BTreeSet<String>,
    reauthorize: BTreeSet<String>,
}

impl Catalog {
    fn read(cx: &Connection, database: &Database) -> AppResult<Self> {
        let settings = read_publish_settings(cx)?;
        let media_host_ready = crate::media_host::MediaHost::from_config(database, &settings)
            .is_ok_and(|host| host.is_some());
        let settings = field(&settings, "Values").cloned().unwrap_or_default();
        let mut query = cx.prepare("SELECT d.id,d.title,d.platform,d.connection_id,c.display_name,c.api_status,d.enabled AND d.removed_at IS NULL,COALESCE(c.scopes,''),d.attributes_json,c.route_profile_id,c.max_posts_per_day,c.min_gap_minutes,d.remote_id='web-session' FROM pub_destinations d JOIN pub_connections c ON c.id=d.connection_id")?;
        let channels = query
            .query_map([], |r| {
                let platform_name: String = r.get(2)?;
                let connection: String = r.get(3)?;
                let web = r.get::<_, bool>(12)?
                    || settings
                        .get(format!("publishing.connection_mode:{connection}"))
                        .and_then(Value::as_str)
                        == Some("web_session");
                Ok((
                    r.get(0)?,
                    Channel {
                        title: r.get(1)?,
                        platform: match platform_name.as_str() {
                            "YouTube" => SocialPlatform::YouTube,
                            "Facebook" => SocialPlatform::Facebook,
                            "Instagram" => SocialPlatform::Instagram,
                            "TikTok" => SocialPlatform::TikTok,
                            _ => SocialPlatform::Other,
                        },
                        platform_name,
                        connection,
                        account: r.get(4)?,
                        api_status: r.get(5)?,
                        enabled: r.get(6)?,
                        scopes: r.get(7)?,
                        attributes: super::json_col(r, 8)?,
                        route: r.get(9)?,
                        maximum: r.get(10)?,
                        gap: r.get(11)?,
                        web,
                    },
                ))
            })?
            .collect::<Result<_, _>>()?;
        let mut query = cx.prepare("SELECT i.id,i.source_id,s.name,i.title,i.caption,i.language,i.tags_json,i.duration_ms,i.width,i.height,i.imported_at,i.original_path,i.is_ai_generated,i.is_reupload,p.campaign_id,(SELECT stored_path FROM pub_media_assets a WHERE a.content_item_id=i.id AND a.kind='Video' ORDER BY a.id LIMIT 1),g.frame_hashes FROM pub_content_items i LEFT JOIN pub_content_sources s ON s.id=i.source_id LEFT JOIN pub_content_signatures g ON g.content_item_id=i.id LEFT JOIN pub_production_requests p ON p.id=i.request_id WHERE i.status='Ready' OR EXISTS(SELECT 1 FROM pub_publications q WHERE q.content_item_id=i.id AND q.status NOT IN ('Draft','Cancelled','Failed'))")?;
        let contents = query
            .query_map([], |r| {
                let id: String = r.get(0)?;
                let signature = r.get::<_, Option<String>>(16)?.and_then(|value| {
                    let frame_hashes = value
                        .split(',')
                        .map(|v| u64::from_str_radix(v.trim(), 16))
                        .collect::<Result<Vec<_>, _>>()
                        .ok()?;
                    Some(VideoSignature { frame_hashes })
                });
                Ok((
                    id.clone(),
                    Content {
                        id,
                        source_id: r.get(1)?,
                        source: r.get(2)?,
                        title: r.get(3)?,
                        caption: r.get(4)?,
                        language: r.get(5)?,
                        tags: super::json_col(r, 6)?,
                        milliseconds: r.get(7)?,
                        width: r.get(8)?,
                        height: r.get(9)?,
                        imported: r.get(10)?,
                        original: r.get(11)?,
                        ai: r.get(12)?,
                        reupload: r.get(13)?,
                        request_campaign: r.get(14)?,
                        asset: r.get(15)?,
                        signature,
                    },
                ))
            })?
            .collect::<Result<_, _>>()?;
        let mut query = cx.prepare("SELECT id,destination_id,content_item_id,COALESCE(published_at,scheduled_at,created_at),plan_key,description FROM pub_publications WHERE status NOT IN ('Draft','Cancelled','Failed')")?;
        let history = query
            .query_map([], |r| {
                Ok(History {
                    id: r.get(0)?,
                    channel: r.get(1)?,
                    content: r.get(2)?,
                    at: r.get(3)?,
                    key: r.get(4)?,
                    description: r.get(5)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        let open = |kind: &str| -> AppResult<BTreeSet<String>> {
            Ok(cx
                .prepare("SELECT ref_id FROM action_item WHERE kind=? AND resolved_at IS NULL")?
                .query_map([kind], |r| r.get(0))?
                .collect::<Result<_, _>>()?)
        };
        Ok(Self {
            channels,
            contents,
            history,
            settings,
            media_host_ready,
            vpn_down: open("VpnDown")?,
            reauthorize: open("ConnectionNeedsReauth")?,
        })
    }
}

impl Store {
    pub fn preview(
        &self,
        mut draft: Plan,
        days: i32,
        breaker: &CircuitBreaker,
        cancel: &Cancellation,
    ) -> AppResult<PlanResult> {
        let mut cx = self.0.open_read_only()?;
        let tx = cx.transaction()?;
        normalize(&tx, &mut draft)?;
        if draft.campaign.id.is_empty() {
            draft.campaign.id = platform::new_id()?;
        }
        let id = draft.campaign.id.clone();
        let now = now_ms();
        let mut plans = active(&tx)?;
        plans.retain(|p| p.campaign.id != id);
        plans.push(draft);
        let catalog = Catalog::read(&tx, &self.0)?;
        let (mut result, _) = calculate(&tx, &catalog, &plans, now, breaker, cancel)?;
        result
            .entries
            .retain(|e| e.campaign_id == id && e.at <= now + i64::from(days.clamp(1, 28)) * DAY);
        result.entries.truncate(200);
        Ok(result)
    }

    pub fn run(&self, breaker: &CircuitBreaker, cancel: &Cancellation) -> AppResult<PlanResult> {
        let mut cx = self.0.open()?;
        let tx = cx.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let settings = read_publish_settings(&tx)?;
        let values = field(&settings, "Values").unwrap_or(&Value::Null);
        if flag(values, "automation_paused") {
            return Ok(PlanResult {
                notes: vec!["Đăng tự động đang tạm dừng.".into()],
                ..Default::default()
            });
        }
        let now = now_ms();
        let active = active(&tx)?;
        if active.is_empty() {
            let manual_due: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM pub_publications WHERE status='Scheduled' AND job_id IS NULL AND scheduled_at<=?)", [now], |row| row.get(0))?;
            if !manual_due {
                return Ok(PlanResult::default());
            }
        }
        let mut catalog = Catalog::read(&tx, &self.0)?;
        let mut plans = Vec::new();
        let mut paused = 0;
        for plan in active {
            cancel.check()?;
            if let Some(reason) = pause_reason(&tx, &catalog, &plan, breaker)? {
                let c = &plan.campaign;
                paused += usize::from(auto_pause(&tx, &c.id, &c.name, &reason, now)?);
            } else {
                plans.push(plan);
            }
        }
        let late = resolve_late(&tx, &catalog, &plans, now, cancel)?;
        if late > 0 {
            catalog = Catalog::read(&tx, &self.0)?;
        }
        let (mut result, deficits) = calculate(&tx, &catalog, &plans, now, breaker, cancel)?;
        result.created = commit(&tx, &result.entries, &deficits, now)?;
        result.assisted = hand_off_web(&tx, &catalog, now)?;
        result.paused = paused;
        result.late = late;
        cancel.check()?;
        tx.commit()?;
        Ok(result)
    }

    pub fn decide(
        &self,
        ids: Vec<String>,
        approve: bool,
        breaker: &CircuitBreaker,
        cancel: &Cancellation,
    ) -> AppResult<Bulk> {
        let ids: BTreeSet<_> = ids.into_iter().filter(|id| !id.trim().is_empty()).collect();
        if ids.is_empty() || ids.len() > 200 {
            return Err("Chọn từ 1 đến 200 bài chờ duyệt.".into());
        }
        let mut cx = self.0.open()?;
        let tx = cx.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_ms();
        let mut catalog = Catalog::read(&tx, &self.0)?;
        let mut result = Bulk::default();
        for id in ids {
            cancel.check()?;
            match decide_one(&tx, &mut catalog, &id, approve, now, breaker) {
                Ok(None) => result.succeeded.push(id),
                Ok(Some(message)) => result.errors.push(message),
                Err(error) => return Err(error),
            }
        }
        if !result.succeeded.is_empty() {
            audit(
                &tx,
                "ui",
                if approve {
                    "publication.approve"
                } else {
                    "publication.reject"
                },
                &result.succeeded.join(","),
                "",
                now,
            )?;
        }
        tx.commit()?;
        Ok(result)
    }
}

fn active(cx: &Connection) -> AppResult<Vec<Plan>> {
    all(cx)?
        .into_iter()
        .filter(|c| c.status == "Active" && !c.suggest_only)
        .map(|c| plan_for(cx, c))
        .collect()
}

fn flag(settings: &Value, key: &str) -> bool {
    settings.get(key).is_some_and(|v| {
        v.as_bool()
            .unwrap_or_else(|| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("true")))
    })
}

fn positive_setting(settings: &Value, key: &str) -> Option<i32> {
    let value = settings.get(key)?;
    value
        .as_str()
        .and_then(|v| v.parse().ok())
        .or_else(|| value.as_i64().and_then(|v| v.try_into().ok()))
        .filter(|v| *v > 0)
}

fn post_count(cx: &Connection, id: &str) -> AppResult<i64> {
    Ok(cx.query_row(
        "SELECT count(*) FROM pub_publications WHERE campaign_id=? AND status<>'Draft'",
        [id],
        |r| r.get(0),
    )?)
}

fn pause_reason(
    cx: &Connection,
    catalog: &Catalog,
    plan: &Plan,
    breaker: &CircuitBreaker,
) -> AppResult<Option<String>> {
    let c = &plan.campaign;
    if let Some(budget) = c.post_budget
        && post_count(cx, &c.id)? >= i64::from(budget)
    {
        return Ok(Some(format!(
            "Đã dùng hết ngân sách {budget} bài của chiến dịch."
        )));
    }
    for channel in plan
        .rules
        .iter()
        .flat_map(|r| r.destination_ids.iter())
        .filter_map(|id| catalog.channels.get(id))
    {
        if !channel.web && matches!(channel.api_status.as_str(), "NeedsReauth" | "Revoked") {
            return Ok(Some(format!(
                "Tài khoản {} mất quyền API. Cần kết nối lại.",
                channel.account
            )));
        }
        if catalog.vpn_down.contains(&channel.connection) {
            return Ok(Some(format!(
                "Tuyến mạng/VPN của tài khoản {} không đạt.",
                channel.account
            )));
        }
        let circuit = breaker.peek(&channel.platform_name, &channel.connection);
        if !circuit.allowed && circuit.state == crate::resilience::CircuitState::Open {
            return Ok(Some(format!(
                "Tài khoản {} đang ngắt mạch do lỗi liên tiếp.",
                channel.account
            )));
        }
    }
    let mut query = cx.prepare("SELECT status FROM pub_publications WHERE campaign_id=?1 AND updated_at>?2 AND status IN ('Published','Failed','NeedsAction','Unknown') ORDER BY updated_at DESC,id DESC LIMIT ?3")?;
    let outcomes = query
        .query_map(
            params![c.id, c.status_changed_at, c.max_consecutive_failures],
            |r| r.get::<_, String>(0),
        )?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(
        (outcomes.len() as i64 >= i64::from(c.max_consecutive_failures.max(1))
            && outcomes.iter().all(|v| v != "Published"))
        .then(|| {
            format!(
                "{} bài liên tiếp không đăng được.",
                c.max_consecutive_failures
            )
        }),
    )
}

fn slots(
    zone: &mut TimeZone,
    policy: &Policy,
    target: &str,
    start: i64,
    horizon: u64,
) -> AppResult<BTreeSet<i64>> {
    let first = zone.local(start)?.date();
    let rules = policy
        .slots
        .iter()
        .filter(|slot| slot.destination_id.as_deref().is_none_or(|id| id == target))
        .map(|slot| Ok((slot.day as u32, wall_clock(&slot.time)?)))
        .collect::<AppResult<Vec<_>>>()?;
    let mut result = BTreeSet::new();
    for offset in 0..=horizon {
        let day = first
            .checked_add_days(Days::new(offset))
            .ok_or("Ngày lịch đăng vượt giới hạn.")?;
        for (_, time) in rules
            .iter()
            .filter(|(weekday, _)| *weekday == day.weekday().num_days_from_sunday())
        {
            if let Some(at) = zone.utc(day.and_time(*time))?
                && at >= start
            {
                result.insert(at);
            }
        }
    }
    Ok(result)
}

fn forbidden(policy: &Policy) -> AppResult<Vec<(NaiveTime, NaiveTime)>> {
    policy
        .forbidden
        .iter()
        .map(|w| Ok((wall_clock(&w.start)?, wall_clock(&w.end)?)))
        .collect()
}

fn can_place(
    zone: &mut TimeZone,
    policy: &Policy,
    forbidden: &[(NaiveTime, NaiveTime)],
    occupied: &[i64],
    at: i64,
) -> AppResult<bool> {
    let local = zone.local(at)?;
    let time = local.time();
    if forbidden.iter().any(|&(start, end)| {
        if start <= end {
            time >= start && time < end
        } else {
            time >= start || time < end
        }
    }) {
        return Ok(false);
    }
    let mut count = 0;
    for &other in occupied {
        let distance = at.abs_diff(other);
        if distance < (i64::from(policy.min_gap_minutes.max(0)) * MINUTE) as u64 {
            return Ok(false);
        }
        if distance < (2 * DAY) as u64 && zone.local(other)?.date() == local.date() {
            count += 1;
        }
    }
    Ok(count < policy.max_per_day)
}

fn jitter(key: &str, minutes: i32) -> i64 {
    if minutes <= 0 {
        return 0;
    }
    let minutes = minutes.min(120);
    let hash = key.bytes().fold(2_166_136_261_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(16_777_619)
    });
    (i64::from(hash % ((2 * minutes + 1) as u32)) - i64::from(minutes)) * MINUTE
}

fn signature_near(a: &Content, b: &Content) -> bool {
    a.signature
        .as_ref()
        .zip(b.signature.as_ref())
        .is_some_and(|(a, b)| VideoSignature::similarity(a, b, 1) >= 0.9)
}

fn matches_rule(plan: &Plan, item: &Content, target: &str) -> bool {
    plan.rules.iter().any(|rule| {
        rule.destination_ids.iter().any(|id| id == target)
            && rule
                .source_id
                .as_ref()
                .is_none_or(|id| item.source_id.as_ref() == Some(id))
            && rule.language.as_ref().is_none_or(|lang| {
                item.language
                    .as_ref()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case(lang.trim()))
            })
            && (rule.tags.is_empty()
                || rule.tags.iter().any(|tag| {
                    item.tags
                        .iter()
                        .any(|v| v.to_lowercase() == tag.to_lowercase())
                }))
            && rule.min_duration_sec.is_none_or(|v| {
                item.milliseconds
                    .is_some_and(|ms| ms >= i64::from(v) * 1000)
            })
            && rule.max_duration_sec.is_none_or(|v| {
                item.milliseconds
                    .is_some_and(|ms| ms <= i64::from(v) * 1000)
            })
            && (rule.aspect == "Any"
                || item
                    .width
                    .zip(item.height)
                    .filter(|&(w, h)| w > 0 && h > 0)
                    .is_some_and(|(w, h)| {
                        let ratio = f64::from(w) / f64::from(h);
                        rule.aspect
                            == if ratio > 1.05 {
                                "Landscape"
                            } else if ratio < 0.95 {
                                "Portrait"
                            } else {
                                "Square"
                            }
                    }))
    })
}

fn fill<'a>(
    catalog: &'a Catalog,
    ready: &BTreeSet<String>,
    plan: &Plan,
    target: &str,
    history: &[&History],
    now: i64,
) -> VecDeque<&'a Content> {
    let c = &plan.campaign;
    let recent: Vec<_> = history
        .iter()
        .filter(|h| {
            now.saturating_sub(h.at)
                < i64::from(if c.evergreen {
                    c.evergreen_min_days
                } else {
                    36_500
                }) * DAY
        })
        .collect();
    let mut ranked = Vec::new();
    for item in catalog
        .contents
        .values()
        .filter(|item| ready.contains(&item.id) && matches_rule(plan, item, target))
    {
        let expiry = c
            .content_max_age_days
            .map(|days| item.imported.saturating_add(i64::from(days) * DAY));
        if expiry.is_some_and(|at| at <= now)
            || recent.iter().any(|h| {
                h.content == item.id
                    || catalog
                        .contents
                        .get(&h.content)
                        .is_some_and(|old| signature_near(item, old))
            })
        {
            continue;
        }
        let priority = if item.request_campaign.as_ref() == Some(&c.id) {
            3.0
        } else {
            0.0
        };
        let freshness =
            0.5_f64.powf(now.saturating_sub(item.imported).max(0) as f64 / (7 * DAY) as f64);
        let urgency = expiry.map_or(0.0, |at| {
            (1.0 - (at - now) as f64 / (2 * DAY) as f64).clamp(0.0, 1.0)
        });
        ranked.push((priority + freshness + urgency, item));
    }
    ranked.sort_by(|(a, x), (b, y)| b.total_cmp(a).then_with(|| x.id.cmp(&y.id)));
    let mut selected: VecDeque<&Content> = VecDeque::new();
    for (_, item) in ranked {
        if selected.iter().all(|other| !signature_near(item, other)) {
            selected.push_back(item);
        }
        if selected.len() == 500 {
            break;
        }
    }
    selected
}

fn select_share(
    deficits: &mut BTreeMap<String, f64>,
    states: &[State<'_>],
    eligible: &[(usize, String, i64)],
) -> usize {
    if eligible.len() == 1 {
        return 0;
    }
    let contenders: BTreeSet<_> = eligible
        .iter()
        .map(|(i, _, _)| states[*i].plan.campaign.id.as_str())
        .collect();
    deficits.retain(|id, _| contenders.contains(id.as_str()));
    for id in contenders {
        deficits.entry(id.into()).or_insert(0.0);
    }
    if deficits.values().all(|v| *v < 1.0 - EPSILON) {
        let factor = eligible
            .iter()
            .map(|(i, _, _)| {
                let c = &states[*i].plan.campaign;
                (1.0 - deficits[&c.id]) / c.weight
            })
            .fold(f64::INFINITY, f64::min);
        for (i, _, _) in eligible {
            let c = &states[*i].plan.campaign;
            *deficits.get_mut(&c.id).expect("campaign deficit") += factor * c.weight;
        }
    }
    let maximum = deficits.values().copied().fold(f64::NEG_INFINITY, f64::max);
    let (index, (chosen, _, _)) = eligible
        .iter()
        .enumerate()
        .filter(|(_, (i, _, _))| maximum - deficits[&states[*i].plan.campaign.id] <= EPSILON)
        .min_by_key(|(_, (i, _, _))| {
            let state = &states[*i];
            let c = &state.plan.campaign;
            let expiration = c
                .content_max_age_days
                .zip(state.candidates.front())
                .map_or(i64::MAX, |(days, item)| {
                    item.imported.saturating_add(i64::from(days) * DAY)
                });
            (expiration, c.id.as_str())
        })
        .expect("campaign contenders");
    *deficits
        .get_mut(&states[*chosen].plan.campaign.id)
        .expect("chosen campaign deficit") -= 1.0;
    index
}

fn calculate(
    cx: &Connection,
    catalog: &Catalog,
    plans: &[Plan],
    now: i64,
    breaker: &CircuitBreaker,
    cancel: &Cancellation,
) -> AppResult<(PlanResult, Deficits)> {
    let mut result = PlanResult::default();
    if plans.is_empty() {
        return Ok((result, Deficits::new()));
    }
    let mut deficits = Deficits::new();
    let mut query =
        cx.prepare("SELECT destination_id,campaign_id,deficit FROM pub_campaign_fair_share")?;
    for row in query.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, f64>(2)?,
        ))
    })? {
        let (dest, campaign, deficit) = row?;
        if deficit.is_finite() {
            deficits.entry(dest).or_default().insert(campaign, deficit);
        }
    }
    let mut grouped = BTreeMap::<&str, Vec<&Plan>>::new();
    let mut budget = BTreeMap::new();
    for plan in plans {
        let c = &plan.campaign;
        budget.insert(
            &c.id,
            if let Some(limit) = c.post_budget {
                i64::from(limit) - post_count(cx, &c.id)?
            } else {
                i64::MAX
            },
        );
        if plan.rules.is_empty() || plan.policy.slots.is_empty() {
            result.notes.push(format!(
                "{} cần quy tắc và khung giờ trước khi lập lịch.",
                c.name
            ));
        }
        let targets: BTreeSet<_> = plan
            .rules
            .iter()
            .flat_map(|r| r.destination_ids.iter().map(String::as_str))
            .collect();
        for target in targets {
            grouped.entry(target).or_default().push(plan);
        }
    }
    let ready = cx
        .prepare("SELECT id FROM pub_content_items WHERE status='Ready'")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<BTreeSet<String>, _>>()?;
    let mut modified = Deficits::new();
    for (target, group) in grouped {
        cancel.check()?;
        let Some(channel) = catalog.channels.get(target) else {
            continue;
        };
        if let Some(reason) = channel_block(channel, catalog.media_host_ready) {
            result.notes.push(format!("{}: {reason}", channel.title));
            continue;
        }
        let history: Vec<_> = catalog
            .history
            .iter()
            .filter(|h| h.channel == target)
            .collect();
        let mut occupied: Vec<_> = history.iter().map(|h| h.at).collect();
        let mut keys: BTreeSet<_> = history.iter().filter_map(|h| h.key.clone()).collect();
        // Bài đã hủy hoặc lỗi vẫn giữ khóa slot trong dữ liệu WPF.
        let mut query = cx.prepare(
            "SELECT plan_key FROM pub_publications WHERE destination_id=? AND plan_key IS NOT NULL",
        )?;
        keys.extend(
            query
                .query_map([target], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?,
        );
        let mut states = Vec::new();
        let mut events = BTreeMap::<i64, Vec<usize>>::new();
        for plan in group {
            let c = &plan.campaign;
            if !(c.weight > 0.0 && c.weight.is_finite()) {
                continue;
            }
            let candidates = fill(catalog, &ready, plan, target, &history, now);
            if candidates.is_empty() {
                result.notes.push(format!(
                    "{} → {}: hết nội dung phù hợp chưa đăng.",
                    c.name, channel.title
                ));
                continue;
            }
            let mut zone = TimeZone::open(&c.time_zone_id).or_else(|_| TimeZone::open("UTC"))?;
            let events_for = slots(
                &mut zone,
                &plan.policy,
                target,
                now,
                plan.policy.horizon_days.clamp(1, 28) as u64,
            )?;
            for at in events_for {
                events.entry(at).or_default().push(states.len());
            }
            states.push(State {
                plan,
                zone,
                forbidden: forbidden(&plan.policy)?,
                candidates,
            });
        }
        let mut fair = deficits.remove(target).unwrap_or_default();
        let mut used: Vec<&Content> = Vec::new();
        for (slot, mut indexes) in events {
            cancel.check()?;
            indexes.sort_by_key(|&i| states[i].plan.campaign.id.as_str());
            let stamp = DateTime::<Utc>::from_timestamp_millis(slot)
                .ok_or("Giờ đăng vượt giới hạn.")?
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string();
            while !indexes.is_empty() {
                let mut eligible = Vec::new();
                for &i in &indexes {
                    let state = &mut states[i];
                    let c = &state.plan.campaign;
                    if state.candidates.is_empty() || budget[&c.id] <= 0 {
                        continue;
                    }
                    let key = format!("{}:{target}:{stamp}", c.id);
                    if keys.contains(&key) {
                        continue;
                    }
                    let at = slot + jitter(&key, state.plan.policy.jitter_minutes);
                    if at > now
                        && can_place(
                            &mut state.zone,
                            &state.plan.policy,
                            &state.forbidden,
                            &occupied,
                            at,
                        )?
                    {
                        eligible.push((i, key, at));
                    }
                }
                if eligible.is_empty() {
                    break;
                }
                let (i, key, at) =
                    eligible.swap_remove(select_share(&mut fair, &states, &eligible));
                indexes.retain(|candidate| *candidate != i);
                let state = &mut states[i];
                while let Some(item) = state.candidates.pop_front() {
                    if used
                        .iter()
                        .any(|v| v.id == item.id || signature_near(item, v))
                    {
                        continue;
                    }
                    let mut entry = entry_for(state, item, target, channel, &key, at)?;
                    if let Some(reason) = media_block(item, channel, &entry) {
                        result
                            .notes
                            .push(format!("{} → {}: {reason}", item.title, channel.title));
                        continue;
                    }
                    entry.outcome = if state.plan.campaign.suggest_only {
                        "Suggested"
                    } else if state.plan.campaign.automation == "ManualApproval" {
                        "AwaitingApproval"
                    } else {
                        "Scheduled"
                    }
                    .into();
                    result.entries.push(entry);
                    occupied.push(at);
                    keys.insert(key);
                    used.push(item);
                    *budget
                        .get_mut(&state.plan.campaign.id)
                        .expect("campaign budget") -= 1;
                    break;
                }
            }
        }
        modified.insert(target.to_owned(), fair);
    }
    result
        .entries
        .sort_by(|a, b| (a.at, &a.destination, &a.id).cmp(&(b.at, &b.destination, &b.id)));
    assess(&mut result.entries, catalog, breaker);
    let mut unique = BTreeSet::new();
    result.notes.retain(|note| unique.insert(note.clone()));
    Ok((result, modified))
}

fn utf16_take(value: &str, limit: usize) -> String {
    let mut length = 0;
    value
        .chars()
        .take_while(|ch| {
            length += ch.len_utf16();
            length <= limit
        })
        .collect()
}

fn entry_for(
    state: &mut State<'_>,
    item: &Content,
    target: &str,
    channel: &Channel,
    key: &str,
    at: i64,
) -> AppResult<PlanEntry> {
    let c = &state.plan.campaign;
    let tags = item.tags.join(", ");
    let hashtags = item
        .tags
        .iter()
        .filter_map(|tag| {
            let plain: String = tag.chars().filter(|ch| ch.is_alphanumeric()).collect();
            (!plain.is_empty()).then(|| format!("#{plain}"))
        })
        .collect::<Vec<_>>()
        .join(" ");
    let render = |template: &str| {
        let mut value = template.to_owned();
        for (token, replace) in [
            ("{title}", item.title.as_str()),
            ("{caption}", item.caption.as_deref().unwrap_or_default()),
            ("{tags}", tags.as_str()),
            ("{hashtags}", hashtags.as_str()),
            ("{source}", item.source.as_deref().unwrap_or_default()),
            ("{language}", item.language.as_deref().unwrap_or_default()),
        ] {
            value = value.replace(token, replace);
        }
        value.trim().to_owned()
    };
    let title = render(&c.title_template);
    let title = utf16_take(
        if title.is_empty() {
            &item.title
        } else {
            &title
        },
        100,
    )
    .trim_end()
    .to_owned();
    let platform_settings = if channel.platform == SocialPlatform::TikTok {
        Some(tiktok_settings(c.platform_settings_json.as_deref())?.to_string())
    } else {
        None
    };
    Ok(PlanEntry {
        id: platform::new_id()?,
        campaign_id: c.id.clone(),
        destination_id: target.into(),
        destination: channel.title.clone(),
        content_id: item.id.clone(),
        title,
        description: utf16_take(&render(&c.description_template), 5000),
        at,
        local: state.zone.local(at)?.format("%d/%m %H:%M").to_string(),
        outcome: String::new(),
        warnings: Vec::new(),
        key: key.into(),
        tags: item.tags.clone(),
        privacy: if channel.platform == SocialPlatform::Instagram {
            "Public".into()
        } else {
            c.privacy.clone()
        },
        ai: item.ai,
        platform_settings,
    })
}

fn has_scope(channel: &Channel, expected: &str) -> bool {
    channel
        .scopes
        .split(|ch: char| ch.is_whitespace() || ch == ',')
        .any(|scope| scope == expected)
}

fn channel_block(channel: &Channel, media_host_ready: bool) -> Option<&'static str> {
    if !channel.enabled {
        return Some("Kênh đã tắt hoặc không còn khả dụng.");
    }
    if channel.web && channel.platform.supports_web_session() {
        return None;
    }
    if channel.api_status != "Connected" {
        return Some("Tài khoản chưa kết nối API.");
    }
    if channel
        .attributes
        .get("canPublish")
        .is_some_and(|v| v.as_bool() == Some(false) || v.as_str() == Some("false"))
    {
        return Some("Tài khoản thiếu quyền tạo nội dung trên kênh.");
    }
    let granted = match channel.platform {
        SocialPlatform::YouTube => {
            has_scope(channel, "https://www.googleapis.com/auth/youtube.upload")
        }
        SocialPlatform::Facebook => [
            "pages_read_engagement",
            "pages_show_list",
            "pages_manage_posts",
        ]
        .iter()
        .all(|scope| has_scope(channel, scope)),
        SocialPlatform::Instagram if !media_host_ready => return Some(crate::media_host::MISSING),
        SocialPlatform::Instagram => [
            "pages_read_engagement",
            "instagram_basic",
            "instagram_content_publish",
        ]
        .iter()
        .all(|scope| has_scope(channel, scope)),
        SocialPlatform::TikTok => {
            has_scope(channel, "video.upload") || has_scope(channel, "video.publish")
        }
        SocialPlatform::Other => return Some("Nền tảng chưa có connector."),
    };
    (!granted).then_some("Tài khoản chưa cấp quyền upload video.")
}

fn media_block(item: &Content, channel: &Channel, entry: &PlanEntry) -> Option<&'static str> {
    let Some(path) = item.asset.as_deref().map(Path::new) else {
        return Some("Thiếu video trong kho media.");
    };
    let Some(size) = path
        .metadata()
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
    else {
        return Some("Không tìm thấy file video trong kho media.");
    };
    if size == 0 {
        return Some("File video rỗng.");
    }
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let length = item.milliseconds.unwrap_or_default();
    let caption = format!("{}\n{}", entry.title, entry.description);
    match channel.platform {
        SocialPlatform::YouTube => {
            if ![
                "mp4", "mov", "avi", "wmv", "mpeg", "mpg", "flv", "webm", "3gp", "mkv", "m4v",
                "mts", "ts",
            ]
            .contains(&ext.as_str())
            {
                return Some("Định dạng video không được YouTube hỗ trợ.");
            }
            if size > 256 * 1024 * 1024 * 1024 || length > 12 * 60 * MINUTE {
                return Some("Video vượt giới hạn 256 GB hoặc 12 giờ của YouTube.");
            }
            if length > 15 * MINUTE
                && channel
                    .attributes
                    .get("longUploadsStatus")
                    .and_then(Value::as_str)
                    .is_some_and(|v| v == "disallowed")
            {
                return Some("Kênh chưa được tải video dài hơn 15 phút.");
            }
            if entry.title.trim().is_empty()
                || entry.title.contains(['<', '>'])
                || entry.description.contains(['<', '>'])
                || entry.description.len() > 5000
            {
                return Some("Tiêu đề hoặc mô tả YouTube không hợp lệ.");
            }
            let tag_units = entry
                .tags
                .iter()
                .map(|tag| tag.encode_utf16().count() + usize::from(tag.contains(' ')) * 2)
                .sum::<usize>()
                + entry.tags.len().saturating_sub(1);
            if tag_units > 500
                || entry
                    .tags
                    .iter()
                    .any(|tag| tag.trim().is_empty() || tag.contains([',', '<', '>']))
            {
                return Some("Nhãn YouTube không hợp lệ hoặc dài quá 500 ký tự.");
            }
        }
        SocialPlatform::Facebook => {
            if !["mov", "mp4"].contains(&ext.as_str()) {
                return Some("Facebook Reels nhận MP4 hoặc MOV.");
            }
            if item
                .milliseconds
                .is_some_and(|ms| !(3_000..=90_000).contains(&ms))
            {
                return Some("Facebook Reels cần video dài từ 3 đến 90 giây.");
            }
            if entry.privacy == "Unlisted" {
                return Some("Facebook Page chỉ có Công khai hoặc Riêng tư.");
            }
        }
        SocialPlatform::Instagram => {
            if !["mov", "mp4"].contains(&ext.as_str())
                || size > 300 * 1024 * 1024
                || item
                    .milliseconds
                    .is_some_and(|ms| !(3000..=15 * MINUTE).contains(&ms))
            {
                return Some(
                    "Video vượt giới hạn định dạng, dung lượng hoặc thời lượng của Instagram.",
                );
            }
            if caption.encode_utf16().count() > 2200
                || caption
                    .split_whitespace()
                    .filter(|token| token.starts_with('#'))
                    .count()
                    > 30
            {
                return Some("Caption Instagram dài quá 2200 ký tự hoặc có hơn 30 hashtag.");
            }
        }
        SocialPlatform::TikTok => {
            if !["mp4", "mov", "webm"].contains(&ext.as_str()) || size > 4 * 1024 * 1024 * 1024 {
                return Some("TikTok nhận MP4, MOV hoặc WebM tối đa 4 GB.");
            }
            if caption.encode_utf16().count() > 2200 {
                return Some("Caption TikTok tối đa 2200 ký tự.");
            }
        }
        SocialPlatform::Other => return Some("Nền tảng chưa hỗ trợ video."),
    }
    None
}

fn tiktok_settings(raw: Option<&str>) -> AppResult<Value> {
    let Some(raw) = raw.filter(|value| !value.trim().is_empty()) else {
        return Ok(json!({"tikTok":{"mode":"Inbox"}}));
    };
    let value: Value = serde_json::from_str(raw)?;
    let Some(settings) = field(&value, "TikTok")
        .filter(|p| field(p, "Mode").and_then(Value::as_str) == Some("DirectPost"))
    else {
        return Ok(json!({"tikTok":{"mode":"Inbox"}}));
    };
    let disclose = field(settings, "DiscloseContent")
        .and_then(Value::as_bool)
        .unwrap_or_default();
    let boolean = |name| {
        field(settings, name)
            .and_then(Value::as_bool)
            .unwrap_or_default()
    };
    let privacy = field(settings, "PrivacyLevel")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty());
    Ok(
        json!({"tikTok":{"mode":"DirectPost","privacyLevel":privacy,"allowComment":boolean("AllowComment"),"allowDuet":boolean("AllowDuet"),"allowStitch":boolean("AllowStitch"),"discloseContent":disclose,"yourBrand":disclose&&boolean("YourBrand"),"brandedContent":disclose&&boolean("BrandedContent"),"userConsented":boolean("UserConsented")}}),
    )
}

fn tiktok_issues(entry: &PlanEntry, channel: &Channel, settings: &Value) -> Vec<String> {
    if channel.web || channel.platform != SocialPlatform::TikTok {
        return Vec::new();
    }
    let Ok(value) = tiktok_settings(entry.platform_settings.as_deref()) else {
        return vec!["Dữ liệu form TikTok không hợp lệ.".into()];
    };
    let value = &value["tikTok"];
    let mode = value["mode"].as_str().unwrap_or("Inbox");
    if mode == "Inbox" {
        return if has_scope(channel, "video.upload") {
            Vec::new()
        } else {
            vec!["Cần quyền video.upload để gửi video vào hộp thư TikTok.".into()]
        };
    }
    let mut issues = Vec::new();
    let privacy = value["privacyLevel"].as_str().unwrap_or_default();
    let branded = value["brandedContent"].as_bool() == Some(true);
    if !has_scope(channel, "video.publish") {
        issues.push("Cần quyền video.publish để đăng trực tiếp TikTok.".into());
    }
    if ![
        "PUBLIC_TO_EVERYONE",
        "MUTUAL_FOLLOW_FRIENDS",
        "FOLLOWER_OF_CREATOR",
        "SELF_ONLY",
    ]
    .contains(&privacy)
    {
        issues.push("Chọn quyền riêng tư TikTok hợp lệ.".into());
    }
    if !flag(settings, "tiktok_direct_post_audited") && privacy != "SELF_ONLY" {
        issues.push("App TikTok chưa qua audit. Chỉ được chọn SELF_ONLY.".into());
    }
    if value["discloseContent"].as_bool() == Some(true)
        && !branded
        && value["yourBrand"].as_bool() != Some(true)
    {
        issues.push("Chọn loại nội dung thương mại trong form TikTok.".into());
    }
    if branded && privacy == "SELF_ONLY" {
        issues.push("Nội dung có thương hiệu cần quyền riêng tư khác SELF_ONLY.".into());
    }
    if value["userConsented"].as_bool() != Some(true) {
        issues.push("Cần xác nhận điều khoản âm nhạc và nội dung trong form TikTok.".into());
    }
    issues
}

fn local_day(at: i64) -> Option<chrono::NaiveDate> {
    DateTime::<Utc>::from_timestamp_millis(at).map(|value| value.with_timezone(&Local).date_naive())
}

fn rates_block(
    entry: &PlanEntry,
    channel: &Channel,
    catalog: &Catalog,
    earlier: &[&PlanEntry],
) -> Vec<String> {
    let limits = platform_limits::defaults(channel.platform);
    let max = channel
        .maximum
        .or_else(|| positive_setting(&catalog.settings, "publish_max_per_day"))
        .unwrap_or(i32::MAX)
        .min(limits.max_posts_per_day);
    let gap = i64::from(
        channel
            .gap
            .or_else(|| positive_setting(&catalog.settings, "publish_min_gap_minutes"))
            .unwrap_or_default(),
    )
    .max(limits.min_gap.as_secs() as i64 / 60)
        * MINUTE;
    let dates = catalog
        .history
        .iter()
        .filter(|h| h.channel == entry.destination_id && h.id != entry.id)
        .map(|h| h.at)
        .chain(
            earlier
                .iter()
                .filter(|e| e.destination_id == entry.destination_id)
                .map(|e| e.at),
        )
        .collect::<Vec<_>>();
    let day = local_day(entry.at);
    let mut notes = Vec::new();
    if dates
        .iter()
        .filter(|&&at| at.abs_diff(entry.at) < (2 * DAY) as u64 && local_day(at) == day)
        .count()
        >= max as usize
    {
        notes.push(format!("Vượt giới hạn {max} bài/ngày của kênh."));
    }
    if dates.iter().any(|&at| at.abs_diff(entry.at) < gap as u64) {
        notes.push(format!(
            "Cần cách bài khác của kênh ít nhất {} phút.",
            gap / MINUTE
        ));
    }
    notes
}

fn risk_block(
    entry: &PlanEntry,
    catalog: &Catalog,
    earlier: &[&PlanEntry],
    breaker: &CircuitBreaker,
) -> Vec<String> {
    let Some(channel) = catalog.channels.get(&entry.destination_id) else {
        return vec!["Không tìm thấy kênh đích.".into()];
    };
    let circuit = breaker.peek(&channel.platform_name, &channel.connection);
    let mut notes = rates_block(entry, channel, catalog, earlier);
    if !circuit.allowed && circuit.state == crate::resilience::CircuitState::Open {
        notes.push("Tài khoản đang ngắt mạch do lỗi liên tiếp.".into());
    }
    if !channel.web && catalog.reauthorize.contains(&channel.connection) {
        notes.push("Tài khoản có lỗi quyền chưa xử lý.".into());
    }
    notes
}

fn shingles(text: &str) -> BTreeSet<String> {
    let text = platform::decompose_text(text)
        .unwrap_or_else(|_| text.into())
        .to_lowercase()
        .replace('đ', "d");
    let normalized: String = text
        .chars()
        .filter(|ch| !matches!(*ch, '\u{0300}'..='\u{036f}'))
        .map(|ch| if ch.is_alphanumeric() { ch } else { ' ' })
        .collect();
    let words: Vec<_> = normalized.split_whitespace().collect();
    if words.is_empty() {
        return BTreeSet::new();
    }
    words
        .windows(words.len().min(3))
        .map(|word| word.join(" "))
        .collect()
}

fn assess(entries: &mut [PlanEntry], catalog: &Catalog, breaker: &CircuitBreaker) {
    let duplicates = catalog
        .history
        .iter()
        .map(|h| (&h.channel, &h.content, h.at, h.description.as_str()))
        .chain(entries.iter().map(|p| {
            (
                &p.destination_id,
                &p.content_id,
                p.at,
                p.description.as_str(),
            )
        }))
        .map(|(channel, content, at, description)| {
            (channel.clone(), content.clone(), at, shingles(description))
        })
        .collect::<Vec<_>>();
    for index in 0..entries.len() {
        let (before, after) = entries.split_at_mut(index);
        let entry = &mut after[0];
        let earlier: Vec<_> = before.iter().filter(|e| e.outcome != "Blocked").collect();
        let block = risk_block(entry, catalog, &earlier, breaker);
        if !block.is_empty() {
            entry.outcome = "Blocked".into();
            entry.warnings = block;
            continue;
        }
        let channel = &catalog.channels[&entry.destination_id];
        let item = &catalog.contents[&entry.content_id];
        let mut warnings = tiktok_issues(entry, channel, &catalog.settings);
        if channel.platform == SocialPlatform::TikTok
            && !channel.web
            && !flag(&catalog.settings, "tiktok_direct_post_audited")
            && entry
                .platform_settings
                .as_deref()
                .is_some_and(|v| v.contains("DirectPost"))
        {
            warnings.push("TikTok Direct Post chưa qua audit và chỉ hỗ trợ SELF_ONLY.".into());
        }
        if item.reupload {
            warnings.push("Video từ nguồn đăng lại. Cần xác nhận quyền sử dụng.".into());
        }
        if let Some(route) = &channel.route {
            let shared = catalog
                .channels
                .values()
                .filter(|other| {
                    other.route.as_ref() == Some(route) && other.platform == channel.platform
                })
                .map(|other| other.connection.as_str())
                .collect::<BTreeSet<_>>()
                .len();
            if shared > 3 {
                warnings.push(format!(
                    "Tuyến mạng dùng chung cho {shared} tài khoản cùng nền tảng."
                ));
            }
        }
        let own = shingles(&entry.description);
        let mut videos = BTreeSet::new();
        let mut captions = BTreeSet::new();
        for (dest, content, at, caption) in &duplicates {
            if dest == &entry.destination_id
                || at.abs_diff(entry.at) > (3 * DAY) as u64
                || catalog
                    .channels
                    .get(dest)
                    .is_none_or(|other| other.platform != channel.platform)
            {
                continue;
            }
            if content == &item.id
                || catalog
                    .contents
                    .get(content)
                    .is_some_and(|other| signature_near(item, other))
            {
                videos.insert(dest);
            }
            let intersection = own.intersection(caption).count();
            let union = own.len() + caption.len() - intersection;
            if union > 0 && 5 * intersection >= 4 * union {
                captions.insert(dest);
            }
        }
        if !videos.is_empty() {
            warnings.push(format!(
                "Video trùng hoặc gần trùng với {} kênh khác trong 72 giờ.",
                videos.len()
            ));
        }
        if !captions.is_empty() {
            warnings.push(format!(
                "Mô tả gần trùng với {} kênh khác trong 72 giờ.",
                captions.len()
            ));
        }
        if let Some(qa) = qa_errors(&item.original) {
            warnings.push(format!("Kiểm tra thành phẩm báo lỗi: {qa}"));
        }
        if !warnings.is_empty() && entry.outcome == "Scheduled" {
            entry.outcome = "AwaitingApproval".into();
        }
        entry.warnings = warnings;
    }
}

fn qa_errors(video: &str) -> Option<String> {
    let video = Path::new(video);
    let size = video.metadata().ok()?.len();
    let path = video.with_extension("qa.json");
    if path.metadata().ok()?.len() > 1024 * 1024 {
        return None;
    }
    let report: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    if report["size"].as_u64() != Some(size) {
        return None;
    }
    let errors = report["items"]
        .as_array()?
        .iter()
        .filter(|item| item["level"].as_str() == Some("Lỗi"))
        .filter_map(|item| item["message"].as_str())
        .take(3)
        .collect::<Vec<_>>()
        .join(" | ");
    (!errors.is_empty()).then_some(errors)
}

fn commit(
    cx: &Connection,
    entries: &[PlanEntry],
    deficits: &Deficits,
    now: i64,
) -> AppResult<usize> {
    let mut created = 0;
    for entry in entries {
        if entry.outcome == "Blocked" {
            raise(
                cx,
                "CampaignPlanBlocked",
                &entry.campaign_id,
                "Chiến dịch có bài không được xếp lịch",
                &entry.warnings.join(" | "),
                now,
            )?;
            continue;
        }
        if !matches!(entry.outcome.as_str(), "Scheduled" | "AwaitingApproval") {
            continue;
        }
        let changed=cx.execute("INSERT INTO pub_publications(id,content_item_id,destination_id,title,description,tags_json,privacy,contains_synthetic_media,scheduled_at,status,idempotency_key,campaign_id,plan_key,platform_settings_json,origin,origin_ref,created_at,updated_at,dispatch_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,'campaign',?12,?15,?15,CASE WHEN ?10='Scheduled' THEN ?9 ELSE NULL END) ON CONFLICT(plan_key) WHERE plan_key IS NOT NULL DO NOTHING",
            params![entry.id,entry.content_id,entry.destination_id,entry.title,entry.description,serde_json::to_string(&entry.tags)?,entry.privacy,entry.ai,entry.at,entry.outcome,
                format!("{}:{}:{}",entry.destination_id,entry.content_id,entry.id),entry.campaign_id,entry.key,entry.platform_settings,now])?;
        created += changed;
        if changed == 1 && entry.outcome == "AwaitingApproval" {
            let detail = if entry.warnings.is_empty() {
                "Chiến dịch yêu cầu duyệt từng bài.".into()
            } else {
                entry.warnings.join(" | ")
            };
            raise(
                cx,
                "PublishAwaitingApproval",
                &entry.id,
                &format!(
                    "Duyệt {} → {} ({})",
                    entry.title, entry.destination, entry.local
                ),
                &detail,
                now,
            )?;
        }
    }
    for (target, values) in deficits {
        cx.execute(
            "DELETE FROM pub_campaign_fair_share WHERE destination_id=?",
            [target],
        )?;
        for (id, deficit) in values {
            cx.execute("INSERT INTO pub_campaign_fair_share(destination_id,campaign_id,deficit,updated_at) VALUES(?,?,?,?)",params![target,id,deficit,now])?;
        }
    }
    if created > 0 {
        audit(
            cx,
            "planner",
            "campaign.plan",
            "*",
            &format!("created={created}"),
            now,
        )?;
    }
    Ok(created)
}

fn resolve_late(
    cx: &Connection,
    catalog: &Catalog,
    plans: &[Plan],
    now: i64,
    cancel: &Cancellation,
) -> AppResult<usize> {
    if plans.is_empty() {
        return Ok(0);
    }
    let by_id: BTreeMap<_, _> = plans.iter().map(|p| (p.campaign.id.as_str(), p)).collect();
    let mut query=cx.prepare("SELECT id,campaign_id,destination_id,scheduled_at FROM pub_publications WHERE campaign_id IS NOT NULL AND status='Scheduled' AND job_id IS NULL AND late_resolved=0 AND use_native_schedule=0 AND upload_session_uri IS NULL AND remote_id IS NULL AND final_chunk_sent_at IS NULL AND scheduled_at<? ORDER BY scheduled_at,id")?;
    let mut grouped = BTreeMap::<(String, String), Vec<(String, i64)>>::new();
    for row in query.query_map([now], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })? {
        let (id, campaign, channel, at) = row?;
        if let Some(plan) = by_id.get(campaign.as_str())
            && now.saturating_sub(at) > i64::from(plan.policy.late_grace_minutes) * MINUTE
        {
            grouped
                .entry((campaign, channel))
                .or_default()
                .push((id, at));
        }
    }
    let exclusions: BTreeSet<_> = grouped
        .values()
        .flatten()
        .map(|(id, _)| id.clone())
        .collect();
    let count = exclusions.len();
    let mut occupied = BTreeMap::<String, Vec<i64>>::new();
    for item in &catalog.history {
        if !exclusions.contains(&item.id) {
            occupied
                .entry(item.channel.clone())
                .or_default()
                .push(item.at);
        }
    }
    for ((id, channel), posts) in grouped {
        let plan = by_id[id.as_str()];
        let p = &plan.policy;
        let mut zone =
            TimeZone::open(&plan.campaign.time_zone_id).or_else(|_| TimeZone::open("UTC"))?;
        let restricted = forbidden(p)?;
        let open = slots(&mut zone, p, &channel, now, 14)?;
        let occupied = occupied.entry(channel.clone()).or_default();
        let mut caught = 0;
        let mut cursor = now;
        for (id, at) in posts {
            cancel.check()?;
            let reason = if p.late_mode == "Shift" {
                let mut replacement = None;
                for &slot in open.range((
                    std::ops::Bound::Excluded(cursor),
                    std::ops::Bound::Unbounded,
                )) {
                    if can_place(&mut zone, p, &restricted, occupied, slot)? {
                        replacement = Some(slot);
                        break;
                    }
                }
                if let Some(slot) = replacement {
                    cx.execute("UPDATE pub_publications SET scheduled_at=?2,dispatch_at=?2,job_id=NULL,use_native_schedule=0,late_resolved=0,updated_at=?3 WHERE id=?1",params![id,slot,now])?;
                    cursor = slot;
                    occupied.push(slot);
                    audit(
                        cx,
                        "planner",
                        "publication.late.Reschedule",
                        &id,
                        "Dời sang khung giờ kế tiếp.",
                        now,
                    )?;
                    continue;
                }
                "Trễ lịch và không còn khung giờ để dời."
            } else if p.late_mode == "CatchUp"
                && now.saturating_sub(at) <= i64::from(p.late_max_lateness_minutes) * MINUTE
                && caught < p.late_max_catch_up
            {
                cx.execute(
                    "UPDATE pub_publications SET late_resolved=1 WHERE id=?",
                    [&id],
                )?;
                occupied.push(at);
                caught += 1;
                audit(
                    cx,
                    "planner",
                    "publication.late.PublishNow",
                    &id,
                    "Đăng bù.",
                    now,
                )?;
                continue;
            } else if p.late_mode == "CatchUp" {
                "Trễ quá cửa sổ đăng bù hoặc vượt trần số bài đăng bù."
            } else {
                "Trễ lịch. Chính sách bỏ qua."
            };
            cx.execute("UPDATE pub_publications SET status='Cancelled',last_error=?2,blocked_reason=NULL,next_check_at=NULL,updated_at=?3 WHERE id=?1",params![id,reason,now])?;
            audit(cx, "planner", "publication.late.Skip", &id, reason, now)?;
        }
    }
    Ok(count)
}

fn hand_off_web(cx: &Connection, catalog: &Catalog, now: i64) -> AppResult<usize> {
    let mut query=cx.prepare("SELECT p.id,p.destination_id,p.title FROM pub_publications p LEFT JOIN pub_campaigns c ON c.id=p.campaign_id WHERE p.status='Scheduled' AND p.scheduled_at<=? AND (p.campaign_id IS NULL OR c.status='Active') AND p.job_id IS NULL AND p.upload_session_uri IS NULL AND p.remote_id IS NULL AND p.final_chunk_sent_at IS NULL ORDER BY p.scheduled_at,p.id")?;
    let due = query
        .query_map([now], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut count = 0;
    for (id, dest, title) in due {
        if let Some(channel) = catalog
            .channels
            .get(&dest)
            .filter(|c| c.enabled && c.web && c.platform.supports_web_session())
        {
            count+=cx.execute("UPDATE pub_publications SET status='AwaitingUser',last_error='Chờ bạn đăng thủ công',updated_at=?2 WHERE id=?1 AND status='Scheduled'",params![id,now])?;
            raise(
                cx,
                "PublishAwaitingUser",
                &id,
                &format!("Đăng thủ công {title} lên {}", channel.platform_name),
                "Mở S14, chọn bài, mở trang đăng và dán lại liên kết sau khi đã đăng.",
                now,
            )?;
        }
    }
    Ok(count)
}

fn decide_one(
    cx: &Connection,
    catalog: &mut Catalog,
    id: &str,
    approve: bool,
    now: i64,
    breaker: &CircuitBreaker,
) -> AppResult<Option<String>> {
    let row=cx.query_row("SELECT p.id,p.status,p.campaign_id,p.destination_id,p.content_item_id,p.title,p.description,COALESCE(p.scheduled_at,?2),p.privacy,p.platform_settings_json FROM pub_publications p WHERE p.id=?1",params![id,now],|r| Ok((r.get::<_,String>(1)?,PlanEntry {
        id:r.get(0)?,campaign_id:r.get::<_,Option<String>>(2)?.unwrap_or_default(),destination_id:r.get(3)?,destination:String::new(),content_id:r.get(4)?,title:r.get(5)?,description:r.get(6)?,at:r.get::<_,i64>(7)?.max(now),local:String::new(),outcome:String::new(),warnings:Vec::new(),key:String::new(),tags:Vec::new(),privacy:r.get(8)?,ai:false,platform_settings:r.get(9)?,
    }))).optional()?;
    let Some((status, entry)) = row else {
        return Ok(Some(format!("{id}: không tìm thấy bài.")));
    };
    if status != "AwaitingApproval" {
        return Ok(Some(format!(
            "{}: bài không ở trạng thái chờ duyệt.",
            entry.title
        )));
    }
    if approve {
        let Some(channel) = catalog.channels.get(&entry.destination_id) else {
            return Ok(Some(format!("{}: không tìm thấy kênh.", entry.title)));
        };
        let mut issues = risk_block(&entry, catalog, &[], breaker);
        issues.extend(tiktok_issues(&entry, channel, &catalog.settings));
        if let Some(reason) = channel_block(channel, catalog.media_host_ready) {
            issues.push(reason.into());
        }
        if !catalog.contents.contains_key(&entry.content_id) {
            issues.push("Nội dung không còn trong kho.".into());
        }
        if !issues.is_empty() {
            return Ok(Some(format!("{}: {}", entry.title, issues.join(" | "))));
        }
        cx.execute("UPDATE pub_publications SET status='Scheduled',scheduled_at=?2,dispatch_at=?2,job_id=NULL,last_error=NULL,blocked_reason=NULL,next_check_at=NULL,updated_at=?3 WHERE id=?1 AND status='AwaitingApproval'",params![id,entry.at,now])?;
        if let Some(item) = catalog.history.iter_mut().find(|h| h.id == id) {
            item.at = entry.at;
        }
    } else {
        cx.execute("UPDATE pub_publications SET status='Cancelled',blocked_reason=NULL,next_check_at=NULL,updated_at=?2 WHERE id=?1 AND status='AwaitingApproval'",params![id,now])?;
        catalog.history.retain(|h| h.id != id);
    }
    resolve(cx, "PublishAwaitingApproval", id, now)?;
    Ok(None)
}
