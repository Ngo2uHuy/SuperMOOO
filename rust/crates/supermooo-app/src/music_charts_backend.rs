use super::{Backend, Events};
use chrono::{DateTime, Days, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest},
    platform,
};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    network::{account_route::read_json, router::parse_web_url},
};
use supermooo_workflows::{subtitles::atomic_write, tabular};

pub(super) const JOB: &str = "rust.musicCharts";
pub const FILTER_SETTING: &str = "viral.filter.music";
const MAX_ROWS: usize = 500;
const MAX_HISTORY: usize = 30;
const CSV_SIZE: usize = 2 * 1024 * 1024;
const HISTORY_SIZE: usize = 32 * 1024 * 1024;
const APPLE_SOURCE: &str = "https://rss.applemarketingtools.com";
const APPLE_ENDPOINT: &str = "https://rss.marketingtools.apple.com";

pub const SOURCES: [(&str, &str, &str, &str); 16] = [
    (
        "apple",
        "Apple Music",
        "https://rss.marketingtools.apple.com/",
        "Most Played chỉ công bố thứ hạng của bảng hiện tại.",
    ),
    (
        "spotify",
        "Spotify",
        "https://charts.spotify.com/",
        "Nhập CSV từ Spotify Charts để xem lượt nghe của kỳ đã chọn.",
    ),
    (
        "youtube_music",
        "YouTube Music",
        "https://charts.youtube.com/",
        "YouTube Charts công bố thứ hạng và lượt xem theo bảng.",
    ),
    (
        "tiktok",
        "TikTok",
        "https://ads.tiktok.com/business/creativecenter/inspiration/popular/music/pc/en",
        "Creative Center công bố thứ hạng và số video dùng âm thanh.",
    ),
    (
        "facebook",
        "Facebook",
        "https://www.facebook.com/sound/collection/",
        "Nhập CSV có nguồn bảng nhạc và chỉ số đã công bố.",
    ),
    (
        "soundcloud",
        "SoundCloud",
        "https://soundcloud.com/charts",
        "Nhập thứ hạng hoặc chỉ số được bảng nguồn công bố.",
    ),
    (
        "deezer",
        "Deezer",
        "https://www.deezer.com/channels/charts",
        "Nhập bảng từ nguồn và chọn đúng quốc gia.",
    ),
    (
        "melon",
        "Melon · Hàn Quốc",
        "https://www.melon.com/chart/",
        "Nhập thứ hạng tổng hợp của bảng Hàn Quốc.",
    ),
    (
        "genie",
        "Genie · Hàn Quốc",
        "https://www.genie.co.kr/chart/top200",
        "Nhập bảng Genie và ghi đúng kỳ thống kê.",
    ),
    (
        "qq",
        "QQ Music · Trung Quốc",
        "https://y.qq.com/n/ryqq/toplist",
        "Chọn bảng QQ Music và ghi đúng chỉ số của nguồn.",
    ),
    (
        "netease",
        "NetEase Cloud Music · Trung Quốc",
        "https://music.163.com/#/discover/toplist",
        "Chọn bảng NetEase và ghi đúng chỉ số của nguồn.",
    ),
    (
        "zing",
        "Zing MP3 · Việt Nam",
        "https://zingmp3.vn/zing-chart",
        "Nhập thứ hạng hoặc chỉ số công bố của #zingchart.",
    ),
    (
        "nhaccuatui",
        "NhacCuaTui · Việt Nam",
        "https://www.nhaccuatui.com/bai-hat/top-20.html",
        "Nhập bảng Top 20 và ghi rõ ngày, phạm vi.",
    ),
    (
        "line",
        "LINE Music · Nhật Bản",
        "https://music.line.me/webapp/chart",
        "Nhập bảng LINE Music với đúng kỳ của nguồn.",
    ),
    (
        "jiosaavn",
        "JioSaavn · Ấn Độ",
        "https://www.jiosaavn.com/featured-playlists",
        "Ghi rõ bảng và ngôn ngữ khi nhập dữ liệu nguồn.",
    ),
    (
        "anghami",
        "Anghami · Trung Đông/Bắc Phi",
        "https://play.anghami.com/charts",
        "Chọn đúng quốc gia và bảng do nguồn công bố.",
    ),
];

pub const COUNTRIES: [(&str, &str); 26] = [
    ("VN", "Việt Nam"),
    ("US", "Hoa Kỳ"),
    ("JP", "Nhật Bản"),
    ("KR", "Hàn Quốc"),
    ("TW", "Đài Loan"),
    ("TH", "Thái Lan"),
    ("ID", "Indonesia"),
    ("GB", "Anh"),
    ("PH", "Philippines"),
    ("MY", "Malaysia"),
    ("SG", "Singapore"),
    ("DE", "Đức"),
    ("FR", "Pháp"),
    ("BR", "Brazil"),
    ("CA", "Canada"),
    ("AU", "Úc"),
    ("CN", "Trung Quốc"),
    ("IN", "Ấn Độ"),
    ("SA", "Ả Rập Xê Út"),
    ("AE", "Các Tiểu vương quốc Ả Rập Thống nhất"),
    ("EG", "Ai Cập"),
    ("MA", "Ma Rốc"),
    ("ZA", "Nam Phi"),
    ("MX", "Mexico"),
    ("ES", "Tây Ban Nha"),
    ("IT", "Ý"),
];

pub const PERIODS: [(&str, &str); 3] = [
    ("current", "Hiện tại (kỳ do nguồn quy định)"),
    ("daily", "Theo ngày (nhập CSV)"),
    ("weekly", "Theo tuần (nhập CSV)"),
];

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Filter {
    #[serde(alias = "platform")]
    pub platform: String,
    #[serde(alias = "country")]
    pub country: String,
    #[serde(alias = "period")]
    pub period: String,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            platform: "apple".into(),
            country: "VN".into(),
            period: "current".into(),
        }
    }
}

impl Filter {
    pub fn source(
        &self,
    ) -> AppResult<&'static (&'static str, &'static str, &'static str, &'static str)> {
        SOURCES
            .iter()
            .find(|(id, ..)| *id == self.platform)
            .ok_or_else(|| "Nền tảng bảng nhạc không hợp lệ.".into())
    }

    pub fn validate(&self) -> AppResult<()> {
        self.source()?;
        if !COUNTRIES.iter().any(|(id, _)| *id == self.country)
            || !PERIODS.iter().any(|(id, _)| *id == self.period)
        {
            return Err("Quốc gia hoặc kỳ bảng nhạc không hợp lệ.".into());
        }
        Ok(())
    }

    pub fn live(&self) -> bool {
        self.platform == "apple" && self.period == "current"
    }

    pub fn source_url(&self) -> AppResult<String> {
        self.validate()?;
        Ok(if self.platform == "apple" {
            format!(
                "{APPLE_SOURCE}/api/v2/{}/music/most-played/100/songs.json",
                self.country.to_ascii_lowercase()
            )
        } else {
            self.source()?.2.into()
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Row {
    pub id: String,
    pub rank: u32,
    pub title: String,
    pub artist: String,
    pub url: String,
    pub genre: String,
    pub metric_value: Option<i64>,
    pub metric_kind: String,
    pub previous_rank: Option<u32>,
}

impl Row {
    pub fn change(&self) -> String {
        match self.previous_rank {
            Some(old) if old > self.rank => format!("↑ {}", old - self.rank),
            Some(old) if old < self.rank => format!("↓ {}", self.rank - old),
            Some(_) => "= 0".into(),
            None => "—".into(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Snapshot {
    pub filter: Filter,
    pub source_url: String,
    pub source_title: String,
    pub chart_date: Option<NaiveDate>,
    pub fetched_at: DateTime<Utc>,
    pub rows: Vec<Row>,
    #[serde(default)]
    pub from_cache: bool,
    #[serde(default)]
    pub imported: bool,
    pub compared_at: Option<NaiveDate>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub source_url: String,
    pub chart_date: Option<NaiveDate>,
    pub fetched_at: DateTime<Utc>,
    pub imported: bool,
    pub count: usize,
}

impl From<&Snapshot> for HistoryEntry {
    fn from(snapshot: &Snapshot) -> Self {
        Self {
            source_url: snapshot.source_url.clone(),
            chart_date: snapshot.chart_date,
            fetched_at: snapshot.fetched_at,
            imported: snapshot.imported,
            count: snapshot.rows.len(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Command {
    Load {
        filter: Filter,
        #[serde(default)]
        refresh: bool,
    },
    History {
        filter: Filter,
    },
    Open {
        filter: Filter,
        entry: HistoryEntry,
    },
    Import {
        filter: Filter,
        path: PathBuf,
        date: NaiveDate,
        source_url: String,
    },
    Export {
        snapshot: Box<Snapshot>,
        path: PathBuf,
        selection: Selection,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection {
    pub query: String,
    pub genre: String,
    pub limit: u32,
}

impl Selection {
    pub fn rows<'a>(&self, snapshot: &'a Snapshot) -> Vec<&'a Row> {
        let query = self.query.trim().to_lowercase();
        let genre = self.genre.trim().to_lowercase();
        snapshot
            .rows
            .iter()
            .filter(|row| {
                row.rank <= self.limit
                    && (query.is_empty()
                        || row.title.to_lowercase().contains(&query)
                        || row.artist.to_lowercase().contains(&query))
                    && (genre.is_empty() || row.genre.to_lowercase().contains(&genre))
            })
            .collect()
    }
}

#[derive(Serialize, Deserialize)]
pub struct Outcome {
    pub snapshot: Option<Snapshot>,
    pub history: Option<Vec<HistoryEntry>>,
    pub message: String,
}

impl Backend {
    pub fn submit_music_charts(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: Command,
        events: Events,
    ) -> AppResult<String> {
        let (title, lane) = match &command {
            Command::Load { .. } => ("Lấy bảng xếp hạng nhạc", JobLane::Network),
            Command::History { .. } | Command::Open { .. } => {
                ("Đọc lịch sử bảng nhạc", JobLane::Media)
            }
            Command::Import { .. } => ("Nhập bảng xếp hạng CSV", JobLane::Media),
            Command::Export { .. } => ("Xuất bảng xếp hạng nhạc", JobLane::Media),
        };
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: title.into(),
                payload: serde_json::to_value(command)?,
                lane,
                priority: supermooo_core::jobs::priority::NORMAL,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S26".into()),
            },
            false,
            events,
        )
    }

    pub(super) async fn execute_music_charts(
        &self,
        command: Command,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let requested = Utc::now();
        let _held = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(supermooo_infrastructure::cancellation::Cancelled.into()),
            held = self.music_chart_gate.lock() => held,
        };
        let home = self.paths.cache("music-charts");
        let cancel = cancel.clone();
        let result = match command {
            Command::Load { filter, refresh } => {
                let path = history_path(&home, &filter)?;
                let read_path = path.clone();
                let read_filter = filter.clone();
                let mut history =
                    tokio::task::spawn_blocking(move || read_history(&read_path, &read_filter))
                        .await??;
                if let Some(top) = history.first()
                    && (!filter.live()
                        || top.fetched_at >= requested
                        || (!refresh && requested - top.fetched_at < chrono::Duration::hours(1)))
                {
                    outcome(top.clone(), &history, true)
                } else {
                    if !filter.live() {
                        return Err(
                            "Chưa có bảng đã nhập cho phạm vi này. Mở nguồn và nhập CSV.".into(),
                        );
                    }
                    let url = filter.source_url()?;
                    // Giữ URL trong lịch sử WPF để các bảng cũ và mới vẫn so hạng được.
                    let endpoint = url.replacen(APPLE_SOURCE, APPLE_ENDPOINT, 1);
                    let route = self.network.acquire(&cancel).await?;
                    let data = route
                        .run(
                            read_json(
                                route.client.get(&endpoint).timeout(Duration::from_secs(25)),
                                CSV_SIZE,
                                &cancel,
                            ),
                            &cancel,
                        )
                        .await?;
                    drop(route);
                    let snapshot = apple_snapshot(filter, url, &data, Utc::now())?;
                    tokio::task::spawn_blocking(move || {
                        save_snapshot(&path, &snapshot, &mut history, &cancel)?;
                        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(outcome(
                            snapshot, &history, false,
                        ))
                    })
                    .await??
                }
            }
            command => {
                tokio::task::spawn_blocking(move || offline(command, &home, &cancel)).await??
            }
        };
        Ok(serde_json::to_value(result)?)
    }
}

fn offline(command: Command, home: &Path, cancel: &Cancellation) -> AppResult<Outcome> {
    cancel.check()?;
    match command {
        Command::History { filter } => {
            let history = read_history(&history_path(home, &filter)?, &filter)?;
            let message = if history.is_empty() {
                "Chưa có bảng nhạc đã lưu.".into()
            } else {
                format!("Có {} bảng nhạc đã lưu.", history.len())
            };
            Ok(Outcome {
                snapshot: None,
                history: Some(entries(&history)),
                message,
            })
        }
        Command::Open { filter, entry } => {
            let history = read_history(&history_path(home, &filter)?, &filter)?;
            let selected = history
                .iter()
                .find(|snapshot| HistoryEntry::from(*snapshot) == entry)
                .ok_or("Bảng đã thay đổi. Tải lại lịch sử.")?;
            Ok(outcome(selected.clone(), &history, true))
        }
        Command::Import {
            filter,
            path,
            date,
            source_url,
        } => {
            let history_file = history_path(home, &filter)?;
            let fetched = Utc::now();
            if date > fetched.date_naive() + Days::new(1) {
                return Err("Ngày bảng xếp hạng nằm trong tương lai.".into());
            }
            let source_url = https_url(&source_url)?;
            let source_title = format!("{} · CSV người dùng nhập", filter.source()?.1);
            let text = read_text(&path, CSV_SIZE)?;
            let rows = import_rows(&filter, date, &source_url, &text, cancel)?;
            let snapshot = Snapshot {
                filter,
                source_url,
                source_title,
                chart_date: Some(date),
                fetched_at: fetched,
                rows,
                from_cache: false,
                imported: true,
                compared_at: None,
            };
            let mut history = read_history(&history_file, &snapshot.filter)?;
            save_snapshot(&history_file, &snapshot, &mut history, cancel)?;
            Ok(outcome(snapshot, &history, false))
        }
        Command::Export {
            snapshot,
            path,
            selection,
        } => export(&path, &snapshot, &selection, cancel),
        Command::Load { .. } => unreachable!(),
    }
}

fn entries(history: &[Snapshot]) -> Vec<HistoryEntry> {
    history.iter().map(HistoryEntry::from).collect()
}

fn outcome(mut snapshot: Snapshot, history: &[Snapshot], from_cache: bool) -> Outcome {
    snapshot.from_cache = from_cache;
    compare(&mut snapshot, history);
    Outcome {
        message: format!("{} bài từ {}.", snapshot.rows.len(), snapshot.source_title),
        snapshot: Some(snapshot),
        history: Some(entries(history)),
    }
}

fn history_path(home: &Path, filter: &Filter) -> AppResult<PathBuf> {
    filter.validate()?;
    Ok(home.join(format!(
        "{}_{}_{}.json",
        filter.platform, filter.country, filter.period
    )))
}

fn read_history(path: &Path, filter: &Filter) -> AppResult<Vec<Snapshot>> {
    let text = match read_text(path, HISTORY_SIZE) {
        Ok(text) => text,
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|err| err.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(Vec::new());
        }
        Err(error) => return Err(error),
    };
    let mut history: Vec<Snapshot> = serde_json::from_str(&text)?;
    if history.len() > MAX_HISTORY {
        return Err("Lịch sử bảng nhạc vượt giới hạn.".into());
    }
    for snapshot in &mut history {
        if snapshot.filter != *filter {
            return Err("Lịch sử bảng nhạc không đúng phạm vi.".into());
        }
        web_url(&snapshot.source_url, false)?;
        validate_rows(&snapshot.rows)?;
        snapshot.rows.sort_by_key(|row| row.rank);
    }
    order(&mut history);
    Ok(history)
}

fn save_snapshot(
    path: &Path,
    snapshot: &Snapshot,
    history: &mut Vec<Snapshot>,
    cancel: &Cancellation,
) -> AppResult<()> {
    history.retain(|old| {
        old.chart_date != snapshot.chart_date
            || old.source_url != snapshot.source_url
            || old.imported != snapshot.imported
    });
    let mut stored = snapshot.clone();
    stored.from_cache = false;
    stored.compared_at = None;
    for row in &mut stored.rows {
        row.previous_rank = None;
    }
    history.push(stored);
    order(history);
    history.truncate(MAX_HISTORY);
    let data = serde_json::to_vec(history)?;
    if data.len() > HISTORY_SIZE {
        return Err("Lịch sử bảng nhạc vượt giới hạn 32 MB.".into());
    }
    cancel.check()?;
    atomic_write(path, &data)
}

fn order(history: &mut [Snapshot]) {
    history.sort_by_key(|snapshot| std::cmp::Reverse((snapshot.chart_date, snapshot.fetched_at)));
}

fn compare(current: &mut Snapshot, history: &[Snapshot]) {
    let previous = current.chart_date.and_then(|date| {
        history.iter().find(|old| {
            old.chart_date.is_some_and(|old_date| old_date < date)
                && old.filter == current.filter
                && old.source_url == current.source_url
                && old.imported == current.imported
                && old.rows[0].metric_kind == current.rows[0].metric_kind
        })
    });
    let ranks: HashMap<_, _> = previous
        .into_iter()
        .flat_map(|old| &old.rows)
        .map(|row| (row.id.as_str(), row.rank))
        .collect();
    current.compared_at = previous.and_then(|item| item.chart_date);
    for row in &mut current.rows {
        row.previous_rank = ranks.get(row.id.as_str()).copied();
    }
}

fn import_rows(
    filter: &Filter,
    date: NaiveDate,
    source_url: &str,
    text: &str,
    cancel: &Cancellation,
) -> AppResult<Vec<Row>> {
    let (columns, records) = tabular::read_csv(text, cancel)?;
    let headers: HashMap<_, _> = columns
        .iter()
        .enumerate()
        .map(|(index, header)| (header.trim().to_lowercase(), index))
        .collect();
    if headers.len() != columns.len() || columns.is_empty() {
        return Err("CSV thiếu tiêu đề hoặc có tên cột trùng.".into());
    }
    let spotify = ["track_name", "artist_names", "streams"]
        .iter()
        .all(|column| headers.contains_key(*column));
    if spotify && filter.platform != "spotify" {
        return Err("CSV Spotify chỉ được nhập khi chọn nền tảng Spotify.".into());
    }
    let rank_key = if headers.contains_key("rank") {
        "rank"
    } else {
        "position"
    };
    let (title_key, artist_key, id_key, value_key) = if spotify {
        ("track_name", "artist_names", "uri", "streams")
    } else {
        ("title", "artist", "id", "metric_value")
    };
    for key in [rank_key, title_key, artist_key] {
        if !headers.contains_key(key) {
            return Err(format!("CSV thiếu cột {key}.").into());
        }
    }
    if !spotify && !headers.contains_key("metric_kind") {
        return Err("CSV cần cột metric_kind (rank, streams, views hoặc videos).".into());
    }
    let mut rows = Vec::new();
    for (index, record) in records.iter().enumerate() {
        cancel.check()?;
        let line = index + 2;
        if record.iter().all(|cell| cell.trim().is_empty()) {
            continue;
        }
        if rows.len() >= MAX_ROWS {
            return Err(format!("Bảng nhận tối đa {MAX_ROWS} bài.").into());
        }
        let cell = |name: &str| {
            headers
                .get(name)
                .and_then(|index| record.get(*index))
                .map_or("", |value| value.trim())
        };
        for (name, expected) in [
            ("platform", filter.platform.as_str()),
            ("country", &filter.country),
            ("period", &filter.period),
            ("chart_date", &date.to_string()),
            ("source_url", source_url),
        ] {
            if headers.contains_key(name) && !cell(name).eq_ignore_ascii_case(expected) {
                return Err(format!("Dòng {line}: {name} không khớp phạm vi đang nhập.").into());
            }
        }
        let rank = cell(rank_key)
            .parse::<i32>()
            .ok()
            .filter(|rank| *rank > 0 && cell(rank_key).bytes().all(|c| c.is_ascii_digit()))
            .ok_or_else(|| format!("Dòng {line}: thứ hạng phải là số nguyên dương."))?
            as u32;
        let title = required(cell(title_key), "tên bài hát", line)?;
        let artist = required(cell(artist_key), "nghệ sĩ", line)?;
        let id = match cell(id_key) {
            "" => platform::sha256(format!("{title}\n{artist}").as_bytes())?.to_ascii_uppercase(),
            id => required(id, "id", line)?,
        };
        let metric_kind = if spotify {
            "streams".into()
        } else {
            cell("metric_kind").to_ascii_lowercase()
        };
        let metric_value = match cell(value_key) {
            "" => None,
            number if metric_kind != "rank" && number.bytes().all(|c| c.is_ascii_digit()) => Some(
                number
                    .parse::<i64>()
                    .map_err(|_| format!("Dòng {line}: chỉ số vượt giới hạn."))?,
            ),
            _ => return Err(format!(
                "Dòng {line}: chỉ số phải là số nguyên không âm. Hạng cần để trống metric_value."
            )
            .into()),
        };
        let mut url = web_url(cell("url"), true)?;
        if spotify
            && url.is_empty()
            && let Some(track) = id.strip_prefix("spotify:track:")
        {
            let mut track_url = parse_web_url("https://open.spotify.com/track/")?;
            track_url
                .path_segments_mut()
                .map_err(|_| "URL Spotify không hợp lệ.")?
                .pop_if_empty()
                .push(track);
            url = track_url.to_string();
        }
        let genre = cell("genre").to_owned();
        if genre.encode_utf16().count() > 500 {
            return Err(format!("Dòng {line}: thể loại quá dài.").into());
        }
        rows.push(Row {
            id,
            rank,
            title,
            artist,
            url,
            genre,
            metric_value,
            metric_kind,
            previous_rank: None,
        });
    }
    validate_rows(&rows)?;
    rows.sort_by_key(|row| row.rank);
    Ok(rows)
}

fn apple_snapshot(
    filter: Filter,
    source_url: String,
    data: &Value,
    fetched_at: DateTime<Utc>,
) -> AppResult<Snapshot> {
    let feed = &data["feed"];
    let results = feed["results"]
        .as_array()
        .filter(|_| {
            feed["country"]
                .as_str()
                .is_some_and(|country| country.eq_ignore_ascii_case(&filter.country))
        })
        .ok_or("Apple Music trả bảng thiếu dữ liệu hoặc sai quốc gia.")?;
    let mut rows = Vec::new();
    for (index, song) in results.iter().enumerate().take(MAX_ROWS + 1) {
        let number = index + 1;
        if song["kind"].as_str() != Some("songs") {
            return Err("Apple Music trả nội dung sai loại bảng bài hát.".into());
        }
        let text = |key| song[key].as_str().unwrap_or_default();
        let genre = song["genres"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| item["genreId"].as_str() != Some("34"))
            .filter_map(|item| item["name"].as_str().filter(|name| !name.trim().is_empty()))
            .collect::<Vec<_>>()
            .join(", ");
        rows.push(Row {
            id: required(text("id"), "id", number)?,
            rank: number as u32,
            title: required(text("name"), "tên bài hát", number)?,
            artist: required(text("artistName"), "nghệ sĩ", number)?,
            url: web_url(text("url"), true)?,
            genre,
            metric_value: None,
            metric_kind: "rank".into(),
            previous_rank: None,
        });
    }
    validate_rows(&rows)?;
    let chart_date = feed["updated"]
        .as_str()
        .and_then(|date| {
            DateTime::parse_from_rfc3339(date)
                .or_else(|_| DateTime::parse_from_rfc2822(date))
                .ok()
        })
        .map(|date| date.with_timezone(&Utc).date_naive());
    Ok(Snapshot {
        filter,
        source_url,
        source_title: "Apple Music · Most Played".into(),
        chart_date,
        fetched_at,
        rows,
        from_cache: false,
        imported: false,
        compared_at: None,
    })
}

fn validate_rows(rows: &[Row]) -> AppResult<()> {
    let Some(first) = rows.first().filter(|_| rows.len() <= MAX_ROWS) else {
        return Err(format!("Bảng cần từ 1 đến {MAX_ROWS} bài hát.").into());
    };
    let mut ids = HashSet::new();
    let mut ranks = HashSet::new();
    for row in rows {
        if !ids.insert(row.id.as_str()) || !ranks.insert(row.rank) {
            return Err("Bảng có id bài hát hoặc thứ hạng trùng.".into());
        }
        if row.metric_kind != first.metric_kind {
            return Err("Mỗi bảng chỉ được dùng một loại chỉ số.".into());
        }
        if row.rank == 0
            || row.rank > i32::MAX as u32
            || row.id.trim().is_empty()
            || row.title.trim().is_empty()
            || row.artist.trim().is_empty()
            || !matches!(
                row.metric_kind.as_str(),
                "rank" | "streams" | "views" | "videos"
            )
            || row
                .metric_value
                .is_some_and(|value| value < 0 || row.metric_kind == "rank")
        {
            return Err("Bảng chứa bài hát hoặc chỉ số không hợp lệ.".into());
        }
        web_url(&row.url, true)?;
    }
    Ok(())
}

fn required(value: &str, label: &str, line: usize) -> AppResult<String> {
    let value = value.trim();
    if value.is_empty() || value.encode_utf16().count() > 500 {
        return Err(format!("Dòng {line}: {label} cần từ 1 đến 500 ký tự.").into());
    }
    Ok(value.into())
}

fn web_url(value: &str, allow_blank: bool) -> AppResult<String> {
    let value = value.trim();
    if value.is_empty() && allow_blank {
        return Ok(String::new());
    }
    if value.encode_utf16().count() > 2048 {
        return Err("Liên kết bảng hoặc bài hát quá dài.".into());
    }
    parse_web_url(value)?;
    Ok(value.into())
}

pub fn https_url(value: &str) -> AppResult<String> {
    let value = web_url(value, false)?;
    let url = parse_web_url(&value)?;
    if url.scheme() != "https" {
        return Err("Liên kết nguồn hoặc bài hát phải dùng HTTPS.".into());
    }
    Ok(url.to_string())
}

fn read_text(path: &Path, limit: usize) -> AppResult<String> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(format!("File vượt giới hạn {} MB.", limit / (1024 * 1024)).into());
    }
    if let Some(data) = bytes
        .strip_prefix(&[0xff, 0xfe])
        .or_else(|| bytes.strip_prefix(&[0xfe, 0xff]))
    {
        let (pairs, remainder) = data.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err("File UTF-16 bị thiếu byte.".into());
        }
        let convert = if bytes[0] == 0xff {
            u16::from_le_bytes
        } else {
            u16::from_be_bytes
        };
        let text = pairs.iter().copied().map(convert).collect::<Vec<_>>();
        return Ok(String::from_utf16(&text)?);
    }
    let text = String::from_utf8(bytes)?;
    Ok(match text.strip_prefix('\u{feff}') {
        Some(text) => text.to_owned(),
        None => text,
    })
}

fn export(
    path: &Path,
    snapshot: &Snapshot,
    selection: &Selection,
    cancel: &Cancellation,
) -> AppResult<Outcome> {
    snapshot.filter.validate()?;
    validate_rows(&snapshot.rows)?;
    let rows = selection.rows(snapshot);
    if rows.is_empty() {
        return Err("Chưa có bài hát để xuất.".into());
    }
    let mut table = vec![
        [
            "Hạng",
            "Bài hát",
            "Nghệ sĩ",
            "Thể loại",
            "Loại chỉ số",
            "Giá trị",
            "Hạng kỳ trước",
            "Biến động",
            "Nền tảng",
            "Quốc gia",
            "Kỳ",
            "Ngày bảng",
            "Nguồn",
            "Lấy lúc (UTC)",
            "Liên kết bài",
        ]
        .map(str::to_owned),
    ];
    let date = snapshot
        .chart_date
        .map(|date| date.to_string())
        .unwrap_or_default();
    let fetched = snapshot.fetched_at.to_rfc3339();
    for row in &rows {
        table.push([
            row.rank.to_string(),
            row.title.clone(),
            row.artist.clone(),
            row.genre.clone(),
            row.metric_kind.clone(),
            row.metric_value
                .map(|value| value.to_string())
                .unwrap_or_default(),
            row.previous_rank
                .map(|rank| rank.to_string())
                .unwrap_or_default(),
            row.change(),
            snapshot.filter.platform.clone(),
            snapshot.filter.country.clone(),
            snapshot.filter.period.clone(),
            date.clone(),
            snapshot.source_url.clone(),
            fetched.clone(),
            row.url.clone(),
        ]);
    }
    tabular::write_named(path, &table, "Bảng xếp hạng nhạc", cancel)?;
    Ok(Outcome {
        snapshot: None,
        history: None,
        message: format!("Đã xuất {} bài vào {}.", rows.len(), path.display()),
    })
}
