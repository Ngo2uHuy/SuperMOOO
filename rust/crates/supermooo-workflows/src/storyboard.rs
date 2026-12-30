use crate::subtitles::SubtitleEntry;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use supermooo_ai::llm::{ChatMessage, ChatRole, LlmRegistry, LlmRequest};
use supermooo_core::{AppResult, languages};
use supermooo_infrastructure::cancellation::Cancellation;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReviewScene {
    #[serde(alias = "Start")]
    pub start: f64,
    #[serde(alias = "End")]
    pub end: f64,
    #[serde(alias = "Caption")]
    pub caption: String,
    #[serde(alias = "Narration")]
    pub narration: String,
    #[serde(alias = "Dialog")]
    pub dialog: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryWindow {
    pub start: f64,
    pub end: f64,
    pub text: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StoryboardOptions {
    pub mode: String,
    pub target_seconds: f64,
    pub ai: bool,
    pub style: String,
    pub language: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub lessons: Option<String>,
}
impl Default for StoryboardOptions {
    fn default() -> Self {
        Self {
            mode: "summary".into(),
            target_seconds: 60.0,
            ai: false,
            style: "Kịch tính".into(),
            language: "vi".into(),
            provider_id: None,
            model: None,
            lessons: None,
        }
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryboardResult {
    pub scenes: Vec<ReviewScene>,
    pub method: String,
    pub duration: f64,
    pub source_windows: usize,
}

pub fn windows(entries: &[SubtitleEntry], source_duration: f64) -> AppResult<Vec<StoryWindow>> {
    if !source_duration.is_finite() || source_duration <= 0.0 {
        return Err("Thời lượng nguồn phải là số dương hữu hạn.".into());
    }
    let mut sorted = entries.iter().collect::<Vec<_>>();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut windows = Vec::<StoryWindow>::new();
    for entry in sorted {
        if !entry.start.is_finite()
            || !entry.end.is_finite()
            || entry.start < 0.0
            || entry.end <= entry.start
            || entry.end > source_duration + 0.02
        {
            return Err("Mốc thoại vượt nguồn hoặc không hợp lệ.".into());
        }
        let text = entry.display().trim();
        if text.is_empty() {
            continue;
        }
        if let Some(last) = windows.last_mut()
            && entry.end - last.start <= 15.0
            && entry.start - last.end < 2.0
        {
            last.end = last.end.max(entry.end);
            last.text.push(' ');
            last.text.push_str(text);
            continue;
        }
        let mut cursor = entry.start;
        while cursor < entry.end - 0.08 {
            windows.push(StoryWindow {
                start: cursor,
                end: entry.end.min(cursor + 15.0),
                text: take_utf16(text, 4000),
            });
            cursor += 15.0;
            if windows.len() > 3000 {
                return Err("Nội dung thoại quá nhiều đoạn; chọn một phần phim để xử lý.".into());
            }
        }
    }
    Ok(windows)
}
pub async fn build(
    llm: &LlmRegistry,
    windows: &[StoryWindow],
    options: &StoryboardOptions,
    cancel: &Cancellation,
) -> AppResult<StoryboardResult> {
    cancel.check()?;
    if !["summary", "review", "highlights"].contains(&options.mode.as_str())
        || !options.target_seconds.is_finite()
        || !(5.0..=1800.0).contains(&options.target_seconds)
    {
        return Err("Chọn kiểu dựng và thời lượng từ 5 đến 1.800 giây.".into());
    }
    if windows.is_empty() {
        return Err("Nhập SRT hoặc nhận diện thoại trước khi dựng tóm tắt.".into());
    }
    if windows.len() > 3000 {
        return Err("Nội dung thoại quá nhiều đoạn; chọn một phần phim để xử lý.".into());
    }
    for w in windows {
        if !w.start.is_finite() || !w.end.is_finite() || w.start < 0.0 || w.end - w.start < 0.08 {
            return Err("Mốc cảnh không hợp lệ.".into());
        }
    }
    let picks = if options.ai {
        ask_ai(llm, windows, options, cancel).await?
    } else {
        distribute(windows, options.target_seconds)
    };
    let mut remaining = options.target_seconds;
    let mut scenes = Vec::new();
    for (index, narration) in picks {
        let w = &windows[index];
        let end = w.end.min(w.start + remaining);
        let seconds = end - w.start;
        if seconds < 0.08
            || (!narration.is_empty() && end < w.end && seconds < (w.end - w.start).min(1.5))
        {
            break;
        }
        let caption = if end < w.end {
            trim_to_fraction(&w.text, seconds / (w.end - w.start))
        } else {
            w.text.clone()
        };
        scenes.push(ReviewScene {
            start: w.start,
            end,
            caption,
            narration,
            dialog: String::new(),
        });
        remaining -= seconds;
    }
    Ok(StoryboardResult {
        scenes,
        method: if options.ai {
            "ai"
        } else {
            "transcript_excerpts"
        }
        .into(),
        duration: ((options.target_seconds - remaining) * 1000.0).round_ties_even() / 1000.0,
        source_windows: windows.len(),
    })
}
fn distribute(windows: &[StoryWindow], target: f64) -> Vec<(usize, String)> {
    let average = windows.iter().map(|w| w.end - w.start).sum::<f64>() / windows.len() as f64;
    let count = windows
        .len()
        .min(200)
        .min((target / average).ceil().max(1.0) as usize);
    (0..count)
        .map(|i| {
            let at = if windows.len() == 1 {
                0
            } else {
                (i as f64 * (windows.len() - 1) as f64 / (count - 1).max(1) as f64)
                    .round_ties_even() as usize
            };
            (at, String::new())
        })
        .collect()
}
fn trim_to_fraction(text: &str, fraction: f64) -> String {
    let words = text
        .split(' ')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let keep = ((words.len() as f64 * fraction).ceil() as usize).clamp(1, words.len().max(1));
    words.into_iter().take(keep).collect::<Vec<_>>().join(" ")
}
async fn ask_ai(
    llm: &LlmRegistry,
    windows: &[StoryWindow],
    o: &StoryboardOptions,
    cancel: &Cancellation,
) -> AppResult<Vec<(usize, String)>> {
    let task = match o.mode.as_str() {
        "summary" => "tóm tắt diễn biến theo thứ tự",
        "review" => "viết review có nhận xét",
        _ => "lấy các điểm nổi bật",
    };
    let payload = windows
        .iter()
        .enumerate()
        .map(|(i, w)| json!({"id":i,"start":w.start,"end":w.end,"text":w.text}))
        .collect::<Vec<_>>();
    let prompt = format!(
        "Dựa DUY NHẤT vào các đoạn thoại có ID bên dưới, chọn cảnh để {task}. Thời lượng tổng tối đa {:.0} giây. Phong cách {}. Viết lời bình bằng {}. Trả đúng một JSON object {{\"scenes\":[{{\"id\":0,\"narration\":\"lời bình ngắn\"}}]}}. Không bịa sự kiện ngoài thoại, không thay ID, tối đa 200 cảnh.\n{}",
        o.target_seconds,
        o.style,
        languages::text_language(&o.language)?,
        serde_json::to_string(&payload)?
    );
    if prompt.encode_utf16().count() > 150_000 {
        return Err("Nội dung quá dài cho một lượt AI; chọn phần phim ngắn hơn.".into());
    }
    let mut messages = Vec::new();
    if let Some(lessons) = o.lessons.as_ref().filter(|s| !s.trim().is_empty()) {
        messages.push(ChatMessage {
            role: ChatRole::System,
            content: lessons.clone(),
        });
    }
    messages.push(ChatMessage {
        role: ChatRole::User,
        content: prompt,
    });
    let raw = llm
        .complete(
            o.provider_id.as_deref(),
            &LlmRequest {
                messages,
                model: o.model.clone(),
                max_tokens: 8192,
                temperature: 0.5,
                json_output: true,
            },
            cancel,
        )
        .await?;
    let mut picks = parse_picks(&raw.text, windows.len())?;
    if o.mode == "summary" {
        picks.sort_by_key(|(i, _)| *i);
    }
    Ok(picks)
}
pub fn clean_json(raw: &str) -> &str {
    let mut text = raw.trim();
    if text.starts_with("```") {
        text = text
            .find('\n')
            .map_or_else(|| text.trim_start_matches('`'), |n| &text[n + 1..])
            .trim_end_matches(['`', '\n', '\r', ' ']);
    }
    match (text.find(['{', '[']), text.rfind(['}', ']'])) {
        (Some(first), Some(last)) if last > first => &text[first..=last],
        _ => text,
    }
}
pub fn parse_picks(raw: &str, window_count: usize) -> AppResult<Vec<(usize, String)>> {
    const INVALID: &str = "AI trả kịch bản không hợp lệ; chưa áp dụng thay đổi.";
    let value: Value = serde_json::from_str(clean_json(raw)).map_err(|_| INVALID)?;
    let rows = value
        .as_array()
        .or_else(|| value.get("scenes").and_then(Value::as_array))
        .ok_or(INVALID)?;
    if rows.is_empty() || rows.len() > 200 {
        return Err(INVALID.into());
    }
    let mut seen = HashSet::new();
    let mut picks = Vec::new();
    for row in rows {
        let id = row
            .get("id")
            .and_then(Value::as_u64)
            .and_then(|i| usize::try_from(i).ok())
            .ok_or(INVALID)?;
        let narration = row
            .get("narration")
            .and_then(Value::as_str)
            .ok_or(INVALID)?;
        if id >= window_count
            || !seen.insert(id)
            || narration.trim().is_empty()
            || narration.encode_utf16().count() > 2000
        {
            return Err(INVALID.into());
        }
        picks.push((id, narration.trim().into()));
    }
    Ok(picks)
}
pub(crate) fn take_utf16(text: &str, max: usize) -> String {
    let mut count = 0;
    text.chars()
        .take_while(|c| {
            count += c.len_utf16();
            count <= max
        })
        .collect()
}
