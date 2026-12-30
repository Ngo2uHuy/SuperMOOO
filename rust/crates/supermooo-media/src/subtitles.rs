use serde::{Deserialize, Deserializer, Serialize, de::Error};
use supermooo_core::AppResult;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StylePreset {
    pub id: String,
    pub name: String,
    pub style: Style,
}
pub fn presets() -> AppResult<&'static [StylePreset]> {
    static ALL: std::sync::OnceLock<Result<Vec<StylePreset>, String>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../../src/SuperMOOO.Media/Presets/subtitle_styles.json"
        ))
        .map_err(|e| e.to_string())
    })
    .as_ref()
    .map(Vec::as_slice)
    .map_err(|e| e.clone().into())
}

pub fn time(value: &serde_json::Value) -> Result<f64, String> {
    let seconds = match value {
        serde_json::Value::Number(n) => n.as_f64().ok_or("Mốc thời gian không hợp lệ.")?,
        serde_json::Value::String(s) => {
            let (negative, s) = s
                .strip_prefix('-')
                .map_or((false, s.as_str()), |s| (true, s));
            let parts = s.split(':').collect::<Vec<_>>();
            if parts.len() != 3 {
                return Err("Mốc thời gian phải có dạng hh:mm:ss.".into());
            }
            let (days, hours) = parts[0].split_once('.').unwrap_or(("0", parts[0]));
            let days = days.parse::<u32>().map_err(|_| "Số ngày không hợp lệ.")?;
            let hours = hours.parse::<u32>().map_err(|_| "Số giờ không hợp lệ.")?;
            let minutes = parts[1]
                .parse::<u32>()
                .map_err(|_| "Số phút không hợp lệ.")?;
            let seconds = parts[2]
                .parse::<f64>()
                .map_err(|_| "Số giây không hợp lệ.")?;
            if minutes >= 60 || !(0.0..60.0).contains(&seconds) {
                return Err("Mốc thời gian không hợp lệ.".into());
            }
            let total = f64::from(days) * 86400.0
                + f64::from(hours) * 3600.0
                + f64::from(minutes) * 60.0
                + seconds;
            if negative { -total } else { total }
        }
        _ => return Err("Mốc thời gian không hợp lệ.".into()),
    };
    if !seconds.is_finite() || seconds.abs() > 86400.0 * 365.0 {
        return Err("Mốc thời gian vượt giới hạn.".into());
    }
    Ok(seconds)
}
pub fn seconds<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    time(&serde_json::Value::deserialize(d)?).map_err(D::Error::custom)
}
pub fn optional_seconds<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    Option::<serde_json::Value>::deserialize(d)?
        .as_ref()
        .map(time)
        .transpose()
        .map_err(D::Error::custom)
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Word {
    #[serde(alias = "Text")]
    pub text: String,
    #[serde(alias = "Start", deserialize_with = "seconds")]
    pub start: f64,
    #[serde(alias = "End", deserialize_with = "seconds")]
    pub end: f64,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Cue {
    #[serde(alias = "Index")]
    pub index: usize,
    #[serde(alias = "Start", deserialize_with = "seconds")]
    pub start: f64,
    #[serde(alias = "End", deserialize_with = "seconds")]
    pub end: f64,
    #[serde(alias = "Text")]
    pub text: String,
    #[serde(alias = "Words")]
    pub words: Option<Vec<Word>>,
    #[serde(alias = "Style")]
    pub style: Option<Style>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Document {
    #[serde(alias = "Cues")]
    pub cues: Vec<Cue>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Style {
    #[serde(alias = "fontName")]
    pub font_name: String,
    #[serde(alias = "fontSize")]
    pub font_size: i32,
    #[serde(alias = "primaryColor")]
    pub primary_color: String,
    #[serde(alias = "outlineColor")]
    pub outline_color: String,
    #[serde(alias = "outline")]
    pub outline: i32,
    #[serde(alias = "marginV")]
    pub margin_v: i32,
    #[serde(alias = "alignment")]
    pub alignment: String,
    #[serde(alias = "backColor")]
    pub back_color: String,
    #[serde(alias = "backOpacity")]
    pub back_opacity: f64,
    #[serde(alias = "boxBackground")]
    pub box_background: bool,
    #[serde(alias = "bold")]
    pub bold: bool,
    #[serde(alias = "positionY")]
    pub position_y: Option<f64>,
    #[serde(alias = "karaokeColor")]
    pub karaoke_color: Option<String>,
    #[serde(alias = "boxLeft")]
    pub box_left: Option<f64>,
    #[serde(alias = "boxWidth")]
    pub box_width: Option<f64>,
    #[serde(alias = "wordPop")]
    pub word_pop: bool,
}
impl Default for Style {
    fn default() -> Self {
        Self {
            font_name: "Arial".into(),
            font_size: 48,
            primary_color: "#FFFFFF".into(),
            outline_color: "#000000".into(),
            outline: 2,
            margin_v: 40,
            alignment: "bottom".into(),
            back_color: "#000000".into(),
            back_opacity: 0.5,
            box_background: false,
            bold: false,
            position_y: None,
            karaoke_color: None,
            box_left: None,
            box_width: None,
            word_pop: false,
        }
    }
}
pub struct AssOptions {
    pub width: i32,
    pub height: i32,
    pub source_time: bool,
    pub trim_start: f64,
    pub speed: f64,
    pub duration: f64,
}
pub fn color(hex: &str, alpha: u8, fallback: &str) -> String {
    let h = hex.trim().trim_start_matches('#');
    let h = if h.len() == 8 && h.is_ascii() {
        &h[2..]
    } else {
        h
    };
    let h = if h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()) {
        h
    } else {
        fallback.trim_start_matches('#')
    };
    format!("&H{alpha:02X}{}{}{}", &h[4..6], &h[2..4], &h[..2]).to_uppercase()
}
pub fn escape(text: &str) -> String {
    text.replace(['{', '}', '\\'], "")
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .replace('\n', "\\N")
}
pub(crate) fn stamp(seconds: f64) -> String {
    let cs = (seconds.max(0.0) * 100.0).round_ties_even() as u64;
    format!(
        "{}:{:02}:{:02}.{:02}",
        cs / 360000,
        cs / 6000 % 60,
        cs / 100 % 60,
        cs % 100
    )
}
fn margins(s: &Style, width: i32) -> (i32, i32) {
    let (Some(x), Some(w)) = (s.box_left, s.box_width) else {
        let m = (f64::from(width) * 0.05).round_ties_even() as i32;
        return (m, m);
    };
    let x = x.clamp(0.0, 95.0);
    let w = w.clamp(5.0, 100.0 - x);
    (
        (f64::from(width) * x / 100.0).round_ties_even() as i32,
        (f64::from(width) * (100.0 - x - w) / 100.0).round_ties_even() as i32,
    )
}
fn style_line(name: &str, s: &Style, o: &AssOptions) -> AppResult<String> {
    if !(1..=1000).contains(&s.font_size)
        || !s.back_opacity.is_finite()
        || [s.position_y, s.box_left, s.box_width]
            .into_iter()
            .flatten()
            .any(|n| !n.is_finite())
        || s.font_name.contains(['\r', '\n'])
    {
        return Err("Kiểu phụ đề không hợp lệ.".into());
    }
    let back = color(
        &s.back_color,
        ((1.0 - s.back_opacity.clamp(0.0, 1.0)) * 255.0).round_ties_even() as u8,
        "#000000",
    );
    let primary = color(
        s.karaoke_color.as_deref().unwrap_or(&s.primary_color),
        0,
        "#FFFFFF",
    );
    let secondary = color(&s.primary_color, 0, "#FFFFFF");
    let outline = if s.box_background {
        back.clone()
    } else {
        color(&s.outline_color, 0, "#000000")
    };
    let align = if s.position_y.is_some() {
        2
    } else {
        match s.alignment.to_lowercase().as_str() {
            "top" => 8,
            "middle" | "center" => 5,
            _ => 2,
        }
    };
    let margin_v = s.position_y.map_or(s.margin_v, |y| {
        (f64::from(o.height) * (1.0 - y / 100.0).max(0.04)).round_ties_even() as i32
    });
    let (left, right) = margins(s, o.width);
    Ok(format!(
        "Style: {name},{},{},{primary},{secondary},{outline},{back},{},0,0,0,100,100,0,0,{},{},0,{align},{left},{right},{margin_v},1\n",
        s.font_name.replace(',', " "),
        s.font_size,
        if s.bold { -1 } else { 0 },
        if s.box_background { 3 } else { 1 },
        if s.box_background {
            6
        } else {
            s.outline.clamp(0, 20)
        }
    ))
}
fn wrapped(text: &str, width: i32, s: &Style) -> String {
    escape(text)
        .split(' ')
        .map(|word| break_long(word, f64::from(width), s))
        .collect::<Vec<_>>()
        .join(" ")
}
fn break_long(token: &str, width: f64, style: &Style) -> String {
    let chars = token.chars().collect::<Vec<_>>();
    let char_width = |ch: char| {
        if supermooo_core::text::width(&ch.to_string()) == 0 {
            return 0.0;
        }
        let factor = if matches!(ch, '\u{1100}'..='\u{11ff}'|'\u{2e80}'..='\u{a4cf}'|'\u{ac00}'..='\u{d7a3}'|'\u{f900}'..='\u{faff}'|'\u{fe30}'..='\u{fe4f}'|'\u{ff00}'..='\u{ff60}'|'\u{ffe0}'..='\u{ffe6}')
        {
            1.0
        } else {
            (if style.bold { 0.58 } else { 0.55 }) * ch.len_utf16() as f64
        };
        f64::from(style.font_size) * factor
    };
    let total = chars.iter().copied().map(char_width).sum::<f64>();
    if total <= width || chars.len() < 2 {
        return token.into();
    }
    let target = total / (total / width).ceil();
    let mut lines = Vec::new();
    let mut line: Vec<char> = Vec::new();
    let mut acc = 0.0;
    let punctuation = |ch| "、。，．！？；：」』）,!?។៕ฯ".contains(ch);
    let can_break = |i: usize| {
        !supermooo_core::text::closing(chars[i])
            && (i == 0 || !supermooo_core::text::no_break(chars[i - 1], chars[i]))
    };
    for (i, &ch) in chars.iter().enumerate() {
        let mut ahead = false;
        let mut estimated = acc;
        for &next in &chars[i..] {
            estimated += char_width(next);
            if estimated > width {
                break;
            }
            if punctuation(next) {
                ahead = true;
                break;
            }
        }
        if !line.is_empty() && acc + char_width(ch) > target * 1.02 && can_break(i) && !ahead {
            let mut cut = line.len();
            let mut before = 0.0;
            for (k, &c) in line.iter().enumerate() {
                before += char_width(c);
                if punctuation(c) && before >= target * 0.5 {
                    cut = k + 1;
                }
            }
            lines.push(line[..cut].iter().collect::<String>());
            line.drain(..cut);
            acc = line.iter().copied().map(char_width).sum();
        }
        line.push(ch);
        acc += char_width(ch);
        if punctuation(ch) && acc >= target * 0.85 && i + 1 < chars.len() && can_break(i + 1) {
            lines.push(line.iter().collect());
            line.clear();
            acc = 0.0;
        }
    }
    if !line.is_empty() {
        lines.push(line.iter().collect());
    }
    lines.join("\\N")
}
pub fn ass(document: &Document, style: &Style, o: &AssOptions) -> AppResult<String> {
    if o.width < 2
        || o.height < 2
        || !o.speed.is_finite()
        || o.speed <= 0.0
        || !o.trim_start.is_finite()
        || !o.duration.is_finite()
        || o.duration <= 0.0
        || document.cues.len() > 100_000
    {
        return Err("Thông số phụ đề không hợp lệ.".into());
    }
    let mut result = format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: {}\nPlayResY: {}\nWrapStyle: 0\nScaledBorderAndShadow: yes\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n",
        o.width, o.height
    );
    result.push_str(&style_line("Default", style, o)?);
    let mut events = "\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n".to_owned();
    for (i, c) in document.cues.iter().enumerate() {
        if !c.start.is_finite() || !c.end.is_finite() || c.end < c.start || c.text.len() > 200_000 {
            return Err("Mốc hoặc nội dung phụ đề không hợp lệ.".into());
        }
        let map = |t: f64| {
            if o.source_time {
                ((t - o.trim_start) / o.speed).max(0.0)
            } else {
                t.max(0.0)
            }
        };
        let (start, end) = (map(c.start), map(c.end).min(o.duration));
        if end <= start || c.text.trim().is_empty() {
            continue;
        }
        let effective = c.style.as_ref().unwrap_or(style);
        let name = if c.style.is_some() {
            let name = format!("S{i}");
            result.push_str(&style_line(&name, effective, o)?);
            name
        } else {
            "Default".into()
        };
        let (l, r) = margins(effective, o.width);
        let width = (o.width - l - r).max(1);
        let text = if effective.karaoke_color.is_some() {
            let spread;
            let words = if let Some(words) = &c.words {
                words.as_slice()
            } else {
                let total = c
                    .text
                    .split_whitespace()
                    .map(|t| t.encode_utf16().count())
                    .sum::<usize>()
                    .max(1);
                let mut cursor = c.start;
                spread = c
                    .text
                    .split_whitespace()
                    .map(|text| {
                        let start = cursor;
                        cursor +=
                            (c.end - c.start) * text.encode_utf16().count() as f64 / total as f64;
                        Word {
                            text: text.into(),
                            start,
                            end: cursor,
                        }
                    })
                    .collect::<Vec<_>>();
                &spread
            };
            let speed = if o.source_time { o.speed } else { 1.0 };
            let mut text = String::new();
            if let Some(first) = words.first() {
                let lead = (first.start - c.start) / speed;
                if lead > 0.01 {
                    text.push_str(&format!(
                        "{{\\k{}}}",
                        (lead * 100.0).round_ties_even() as u64
                    ));
                }
            }
            for (j, w) in words.iter().enumerate() {
                if !w.start.is_finite() || !w.end.is_finite() {
                    return Err("Mốc từng từ không hợp lệ.".into());
                }
                let next = words.get(j + 1).map_or(c.end, |w| w.start);
                let cs = (((next - w.start) / speed).max(0.01) * 100.0).round_ties_even() as u64;
                text.push_str(&format!("{{\\kf{cs}"));
                if effective.word_pop {
                    let at =
                        (((w.start - c.start) / speed).max(0.0) * 1000.0).round_ties_even() as u64;
                    text.push_str(&format!(
                        "\\t({at},{},\\fscx115\\fscy115)\\t({},{},\\fscx100\\fscy100)",
                        at + 50,
                        at + 50,
                        at + 120
                    ));
                }
                text.push('}');
                text.push_str(&wrapped(w.text.trim(), width, effective));
                if j + 1 < words.len() {
                    text.push(' ');
                }
            }
            if words.is_empty() {
                escape(&c.text)
            } else {
                text
            }
        } else {
            c.text
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .split('\n')
                .map(|line| wrapped(line, width, effective))
                .collect::<Vec<_>>()
                .join("\\N")
        };
        events.push_str(&format!(
            "Dialogue: 0,{},{},{name},,0,0,0,,{text}\n",
            stamp(start),
            stamp(end)
        ));
    }
    result.push_str(&events);
    Ok(result)
}
