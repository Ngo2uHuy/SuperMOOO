use super::{Backend, Events};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use supermooo_core::AppResult;
use supermooo_core::jobs::{JobLane, JobRequest, priority};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    network::{
        account_route::{HttpStatus, read_body},
        router::{GlobalHttp, parse_web_url},
    },
};

pub(super) const JOB: &str = "rust.keywordAnalysis";
const BASE: &str = "https://trends.google.com/trends/api/";

pub const CACHE_TTL: chrono::Duration = chrono::Duration::minutes(30);
pub const FILTER_KEY: &str = "viral.filter.keywords";
pub const REGIONS: [(&str, &str); 16] = [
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
];
pub const PERIODS: [(&str, &str); 5] = [
    ("now 1-d", "24 giờ qua"),
    ("now 7-d", "7 ngày qua"),
    ("today 1-m", "30 ngày qua"),
    ("today 3-m", "90 ngày qua"),
    ("today 12-m", "12 tháng qua"),
];
pub const CATEGORIES: [(i32, &str); 10] = [
    (0, "Tất cả danh mục"),
    (71, "Ẩm thực & đồ uống"),
    (3, "Nghệ thuật & giải trí"),
    (8, "Trò chơi"),
    (18, "Mua sắm"),
    (20, "Thể thao"),
    (67, "Du lịch"),
    (45, "Sức khỏe"),
    (958, "Việc làm & giáo dục"),
    (5, "Máy tính & điện tử"),
];

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct Filter {
    pub platform: String,
    pub keyword: String,
    pub region: String,
    pub period: String,
    pub category: i32,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryRow {
    pub query: String,
    pub interest: Option<i32>,
    pub growth: Option<f64>,
    pub breakout: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Result {
    pub filter: Filter,
    pub top: Vec<QueryRow>,
    pub rising: Vec<QueryRow>,
    pub fetched_at: DateTime<Utc>,
    pub from_cache: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum Command {
    Load {
        filter: Filter,
        #[serde(default)]
        refresh: bool,
    },
    Export {
        result: Box<Result>,
        path: PathBuf,
        rising: bool,
    },
}

impl Filter {
    pub fn validate(&self) -> AppResult<()> {
        if self.platform != "youtube" {
            return Err("Google Trends chỉ hỗ trợ tìm kiếm YouTube trong tab này.".into());
        }
        let keyword = self.keyword.trim();
        if keyword.is_empty() || keyword.encode_utf16().count() > 200 {
            return Err("Nhập từ khóa từ 1 đến 200 ký tự.".into());
        }
        if !PERIODS.iter().any(|(key, _)| *key == self.period) {
            return Err("Khoảng thời gian Google Trends không hợp lệ.".into());
        }
        if !CATEGORIES.iter().any(|(key, _)| *key == self.category) {
            return Err("Danh mục Google Trends không hợp lệ.".into());
        }
        if !self.region.is_empty() && !REGIONS.iter().any(|(key, _)| *key == self.region) {
            return Err("Khu vực Google Trends không hợp lệ.".into());
        }
        Ok(())
    }

    pub fn source_url(&self) -> AppResult<String> {
        let mut url = parse_web_url("https://trends.google.com/trends/explore")?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("q", self.keyword.trim());
            query.append_pair("geo", &self.region);
            query.append_pair("date", &self.period);
            query.append_pair("cat", &self.category.to_string());
            query.append_pair("gprop", "youtube");
            query.append_pair("hl", "vi");
        }
        Ok(url.to_string())
    }
}

impl Backend {
    pub fn submit_keyword(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: Command,
        events: Events,
    ) -> AppResult<String> {
        let load = matches!(command, Command::Load { .. });
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: if load {
                    "Phân tích từ khóa Google Trends"
                } else {
                    "Xuất phân tích từ khóa"
                }
                .into(),
                payload: serde_json::to_value(command)?,
                lane: if load {
                    JobLane::Network
                } else {
                    JobLane::Media
                },
                priority: priority::NORMAL,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S26".into()),
            },
            false,
            events,
        )
    }

    pub(super) async fn execute_keyword(
        &self,
        command: Command,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let (mut filter, refresh) = match command {
            Command::Load { filter, refresh } => (filter, refresh),
            Command::Export {
                result,
                path,
                rising,
            } => {
                let cancel = cancel.clone();
                return tokio::task::spawn_blocking(move || {
                    export(*result, &path, rising, &cancel)
                })
                .await?;
            }
        };
        filter.keyword = filter.keyword.trim().into();
        filter.validate()?;
        let now = Utc::now();
        let cache = self.keyword_cache.lock().await;
        if !refresh
            && let Some(cached) = cache.get(&filter)
            && now.signed_duration_since(cached.fetched_at) < CACHE_TTL
        {
            return Ok(serde_json::to_value(Result {
                from_cache: true,
                ..cached.clone()
            })?);
        }
        drop(cache);

        let route = self.network.acquire(cancel).await?;
        let mut explore_url = parse_web_url(&format!("{BASE}explore"))?;
        let request = json!({
            "comparisonItem":[{
                "keyword":filter.keyword.trim(),
                "time":filter.period,
                "geo":filter.region
            }],
            "category":filter.category,
            "property":"youtube"
        });
        {
            let mut query = explore_url.query_pairs_mut();
            query.append_pair("hl", "en-US");
            query.append_pair("tz", "-420");
            query.append_pair("req", &request.to_string());
        }
        let explore = read_wire(&route, explore_url.as_str(), cancel).await?;
        let widgets = explore["widgets"]
            .as_array()
            .ok_or("Google Trends thiếu danh sách widget.")?;
        let widget = widgets.iter().find(|widget| {
            widget["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("RELATED_QUERIES"))
        });
        let Some(widget) = widget else {
            drop(route);
            return Ok(serde_json::to_value(Result {
                filter,
                top: vec![],
                rising: vec![],
                fetched_at: now,
                from_cache: false,
            })?);
        };
        let widget_request = widget["request"]
            .as_object()
            .ok_or("Google Trends thiếu request liên quan.")?;
        let token = widget["token"]
            .as_str()
            .ok_or("Google Trends thiếu token truy vấn liên quan.")?;
        let mut related_url = parse_web_url(&format!("{BASE}widgetdata/relatedsearches"))?;
        {
            let mut query = related_url.query_pairs_mut();
            query.append_pair("hl", "en-US");
            query.append_pair("tz", "-420");
            query.append_pair("req", &Value::Object(widget_request.clone()).to_string());
            query.append_pair("token", token);
        }
        let data = read_wire(&route, related_url.as_str(), cancel).await?;
        drop(route);
        let (top, rising) = rankings(&data)?;
        let fetched_at = Utc::now();
        let result = Result {
            filter: filter.clone(),
            top,
            rising,
            fetched_at,
            from_cache: false,
        };
        let mut cache = self.keyword_cache.lock().await;
        cache.retain(|_, value| fetched_at.signed_duration_since(value.fetched_at) < CACHE_TTL);
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(filter, result.clone());
        Ok(serde_json::to_value(result)?)
    }
}

async fn read_wire(route: &GlobalHttp, url: &str, cancel: &Cancellation) -> AppResult<Value> {
    let body = route.run(
        read_body(
            route.client.get(url)
                .header("Referer", "https://trends.google.com/")
                .header("Accept", "application/json")
                .header("User-Agent", USER_AGENT)
                .timeout(Duration::from_secs(15)),
            2 * 1024 * 1024, cancel,
        ), cancel,
    ).await.map_err(|error| {
        if error.downcast_ref::<HttpStatus>().is_some_and(|status| matches!(status.0.as_u16(), 403 | 429)) {
            format!("Google Trends đang giới hạn hoặc từ chối truy cập. Hãy thử lại sau hoặc bấm Mở nguồn. {error}").into()
        } else {
            error
        }
    })?;
    parse_payload(&body)
}

fn rankings(data: &Value) -> AppResult<(Vec<QueryRow>, Vec<QueryRow>)> {
    let lists = data
        .pointer("/default/rankedList")
        .and_then(Value::as_array)
        .ok_or("Google Trends trả cấu trúc truy vấn liên quan không đúng.")?;
    let top = read_list(lists, 0, false)?;
    let rising = read_list(lists, 1, true)?;
    let mut growth = HashMap::new();
    for row in &rising {
        growth.entry(row.query.to_lowercase()).or_insert(row);
    }
    let mut scores = HashMap::new();
    for row in &top {
        scores
            .entry(row.query.to_lowercase())
            .or_insert(row.interest);
    }
    let top = top
        .into_iter()
        .map(|mut row| {
            if let Some(other) = growth.get(&row.query.to_lowercase()) {
                row.growth = other.growth;
                row.breakout = other.breakout;
            }
            row
        })
        .collect::<Vec<_>>();
    let rising = rising
        .into_iter()
        .map(|mut row| {
            row.interest = scores.get(&row.query.to_lowercase()).copied().flatten();
            row
        })
        .collect::<Vec<_>>();
    Ok((top, rising))
}

pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

fn parse_payload(body: &[u8]) -> AppResult<Value> {
    let text = std::str::from_utf8(body)?.trim_start();
    let text = text
        .strip_prefix(")]}'")
        .map_or(text, |text| text.trim_start_matches([',', '\r', '\n', ' ']));
    serde_json::from_str(text).map_err(|_| {
        "Google Trends trả cấu trúc khác dự kiến. Hãy mở nguồn hoặc thử lại sau.".into()
    })
}

fn read_list(lists: &[Value], index: usize, rising: bool) -> AppResult<Vec<QueryRow>> {
    let Some(list) = lists.get(index) else {
        return Ok(Vec::new());
    };
    let values = list["rankedKeyword"]
        .as_array()
        .ok_or("Google Trends thiếu bảng truy vấn.")?;
    let mut rows = Vec::new();
    for value in values {
        let query = value["query"]
            .as_str()
            .ok_or("Google Trends thiếu tên truy vấn.")?
            .trim();
        if query.is_empty() {
            continue;
        }
        let number = value["value"]
            .as_f64()
            .or_else(|| value["value"].as_str()?.parse().ok());
        let breakout = rising
            && value["formattedValue"]
                .as_str()
                .is_some_and(|value| value.eq_ignore_ascii_case("Breakout"));
        if let Some(number) = number
            && (!number.is_finite() || (!rising && !(0.0..=100.0).contains(&number)))
        {
            return Err("Google Trends trả chỉ số không hợp lệ.".into());
        }
        rows.push(QueryRow {
            query: query.into(),
            interest: number.filter(|_| !rising).map(|number| number as i32),
            growth: number.filter(|_| rising && !breakout),
            breakout,
        });
    }
    Ok(rows)
}

pub fn change(row: &QueryRow) -> String {
    if row.breakout {
        "Đột phá".into()
    } else {
        row.growth.map_or_else(
            || "—".into(),
            |growth| {
                if growth > 0.0 {
                    format!("+{growth}%")
                } else {
                    format!("{growth}%")
                }
            },
        )
    }
}

fn export(
    result: Result,
    path: &std::path::Path,
    rising: bool,
    cancel: &Cancellation,
) -> AppResult<Value> {
    result.filter.validate()?;
    let rows = if rising { &result.rising } else { &result.top };
    if rows.is_empty() {
        return Err("Chưa có kết quả để xuất.".into());
    }
    let url = result.filter.source_url()?;
    let mut table = vec![
        [
            "Hạng",
            "Truy vấn",
            "Mức quan tâm (0–100)",
            "Tăng trưởng",
            "Nền tảng",
            "Từ khoá gốc",
            "Khu vực",
            "Thời gian",
            "Danh mục",
            "Nguồn",
            "Lấy lúc (UTC)",
        ]
        .map(str::to_owned),
    ];
    for (index, row) in rows.iter().enumerate() {
        table.push([
            (index + 1).to_string(),
            row.query.clone(),
            row.interest
                .map_or_else(|| "—".into(), |score| score.to_string()),
            change(row),
            result.filter.platform.clone(),
            result.filter.keyword.clone(),
            result.filter.region.clone(),
            result.filter.period.clone(),
            result.filter.category.to_string(),
            url.clone(),
            result.fetched_at.to_rfc3339(),
        ]);
    }
    supermooo_workflows::tabular::write_named(path, &table, "Phân tích từ khoá", cancel)?;
    Ok(json!({"message":format!("Đã xuất {} truy vấn vào {}.", rows.len(), path.display())}))
}
