use serde::{Deserialize, Serialize};
use std::{cmp::Ordering, path::Path};
use supermooo_ai::asr::Transcript;
use supermooo_ai::translation::{
    LocalMtTranslator, TranslateOptions, TranslationBackend, TranslationProgress, TranslatorRouter,
};
use supermooo_core::AppResult;
use supermooo_infrastructure::cancellation::Cancellation;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleEntry {
    #[serde(alias = "Start")]
    pub start: f64,
    #[serde(alias = "End")]
    pub end: f64,
    #[serde(default, alias = "Text", deserialize_with = "string_or_empty")]
    pub text: String,
    #[serde(default, alias = "Translation", deserialize_with = "string_or_empty")]
    pub translation: String,
    #[serde(default, alias = "Words")]
    pub words: Option<Vec<WordTiming>>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WordTiming {
    #[serde(alias = "Start", with = "dotnet_duration")]
    pub start: f64,
    #[serde(alias = "End", with = "dotnet_duration")]
    pub end: f64,
    #[serde(alias = "Text")]
    pub text: String,
    #[serde(alias = "Probability")]
    pub probability: f64,
}
impl SubtitleEntry {
    pub fn display(&self) -> &str {
        if self.translation.trim().is_empty() {
            &self.text
        } else {
            &self.translation
        }
    }
}
fn string_or_empty<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

pub fn from_transcript(transcript: &Transcript) -> Vec<SubtitleEntry> {
    transcript
        .segments
        .iter()
        .map(|segment| SubtitleEntry {
            start: round_ms(segment.start),
            end: round_ms(segment.end),
            text: segment.text.trim().into(),
            translation: String::new(),
            words: if segment.words.is_empty() {
                None
            } else {
                Some(
                    segment
                        .words
                        .iter()
                        .map(|word| WordTiming {
                            start: word.start,
                            end: word.end,
                            text: word.text.clone(),
                            probability: word.probability,
                        })
                        .collect(),
                )
            },
        })
        .collect()
}

pub async fn translate_all(
    translator: &LocalMtTranslator,
    entries: &[SubtitleEntry],
    options: &TranslateOptions,
    progress: Option<TranslationProgress>,
    cancel: &Cancellation,
) -> AppResult<Vec<SubtitleEntry>> {
    let indices: Vec<_> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| !entry.text.trim().is_empty())
        .map(|(index, _)| index)
        .collect();
    let texts = indices
        .iter()
        .map(|index| entries[*index].text.clone())
        .collect::<Vec<_>>();
    let translated = translator
        .translate(&texts, options, progress, cancel)
        .await?;
    apply_translations(entries, indices, translated)
}
pub async fn translate_all_routed(
    translator: &TranslatorRouter,
    backend: TranslationBackend,
    entries: &[SubtitleEntry],
    options: &TranslateOptions,
    progress: Option<TranslationProgress>,
    cancel: &Cancellation,
) -> AppResult<Vec<SubtitleEntry>> {
    let indices: Vec<_> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| !entry.text.trim().is_empty())
        .map(|(index, _)| index)
        .collect();
    let texts = indices
        .iter()
        .map(|index| entries[*index].text.clone())
        .collect::<Vec<_>>();
    let translated = translator
        .translate(backend, &texts, options, progress, cancel)
        .await?;
    apply_translations(entries, indices, translated)
}
pub async fn translate_pending_routed(
    translator: &TranslatorRouter,
    backend: TranslationBackend,
    entries: &[SubtitleEntry],
    options: &TranslateOptions,
    progress: Option<TranslationProgress>,
    cancel: &Cancellation,
) -> AppResult<Vec<SubtitleEntry>> {
    let mut indices = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if !entry.text.trim().is_empty()
            && (entry.translation.trim().is_empty()
                || !supermooo_core::languages::script_matches(
                    &entry.translation,
                    &options.target_language,
                )?)
        {
            indices.push(index);
        }
    }
    if indices.is_empty() {
        return Ok(entries.to_vec());
    }
    let texts = indices
        .iter()
        .map(|index| entries[*index].text.clone())
        .collect::<Vec<_>>();
    let translated = translator
        .translate(backend, &texts, options, progress, cancel)
        .await?;
    apply_translations(entries, indices, translated)
}
fn apply_translations(
    entries: &[SubtitleEntry],
    indices: Vec<usize>,
    translated: Vec<String>,
) -> AppResult<Vec<SubtitleEntry>> {
    if translated.len() != indices.len() {
        return Err("Bộ dịch trả số câu không khớp; chưa thay bản dịch.".into());
    }
    let mut output = entries.to_vec();
    for (index, text) in indices.into_iter().zip(translated) {
        if text.trim().is_empty() {
            return Err("Bộ dịch trả câu rỗng; chưa thay bản dịch.".into());
        }
        output[index].translation = text.trim().into();
        output[index].words = None;
    }
    Ok(output)
}

pub fn validate(entries: &[SubtitleEntry], total: Option<f64>) -> AppResult<()> {
    if total.is_some_and(|total| !total.is_finite() || total < 0.0)
        || entries.iter().any(|entry| {
            !entry.start.is_finite()
                || !entry.end.is_finite()
                || entry.start < 0.0
                || entry.end <= entry.start
                || total.is_some_and(|total| entry.end > total + 0.05)
        })
    {
        return Err("Mốc thời gian phụ đề không hợp lệ (kết thúc phải sau bắt đầu, không âm, không vượt thời lượng).".into());
    }
    Ok(())
}
pub fn read_text(path: &Path) -> AppResult<String> {
    if std::fs::metadata(path)?.len() > 67_108_864 {
        return Err("Tệp phụ đề vượt giới hạn 64 MB.".into());
    }
    let bytes = std::fs::read(path)?;
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        if (bytes.len() - 2) % 2 != 0 {
            return Err("Tệp phụ đề UTF-16 không hợp lệ.".into());
        }
        let little = bytes[0] == 0xff;
        let units: Vec<_> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                if little {
                    u16::from_le_bytes([pair[0], pair[1]])
                } else {
                    u16::from_be_bytes([pair[0], pair[1]])
                }
            })
            .collect();
        return Ok(String::from_utf16(&units)?);
    }
    Ok(String::from_utf8(
        bytes
            .strip_prefix(&[0xef, 0xbb, 0xbf])
            .unwrap_or(&bytes)
            .to_vec(),
    )?)
}
pub fn read(path: &Path) -> AppResult<Vec<SubtitleEntry>> {
    let text = read_text(path)?;
    let entries = if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("srt"))
    {
        parse_srt(&text)?
    } else {
        let value: serde_json::Value = serde_json::from_str(&text)?;
        if value.is_array() {
            serde_json::from_value(value)?
        } else {
            from_transcript(&serde_json::from_value::<Transcript>(value)?)
        }
    };
    validate(&entries, None)?;
    Ok(entries)
}
pub fn write_json(path: &Path, entries: &[SubtitleEntry]) -> AppResult<()> {
    validate(entries, None)?;
    atomic_write(path, &serde_json::to_vec_pretty(entries)?)
}
pub fn write_srt(path: &Path, entries: &[SubtitleEntry], use_translation: bool) -> AppResult<()> {
    if entries.is_empty() {
        return Err("Chưa có phụ đề nào để xuất.".into());
    }
    let mut bytes = vec![0xef, 0xbb, 0xbf];
    bytes.extend(format_srt(entries, use_translation)?.as_bytes());
    atomic_write(path, &bytes)
}
pub fn write_vtt(path: &Path, entries: &[SubtitleEntry], use_translation: bool) -> AppResult<()> {
    use std::fmt::Write;
    validate(entries, None)?;
    let mut output = String::from("WEBVTT\n\n");
    for entry in entries {
        let text = if use_translation {
            entry.display()
        } else {
            &entry.text
        };
        if text.trim().is_empty() {
            continue;
        }
        let text = text
            .trim()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        writeln!(
            output,
            "{} --> {}\n{text}\n",
            format_time(entry.start).replace(',', "."),
            format_time(entry.end).replace(',', "."),
        )?;
    }
    atomic_write(path, output.as_bytes())
}
pub fn atomic_write(path: &Path, bytes: &[u8]) -> AppResult<()> {
    use std::io::Write;
    let target = std::path::absolute(path)?;
    let parent = target.parent().ok_or("Thiếu thư mục xuất phụ đề.")?;
    std::fs::create_dir_all(parent)?;
    target.file_name().ok_or("Thiếu tên file phụ đề.")?;
    let temporary = parent.join(format!(
        ".subtitles-{}.tmp",
        supermooo_core::platform::new_id()?
    ));
    struct Pending(std::path::PathBuf);
    impl Drop for Pending {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_file(&self.0)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!("Không dọn được phụ đề tạm: {error}");
            }
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let pending = Pending(temporary);
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&pending.0, target)?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleRequest {
    pub input_path: std::path::PathBuf,
    pub output_path: Option<std::path::PathBuf>,
    #[serde(default)]
    pub source_path: Option<std::path::PathBuf>,
    #[serde(default)]
    pub apply_to_project: bool,
    #[serde(default = "default_true")]
    pub use_translation: bool,
    #[serde(default)]
    pub edits: Vec<SubtitleEdit>,
}
fn default_true() -> bool {
    true
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum SubtitleEdit {
    Add {
        after: Option<usize>,
    },
    Update {
        index: usize,
        entry: SubtitleEntry,
    },
    Remove {
        indices: Vec<usize>,
    },
    Merge {
        index: usize,
    },
    Split {
        index: usize,
        caret: Option<usize>,
    },
    Shift {
        indices: Vec<usize>,
        seconds: f64,
    },
    #[serde(rename_all = "camelCase")]
    Replace {
        find: String,
        with: String,
        #[serde(default = "default_true")]
        in_text: bool,
        #[serde(default = "default_true")]
        in_translation: bool,
        #[serde(default)]
        match_case: bool,
    },
}
impl SubtitleRequest {
    pub fn edited_entries(&self) -> AppResult<Vec<SubtitleEntry>> {
        let mut entries = read(&self.input_path)?;
        for edit in &self.edits {
            match edit {
                SubtitleEdit::Add { after } => {
                    if after.is_some_and(|at| at >= entries.len()) {
                        return Err("Chỉ số câu cần thêm nằm ngoài danh sách.".into());
                    }
                    add(&mut entries, *after);
                }
                SubtitleEdit::Update { index, entry } => {
                    update(&mut entries, *index, entry.clone())?
                }
                SubtitleEdit::Remove { indices } => {
                    if indices.iter().any(|at| *at >= entries.len()) {
                        return Err("Chỉ số câu cần xoá nằm ngoài danh sách.".into());
                    }
                    let mut at = 0;
                    entries.retain(|_| {
                        let keep = !indices.contains(&at);
                        at += 1;
                        keep
                    });
                }
                SubtitleEdit::Merge { index } => merge(&mut entries, *index)?,
                SubtitleEdit::Split { index, caret } => split(&mut entries, *index, *caret)?,
                SubtitleEdit::Shift { indices, seconds } => {
                    shift(&mut entries, indices, *seconds)?;
                }
                SubtitleEdit::Replace {
                    find,
                    with,
                    in_text,
                    in_translation,
                    match_case,
                } => {
                    replace(
                        &mut entries,
                        find,
                        with,
                        *in_text,
                        *in_translation,
                        *match_case,
                    );
                }
            }
        }
        validate(&entries, None)?;
        Ok(entries)
    }
}
pub fn round_ms(seconds: f64) -> f64 {
    (seconds * 1000.0).round_ties_even() / 1000.0
}
pub fn parse_time(text: &str) -> AppResult<f64> {
    let normalized = text.trim().replace(',', ".");
    let parts: Vec<_> = normalized.split(':').collect();
    if parts.len() > 3 {
        return Err("Nhập mốc dạng giây, mm:ss hoặc 00:00:01,500.".into());
    }
    let mut total = 0.0;
    for (index, part) in parts.iter().enumerate() {
        let number: f64 = part
            .trim()
            .parse()
            .map_err(|_| "Mốc thời gian không hợp lệ.")?;
        if !number.is_finite() || number < 0.0 || (index > 0 && number >= 60.0) {
            return Err("Mốc thời gian không hợp lệ; phút/giây phải dưới 60.".into());
        }
        total = total * 60.0 + number;
    }
    if !total.is_finite() || total > i64::MAX as f64 / 10_000_000.0 {
        return Err("Mốc thời gian vượt giới hạn.".into());
    }
    Ok(round_ms(total))
}
pub fn format_time(seconds: f64) -> String {
    let ms = (seconds.max(0.0) * 1000.0).round_ties_even() as u64;
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        (ms / 60_000) % 60,
        (ms / 1000) % 60,
        ms % 1000
    )
}
pub fn format_srt(entries: &[SubtitleEntry], use_translation: bool) -> AppResult<String> {
    validate(entries, None)?;
    let mut output = String::new();
    let mut count = 0;
    for entry in entries {
        let text = if use_translation {
            entry.display()
        } else {
            &entry.text
        };
        if text.trim().is_empty() {
            continue;
        }
        count += 1;
        use std::fmt::Write;
        write!(
            &mut output,
            "{count}\r\n{} --> {}\r\n{}\r\n\r\n",
            format_time(entry.start),
            format_time(entry.end),
            text.trim().replace("\r\n", "\n").replace('\n', "\r\n")
        )?;
    }
    Ok(output)
}
pub fn parse_srt(text: &str) -> AppResult<Vec<SubtitleEntry>> {
    let normalized = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut entries = Vec::new();
    let mut block = Vec::new();
    let mut append = |lines: &[&str]| -> AppResult<()> {
        let Some(at) = lines.iter().position(|line| line.contains("-->")) else {
            return Ok(());
        };
        let (left, right) = lines[at]
            .split_once("-->")
            .ok_or("Mốc thời gian SRT không hợp lệ.")?;
        let start = srt_timestamp(left.trim(), false)?;
        let end = srt_timestamp(right.trim_start(), true)?;
        if end <= start {
            return Err("Mốc kết thúc SRT phải sau mốc bắt đầu.".into());
        }
        let body = strip_tags(
            &lines[at + 1..]
                .iter()
                .map(|line| line.trim())
                .collect::<Vec<_>>()
                .join("\n"),
        );
        if !body.trim().is_empty() {
            entries.push(SubtitleEntry {
                start,
                end,
                text: body.trim().into(),
                translation: String::new(),
                words: None,
            });
        }
        Ok(())
    };
    for line in normalized.lines().chain(std::iter::once("")) {
        if line.trim().is_empty() {
            append(&block)?;
            block.clear();
        } else {
            block.push(line);
        }
    }
    entries.sort_by(|left, right| {
        left.start
            .partial_cmp(&right.start)
            .unwrap_or(Ordering::Equal)
    });
    validate(&entries, None)?;
    Ok(entries)
}
fn srt_timestamp(text: &str, allow_suffix: bool) -> AppResult<f64> {
    let bad = || "Không đọc được mốc thời gian SRT.";
    let parts: Vec<_> = text.splitn(3, ':').collect();
    if parts.len() != 3
        || parts[0].is_empty()
        || parts[1].len() != 2
        || !parts[0].bytes().all(|b| b.is_ascii_digit())
        || !parts[1].bytes().all(|b| b.is_ascii_digit())
    {
        return Err(bad().into());
    }
    let (seconds, fraction) = parts[2].split_once([',', '.']).ok_or_else(bad)?;
    if seconds.len() != 2 || !seconds.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad().into());
    }
    let digits = fraction
        .bytes()
        .take_while(u8::is_ascii_digit)
        .count()
        .min(3);
    if digits == 0 || (!allow_suffix && digits != fraction.len()) {
        return Err(bad().into());
    }
    let value = parts[0].parse::<f64>()? * 3600.0
        + parts[1].parse::<f64>()? * 60.0
        + seconds.parse::<f64>()?
        + format!("0.{}", &fraction[..digits]).parse::<f64>()?;
    if !value.is_finite() {
        return Err(bad().into());
    }
    Ok(round_ms(value))
}
fn strip_tags(text: &str) -> String {
    let mut output = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        output.push_str(&rest[..start]);
        if let Some(end) = rest[start..].find('>') {
            if end == 1 {
                output.push_str("<>");
            }
            rest = &rest[start + end + 1..];
        } else {
            output.push_str(&rest[start..]);
            return output;
        }
    }
    output.push_str(rest);
    output
}

pub fn update(
    entries: &mut [SubtitleEntry],
    index: usize,
    mut entry: SubtitleEntry,
) -> AppResult<()> {
    validate(std::slice::from_ref(&entry), None)?;
    let old = entries.get_mut(index).ok_or("Chưa chọn câu phụ đề.")?;
    entry.words = if old.text == entry.text {
        old.words.clone()
    } else {
        None
    };
    *old = entry;
    Ok(())
}
pub fn add(entries: &mut Vec<SubtitleEntry>, after: Option<usize>) -> usize {
    let (at, start, end) = if let Some(at) = after.filter(|at| *at < entries.len()) {
        let start = entries[at].end;
        (
            at + 1,
            start,
            entries
                .get(at + 1)
                .filter(|next| next.start - start >= 0.3)
                .map_or(start + 2.5, |next| next.start),
        )
    } else {
        let last = entries
            .iter()
            .map(|entry| entry.end)
            .fold(0.0_f64, f64::max);
        (entries.len(), last + 0.5, last + 3.0)
    };
    entries.insert(
        at,
        SubtitleEntry {
            start: round_ms(start),
            end: round_ms(end),
            text: "(Câu thoại mới)".into(),
            translation: "(Bản dịch mới)".into(),
            words: None,
        },
    );
    at
}
pub fn merge(entries: &mut Vec<SubtitleEntry>, at: usize) -> AppResult<()> {
    if at >= entries.len().saturating_sub(1) {
        return Err("Chọn một câu không phải câu cuối để gộp với câu sau.".into());
    }
    let next = entries.remove(at + 1);
    let entry = &mut entries[at];
    entry.end = entry.end.max(next.end);
    entry.text = format!("{} {}", entry.text, next.text).trim().into();
    entry.translation = format!("{} {}", entry.translation, next.translation)
        .trim()
        .into();
    entry.words = entry.words.take().zip(next.words).map(|(mut left, right)| {
        left.extend(right);
        left
    });
    Ok(())
}
pub fn split(entries: &mut Vec<SubtitleEntry>, at: usize, caret: Option<usize>) -> AppResult<()> {
    let entry = entries.get(at).ok_or("Chưa chọn câu phụ đề.")?;
    let cut = caret
        .and_then(|caret| entry.text.char_indices().nth(caret).map(|(byte, _)| byte))
        .filter(|cut| *cut > 0 && *cut < entry.text.len())
        .unwrap_or_else(|| nearest_space(&entry.text, entry.text.encode_utf16().count() / 2));
    let (first, second) = (entry.text[..cut].trim(), entry.text[cut..].trim());
    if first.is_empty() || second.is_empty() {
        return Err("Không tìm được chỗ tách; đặt con trỏ trong lời gốc rồi thử lại.".into());
    }
    let ratio = first.encode_utf16().count() as f64
        / (first.encode_utf16().count() + second.encode_utf16().count()) as f64;
    let mid = round_ms(entry.start + (entry.end - entry.start) * ratio);
    if mid <= entry.start || mid >= entry.end {
        return Err("Câu quá ngắn để tách thành hai mốc hợp lệ.".into());
    }
    let tcut = if entry.translation.trim().is_empty() {
        0
    } else {
        nearest_space(
            &entry.translation,
            (entry.translation.encode_utf16().count() as f64 * ratio) as usize,
        )
    };
    let left = SubtitleEntry {
        start: entry.start,
        end: mid,
        text: first.into(),
        translation: entry.translation[..tcut].trim().into(),
        words: None,
    };
    let right = SubtitleEntry {
        start: mid,
        end: entry.end,
        text: second.into(),
        translation: entry.translation[tcut..].trim().into(),
        words: None,
    };
    entries[at] = left;
    entries.insert(at + 1, right);
    Ok(())
}
fn nearest_space(text: &str, target: usize) -> usize {
    let mut position = 0;
    let mut best: Option<(usize, usize)> = None;
    let mut fallback = text.len();
    for (byte, ch) in text.char_indices() {
        if position >= target && fallback == text.len() {
            fallback = byte;
        }
        if ch.is_whitespace()
            && best.is_none_or(|(_, distance)| position.abs_diff(target) < distance)
        {
            best = Some((byte + ch.len_utf8(), position.abs_diff(target)));
        }
        position += ch.len_utf16();
    }
    best.map_or(fallback, |(byte, _)| byte)
}
pub fn shift(entries: &mut [SubtitleEntry], indices: &[usize], delta: f64) -> AppResult<f64> {
    if !delta.is_finite() || indices.is_empty() {
        return Err("Chọn câu và nhập số giây hữu hạn để dời.".into());
    }
    if indices.iter().any(|at| *at >= entries.len()) {
        return Err("Chỉ số câu nằm ngoài danh sách.".into());
    }
    let minimum = indices
        .iter()
        .map(|at| entries[*at].start)
        .fold(f64::INFINITY, f64::min);
    let applied = delta.max(-minimum);
    let mut changed = entries.to_vec();
    for (_, entry) in changed
        .iter_mut()
        .enumerate()
        .filter(|(at, _)| indices.contains(at))
    {
        entry.start = round_ms(entry.start + applied);
        entry.end = round_ms(entry.end + applied);
        if let Some(words) = &mut entry.words {
            for word in words {
                word.start += applied;
                word.end += applied;
            }
        }
    }
    validate(&changed, None)?;
    entries.clone_from_slice(&changed);
    Ok(applied)
}
pub fn replace(
    entries: &mut [SubtitleEntry],
    find: &str,
    with: &str,
    in_text: bool,
    in_translation: bool,
    match_case: bool,
) -> (usize, usize) {
    if find.is_empty() {
        return (0, 0);
    }
    let (mut total, mut lines) = (0, 0);
    for entry in entries {
        let (text, a) = if in_text {
            replace_all(&entry.text, find, with, match_case)
        } else {
            (entry.text.clone(), 0)
        };
        let (translation, b) = if in_translation {
            replace_all(&entry.translation, find, with, match_case)
        } else {
            (entry.translation.clone(), 0)
        };
        if a > 0 {
            entry.words = None;
        }
        entry.text = text;
        entry.translation = translation;
        total += a + b;
        if a + b > 0 {
            lines += 1;
        }
    }
    (total, lines)
}
fn replace_all(source: &str, find: &str, with: &str, match_case: bool) -> (String, usize) {
    let original: Vec<_> = source.char_indices().collect();
    let pattern: Vec<_> = find.chars().collect();
    let mut result = String::new();
    let mut at = 0;
    let mut count = 0;
    let upper = |ch: char| {
        let mut mapped = ch.to_uppercase();
        let first = mapped.next().unwrap_or(ch);
        if mapped.next().is_none() { first } else { ch }
    };
    while at < original.len() {
        let matches = original.get(at..at + pattern.len()).is_some_and(|slice| {
            slice.iter().zip(&pattern).all(|((_, left), right)| {
                if match_case {
                    left == right
                } else {
                    upper(*left) == upper(*right)
                }
            })
        });
        if matches {
            result.push_str(with);
            at += pattern.len();
            count += 1;
        } else {
            result.push(original[at].1);
            at += 1;
        }
    }
    (result, count)
}

mod dotnet_duration {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    pub fn serialize<S: Serializer>(seconds: &f64, serializer: S) -> Result<S::Ok, S::Error> {
        if !seconds.is_finite() || seconds.abs() > i64::MAX as f64 / 10_000_000.0 {
            return Err(serde::ser::Error::custom(
                "Mốc từng từ vượt giới hạn TimeSpan.",
            ));
        }
        let value = (seconds * 10_000_000.0).round_ties_even() as i64;
        let ticks = value.unsigned_abs();
        let total = ticks / 10_000_000;
        let days = total / 86_400;
        let mut text = format!(
            "{}{}{:02}:{:02}:{:02}",
            if value < 0 { "-" } else { "" },
            if days > 0 {
                format!("{days}.")
            } else {
                String::new()
            },
            total / 3600 % 24,
            total / 60 % 60,
            total % 60
        );
        if !ticks.is_multiple_of(10_000_000) {
            text.push_str(&format!(".{:07}", ticks % 10_000_000));
        }
        serializer.serialize_str(&text)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Value {
            Seconds(f64),
            Text(String),
        }
        let number = match Value::deserialize(deserializer)? {
            Value::Seconds(value) => value,
            Value::Text(text) => parse(&text)
                .ok_or_else(|| D::Error::custom("Mốc từng từ TimeSpan không hợp lệ."))?,
        };
        if !number.is_finite() || number.abs() > i64::MAX as f64 / 10_000_000.0 {
            return Err(D::Error::custom(
                "Mốc từng từ không hữu hạn hoặc vượt giới hạn.",
            ));
        }
        Ok(number)
    }
    fn parse(text: &str) -> Option<f64> {
        let negative = text.starts_with('-');
        let text = text.strip_prefix('-').unwrap_or(text);
        let parts: Vec<_> = text.split(':').collect();
        if parts.len() != 3 {
            return None;
        }
        let (days, hours) = parts[0].split_once('.').unwrap_or(("0", parts[0]));
        let (seconds, fraction) = parts[2].split_once('.').unwrap_or((parts[2], ""));
        if [days, hours, parts[1], seconds]
            .iter()
            .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
            || fraction.len() > 7
            || !fraction.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let (days, hours, minutes, seconds) = (
            days.parse::<u32>().ok()?,
            hours.parse::<u32>().ok()?,
            parts[1].parse::<u32>().ok()?,
            seconds.parse::<u32>().ok()?,
        );
        if hours >= 24 || minutes >= 60 || seconds >= 60 {
            return None;
        }
        let value = f64::from(days) * 86_400.0
            + f64::from(hours) * 3600.0
            + f64::from(minutes) * 60.0
            + f64::from(seconds)
            + if fraction.is_empty() {
                0.0
            } else {
                format!("0.{fraction}").parse::<f64>().ok()?
            };
        Some(if negative { -value } else { value })
    }
}
