use super::livegame_background::{self, BackgroundRequest};
use super::{Backend, Events};
use crate::livegame_rules::{
    GiftCatalog, GiftMatch, LiveRule, RuleBook, RuleSettings, RuleTheme, Streaks,
};
use crate::livegame_speech::{
    self, SpeechItem, SpeechOptions, SpeechState, SpeechTheme, SpeechWorker,
};
#[cfg(windows)]
use crate::livegame_window::LiveGameWindow;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    thread::JoinHandle,
    time::Duration,
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
};
use supermooo_data::livegame::{Donor, Session, Store};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    live_events::{self, Event, Kind},
};
use supermooo_media::overlay::TemporaryDirectory;
use supermooo_workflows::livegame_overlay::{Overlay, Source, theme_config};

struct Display {
    settings: Value,
    viewer_count: u32,
    viewers: HashMap<String, Viewer>,
    effects: VecDeque<Value>,
    seq: u64,
    simulated_index: u32,
    rules: RuleBook,
    calendar: Option<(chrono::NaiveDate, String, &'static str)>,
    speech: SpeechState,
    recent_events: VecDeque<MonitorEvent>,
}

impl Display {
    fn new(settings: &Value, speech: SpeechState, rules: RuleSettings, theme: RuleTheme) -> Self {
        use supermooo_data::settings::field;
        let mut state = Self {
            settings: json!({
                "fps": if field(settings, "Fps").and_then(Value::as_i64) == Some(60) {60} else {30},
                "volume": speech.options.volume,
            }),
            viewer_count: 0,
            viewers: HashMap::new(),
            effects: VecDeque::new(),
            seq: 0,
            simulated_index: 0,
            rules: RuleBook::default(),
            calendar: None,
            speech,
            recent_events: VecDeque::new(),
        };
        state.rules.theme = theme;
        state.set_rules(rules);
        state
    }

    fn set_rules(&mut self, rules: RuleSettings) {
        self.settings["giftRules"] = json!(rules.gift_rules);
        self.rules.set(rules);
    }

    fn say(
        &mut self,
        user_id: &str,
        template: String,
        prompt: String,
        ai: bool,
        priority: bool,
    ) -> bool {
        let Some(viewer) = self.viewers.get_mut(user_id) else {
            return false;
        };
        let now = supermooo_core::now_ms();
        if now.saturating_sub(viewer.last_speech) < 30_000
            || !self.speech.enqueue(template, prompt, ai, priority)
        {
            return false;
        }
        viewer.last_speech = now;
        true
    }

    fn effect(&mut self, event: &Event, action: &str, text: &str, count: u32, gift: Option<&str>) {
        self.seq += 1;
        self.effects.push_back(json!({
            "seq":self.seq,"userId":event.user_id,"action":action,"text":text,
            "count":count,"at":chrono::Utc::now(),"isGift":gift.is_some(),
            "coins":if gift.is_some(){event.coins}else{0},"giftLabel":gift.unwrap_or_default()
        }));
        if self.effects.len() > 128 {
            self.effects.pop_front();
        }
    }

    fn act(&mut self, event: &Event, action: &str, gift: Option<&str>, preview: bool) {
        if action == "outfit" {
            if let Some(viewer) = self.viewers.get_mut(&event.user_id)
                && (viewer.earned_outfit || preview)
            {
                viewer.gold = !viewer.gold;
                self.effect(event, "spark", "", 1, None);
            }
            return;
        }
        let custom = self.rules.theme.action(action).cloned();
        let effect = custom.as_ref().map_or(action, |custom| &custom.effect);
        let name = self
            .viewers
            .get(&event.user_id)
            .map(|viewer| viewer.name.clone())
            .unwrap_or_default();
        self.effect(
            event,
            effect,
            if gift.is_some() { &name } else { "" },
            event.repeat_count.clamp(1, 12),
            gift,
        );
        if let (Some(custom), Some(message)) = (custom, self.effects.back_mut()) {
            if !custom.icon.is_empty() {
                message["icon"] = json!(custom.icon);
            }
            if !custom.sound.is_empty() {
                message["sound"] = json!(custom.sound);
            }
        }
    }
}

struct MonitorEvent {
    at: i64,
    user: String,
    label: &'static str,
    preview: bool,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveGameMonitor {
    pub viewer_count: u32,
    pub actors: usize,
    pub incense: i64,
    pub prayers: i64,
    pub likes: i64,
    pub top: Vec<Donor>,
    pub events: Vec<String>,
}

#[cfg(windows)]
#[derive(Default)]
struct LiveGameWindows {
    preview: Option<LiveGameWindow>,
    broadcast: Option<LiveGameWindow>,
}

#[derive(Serialize)]
struct Viewer {
    id: String,
    name: String,
    gold: bool,
    title: String,
    seen: i64,
    #[serde(skip)]
    last_action: i64,
    #[serde(skip)]
    last_speech: i64,
    #[serde(skip)]
    earned_outfit: bool,
}

struct OverlaySource {
    runtime: Arc<Runtime>,
    db: supermooo_data::Database,
}

#[derive(Default)]
struct Donors {
    session: HashMap<String, Donor>,
    daily: HashMap<(String, String), Donor>,
}

impl Donors {
    fn add(&mut self, event: &Event, day: &str, coins: i64) -> Donor {
        let add = |row: &mut Donor| {
            row.nickname.clone_from(&event.nickname);
            row.coins = row.coins.saturating_add(coins);
        };
        let first = || Donor {
            user_id: event.user_id.clone(),
            nickname: event.nickname.clone(),
            coins: 0,
        };
        add(self
            .session
            .entry(event.user_id.clone())
            .or_insert_with(first));
        self.daily.retain(|(_, date), _| date == day);
        let row = self
            .daily
            .entry((event.user_id.clone(), day.into()))
            .or_insert_with(first);
        add(row);
        row.clone()
    }
}

pub(super) const JOB: &str = "rust.livegame";

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum LiveGameCommand {
    Start {
        url: String,
        #[serde(default = "default_idle")]
        idle_minutes: u32,
        #[serde(default)]
        simulated: bool,
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        speech: Option<SpeechOptions>,
    },
    Stop,
    OpenWindow {
        #[serde(default)]
        preview: bool,
    },
    SimulatePreset {
        preset: String,
    },
    Simulate {
        kind: String,
        #[serde(default)]
        nickname: String,
        #[serde(default)]
        user_id: String,
        #[serde(default)]
        coins: u32,
        #[serde(default)]
        text: String,
    },
    Top {
        since: String,
    },
    Status,
    ListRules,
    CreateBackgrounds(BackgroundRequest),
    SaveRules {
        settings: RuleSettings,
    },
    TestRule {
        rule: LiveRule,
        #[serde(default)]
        coins: u32,
        #[serde(default)]
        settings: Option<RuleSettings>,
    },
    #[serde(rename_all = "camelCase")]
    WaitOverlay {
        seconds: u32,
    },
}

fn default_idle() -> u32 {
    10
}

pub(crate) struct Runtime {
    cancel: Mutex<Option<Cancellation>>,
    session: Mutex<Option<Session>>,
    donors: Mutex<Donors>,
    status: Mutex<String>,
    thread: Mutex<Option<JoinHandle<()>>>,
    overlay: tokio::sync::Mutex<Option<Overlay>>,
    lifecycle: tokio::sync::Mutex<()>,
    display: Mutex<Display>,
    speech_ready: tokio::sync::Notify,
    speech_task: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    maintenance_task: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    events_gate: Mutex<()>,
    streaks: Mutex<Streaks>,
    gift_catalog: Mutex<Option<GiftCatalog>>,
    #[cfg(windows)]
    windows: tokio::sync::Mutex<LiveGameWindows>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            cancel: Mutex::new(None),
            session: Mutex::new(None),
            donors: Mutex::new(Donors::default()),
            status: Mutex::new("Chưa chạy feed TikFinity.".into()),
            thread: Mutex::new(None),
            overlay: tokio::sync::Mutex::new(None),
            lifecycle: tokio::sync::Mutex::new(()),
            display: Mutex::new(Display::new(
                &Value::Null,
                SpeechState::new(
                    SpeechOptions::default(),
                    Arc::new(SpeechTheme::default()),
                    Arc::from([]),
                ),
                RuleSettings::default(),
                RuleTheme::default(),
            )),
            speech_ready: tokio::sync::Notify::new(),
            speech_task: tokio::sync::Mutex::new(None),
            maintenance_task: tokio::sync::Mutex::new(None),
            events_gate: Mutex::new(()),
            streaks: Mutex::new(Streaks::default()),
            gift_catalog: Mutex::new(None),
            #[cfg(windows)]
            windows: tokio::sync::Mutex::new(LiveGameWindows::default()),
        }
    }
}

impl Runtime {
    fn monitor(&self) -> LiveGameMonitor {
        let session = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let display = self
            .display
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        LiveGameMonitor {
            viewer_count: display.viewer_count,
            actors: display.viewers.len(),
            incense: session.as_ref().map_or(0, |session| session.incense),
            prayers: session.as_ref().map_or(0, |session| session.prayers),
            likes: session.as_ref().map_or(0, |session| session.likes),
            top: self.top_donors(),
            events: display
                .recent_events
                .iter()
                .rev()
                .map(|event| {
                    let time = chrono::DateTime::from_timestamp_millis(event.at)
                        .map(|at| {
                            at.with_timezone(&chrono::Local)
                                .format("%H:%M:%S")
                                .to_string()
                        })
                        .unwrap_or_default();
                    let preview = if event.preview { "Bắn thử · " } else { "" };
                    format!("{time} · {preview}{} · {}", event.label, event.user)
                })
                .collect(),
        }
    }

    fn top_donors(&self) -> Vec<Donor> {
        let mut donors: Vec<_> = self
            .donors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .session
            .values()
            .cloned()
            .collect();
        donors.sort_by(|left, right| {
            right
                .coins
                .cmp(&left.coins)
                .then_with(|| left.user_id.cmp(&right.user_id))
        });
        donors.truncate(10);
        donors
    }

    fn simulated(&self) -> bool {
        self.session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|session| session.simulated && session.ended_at.is_none())
    }
    pub(crate) fn next_speech(&self) -> Option<SpeechItem> {
        self.display
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .speech
            .next()
    }

    pub(crate) async fn speech_notified(&self) {
        self.speech_ready.notified().await;
    }

    pub(crate) fn speech_audio(&self, url: String, text: String, duration: Duration) {
        self.display
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .speech
            .set_audio(url, text, duration);
    }

    pub(crate) fn speech_notice(&self, notice: String) {
        self.display
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .speech
            .notice = notice;
    }
    fn status(&self) -> String {
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
    fn set_status(&self, value: impl Into<String>) {
        *self
            .status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = value.into();
    }

    fn apply(&self, db: &supermooo_data::Database, event: Event) -> AppResult<()> {
        let _gate = self
            .events_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if event.kind == Kind::Gift {
            let mut catalog = self
                .gift_catalog
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(catalog) = catalog.as_mut() {
                catalog.observe(&event);
            }
            let Some(event) = self
                .streaks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .ingest(event)
            else {
                return Ok(());
            };
            return self.apply_event(db, event, false);
        }
        self.apply_event(db, event, false)
    }

    fn maintain(&self, db: &supermooo_data::Database, force: bool) -> AppResult<()> {
        let _gate = self
            .events_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let events = self
            .streaks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .finish_expired(force);
        for event in events {
            self.apply_event(db, event, false)?;
        }
        if let Some(catalog) = self
            .gift_catalog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
        {
            catalog.flush(force)?;
        }
        Ok(())
    }

    fn apply_event(
        &self,
        db: &supermooo_data::Database,
        mut event: Event,
        preview: bool,
    ) -> AppResult<()> {
        let mut session = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(session) = session.as_mut() else {
            return Ok(());
        };
        if session.ended_at.is_some() {
            return Ok(());
        }
        let mut display = self
            .display
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if event.kind != Kind::ViewerCount {
            event.nickname = livegame_speech::display_name(&event.nickname, &display.speech.banned);
        }
        let now = supermooo_core::now_ms();
        if event.kind != Kind::ViewerCount {
            let label = match event.kind {
                Kind::Chat => "Bình luận",
                Kind::Gift => "Tặng quà",
                Kind::Like => "Thả tim",
                Kind::Follow => "Theo dõi",
                Kind::Share => "Chia sẻ",
                Kind::Subscribe => "Đăng ký",
                Kind::Member => "Vào phòng",
                Kind::ViewerCount => "Người xem",
            };
            display.recent_events.push_back(MonitorEvent {
                at: now,
                user: event.nickname.clone(),
                label,
                preview,
            });
            if display.recent_events.len() > 100 {
                display.recent_events.pop_front();
            }
        }
        let day = day();
        let mut changed_donor = None;
        let previous_prayers = session.prayers;
        if !preview && event.kind == Kind::Like {
            session.likes = session.likes.saturating_add(i64::from(event.like_count));
        }
        if event.kind == Kind::ViewerCount {
            display.viewer_count = event.viewer_count;
        } else {
            let entering = !display.viewers.contains_key(&event.user_id);
            if entering
                && display.viewers.len() >= 1200
                && let Some(id) = display
                    .viewers
                    .values()
                    .min_by_key(|viewer| viewer.seen)
                    .map(|viewer| viewer.id.clone())
            {
                display.viewers.remove(&id);
            }
            let viewer = display
                .viewers
                .entry(event.user_id.clone())
                .or_insert_with(|| Viewer {
                    id: event.user_id.clone(),
                    name: String::new(),
                    gold: false,
                    title: String::new(),
                    seen: now,
                    last_action: 0,
                    last_speech: 0,
                    earned_outfit: false,
                });
            viewer.seen = now;
            if !event.nickname.is_empty() {
                viewer.name = clean(&event.nickname, 40);
            }
            let can_act = preview || now.saturating_sub(viewer.last_action) >= 500;
            if matches!(event.kind, Kind::Like | Kind::Chat) && can_act {
                viewer.last_action = now;
            }
            if matches!(event.kind, Kind::Follow | Kind::Share | Kind::Subscribe) {
                viewer.gold = true;
                viewer.earned_outfit = true;
            }
            if entering {
                display.effect(&event, "enter", "", 1, None);
            }
            match event.kind {
                Kind::Member => {
                    if display.speech.options.enable_speech && display.speech.welcomes.len() < 100 {
                        display.speech.welcomes.push(clean(&event.nickname, 40));
                    }
                }
                Kind::Chat if can_act => {
                    let text = livegame_speech::filtered(&event.text, &display.speech.banned, 160);
                    if !text.is_empty() {
                        if let Some(rule) = display.rules.chat(&text) {
                            if display
                                .rules
                                .allow_chat(&rule, &event.user_id, now, preview)
                            {
                                let label = if rule.label.is_empty() {
                                    display.rules.theme.label(&rule.action)
                                } else {
                                    &rule.label
                                };
                                let line = display
                                    .rules
                                    .theme
                                    .action(&rule.action)
                                    .filter(|action| !action.speech.is_empty())
                                    .map(|action| {
                                        action
                                            .speech
                                            .replace("{name}", &clean(&event.nickname, 40))
                                            .replace("{gift}", label)
                                            .replace("{count}", "1")
                                    });
                                display.act(&event, &rule.action, None, preview);
                                if let Some(line) = line
                                    && display.say(
                                        &event.user_id,
                                        line,
                                        String::new(),
                                        false,
                                        false,
                                    )
                                {
                                    self.speech_ready.notify_one();
                                }
                            }
                        } else {
                            display.effect(&event, "chat", &text, 1, None);
                            let chant = livegame_speech::contains(
                                &text,
                                &display.speech.theme.chant_keywords,
                            );
                            if chant
                                || livegame_speech::contains(
                                    &text,
                                    &display.speech.theme.prayer_keywords,
                                )
                            {
                                if !preview {
                                    session.prayers = session.prayers.saturating_add(1);
                                }
                                display.effect(
                                    &event,
                                    if chant { "chant" } else { "bow" },
                                    "",
                                    1,
                                    None,
                                );
                                if text.to_lowercase().contains("cầu") {
                                    let prompt = display.speech.theme.speech_chat(&text);
                                    if display.say(
                                        &event.user_id,
                                        "{prayer}".into(),
                                        prompt,
                                        true,
                                        false,
                                    ) {
                                        self.speech_ready.notify_one();
                                    }
                                }
                            }
                        }
                    }
                }
                Kind::Like if can_act => {
                    display.effect(&event, "heart", "", event.like_count.clamp(1, 12), None)
                }
                Kind::Follow | Kind::Share | Kind::Subscribe => {
                    display.effect(&event, "follow", "", 1, None);
                    if display.speech.options.enable_speech && display.speech.thanks.len() < 100 {
                        display.speech.thanks.push(clean(&event.nickname, 40));
                    }
                }
                Kind::Gift => {
                    if let Some(GiftMatch { action, label, .. }) = display
                        .rules
                        .gift(&event)
                        .filter(|gift| event.coins > 0 || gift.matched)
                    {
                        let name = clean(&event.nickname, 40);
                        let mut title_line = String::new();
                        if !preview && event.coins > 0 {
                            let coins = i64::from(event.coins) * i64::from(event.repeat_count);
                            session.incense = session
                                .incense
                                .saturating_add(i64::from(event.repeat_count));
                            let mut donors = self
                                .donors
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            changed_donor = Some((day.clone(), donors.add(&event, &day, coins)));
                            let total = donors
                                .session
                                .get(&event.user_id)
                                .map_or(0, |donor| donor.coins);
                            let title = display
                                .rules
                                .theme
                                .title(total)
                                .unwrap_or_default()
                                .to_owned();
                            if let Some(viewer) = display.viewers.get_mut(&event.user_id)
                                && viewer.title != title
                            {
                                viewer.title.clone_from(&title);
                                if !title.is_empty() {
                                    display.effect(&event, "title", &title, 1, None);
                                    title_line = display
                                        .speech
                                        .theme
                                        .line("title", "{name} nhận danh hiệu {title}.")
                                        .replace("{title}", &title);
                                }
                            }
                        }
                        display.act(&event, &action, Some(&label), preview);
                        let fallback = match action.as_str() {
                            "incense" => "{name} tùy hỷ dâng hương.",
                            "bow" => "{name} tùy hỷ lễ Phật.",
                            "lotus" => "{name} tùy hỷ dâng {count} {gift}. {prayer}",
                            "festival" => "Tùy hỷ công đức {name}. {prayer}",
                            _ => "{name} tùy hỷ {gift}.",
                        };
                        let gift = clean(&event.gift_name, 40);
                        let line = display
                            .rules
                            .theme
                            .action(&action)
                            .filter(|custom| !custom.speech.is_empty())
                            .map_or_else(
                                || display.speech.theme.line(&action, fallback),
                                |custom| custom.speech.clone(),
                            );
                        let line = [line, title_line]
                            .into_iter()
                            .filter(|line| !line.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ")
                            .replace("{name}", &name)
                            .replace("{count}", &event.repeat_count.to_string())
                            .replace("{gift}", if gift.is_empty() { &label } else { &gift });
                        let priority = action == "festival";
                        if display.say(&event.user_id, line, String::new(), priority, priority) {
                            self.speech_ready.notify_one();
                        }
                    }
                }
                _ => {}
            }
        }
        drop(display);
        if preview
            || session.simulated
            || (changed_donor.is_none()
                && session.prayers == previous_prayers
                && event.kind != Kind::Like)
        {
            return Ok(());
        }
        Store(db.clone()).save(session, changed_donor.as_slice())
    }

    fn finish(&self, db: &supermooo_data::Database) -> AppResult<()> {
        let mut session = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(active) = session
            .as_ref()
            .filter(|session| session.ended_at.is_none())
        {
            let mut ended = active.clone();
            ended.ended_at = Some(supermooo_core::now_ms());
            let donors = self
                .donors
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .daily
                .iter()
                .map(|((_, day), donor)| (day.clone(), donor.clone()))
                .collect::<Vec<_>>();
            Store(db.clone()).save(&ended, &donors)?;
            *session = Some(ended);
        }
        Ok(())
    }
}

fn day() -> String {
    (chrono::Utc::now() + chrono::Duration::hours(7))
        .date_naive()
        .to_string()
}

pub(crate) fn weekly_since() -> String {
    (chrono::Utc::now() + chrono::Duration::hours(7) - chrono::Duration::days(6))
        .date_naive()
        .to_string()
}

fn clean(input: &str, limit: usize) -> String {
    input
        .chars()
        .filter(|char| !char.is_control())
        .take(limit)
        .collect::<String>()
        .trim()
        .to_owned()
}

impl Source for OverlaySource {
    fn snapshot(&self) -> Value {
        let session = self
            .runtime
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let donors = self.runtime.top_donors();
        let top = donors.iter().map(|donor| json!({"userId":donor.user_id, "nickname":donor.nickname, "coins":donor.coins})).collect::<Vec<_>>();
        let mut display = self
            .runtime
            .display
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now_ms = supermooo_core::now_ms();
        display
            .viewers
            .retain(|_, viewer| now_ms.saturating_sub(viewer.seen) < 5 * 60 * 1_000);
        let now = chrono::Utc::now() + chrono::Duration::hours(7);
        use chrono::Timelike;
        let date = now.date_naive();
        if display
            .calendar
            .as_ref()
            .is_none_or(|(day, _, _)| *day != date)
        {
            let (label, holiday) = crate::temple_calendar::describe(date);
            display.calendar = Some((date, label, holiday));
        }
        let lighting = match now.hour() {
            6..=11 => "morning",
            12..=17 => "afternoon",
            _ => "night",
        };
        let mut viewers: Vec<_> = display.viewers.values().collect();
        viewers.sort_by(|left, right| {
            right
                .seen
                .cmp(&left.seen)
                .then_with(|| left.id.cmp(&right.id))
        });
        json!({
            "session": session.as_ref().map(|value| &value.id),
            "simulated": session.as_ref().is_some_and(|value| value.simulated && value.ended_at.is_none()),
            "head": {
                "status":self.runtime.status(), "viewerCount":display.viewer_count,
                "likes":session.as_ref().map_or(0, |value| value.likes),
                "incense":session.as_ref().map_or(0, |value| value.incense),
                "prayers":session.as_ref().map_or(0, |value| value.prayers),
                "calendar":display.calendar.as_ref().map(|(_, label, _)| label),
                "lighting":lighting,"top":top,"holiday":display.calendar.as_ref().map(|(_, _, holiday)| holiday),
                "notice":display.speech.notice
            },
            "settings":display.settings, "viewers":viewers, "effects":display.effects, "audio":display.speech.audio()
        })
    }

    fn simulate(&self, action: &str, text: Option<&str>) -> AppResult<()> {
        let kind = match action {
            "member" => Kind::Member,
            "chat" | "custom_chat" => Kind::Chat,
            "like" => Kind::Like,
            "follow" => Kind::Follow,
            "gift_incense" | "gift_bow" | "gift_lotus" | "gift_big" | "storm" => Kind::Gift,
            _ => return Err("Sự kiện mô phỏng không hợp lệ.".into()),
        };
        if action == "custom_chat" && text.is_none_or(|value| value.chars().count() > 160) {
            return Err("Bình luận mô phỏng tối đa 160 ký tự.".into());
        }
        for _ in 0..if action == "storm" { 100 } else { 1 } {
            let (index, coins) = {
                let mut display = self
                    .runtime
                    .display
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                display.simulated_index = display.simulated_index.wrapping_add(1);
                let index = display.simulated_index;
                let gift = match action {
                    "gift_incense" => "incense",
                    "gift_bow" => "bow",
                    "gift_lotus" => "lotus",
                    _ => "festival",
                };
                let coins = if action == "storm" {
                    [1, 5, 10, 100][index as usize % 4]
                } else {
                    display.rules.coins_for(gift)
                };
                (index, coins)
            };
            let mut event = simulated_event(
                kind,
                format!("sim-{}", index % 400),
                format!("Phật tử {}", index % 400 + 1),
                coins,
                if index.is_multiple_of(2) {
                    "Nam mô A Di Đà Phật"
                } else {
                    "Cầu bình an cho gia đình"
                },
            );
            if action == "custom_chat" {
                event.nickname = "Tôi".into();
                event.text = text.unwrap_or_default().into();
            }
            self.runtime.apply(&self.db, event)?;
        }
        Ok(())
    }
}

fn simulated_event(kind: Kind, user_id: String, nickname: String, coins: u32, text: &str) -> Event {
    Event {
        kind,
        user_id,
        nickname,
        coins,
        text: text.into(),
        avatar_url: String::new(),
        gift_id: "sim-gift".into(),
        gift_name: "Hoa sen".into(),
        gift_image: String::new(),
        repeat_count: 1,
        repeat_end: true,
        like_count: 10,
        viewer_count: 0,
        message_id: format!("sim-{}", supermooo_core::now_ms()),
    }
}

impl Backend {
    pub fn submit_livegame(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: LiveGameCommand,
        events: Events,
    ) -> AppResult<String> {
        if let LiveGameCommand::CreateBackgrounds(request) = &command {
            return self.enqueue_native(
                runtime,
                JobRequest {
                    job_type: livegame_background::JOB.into(),
                    title: "Chùa Online · tạo ba nền AI".into(),
                    payload: serde_json::to_value(request)?,
                    lane: JobLane::Cloud,
                    priority: priority::NORMAL,
                    max_attempts: 1,
                    not_before: None,
                    parent_id: None,
                    owner: Some("screen:S24".into()),
                },
                false,
                events,
            );
        }
        let title = match command {
            LiveGameCommand::Start { .. } => "Bắt đầu feed Live tương tác",
            LiveGameCommand::Stop => "Dừng feed Live tương tác",
            LiveGameCommand::OpenWindow { preview: true } => "Mở cửa sổ xem thử",
            LiveGameCommand::OpenWindow { preview: false } => "Mở cửa sổ phát",
            LiveGameCommand::SimulatePreset { .. } => "Mô phỏng sự kiện Live",
            LiveGameCommand::Simulate { .. } => "Mô phỏng sự kiện Live",
            LiveGameCommand::Top { .. } => "Tải top donor",
            LiveGameCommand::Status => "Đọc trạng thái Live tương tác",
            LiveGameCommand::ListRules => "Tải luật và quà đã thấy",
            LiveGameCommand::SaveRules { .. } => "Lưu luật Live tương tác",
            LiveGameCommand::TestRule { .. } => "Bắn thử luật Live tương tác",
            LiveGameCommand::WaitOverlay { .. } => "Chờ overlay Live tương tác",
            LiveGameCommand::CreateBackgrounds(_) => unreachable!(),
        };
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: title.into(),
                payload: serde_json::to_value(command)?,
                lane: JobLane::Media,
                priority: priority::INTERACTIVE,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S24".into()),
            },
            false,
            events,
        )
    }

    pub async fn execute_livegame(
        &self,
        command: LiveGameCommand,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        cancel.check()?;
        match command {
            LiveGameCommand::CreateBackgrounds(request) => {
                self.build_livegame_backgrounds(request, None, cancel).await
            }
            LiveGameCommand::Start {
                url,
                idle_minutes,
                simulated,
                port,
                speech,
            } => {
                let _lifecycle = self.livegame.lifecycle.lock().await;
                if self.livegame.overlay.lock().await.is_some() {
                    return Err("Feed Live tương tác đang chạy.".into());
                }
                if !simulated {
                    live_events::validate_url(&url)?;
                }
                let session = Session::new(simulated)?;
                let settings = self.settings.get("livegame")?;
                let mut speech = speech.unwrap_or_else(|| SpeechOptions::from_settings(&settings));
                speech.validate()?;
                let theme_path = self.paths.data_root.join("themes/temple");
                let theme_config = theme_config(&theme_path).await?;
                let rules = RuleSettings::from_settings(&settings)?;
                let rule_theme = RuleTheme::load(theme_config.clone())?;
                let theme = Arc::new(serde_json::from_value::<SpeechTheme>(theme_config)?);
                let catalog = if simulated {
                    None
                } else {
                    Some(GiftCatalog::read(&self.paths.data_root)?)
                };
                let banned: Arc<[String]> =
                    supermooo_data::settings::field(&settings, "BannedWords")
                        .and_then(|value| serde_json::from_value::<Vec<String>>(value.clone()).ok())
                        .unwrap_or_default()
                        .into();
                let port = port.unwrap_or_else(|| {
                    supermooo_data::settings::field(&settings, "Port")
                        .and_then(Value::as_u64)
                        .and_then(|port| u16::try_from(port).ok())
                        .unwrap_or(18121)
                });
                let overlay = Overlay::start(
                    port,
                    theme_path,
                    Arc::new(OverlaySource {
                        runtime: self.livegame.clone(),
                        db: self.database.clone(),
                    }),
                )
                .await?;
                let worker = if speech.enable_speech {
                    let provider = supermooo_data::settings::field(
                        &self.settings.get("live")?,
                        "LocalProvider",
                    )
                    .and_then(Value::as_str)
                    .unwrap_or("bundled")
                    .to_owned();
                    Some(SpeechWorker {
                        tts: self.tts.clone(),
                        llm: self.llm.clone(),
                        provider,
                        min_memory: i64::from(self.resources.plan.reserved_memory_gb.max(1))
                            * 1024
                            * 1024
                            * 1024,
                        work: TemporaryDirectory::new(&self.paths, "livegame-speech")?,
                        audio: overlay.audio(),
                        options: speech.clone(),
                        theme: theme.clone(),
                        banned: banned.clone(),
                    })
                } else {
                    None
                };
                if port != 0 {
                    self.settings.update_object("livegame", |preferences| {
                        for (name, value) in [
                            ("Port", json!(port)),
                            ("TikFinityUrl", json!(url)),
                            ("IdleReconnectMinutes", json!(idle_minutes.clamp(1, 120))),
                            ("EnableSpeech", json!(speech.enable_speech)),
                            ("EnableAi", json!(speech.enable_ai)),
                            ("VoiceId", json!(speech.voice_id)),
                            ("SentencesPerMinute", json!(speech.sentences_per_minute)),
                            ("Volume", json!(speech.volume)),
                        ] {
                            let key = preferences
                                .keys()
                                .find(|key| key.eq_ignore_ascii_case(name))
                                .cloned()
                                .unwrap_or_else(|| name.into());
                            preferences.insert(key, value);
                        }
                        Ok(())
                    })?;
                }
                Store(self.database.clone()).save(&session, &[])?;
                *self
                    .livegame
                    .display
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Display::new(
                    &settings,
                    SpeechState::new(speech, theme, banned),
                    rules,
                    rule_theme,
                );
                *self
                    .livegame
                    .session
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(session);
                *self
                    .livegame
                    .donors
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Donors::default();
                *self
                    .livegame
                    .streaks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Streaks::default();
                *self
                    .livegame
                    .gift_catalog
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = catalog;
                let feed_cancel = Cancellation::default();
                *self
                    .livegame
                    .cancel
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(feed_cancel.clone());
                self.livegame.set_status(if simulated {
                    "Đang chạy chế độ mô phỏng."
                } else {
                    "Đang chờ sự kiện TikFinity."
                });
                let preview = overlay.url().to_owned();
                *self.livegame.overlay.lock().await = Some(overlay);
                if let Some(worker) = worker {
                    *self.livegame.speech_task.lock().await = Some(tokio::spawn(
                        worker.run(self.livegame.clone(), feed_cancel.clone()),
                    ));
                }
                if !simulated {
                    let tick_state = self.livegame.clone();
                    let tick_db = self.database.clone();
                    let tick_cancel = feed_cancel.clone();
                    *self.livegame.maintenance_task.lock().await = Some(tokio::spawn(async move {
                        loop {
                            tokio::select! {
                                _ = tick_cancel.cancelled() => break,
                                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                            }
                            let state = tick_state.clone();
                            let db = tick_db.clone();
                            let result =
                                tokio::task::spawn_blocking(move || state.maintain(&db, false))
                                    .await;
                            match result {
                                Ok(Ok(())) => {}
                                Ok(Err(error)) => tick_state
                                    .set_status(format!("Lỗi lưu phiên Live tương tác. {error}")),
                                Err(error) => tick_state.set_status(error.to_string()),
                            }
                        }
                    }));
                    let state = self.livegame.clone();
                    let db = self.database.clone();
                    let runtime = tokio::runtime::Handle::current();
                    let handle = std::thread::spawn(move || {
                        #[cfg(windows)]
                        let result = runtime.block_on(live_events::listen(
                            &url,
                            idle_minutes,
                            &feed_cancel,
                            |event| state.apply(&db, event),
                            |status| state.set_status(status),
                        ));
                        #[cfg(not(windows))]
                        let result: AppResult<()> =
                            Err("Feed TikFinity chỉ hỗ trợ Windows.".into());
                        if let Err(error) = result
                            && !feed_cancel.is_cancelled()
                        {
                            state.set_status(error.to_string());
                        }
                    });
                    *self
                        .livegame
                        .thread
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
                }
                Ok(
                    json!({"liveGame":"started","simulated":simulated,"preview":preview,"obs":format!("{preview}&obs=1")}),
                )
            }
            LiveGameCommand::Stop => {
                self.stop_livegame().await?;
                let weekly = Store(self.database.clone()).top(&weekly_since())?;
                Ok(json!({"liveGame":"stopped","liveGameTop":weekly}))
            }
            LiveGameCommand::OpenWindow { preview } => self.open_livegame_window(preview).await,
            LiveGameCommand::SimulatePreset { preset } => {
                let _lifecycle = self.livegame.lifecycle.lock().await;
                if !self.livegame.simulated() {
                    return Err("Hãy bắt đầu phiên mô phỏng trước.".into());
                }
                OverlaySource {
                    runtime: self.livegame.clone(),
                    db: self.database.clone(),
                }
                .simulate(&preset, None)?;
                Ok(json!({"liveGame":"simulated"}))
            }
            LiveGameCommand::Simulate {
                kind,
                nickname,
                user_id,
                coins,
                text,
            } => {
                if !self.livegame.simulated() {
                    return Err("Hãy bắt đầu phiên mô phỏng trước.".into());
                }
                let kind = match kind.to_ascii_lowercase().as_str() {
                    "gift" => Kind::Gift,
                    "like" => Kind::Like,
                    "follow" => Kind::Follow,
                    "share" => Kind::Share,
                    "member" => Kind::Member,
                    "chat" => Kind::Chat,
                    _ => return Err("Loại sự kiện mô phỏng không hợp lệ.".into()),
                };
                let event = simulated_event(
                    kind,
                    if user_id.trim().is_empty() {
                        "sim-user".into()
                    } else {
                        user_id
                    },
                    if nickname.trim().is_empty() {
                        "Khách mô phỏng".into()
                    } else {
                        nickname
                    },
                    coins,
                    &text,
                );
                self.livegame.apply(&self.database, event)?;
                Ok(json!({"liveGame":"simulated"}))
            }
            LiveGameCommand::Top { since } => Ok(
                json!({"liveGameTop": supermooo_data::livegame::Store(self.database.clone()).top(&since)?}),
            ),
            LiveGameCommand::ListRules => {
                let settings = RuleSettings::from_settings(&self.settings.get("livegame")?)?;
                let theme = RuleTheme::load(
                    theme_config(&self.paths.data_root.join("themes/temple")).await?,
                )?;
                let gifts = {
                    let current = self
                        .livegame
                        .gift_catalog
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(catalog) = current.as_ref() {
                        catalog.list()
                    } else {
                        GiftCatalog::read(&self.paths.data_root)?.list()
                    }
                };
                let weekly = Store(self.database.clone()).top(&weekly_since())?;
                Ok(
                    json!({"ruleSettings":settings,"actions":theme.actions(),"observedGifts":gifts,"liveGameTop":weekly}),
                )
            }
            LiveGameCommand::SaveRules { settings } => {
                let _lifecycle = self.livegame.lifecycle.lock().await;
                Ok(json!({"ruleSettings": self.save_livegame_rules(settings)?}))
            }
            LiveGameCommand::TestRule {
                mut rule,
                coins,
                settings,
            } => {
                let _lifecycle = self.livegame.lifecycle.lock().await;
                if self.livegame.overlay.lock().await.is_none() {
                    return Err("Bắt đầu phiên trước khi bắn thử luật.".into());
                }
                let validated = if let Some(settings) = settings {
                    let selected = settings.rules.iter().position(|item| item.id == rule.id);
                    let saved = self.save_livegame_rules(settings)?;
                    if let Some(selected) = selected {
                        rule = saved.rules[selected].clone();
                    }
                    Some(saved)
                } else {
                    None
                };
                let first = rule
                    .trigger
                    .split(',')
                    .map(str::trim)
                    .find(|part| !part.is_empty())
                    .unwrap_or(rule.label.as_str());
                let mut event = simulated_event(
                    if rule.source == "chat" {
                        Kind::Chat
                    } else {
                        Kind::Gift
                    },
                    "supermooo-rule-preview".into(),
                    "Thử luật".into(),
                    coins.clamp(1, 1_000_000),
                    first,
                );
                event.gift_id.clone_from(&rule.gift_id);
                event.gift_name = first.to_owned();
                let _gate = self
                    .livegame
                    .events_gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                self.livegame.apply_event(&self.database, event, true)?;
                Ok(json!({"liveGame":"ruleTested", "ruleSettings":validated}))
            }
            LiveGameCommand::Status => {
                let overlay = self.livegame.overlay.lock().await;
                let url = overlay.as_ref().map(Overlay::url);
                Ok(
                    json!({"liveGameStatus":self.livegame.status(),"preview":url,"obs":url.map(|url|format!("{url}&obs=1")),
                        "monitor":self.livegame.monitor()}),
                )
            }
            LiveGameCommand::WaitOverlay { seconds } => {
                if self.livegame.overlay.lock().await.is_none() {
                    return Err("Chưa mở overlay Live tương tác.".into());
                }
                for _ in 0..seconds.min(120) {
                    cancel.check()?;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                Ok(json!({"liveGame":"overlayWaited"}))
            }
        }
    }

    fn save_livegame_rules(&self, mut settings: RuleSettings) -> AppResult<RuleSettings> {
        settings.validate()?;
        self.settings.update_object("livegame", |preferences| {
            for (name, value) in [
                ("Rules", serde_json::to_value(&settings.rules)?),
                ("GiftRules", serde_json::to_value(&settings.gift_rules)?),
                ("CommandsPerMinute", json!(settings.commands_per_minute)),
            ] {
                let key = preferences
                    .keys()
                    .find(|key| key.eq_ignore_ascii_case(name))
                    .cloned()
                    .unwrap_or_else(|| name.into());
                preferences.insert(key, value);
            }
            Ok(())
        })?;
        self.livegame
            .display
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_rules(settings.clone());
        Ok(settings)
    }
    #[cfg(windows)]
    async fn open_livegame_window(&self, preview: bool) -> AppResult<Value> {
        let _lifecycle = self.livegame.lifecycle.lock().await;
        let mut url = self
            .livegame
            .overlay
            .lock()
            .await
            .as_ref()
            .map(|overlay| overlay.url().to_owned())
            .ok_or("Bắt đầu phiên trước khi mở cửa sổ phát.")?;
        if !preview {
            url.push_str("&obs=1");
        }
        let mut windows = self.livegame.windows.lock().await;
        let slot = if preview {
            &mut windows.preview
        } else {
            &mut windows.broadcast
        };
        if let Some(pid) = slot.as_ref().and_then(LiveGameWindow::active_pid) {
            return Ok(
                json!({"liveGame":"windowOpen","previewMode":preview,"windowPid":pid,"alreadyOpen":true}),
            );
        }
        if let Some(old) = slot.take() {
            old.close().await?;
        }
        let window = LiveGameWindow::open(&self.paths, &url, self.resources.clone()).await?;
        let pid = window
            .active_pid()
            .ok_or("Trình duyệt đóng ngay sau khi mở.")?;
        *slot = Some(window);
        Ok(
            json!({"liveGame":"windowOpen","previewMode":preview,"windowPid":pid,"alreadyOpen":false}),
        )
    }

    #[cfg(not(windows))]
    async fn open_livegame_window(&self, _preview: bool) -> AppResult<Value> {
        Err("Cửa sổ phát Live tương tác hiện yêu cầu Windows.".into())
    }

    pub async fn stop_livegame(&self) -> AppResult<()> {
        let _lifecycle = self.livegame.lifecycle.lock().await;
        let cancel = self
            .livegame
            .cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
        let mut cleanup = Ok(());
        #[cfg(windows)]
        {
            let windows = std::mem::take(&mut *self.livegame.windows.lock().await);
            for window in [windows.preview, windows.broadcast].into_iter().flatten() {
                cleanup = cleanup.and(window.close().await);
            }
        }
        let speech = self.livegame.speech_task.lock().await.take();
        if let Some(speech) = speech {
            cleanup = speech.await.map_err(Into::into);
        }
        let maintenance = self.livegame.maintenance_task.lock().await.take();
        if let Some(maintenance) = maintenance {
            cleanup = cleanup.and(maintenance.await.map_err(Into::into));
        }
        let overlay = self.livegame.overlay.lock().await.take();
        if let Some(overlay) = overlay {
            overlay.stop().await;
        }
        let thread = self
            .livegame
            .thread
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(thread) = thread {
            let joined = tokio::task::spawn_blocking(move || {
                thread
                    .join()
                    .map_err(|_| "Luồng TikFinity dừng bất thường.")
            })
            .await;
            cleanup = cleanup.and(
                joined
                    .map_err(Into::into)
                    .and_then(|result| result.map_err(Into::into)),
            );
        }
        let current = self.livegame.clone();
        let db = self.database.clone();
        let finalized = tokio::task::spawn_blocking(move || {
            let flushed = current.maintain(&db, true);
            let finished = current.finish(&db);
            flushed.and(finished)
        })
        .await?;
        self.livegame.set_status("Đã dừng feed Live tương tác.");
        cleanup.and(finalized)
    }

    pub fn livegame_status(&self) -> String {
        self.livegame.status()
    }

    pub fn livegame_monitor(&self) -> LiveGameMonitor {
        self.livegame.monitor()
    }

    pub fn livegame_speech_notice(&self) -> String {
        self.livegame
            .display
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .speech
            .notice
            .clone()
    }
}
