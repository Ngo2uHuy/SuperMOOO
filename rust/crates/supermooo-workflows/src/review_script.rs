use crate::{
    storyboard::{self, ReviewScene},
    subtitles::SubtitleEntry,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use supermooo_ai::llm::{ChatMessage, ChatRole, LlmRegistry, LlmRequest};
use supermooo_core::{AppResult, languages};
use supermooo_infrastructure::cancellation::Cancellation;

#[derive(Clone, Serialize, Deserialize)]
pub struct ScriptStyle {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub prompt: Option<String>,
}
impl ScriptStyle {
    pub fn prompt_text(&self) -> &str {
        self.prompt.as_deref().unwrap_or(&self.label)
    }
}
pub fn styles() -> AppResult<Vec<ScriptStyle>> {
    Ok(serde_json::from_str(include_str!(
        "../../../../src/SuperMOOO.Workflows/Review/script_styles.json"
    ))?)
}
pub struct ScriptRequest<'a> {
    pub movie_name: &'a str,
    pub entries: &'a [SubtitleEntry],
    pub style: &'a str,
    pub num_scenes: usize,
    pub scene_seconds: f64,
    pub language: &'a str,
    pub movie_seconds: f64,
    pub provider: Option<&'a str>,
    pub model: Option<String>,
}
pub async fn generate(
    llm: &LlmRegistry,
    custom: &str,
    r: ScriptRequest<'_>,
    cancel: &Cancellation,
) -> AppResult<Vec<ReviewScene>> {
    if !(1..=50).contains(&r.num_scenes)
        || !r.scene_seconds.is_finite()
        || r.scene_seconds <= 0.0
        || !r.movie_seconds.is_finite()
        || r.movie_seconds <= 0.0
    {
        return Err("Số cảnh từ 1–50; nhịp cảnh và thời lượng phim phải là số dương.".into());
    }
    if r.entries.is_empty() {
        return Err("Phim không có nội dung thoại để tóm tắt.".into());
    }
    let transcript = r
        .entries
        .iter()
        .map(|e| format!("[{:.1}-{:.1}] {}", e.start, e.end, e.display()))
        .collect::<Vec<_>>()
        .join("\n");
    let values = [
        ("transcript", transcript),
        ("numScenes", r.num_scenes.to_string()),
        ("language", languages::text_language(r.language)?),
        ("style", r.style.into()),
        ("sceneSeconds", format!("{:.0}", r.scene_seconds)),
        ("movieName", r.movie_name.into()),
    ];
    let prompt = render_prompt(custom, &values);
    let raw = llm
        .complete(
            r.provider,
            &LlmRequest {
                messages: vec![ChatMessage {
                    role: ChatRole::User,
                    content: prompt,
                }],
                model: r.model,
                max_tokens: 8192,
                temperature: 0.7,
                json_output: true,
            },
            cancel,
        )
        .await?;
    let lines = parse_lines(&raw.text)
        .into_iter()
        .take(r.num_scenes)
        .collect::<Vec<_>>();
    if lines.is_empty() {
        return Err("AI không tạo được kịch bản; thử lại hoặc đổi model.".into());
    }
    let pace = r.scene_seconds.min(r.movie_seconds / lines.len() as f64);
    Ok(lines
        .into_iter()
        .enumerate()
        .map(|(i, narration)| ReviewScene {
            start: i as f64 * pace,
            end: (i + 1) as f64 * pace,
            narration,
            ..Default::default()
        })
        .collect())
}
pub fn parse_lines(raw: &str) -> Vec<String> {
    let parsed = (|| -> Option<Vec<String>> {
        let value: Value = serde_json::from_str(storyboard::clean_json(raw)).ok()?;
        let rows = value
            .as_array()
            .or_else(|| value.get("scenes")?.as_array())?;
        rows.iter()
            .map(|row| {
                row.as_str()
                    .or_else(|| row.get("narration")?.as_str())
                    .map(str::trim)
                    .map(str::to_owned)
            })
            .collect::<Option<Vec<_>>>()
    })();
    match parsed {
        Some(rows) => rows.into_iter().filter(|s| !s.is_empty()).collect(),
        None => raw
            .lines()
            .map(|line| {
                let text = line
                    .trim()
                    .trim_start_matches(|c: char| c.is_whitespace() || "-•*".contains(c));
                let digits = text.bytes().take_while(u8::is_ascii_digit).count();
                if digits > 0
                    && text
                        .as_bytes()
                        .get(digits)
                        .is_some_and(|c| b".):".contains(c))
                {
                    text[digits + 1..].trim()
                } else {
                    text
                }
            })
            .filter(|s| s.encode_utf16().count() > 12)
            .map(str::to_owned)
            .collect(),
    }
}
pub fn render_prompt(custom: &str, values: &[(&str, String)]) -> String {
    const FORMAT: &str = "Trả đúng một JSON object {\"scenes\":[\"lời bình cảnh 1\", \"lời bình cảnh 2\"]}. Chỉ trả nội dung lời bình, không giải thích.";
    let mut template = if custom.trim().is_empty() {
        format!(
            "Bạn là biên kịch review phim chuyên nghiệp hàng triệu view trên YouTube. Hãy tạo {{numScenes}} câu lời bình tóm tắt phim cực kỳ cuốn hút bằng {{language}}, phong cách: {{style}}. Mỗi câu tương ứng 1 phân cảnh khoảng {{sceneSeconds}} giây. Ngắn gọn, hấp dẫn, theo sát diễn biến phim. {FORMAT} Tên phim: {{movieName}}. Chỉ dùng diễn biến có trong nội dung sau, không tự bịa:\n{{transcript}}"
        )
    } else {
        custom.into()
    };
    let lower = template.to_ascii_lowercase();
    if !lower.contains("json") || !lower.contains("scenes") {
        template.push('\n');
        template.push_str(FORMAT);
    }
    if !template.to_ascii_lowercase().contains("{transcript}") {
        template
            .push_str("\nChỉ dùng diễn biến có trong nội dung sau, không tự bịa:\n{transcript}");
    }
    let mut output = String::new();
    let mut rest = template.as_str();
    while let Some(at) = rest.find('{') {
        output.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(end) = rest.find('}')
            && let Some((_, value)) = values
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(&rest[1..end]))
        {
            output.push_str(value);
            rest = &rest[end + 1..];
        } else {
            output.push('{');
            rest = &rest[1..];
        }
    }
    output.push_str(rest);
    output
}
