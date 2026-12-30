use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use supermooo_core::{AppResult, platform};
use supermooo_data::settings::field;
use supermooo_infrastructure::live_events::Event;

pub(crate) const MAX_RULES: usize = 100;
pub(crate) const ACTIONS: [(&str, &str); 10] = [
    ("incense", "Dâng hương"),
    ("bow", "Lễ Phật"),
    ("lotus", "Hoa sen"),
    ("festival", "Đại lễ"),
    ("chant", "Niệm Phật"),
    ("heart", "Hoa sen bay"),
    ("spark", "Lấp lánh"),
    ("outfit", "Đổi áo lam ↔ vàng"),
    ("bell", "Thỉnh chuông"),
    ("mo", "Gõ mõ"),
];

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct LiveRule {
    #[serde(alias = "Id")]
    pub id: String,
    #[serde(alias = "Enabled")]
    pub enabled: bool,
    #[serde(alias = "Source")]
    pub source: String,
    #[serde(alias = "GiftId")]
    pub gift_id: String,
    #[serde(alias = "Trigger")]
    pub trigger: String,
    #[serde(rename = "match", alias = "Match")]
    pub match_mode: String,
    #[serde(alias = "Action")]
    pub action: String,
    #[serde(alias = "Label")]
    pub label: String,
    #[serde(alias = "CooldownSeconds")]
    pub cooldown_seconds: u32,
}

impl Default for LiveRule {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: true,
            source: "gift".into(),
            gift_id: String::new(),
            trigger: String::new(),
            match_mode: "exact".into(),
            action: "incense".into(),
            label: String::new(),
            cooldown_seconds: 30,
        }
    }
}

impl LiveRule {
    fn clean(&mut self, ids: &mut HashSet<String>) -> AppResult<()> {
        let token = |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_');
        self.id = self.id.chars().filter(|&ch| token(ch)).take(64).collect();
        if self.id.is_empty() || ids.contains(&self.id) {
            self.id = platform::new_id()?;
        }
        ids.insert(self.id.clone());
        if self.source != "chat" {
            self.source = "gift".into();
        }
        self.gift_id = self
            .gift_id
            .chars()
            .filter(|&ch| token(ch))
            .take(64)
            .collect();
        self.trigger = cut(&self.trigger, 300)
            .split(',')
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .take(20)
            .collect::<Vec<_>>()
            .join(", ");
        if self.match_mode != "contains" {
            self.match_mode = "exact".into();
        }
        self.action = self
            .action
            .chars()
            .filter(|&ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
            .take(32)
            .collect();
        if self.action.is_empty() {
            self.action = "incense".into();
        }
        self.label = cut(&self.label, 40);
        self.cooldown_seconds = self.cooldown_seconds.min(3600);
        Ok(())
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct GiftBand {
    #[serde(alias = "MinCoins")]
    pub min_coins: u32,
    #[serde(alias = "Action")]
    pub action: String,
    #[serde(alias = "Label")]
    pub label: String,
}

impl Default for GiftBand {
    fn default() -> Self {
        Self {
            min_coins: 1,
            action: "incense".into(),
            label: "Dâng hương".into(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct RuleSettings {
    pub rules: Vec<LiveRule>,
    pub commands_per_minute: u32,
    pub gift_rules: Vec<GiftBand>,
}

impl Default for RuleSettings {
    fn default() -> Self {
        Self {
            rules: vec![
                LiveRule {
                    id: "chat-doi-ao".into(),
                    source: "chat".into(),
                    trigger: "!doi, !đổi, đổi áo".into(),
                    action: "outfit".into(),
                    label: "Đổi áo".into(),
                    ..LiveRule::default()
                },
                LiveRule {
                    id: "chat-thinh-chuong".into(),
                    source: "chat".into(),
                    trigger: "thỉnh chuông, !chuong".into(),
                    match_mode: "contains".into(),
                    action: "bell".into(),
                    label: "Thỉnh chuông".into(),
                    cooldown_seconds: 60,
                    ..LiveRule::default()
                },
            ],
            commands_per_minute: 20,
            gift_rules: [
                (1, "incense", "Dâng hương"),
                (5, "bow", "Lễ Phật"),
                (10, "lotus", "Hoa sen"),
                (100, "festival", "Đại lễ"),
            ]
            .into_iter()
            .map(|(min_coins, action, label)| GiftBand {
                min_coins,
                action: action.into(),
                label: label.into(),
            })
            .collect(),
        }
    }
}

impl RuleSettings {
    pub(crate) fn from_settings(value: &Value) -> AppResult<Self> {
        let mut settings = Self::default();
        if let Some(rules) = field(value, "Rules").filter(|rules| !rules.is_null()) {
            settings.rules = serde_json::from_value::<Vec<Option<LiveRule>>>(rules.clone())?
                .into_iter()
                .flatten()
                .collect();
        }
        if let Some(gifts) = field(value, "GiftRules").filter(|rules| !rules.is_null()) {
            settings.gift_rules = serde_json::from_value(gifts.clone())?;
        }
        if let Some(limit) = field(value, "CommandsPerMinute").and_then(Value::as_u64) {
            settings.commands_per_minute = limit.min(120) as u32;
        }
        settings.validate()?;
        Ok(settings)
    }

    pub(crate) fn validate(&mut self) -> AppResult<()> {
        if self.rules.len() > MAX_RULES {
            return Err("Tối đa 100 luật quà và bình luận.".into());
        }
        self.commands_per_minute = self.commands_per_minute.clamp(1, 120);
        let mut ids = HashSet::new();
        for rule in &mut self.rules {
            rule.clean(&mut ids)?;
        }
        let mut levels = HashSet::new();
        if self.gift_rules.is_empty() || self.gift_rules.len() > 12 {
            return Err("Cần từ 1 đến 12 mức quà.".into());
        }
        for band in &mut self.gift_rules {
            if !(1..=1_000_000).contains(&band.min_coins)
                || !levels.insert(band.min_coins)
                || !matches!(
                    band.action.as_str(),
                    "incense" | "bow" | "lotus" | "festival"
                )
            {
                return Err(
                    "Mức quà phải từ 1 đến 1.000.000, có số xu riêng và hiệu ứng hợp lệ.".into(),
                );
            }
            band.label = cut(&band.label, 40);
        }
        Ok(())
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ThemeAction {
    pub id: String,
    pub label: String,
    pub icon: String,
    pub effect: String,
    pub sound: String,
    pub speech: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct GiftAlias {
    aliases: Vec<String>,
    action: String,
    label: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Title {
    min: i64,
    label: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct RuleTheme {
    actions: Vec<ThemeAction>,
    gift_aliases: Vec<GiftAlias>,
    titles: Vec<Title>,
}

impl RuleTheme {
    pub fn load(value: Value) -> AppResult<Self> {
        let mut theme = serde_json::from_value::<Self>(value)?;
        let mut ids = HashSet::new();
        theme.actions.retain(|action| {
            valid_action_id(&action.id) && !built_in(&action.id) && ids.insert(action.id.clone())
        });
        theme.actions.truncate(32);
        for action in &mut theme.actions {
            action.label = cut(&action.label, 40);
            action.icon = cut(&action.icon, 8);
            action.speech = cut(&action.speech, 200);
            if !matches!(
                action.effect.as_str(),
                "incense" | "bow" | "lotus" | "festival" | "chant" | "heart" | "spark"
            ) {
                action.effect = "lotus".into();
            }
            if !matches!(action.sound.as_str(), "bell" | "mo" | "gong") {
                action.sound.clear();
            }
        }
        theme
            .gift_aliases
            .retain(|alias| valid_action_id(&alias.action));
        theme.gift_aliases.truncate(200);
        for alias in &mut theme.gift_aliases {
            alias.aliases.truncate(20);
            for key in &mut alias.aliases {
                *key = fold(&cut(key, 60));
            }
            alias.aliases.retain(|key| !key.is_empty());
            alias.label = cut(&alias.label, 40);
        }
        theme.titles.retain(|title| {
            (1..=1_000_000_000).contains(&title.min) && !title.label.trim().is_empty()
        });
        theme.titles.sort_by_key(|title| title.min);
        theme.titles.dedup_by_key(|title| title.min);
        theme.titles.truncate(10);
        for title in &mut theme.titles {
            title.label = cut(&title.label, 24);
        }
        Ok(theme)
    }

    pub(crate) fn actions(&self) -> Vec<(&str, &str)> {
        ACTIONS
            .iter()
            .copied()
            .filter(|(id, _)| built_in(id) || self.action(id).is_some())
            .chain(
                self.actions
                    .iter()
                    .filter(|action| !matches!(action.id.as_str(), "bell" | "mo"))
                    .map(|action| (action.id.as_str(), action.label.as_str())),
            )
            .collect()
    }

    pub fn action(&self, id: &str) -> Option<&ThemeAction> {
        self.actions.iter().find(|action| action.id == id)
    }

    pub fn label(&self, id: &str) -> &str {
        self.action(id)
            .map(|action| action.label.as_str())
            .filter(|label| !label.is_empty())
            .or_else(|| {
                ACTIONS
                    .iter()
                    .find(|(action, _)| *action == id)
                    .map(|(_, label)| *label)
            })
            .unwrap_or("Quà")
    }

    pub fn title(&self, coins: i64) -> Option<&str> {
        self.titles
            .iter()
            .rev()
            .find(|title| coins >= title.min)
            .map(|title| title.label.as_str())
    }
}

fn built_in(id: &str) -> bool {
    matches!(
        id,
        "incense" | "bow" | "lotus" | "festival" | "chant" | "heart" | "spark" | "outfit"
    )
}

fn valid_action_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'_')
}

struct CompiledRule {
    rule: LiveRule,
    triggers: Vec<String>,
}

impl CompiledRule {
    fn matches(&self, text: &str) -> bool {
        self.triggers
            .iter()
            .any(|key| self.rule.match_mode == "contains" && text.contains(key) || text == key)
    }
}

#[derive(Default)]
pub(crate) struct RuleBook {
    pub theme: RuleTheme,
    rules: Vec<CompiledRule>,
    command_limit: usize,
    commands: VecDeque<i64>,
    cooldowns: HashMap<(String, String), i64>,
    bands: Vec<GiftBand>,
}

pub(crate) struct GiftMatch {
    pub action: String,
    pub label: String,
    pub matched: bool,
}

impl RuleBook {
    pub fn set(&mut self, settings: RuleSettings) {
        self.command_limit = settings.commands_per_minute as usize;
        self.bands = settings.gift_rules;
        self.rules = settings
            .rules
            .into_iter()
            .filter(|rule| rule.enabled)
            .map(|rule| {
                let mut seen = HashSet::new();
                let triggers = rule
                    .trigger
                    .split(',')
                    .map(fold)
                    .filter(|key| !key.is_empty() && seen.insert(key.clone()))
                    .collect();
                CompiledRule { rule, triggers }
            })
            .collect();
    }

    pub fn gift(&self, event: &Event) -> Option<GiftMatch> {
        let rules = self.rules.iter().filter(|rule| rule.rule.source == "gift");
        let id_match = (!event.gift_id.is_empty())
            .then(|| {
                rules
                    .clone()
                    .find(|rule| rule.rule.gift_id == event.gift_id)
            })
            .flatten();
        let name = fold(&event.gift_name);
        if let Some(rule) = id_match.or_else(|| rules.clone().find(|rule| rule.matches(&name))) {
            return Some(self.gift_match(&rule.rule.action, &rule.rule.label, true));
        }
        if let Some(alias) = self
            .theme
            .gift_aliases
            .iter()
            .find(|alias| alias.aliases.iter().any(|key| key == &name))
        {
            return Some(self.gift_match(&alias.action, &alias.label, true));
        }
        self.bands
            .iter()
            .filter(|band| band.min_coins <= event.coins)
            .max_by_key(|band| band.min_coins)
            .map(|band| self.gift_match(&band.action, &band.label, false))
    }

    pub fn coins_for(&self, action: &str) -> u32 {
        self.bands
            .iter()
            .find(|band| band.action == action)
            .map_or(1, |band| band.min_coins)
    }

    fn gift_match(&self, action: &str, label: &str, matched: bool) -> GiftMatch {
        let action = if self.knows(action) {
            action
        } else {
            "incense"
        };
        let label = if label.is_empty() {
            self.theme.label(action)
        } else {
            label
        };
        GiftMatch {
            action: action.into(),
            label: label.into(),
            matched,
        }
    }

    pub fn knows(&self, action: &str) -> bool {
        built_in(action) || self.theme.action(action).is_some()
    }

    pub fn chat(&self, text: &str) -> Option<LiveRule> {
        let text = fold(text);
        self.rules
            .iter()
            .find(|entry| entry.rule.source == "chat" && entry.matches(&text))
            .map(|entry| entry.rule.clone())
    }

    pub fn allow_chat(&mut self, rule: &LiveRule, user: &str, now: i64, preview: bool) -> bool {
        if !self.knows(&rule.action) {
            return false;
        }
        if preview {
            return true;
        }
        let key = (user.to_owned(), rule.id.clone());
        if self
            .cooldowns
            .get(&key)
            .is_some_and(|last| now - last < i64::from(rule.cooldown_seconds) * 1000)
        {
            return false;
        }
        while self.commands.front().is_some_and(|old| now - old >= 60_000) {
            self.commands.pop_front();
        }
        if self.commands.len() >= self.command_limit {
            return false;
        }
        if self.cooldowns.len() >= 20_000 {
            self.cooldowns.retain(|_, at| now - *at < 3_600_000);
            if self.cooldowns.len() >= 20_000 {
                self.cooldowns.clear();
            }
        }
        self.commands.push_back(now);
        self.cooldowns.insert(key, now);
        true
    }
}

pub(crate) fn cut(text: &str, max: usize) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(max)
        .collect::<String>()
        .trim()
        .into()
}

pub(crate) fn fold(text: &str) -> String {
    let text = platform::decompose_text(text).unwrap_or_else(|_| text.to_owned());
    let lowered = text.chars().filter(|ch| !matches!(u32::from(*ch), 0x0300..=0x036f | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff | 0x20d0..=0x20ff | 0xfe20..=0xfe2f))
        .flat_map(|ch| if matches!(ch, 'đ' | 'Đ') { 'd'.to_lowercase() } else { ch.to_lowercase() })
        .collect::<String>();
    lowered.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ObservedGift {
    pub gift_id: String,
    pub gift_name: String,
    pub image: String,
    pub coins: u32,
    pub last_seen: chrono::DateTime<chrono::Utc>,
}

impl ObservedGift {
    fn key(&self) -> String {
        if self.gift_id.is_empty() {
            format!("name:{}", fold(&self.gift_name))
        } else {
            self.gift_id.clone()
        }
    }
}

pub(crate) struct GiftCatalog {
    path: PathBuf,
    rows: HashMap<String, ObservedGift>,
    changed: Option<Instant>,
}

impl GiftCatalog {
    pub fn read(data: &Path) -> AppResult<Self> {
        let path = data.join("livegame/observed-gifts.json");
        let mut rows = HashMap::new();
        if path.is_file() {
            if std::fs::metadata(&path)?.len() > 2 * 1024 * 1024 {
                return Err("Danh sách quà đã thấy vượt 2 MiB.".into());
            }
            let bytes = std::fs::read(&path)?;
            let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
            let mut saved = serde_json::from_slice::<Vec<Option<ObservedGift>>>(bytes)?
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            saved.sort_by_key(|gift| std::cmp::Reverse(gift.last_seen));
            for mut gift in saved.into_iter().take(500) {
                gift.gift_id = cut(&gift.gift_id, 64);
                gift.gift_name = cut(&gift.gift_name, 100);
                if gift.gift_id.is_empty() && gift.gift_name.is_empty() {
                    continue;
                }
                if gift.gift_name.is_empty() {
                    gift.gift_name = "Quà".into();
                }
                gift.coins = gift.coins.min(1_000_000);
                if !gift.image.starts_with("https://") || gift.image.len() > 2048 {
                    gift.image.clear();
                }
                rows.entry(gift.key()).or_insert(gift);
            }
        }
        Ok(Self {
            path,
            rows,
            changed: None,
        })
    }

    pub fn list(&self) -> Vec<ObservedGift> {
        let mut rows: Vec<_> = self.rows.values().cloned().collect();
        rows.sort_by_cached_key(|gift| (gift.coins, fold(&gift.gift_name)));
        rows
    }

    pub fn observe(&mut self, event: &Event) {
        let gift_id = cut(&event.gift_id, 64);
        let gift_name = cut(&event.gift_name, 100);
        if gift_id.is_empty() && gift_name.is_empty() {
            return;
        }
        let mut gift = ObservedGift {
            gift_id,
            gift_name,
            image: String::new(),
            coins: event.coins.min(1_000_000),
            last_seen: chrono::Utc::now(),
        };
        let key = gift.key();
        if let Some(old) = self.rows.get(&key) {
            if gift.gift_name.is_empty() {
                gift.gift_name.clone_from(&old.gift_name);
            }
            if gift.coins == 0 {
                gift.coins = old.coins;
            }
            gift.image.clone_from(&old.image);
        }
        if event.gift_image.starts_with("https://") && event.gift_image.len() <= 2048 {
            gift.image.clone_from(&event.gift_image);
        }
        if gift.gift_name.is_empty() {
            gift.gift_name = "Quà".into();
        }
        self.rows.insert(key, gift);
        if self.rows.len() > 500
            && let Some(old) = self
                .rows
                .iter()
                .min_by_key(|(_, gift)| gift.last_seen)
                .map(|(key, _)| key.clone())
        {
            self.rows.remove(&old);
        }
        self.changed.get_or_insert_with(Instant::now);
    }

    pub fn flush(&mut self, force: bool) -> AppResult<()> {
        if self
            .changed
            .is_none_or(|at| !force && at.elapsed() < Duration::from_secs(3))
        {
            return Ok(());
        }
        let mut rows: Vec<_> = self.rows.values().collect();
        rows.sort_by_key(|gift| std::cmp::Reverse(gift.last_seen));
        supermooo_workflows::subtitles::atomic_write(
            &self.path,
            &serde_json::to_vec_pretty(&rows)?,
        )?;
        self.changed = None;
        Ok(())
    }
}

type GiftKey = (String, String);

#[derive(Default)]
pub(crate) struct Streaks {
    open: HashMap<GiftKey, (Event, Instant, u32)>,
    settled: HashMap<GiftKey, (u32, Instant)>,
}

impl Streaks {
    pub fn ingest(&mut self, mut event: Event) -> Option<Event> {
        let name = if event.gift_id.is_empty() {
            format!("name:{}", event.gift_name)
        } else {
            event.gift_id.clone()
        };
        let key = (event.user_id.clone(), name);
        if event.repeat_end {
            let remaining = if let Some((open, _, counted)) = self.open.remove(&key) {
                event
                    .repeat_count
                    .max(open.repeat_count)
                    .saturating_sub(counted)
            } else if let Some((counted, _)) = self.settled.remove(&key) {
                event.repeat_count.saturating_sub(counted)
            } else {
                event.repeat_count
            };
            event.repeat_count = remaining;
            return (remaining > 0).then_some(event);
        }
        let counted = if let Some((_, _, counted)) = self.open.get(&key) {
            *counted
        } else {
            if self.open.len() >= 5000 {
                return None;
            }
            self.settled.remove(&key).map_or(0, |(counted, _)| {
                if event.repeat_count > counted {
                    counted
                } else {
                    0
                }
            })
        };
        self.open.insert(key, (event, Instant::now(), counted));
        None
    }

    pub fn finish_expired(&mut self, force: bool) -> Vec<Event> {
        self.settled
            .retain(|_, (_, at)| at.elapsed() < Duration::from_secs(60));
        let mut events = Vec::new();
        self.open.retain(|key, (event, at, counted)| {
            if !force && at.elapsed() <= Duration::from_secs(4) {
                return true;
            }
            self.settled
                .insert(key.clone(), (event.repeat_count, Instant::now()));
            let count = event.repeat_count.saturating_sub(*counted);
            if count > 0 {
                let mut event = event.clone();
                event.repeat_count = count;
                event.repeat_end = true;
                events.push(event);
            }
            false
        });
        events
    }
}
