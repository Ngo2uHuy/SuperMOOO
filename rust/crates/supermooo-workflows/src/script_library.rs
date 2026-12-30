use quick_xml::{NsReader, events::Event, name::ResolveResult};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
use supermooo_core::{AppResult, platform};
use supermooo_infrastructure::cancellation::Cancellation;

const WORD_NS: &[u8] = b"http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const MAX_XML_BYTES: u64 = 32 * 1024 * 1024;
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptFile {
    pub path: PathBuf,
    pub name: String,
    pub chars: usize,
    pub words: usize,
    pub preview: String,
}
pub fn is_script(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| ["txt", "docx"].iter().any(|s| e.eq_ignore_ascii_case(s)))
}
pub fn is_slide(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        ["jpg", "jpeg", "png", "webp", "mp4", "mov"]
            .iter()
            .any(|s| e.eq_ignore_ascii_case(s))
    })
}
pub fn read(path: &Path, max_chars: usize, cancel: &Cancellation) -> AppResult<String> {
    if !(1..=200_000).contains(&max_chars) {
        return Err("Giới hạn kịch bản phải từ 1 đến 200.000 ký tự.".into());
    }
    cancel.check()?;
    let text = if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
    {
        if std::fs::metadata(path)?.len() > MAX_XML_BYTES {
            return Err("Tệp kịch bản quá lớn (tối đa 32 MB).".into());
        }
        super::subtitles::read_text(path)?
    } else if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("docx"))
    {
        read_docx(path, cancel)?
    } else {
        return Err("Kịch bản phải là TXT hoặc DOCX.".into());
    };
    cancel.check()?;
    let text = text.trim().to_owned();
    let chars = text.encode_utf16().count();
    if chars == 0 {
        return Err("Kịch bản rỗng.".into());
    }
    if chars > max_chars {
        return Err(format!("Kịch bản tối đa {max_chars} ký tự (hiện {chars}).").into());
    }
    Ok(text)
}
fn read_docx(path: &Path, cancel: &Cancellation) -> AppResult<String> {
    let mut zip = zip::ZipArchive::new(File::open(path)?)
        .map_err(|error| format!("Không đọc được DOCX: {error}"))?;
    if zip
        .file_names()
        .filter(|name| *name == "word/document.xml")
        .count()
        != 1
    {
        return Err("File DOCX không có một word/document.xml duy nhất.".into());
    }
    let mut document = zip.by_name("word/document.xml")?;
    if document.size() > MAX_XML_BYTES {
        return Err("XML kịch bản DOCX vượt 32 MB.".into());
    }
    let mut bytes = Vec::new();
    document
        .by_ref()
        .take(MAX_XML_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_XML_BYTES {
        return Err("XML kịch bản DOCX vượt 32 MB.".into());
    }
    let xml = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let little = bytes[0] == 0xff;
        let raw = &bytes[2..];
        if raw.len() % 2 != 0 {
            return Err("XML UTF-16 trong DOCX không hợp lệ.".into());
        }
        let units = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| {
                if little {
                    u16::from_le_bytes([p[0], p[1]])
                } else {
                    u16::from_be_bytes([p[0], p[1]])
                }
            })
            .collect::<Vec<_>>();
        String::from_utf16(&units)?
    } else {
        String::from_utf8(bytes)?
    };
    let mut reader = NsReader::from_str(xml.strip_prefix('\u{feff}').unwrap_or(&xml));
    let mut paragraphs: Vec<String> = Vec::new();
    let mut active: Vec<usize> = Vec::new();
    let mut text_depth = 0_usize;
    let mut text_bytes = 0_usize;
    let mut depth = 0_usize;
    let mut roots = 0_usize;
    let mut declared = false;
    loop {
        cancel.check()?;
        let (namespace, event) = reader.read_resolved_event()?;
        if matches!(namespace, ResolveResult::Unknown(_)) {
            return Err("XML DOCX có namespace chưa khai báo.".into());
        }
        let word =
            matches!(namespace,ResolveResult::Bound(namespace) if namespace.as_ref()==WORD_NS);
        match &event {
            Event::Start(_) => {
                if depth == 0 {
                    roots += 1;
                }
                depth += 1;
                if depth > 256 {
                    return Err("XML DOCX lồng nhau quá sâu.".into());
                }
            }
            Event::Empty(_) => {
                if depth == 0 {
                    roots += 1;
                }
            }
            Event::End(_) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or("XML DOCX có thẻ đóng không khớp.")?;
            }
            Event::Decl(_) => {
                if declared || roots > 0 || depth > 0 {
                    return Err("Khai báo XML DOCX không hợp lệ.".into());
                }
                declared = true;
            }
            Event::Text(text) if depth == 0 => {
                if !text.xml10_content()?.trim().is_empty() {
                    return Err("XML DOCX có chữ ngoài phần tử gốc.".into());
                }
            }
            Event::GeneralRef(_) | Event::CData(_) if depth == 0 => {
                return Err("XML DOCX có nội dung ngoài phần tử gốc.".into());
            }
            Event::Eof if depth != 0 || roots != 1 => {
                return Err("XML DOCX thiếu thẻ đóng hoặc phần tử gốc không hợp lệ.".into());
            }
            _ => {}
        }
        if roots > 1 {
            return Err("XML DOCX có nhiều phần tử gốc.".into());
        }
        match event {
            Event::Start(element) if word => match element.local_name().as_ref() {
                b"p" => {
                    active.push(paragraphs.len());
                    paragraphs.push(String::new());
                }
                b"t" => text_depth += 1,
                b"tab" => append(&mut text_bytes, &mut paragraphs, &active, "\t"),
                b"br" => append(&mut text_bytes, &mut paragraphs, &active, "\n"),
                _ => {}
            },
            Event::Empty(element) if word => match element.local_name().as_ref() {
                b"p" => paragraphs.push(String::new()),
                b"tab" => append(&mut text_bytes, &mut paragraphs, &active, "\t"),
                b"br" => append(&mut text_bytes, &mut paragraphs, &active, "\n"),
                _ => {}
            },
            Event::End(element) if word => match element.local_name().as_ref() {
                b"t" => text_depth = text_depth.saturating_sub(1),
                b"p" => {
                    active.pop();
                }
                _ => {}
            },
            Event::Text(text) if text_depth > 0 => append(
                &mut text_bytes,
                &mut paragraphs,
                &active,
                &quick_xml::escape::unescape(&text.xml10_content()?)?,
            ),
            Event::CData(text) if text_depth > 0 => append(
                &mut text_bytes,
                &mut paragraphs,
                &active,
                &text.xml10_content()?,
            ),
            Event::GeneralRef(reference) => {
                let decoded = if let Some(character) = reference.resolve_char_ref()? {
                    character.to_string()
                } else {
                    match reference.decode()?.as_ref() {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => return Err("DOCX chứa XML entity không được hỗ trợ.".into()),
                    }
                    .into()
                };
                if text_depth > 0 {
                    append(&mut text_bytes, &mut paragraphs, &active, &decoded);
                }
            }
            Event::DocType(_) => return Err("DOCX có khai báo DTD không được hỗ trợ.".into()),
            Event::Eof => break,
            _ => {}
        }
        if text_bytes > MAX_XML_BYTES as usize {
            return Err("Nội dung văn bản DOCX vượt giới hạn 32 MB.".into());
        }
    }
    Ok(paragraphs.join("\n"))
}
fn append(total: &mut usize, paragraphs: &mut [String], active: &[usize], text: &str) {
    *total = total.saturating_add(text.len().saturating_mul(active.len()));
    if *total > MAX_XML_BYTES as usize {
        return;
    }
    for &index in active {
        paragraphs[index].push_str(text);
    }
}
pub fn scan(folder: &Path, cancel: &Cancellation) -> AppResult<(Vec<ScriptFile>, Vec<String>)> {
    let mut files = std::fs::read_dir(folder)?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()?;
    files.retain(|path| path.is_file() && is_script(path));
    files.sort_by_cached_key(|p| p.to_string_lossy().to_lowercase());
    let mut found = Vec::new();
    let mut warnings = Vec::new();
    for path in files {
        cancel.check()?;
        match read(&path, 200_000, cancel) {
            Ok(text) => found.push(ScriptFile {
                path: std::path::absolute(&path)?,
                name: path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                chars: text.encode_utf16().count(),
                words: text.split_whitespace().count(),
                preview: text.chars().take(200).collect(),
            }),
            Err(error) => {
                cancel.check()?;
                warnings.push(format!("{}: {error}", path.display()));
            }
        }
    }
    Ok((found, warnings))
}
pub fn load(path: &Path, cancel: &Cancellation) -> AppResult<ScriptFile> {
    let text = read(path, 200_000, cancel)?;
    Ok(ScriptFile {
        path: std::path::absolute(path)?,
        name: path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        chars: text.encode_utf16().count(),
        words: text.split_whitespace().count(),
        preview: text.chars().take(200).collect(),
    })
}
pub fn scan_slides(folder: &Path) -> AppResult<Vec<PathBuf>> {
    let mut files = std::fs::read_dir(folder)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    files.retain(|path| path.is_file() && is_slide(path));
    files.sort_by_cached_key(|p| p.to_string_lossy().to_lowercase());
    Ok(files)
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum SlideOrder {
    #[default]
    Random,
    Alphabetical,
    Sequential,
}
impl Serialize for SlideOrder {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(match self {
            Self::Random => 0,
            Self::Alphabetical => 1,
            Self::Sequential => 2,
        })
    }
}
impl<'de> Deserialize<'de> for SlideOrder {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::Number(n) => match n.as_u64() {
                Some(0) => Ok(Self::Random),
                Some(1) => Ok(Self::Alphabetical),
                Some(2) => Ok(Self::Sequential),
                _ => Err(serde::de::Error::custom("Thứ tự slide không hợp lệ.")),
            },
            serde_json::Value::String(s) => match s.to_ascii_lowercase().as_str() {
                "random" => Ok(Self::Random),
                "alphabetical" => Ok(Self::Alphabetical),
                "sequential" => Ok(Self::Sequential),
                _ => Err(serde::de::Error::custom("Thứ tự slide không hợp lệ.")),
            },
            _ => Err(serde::de::Error::custom("Thứ tự slide không hợp lệ.")),
        }
    }
}
pub fn pick_slide(slides: &[PathBuf], order: SlideOrder, index: usize) -> AppResult<PathBuf> {
    if slides.is_empty() {
        return Err("Chưa có slide nào.".into());
    }
    Ok(match order {
        SlideOrder::Random => {
            let id = platform::new_id()?;
            slides[(u64::from_str_radix(&id[..16], 16)? % (slides.len() as u64)) as usize].clone()
        }
        SlideOrder::Alphabetical => {
            let mut ordered = slides.iter().collect::<Vec<_>>();
            ordered.sort_by_cached_key(|p| p.to_string_lossy().to_lowercase());
            ordered[index % ordered.len()].clone()
        }
        SlideOrder::Sequential => slides[index % slides.len()].clone(),
    })
}
