pub(crate) use super::viral_backend::PLATFORMS;
use super::{
    Backend, Event, Events,
    keyword_backend::REGIONS,
    viral_backend::{Period, Query, Report, Source},
};
use chrono::{Datelike, Local, NaiveDate, NaiveTime, TimeDelta};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
};
use supermooo_data::{
    secrets::SecretStore,
    settings::{SettingsStore, field},
};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    network::{account_route::read_json, router::parse_web_url},
};

pub(super) const SECTION: &str = "viral.telegram";
pub(super) const JOB: &str = "rust.viralTelegram";
const SENT_SECTION: &str = "viral.telegram.sent";
const NOTIFY_SCOPE: &str = "notify:telegram";
const TOKEN_NAME: &str = "bot_token";
const MAX_MESSAGE: usize = 4_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub(crate) struct Settings {
    pub daily: bool,
    pub weekly: bool,
    pub monthly: bool,
    pub time: String,
    pub platforms: Vec<Source>,
    pub region: String,
    pub top: usize,
    pub include_music: bool,
    pub include_searches: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            daily: false,
            weekly: false,
            monthly: false,
            time: "08:00".into(),
            platforms: vec![Source::YouTube, Source::TikTok],
            region: "VN".into(),
            top: 10,
            include_music: true,
            include_searches: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum DuePeriod {
    Today,
    Week,
    Month,
}

fn load(settings: &SettingsStore) -> AppResult<Settings> {
    Ok(serde_json::from_value(settings.get(SECTION)?)?)
}

fn chat_id(settings: &SettingsStore) -> AppResult<String> {
    Ok(field(&settings.get("notify.telegram")?, "ChatId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .into())
}

fn save(
    database: supermooo_data::Database,
    mut config: Settings,
    chat: String,
    token: String,
) -> AppResult<()> {
    validate(&config)?;
    let time = parse_time(&config.time).ok_or("Giờ gửi dạng HH:mm, ví dụ 08:00.")?;
    config.time = time.format("%H:%M").to_string();
    config.region = config.region.trim().to_ascii_uppercase();
    config.top = config.top.clamp(1, 30);
    let chat = chat.trim();
    if chat.len() > 128 || chat.bytes().any(|byte| byte.is_ascii_whitespace()) {
        return Err("Chat ID Telegram không hợp lệ.".into());
    }
    let token = token.trim();
    if !token.is_empty() && !valid_token(token) {
        return Err("Bot Token Telegram không đúng định dạng.".into());
    }
    let mut connection = database.open()?;
    let transaction = connection
        .transaction_with_behavior(supermooo_data::rusqlite::TransactionBehavior::Immediate)?;
    SettingsStore::set_in_transaction(&transaction, SECTION, &serde_json::to_value(config)?)?;
    SettingsStore::set_in_transaction(&transaction, "notify.telegram", &json!({ "ChatId": chat }))?;
    if !token.is_empty() {
        SecretStore::set_in_transaction(&transaction, NOTIFY_SCOPE, TOKEN_NAME, token, "ok")?;
    }
    transaction.commit()?;
    Ok(())
}

fn validate(config: &Settings) -> AppResult<()> {
    if parse_time(&config.time).is_none() {
        return Err("Giờ gửi dạng HH:mm, ví dụ 08:00.".into());
    }
    if config.platforms.is_empty() && !config.include_music && !config.include_searches {
        return Err("Chọn ít nhất một nền tảng, hoặc bật bảng nhạc / top tìm kiếm.".into());
    }
    if !REGIONS
        .iter()
        .any(|(code, _)| code.eq_ignore_ascii_case(config.region.trim()))
    {
        return Err("Khu vực báo cáo không hợp lệ.".into());
    }
    Ok(())
}

pub(crate) fn load_form(backend: &Backend, runtime: &tokio::runtime::Handle, events: Events) {
    let settings = backend.settings.clone();
    let store = SecretStore::new(backend.database.clone());
    runtime.spawn_blocking(move || {
        let result = (|| -> AppResult<_> {
            Ok((
                load(&settings)?,
                chat_id(&settings)?,
                store
                    .list(NOTIFY_SCOPE)?
                    .iter()
                    .any(|key| key.name == TOKEN_NAME),
            ))
        })();
        events.send(Event::TelegramLoaded(
            result.map_err(|error| error.to_string()),
        ));
    });
}

pub(crate) fn submit_save(
    backend: &Backend,
    runtime: &tokio::runtime::Handle,
    config: Settings,
    chat: String,
    token: String,
    test_period: Option<Period>,
    events: Events,
) {
    let database = backend.database.clone();
    runtime.spawn_blocking(move || {
        let has_new_token = !token.trim().is_empty();
        let result = save(database, config, chat, token)
            .map(|()| has_new_token)
            .map_err(|error| error.to_string());
        events.send(Event::TelegramSaved(test_period, result));
    });
}

impl Backend {
    pub(crate) fn submit_telegram_report(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        period: Period,
        events: Events,
    ) -> AppResult<String> {
        if period == Period::Custom {
            return Err("Báo cáo Telegram hỗ trợ Hôm nay, Tuần hoặc Tháng.".into());
        }
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: format!("Gửi thử báo cáo Telegram · {}", period_label(period)),
                payload: json!({ "period": period }),
                lane: JobLane::Network,
                priority: priority::NORMAL,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S26".into()),
            },
            true, // Telegram có thể đã nhận tin trước khi job bị gián đoạn.
            events,
        )
    }
}

pub(crate) fn start_scheduler(
    backend: &Arc<Backend>,
    runtime: &tokio::runtime::Handle,
) -> (Cancellation, tokio::task::JoinHandle<()>) {
    let stop = Cancellation::default();
    let cancel = stop.clone();
    let backend = backend.clone();
    let task = runtime.spawn(async move {
        let mut attempts = HashMap::<DuePeriod, chrono::DateTime<chrono::Local>>::new();
        let mut interval = tokio::time::interval(Duration::from_secs(5 * 60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = interval.tick() => {}
            }
            if let Err(error) = run_due(&backend, &stop, &mut attempts).await
                && !stop.is_cancelled()
            {
                log_schedule_error(&backend, &error.to_string());
            }
        }
    });
    (cancel, task)
}

async fn run_due(
    backend: &Backend,
    cancel: &Cancellation,
    attempts: &mut HashMap<DuePeriod, chrono::DateTime<chrono::Local>>,
) -> AppResult<()> {
    let config = load(&backend.settings)?;
    let now = Local::now();
    let configured = [
        (DuePeriod::Today, config.daily),
        (DuePeriod::Week, config.weekly),
        (DuePeriod::Month, config.monthly),
    ];
    if !configured.iter().any(|(_, enabled)| *enabled) {
        return Ok(());
    }
    let store = SecretStore::new(backend.database.clone());
    let token = store.get(NOTIFY_SCOPE, TOKEN_NAME)?;
    let chat = chat_id(&backend.settings)?;
    let Some(token) = token else {
        return Ok(());
    };
    if chat.is_empty() {
        return Ok(());
    }
    let token = token.as_str()?.trim();
    for (period, enabled) in configured {
        let start = period_start(period, now.date_naive());
        if !enabled || !is_due(start, &config.time, now.naive_local()) {
            continue;
        }
        if attempts
            .get(&period)
            .is_some_and(|last| now.signed_duration_since(*last) < TimeDelta::minutes(30))
        {
            continue;
        }
        if sent_start(&backend.settings, period)? == Some(start) {
            continue;
        }
        attempts.insert(period, now);
        let viral_period = match period {
            DuePeriod::Today => Period::Today,
            DuePeriod::Week => Period::Week,
            DuePeriod::Month => Period::Month,
        };
        let result = async {
            if !valid_token(token) {
                return Err("Bot Token Telegram không đúng định dạng.".into());
            }
            let report = build_report(backend, &config, viral_period, cancel).await?;
            if report_empty(&report) && report.notes.iter().any(|note| note.is_error) {
                return Err("Các nguồn đều lỗi; chưa gửi báo cáo.".into());
            }
            send_messages(backend, token, &chat, &format_report(&report), cancel).await?;
            save_sent(&backend.settings, period, start)
        }
        .await;
        if let Err(error) = result {
            cancel.check()?;
            log_schedule_error(backend, &format!("{}: {error}", period_label(viral_period)));
        }
    }
    Ok(())
}

pub(super) async fn send_report(
    backend: &Backend,
    period: Period,
    cancel: &Cancellation,
) -> AppResult<Value> {
    let config = load(&backend.settings)?;
    validate(&config)?;
    let store = SecretStore::new(backend.database.clone());
    let token = store
        .get(NOTIFY_SCOPE, TOKEN_NAME)?
        .ok_or("Chưa cấu hình Bot Token Telegram.")?;
    let token = token.as_str()?.trim();
    if !valid_token(token) {
        return Err("Bot Token Telegram không đúng định dạng.".into());
    }
    let chat = chat_id(&backend.settings)?;
    if chat.is_empty() {
        return Err("Chưa cấu hình Chat ID Telegram.".into());
    }
    let report = build_report(backend, &config, period, cancel).await?;
    send_messages(backend, token, &chat, &format_report(&report), cancel).await?;
    Ok(json!({ "message": format!("Đã gửi báo cáo {} qua Telegram.", period_label(period)) }))
}

async fn build_report(
    backend: &Backend,
    config: &Settings,
    period: Period,
    cancel: &Cancellation,
) -> AppResult<Report> {
    let query = Query {
        period,
        region: config.region.trim().to_ascii_uppercase(),
        platforms: config.platforms.clone(),
        limit: config.top.clamp(1, 30),
        include_music: config.include_music,
        include_searches: config.include_searches && period == Period::Today,
        from: None,
        to: None,
        refresh: false,
    };
    Ok(serde_json::from_value(
        backend.execute_viral_report(query, cancel).await?,
    )?)
}

async fn send_messages(
    backend: &Backend,
    token: &str,
    chat: &str,
    message: &str,
    cancel: &Cancellation,
) -> AppResult<()> {
    if !valid_token(token) {
        return Err("Bot Token Telegram không đúng định dạng.".into());
    }
    let route = backend.network.acquire(cancel).await?;
    let url = parse_web_url(&format!("https://api.telegram.org/bot{token}/sendMessage"))?;
    for part in split_message(message)? {
        let body = route
            .client
            .post(url.clone())
            .form(&[
                ("chat_id", chat),
                ("text", part.as_str()),
                ("parse_mode", "HTML"),
                ("disable_web_page_preview", "true"),
            ])
            .timeout(Duration::from_secs(15));
        let response = route.run(read_json(body, 65_536, cancel), cancel).await?;
        if response.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err("Telegram từ chối gửi tin nhắn.".into());
        }
    }
    Ok(())
}

pub(super) async fn notify_reup(
    backend: &Backend,
    message: &str,
    media: Option<&Path>,
    cancel: &Cancellation,
) -> AppResult<()> {
    let store = SecretStore::new(backend.database.clone());
    let Some(token) = store.get(NOTIFY_SCOPE, TOKEN_NAME)? else {
        return Ok(());
    };
    let token = token.as_str()?.trim();
    if !valid_token(token) {
        return Err("Bot Token Telegram không đúng định dạng.".into());
    }
    let chat = chat_id(&backend.settings)?;
    if chat.is_empty() {
        return Ok(());
    }
    let html = escape(message);
    if let Some(path) = media
        && path
            .extension()
            .and_then(|v| v.to_str())
            .is_some_and(|ext| {
                ["mp4", "mov", "mkv"]
                    .iter()
                    .any(|kind| ext.eq_ignore_ascii_case(kind))
            })
        && let Ok(metadata) = tokio::fs::metadata(path).await
        && metadata.is_file()
        && metadata.len() < 48 * 1024 * 1024
    {
        let file = tokio::fs::File::open(path).await?;
        let part = supermooo_ai::reqwest::multipart::Part::stream_with_length(file, metadata.len())
            .file_name(
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            );
        let form = supermooo_ai::reqwest::multipart::Form::new()
            .part("video", part)
            .text("chat_id", chat.clone())
            .text("caption", message.chars().take(1024).collect::<String>());
        let route = backend.network.acquire(cancel).await?;
        let url = parse_web_url(&format!("https://api.telegram.org/bot{token}/sendVideo"))?;
        let request = route
            .client
            .post(url)
            .multipart(form)
            .timeout(Duration::from_secs(120));
        match route.run(read_json(request, 65_536, cancel), cancel).await {
            Ok(result) if result["ok"] == true => return Ok(()),
            _ => cancel.check()?,
        }
    }
    send_messages(backend, token, &chat, &html, cancel).await
}

fn valid_token(token: &str) -> bool {
    token.len() <= 256
        && token.split_once(':').is_some_and(|(id, secret)| {
            !id.is_empty()
                && id.bytes().all(|byte| byte.is_ascii_digit())
                && !secret.is_empty()
                && secret
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
}

fn log_schedule_error(backend: &Backend, message: &str) {
    use std::io::Write;
    let file = backend.paths.data_root.join("logs/native.log");
    let result = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .and_then(|mut file| writeln!(file, "{} Telegram: {message}", Local::now().to_rfc3339()));
    if let Err(error) = result {
        eprintln!("Không ghi được log Telegram: {error}");
    }
}

fn split_message(message: &str) -> AppResult<Vec<String>> {
    let mut parts = Vec::new();
    let mut current = String::new();
    for line in message.lines() {
        if line.len() > MAX_MESSAGE {
            return Err("Một dòng trong báo cáo Telegram vượt giới hạn.".into());
        }
        if !current.is_empty() && current.len() + line.len() + 1 > MAX_MESSAGE {
            parts.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(line);
    }
    if !current.is_empty() {
        parts.push(current);
    }
    Ok(parts)
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn text(value: &str, limit: usize) -> String {
    let flat = value.replace(['\r', '\n'], " ");
    let flat = flat.trim();
    match flat.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", escape(&flat[..end])),
        None => escape(flat),
    }
}

fn link(url: &str, label: &str, limit: usize) -> String {
    let label = text(label, limit);
    if url.len() <= 900
        && let Ok(url) = parse_web_url(url)
    {
        let href = escape(url.as_str());
        if href.len() <= 1_500 {
            return format!("<a href=\"{href}\">{label}</a>");
        }
    }
    label
}

fn format_report(report: &Report) -> String {
    use std::fmt::Write;
    let region = REGIONS
        .iter()
        .find(|(code, _)| *code == report.query.region)
        .map_or(report.query.region.as_str(), |(_, label)| *label);
    let mut output = format!(
        "<b>Viral {} · {}</b>\n<i>{} · {}</i>",
        period_label(report.query.period),
        escape(region),
        report
            .fetched_at
            .with_timezone(&Local)
            .format("%d/%m/%Y %H:%M"),
        report
            .query
            .platforms
            .iter()
            .map(|source| source.title())
            .collect::<Vec<_>>()
            .join(", ")
    );
    if !report.videos.is_empty() {
        output.push_str("\n\n<b>Top video</b>\n");
        for (index, video) in report.videos.iter().take(report.query.limit).enumerate() {
            let title = if video.title.trim().is_empty() {
                &video.id
            } else {
                &video.title
            };
            let _ = write!(
                output,
                "{}. [{}] {} · {} view",
                index + 1,
                video.platform.title(),
                link(&video.url, title, 90),
                video.views.map_or_else(|| "—".into(), compact_number)
            );
            if !video.author.trim().is_empty() {
                let _ = write!(output, " · {}", text(&video.author, 120));
            }
            output.push('\n');
        }
    }
    if !report.hashtags.is_empty() {
        output.push_str("\n<b>Top hashtag</b>\n");
        for (source, title) in PLATFORMS {
            for tag in report
                .hashtags
                .iter()
                .filter(|tag| tag.platform == source)
                .take(report.query.limit)
            {
                let name = if matches!(source, Source::YouTube | Source::TikTok) {
                    format!("#{}", tag.name.trim_start_matches('#'))
                } else {
                    tag.name.clone()
                };
                let _ = write!(output, "[{title}] {}", link(&tag.url, &name, 120));
                if let Some(views) = tag.views {
                    let _ = write!(output, " ({})", compact_number(views));
                }
                output.push('\n');
            }
        }
    }
    if !report.topics.is_empty() {
        output.push_str("\n<b>Chủ đề viral</b>\n");
        for topic in report.topics.iter().take(report.query.limit) {
            output.push_str(&format!(
                "{}{} · {} video · {} lượt xem\n",
                if topic.is_hashtag { "#" } else { "" },
                text(&topic.keyword, 120),
                topic.videos,
                compact_number(topic.views)
            ));
        }
    }
    if !report.searches.is_empty() {
        output.push_str("\n<b>Top tìm kiếm</b> <i>(Google Trends, 24 giờ)</i>\n");
        for (index, row) in report.searches.iter().take(report.query.limit).enumerate() {
            let _ = writeln!(
                output,
                "{}. {} · {}",
                index + 1,
                link(&row.url, &row.query, 180),
                text(row.traffic.as_deref().unwrap_or("—"), 30)
            );
        }
    }
    if !report.music.is_empty() {
        output.push_str(&format!(
            "\n<b>Top nhạc</b> <i>({}, bảng hiện tại)</i>\n",
            text(report.music_source.as_deref().unwrap_or("Apple Music"), 100)
        ));
        for song in report.music.iter().take(report.query.limit) {
            let _ = writeln!(
                output,
                "{}. {}",
                song.rank,
                link(&song.url, &format!("{} – {}", song.title, song.artist), 240)
            );
        }
    }
    if report_empty(report) {
        output.push_str("\nKhông nguồn nào trả dữ liệu cho kỳ này.\n");
    }
    for note in report.notes.iter().filter(|note| note.is_error) {
        let _ = writeln!(
            output,
            "Lỗi {}: {}",
            text(&note.platform, 60),
            text(&note.message, 200)
        );
    }
    output.trim_end().into()
}

fn report_empty(report: &Report) -> bool {
    report.videos.is_empty()
        && report.hashtags.is_empty()
        && report.topics.is_empty()
        && report.music.is_empty()
        && report.searches.is_empty()
}

fn compact_number(value: i64) -> String {
    for (divisor, unit) in [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "K")] {
        if value >= divisor {
            let amount = format!("{:.1}", value as f64 / divisor as f64);
            return format!("{}{unit}", amount.strip_suffix(".0").unwrap_or(&amount));
        }
    }
    value.to_string()
}

fn period_label(period: Period) -> &'static str {
    match period {
        Period::Today => "hôm nay",
        Period::Week => "tuần",
        Period::Month => "tháng",
        Period::Custom => "tùy chọn",
    }
}

fn parse_time(value: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(value.trim(), "%H:%M").ok()
}

fn is_due(start: NaiveDate, text: &str, now: chrono::NaiveDateTime) -> bool {
    let time = parse_time(text).unwrap_or_else(|| NaiveTime::from_hms_opt(8, 0, 0).unwrap());
    now >= start.and_time(time)
}

fn period_start(period: DuePeriod, date: NaiveDate) -> NaiveDate {
    match period {
        DuePeriod::Today => date,
        DuePeriod::Week => {
            date - chrono::Duration::days(i64::from(date.weekday().num_days_from_monday()))
        }
        DuePeriod::Month => NaiveDate::from_ymd_opt(date.year(), date.month(), 1).unwrap_or(date),
    }
}

fn sent_start(settings: &SettingsStore, period: DuePeriod) -> AppResult<Option<NaiveDate>> {
    let name = match period {
        DuePeriod::Today => "Daily",
        DuePeriod::Week => "Weekly",
        DuePeriod::Month => "Monthly",
    };
    Ok(field(&settings.get(SENT_SECTION)?, name)
        .and_then(Value::as_str)
        .and_then(|value| value.split('T').next())
        .and_then(|value| NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()))
}

fn save_sent(settings: &SettingsStore, period: DuePeriod, date: NaiveDate) -> AppResult<()> {
    let name = match period {
        DuePeriod::Today => "Daily",
        DuePeriod::Week => "Weekly",
        DuePeriod::Month => "Monthly",
    };
    settings.set_field(
        SENT_SECTION,
        name,
        Value::String(date.format("%Y-%m-%dT00:00:00").to_string()),
    )
}
