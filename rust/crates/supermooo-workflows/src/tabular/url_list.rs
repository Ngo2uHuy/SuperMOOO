use quick_xml::{
    Reader, XmlVersion,
    events::{BytesStart, Event},
};
use std::{collections::HashSet, fs::File, io::Read, path::Path};
use supermooo_core::AppResult;
use supermooo_infrastructure::cancellation::Cancellation;
use zip::{ZipArchive, result::ZipError};

const MAX_BYTES: u64 = 16 * 1024 * 1024;

pub fn read_url_list(path: &Path, cancel: &Cancellation) -> AppResult<Vec<String>> {
    let file = File::open(path)?;
    if file.metadata()?.len() > MAX_BYTES {
        return Err("File danh sách URL vượt 16 MB.".into());
    }
    let pattern = regex::Regex::new(r#"(?i)https?://[^\s,;"'<>]+"#)?;
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |text: &str| -> AppResult<()> {
        cancel.check()?;
        for found in pattern.find_iter(text) {
            let url = found.as_str().trim_end_matches(['.', ',', ';', ')']);
            if seen.insert(url.to_owned()) {
                if urls.len() == 500 {
                    return Err("Tối đa 500 liên kết mỗi lần.".into());
                }
                urls.push(url.to_owned());
            }
        }
        Ok(())
    };
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("xls") => {
            return Err("Không hỗ trợ file .xls. Hãy lưu lại thành .xlsx hoặc .csv.".into());
        }
        Some("xlsx" | "xlsm") => cells(ZipArchive::new(file)?, cancel, add)?,
        _ => add(&read_text(file)?)?,
    }
    if urls.is_empty() {
        return Err("File không có liên kết HTTP hoặc HTTPS.".into());
    }
    Ok(urls)
}

fn read_text(source: impl Read) -> AppResult<String> {
    let mut bytes = Vec::new();
    source.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Dữ liệu danh sách URL vượt 16 MB.".into());
    }
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let little = bytes[0] == 0xff;
        let (pairs, rest) = bytes[2..].as_chunks::<2>();
        if !rest.is_empty() {
            return Err("File danh sách UTF-16 bị thiếu byte.".into());
        }
        let units: Vec<_> = pairs
            .iter()
            .map(|pair| {
                if little {
                    u16::from_le_bytes(*pair)
                } else {
                    u16::from_be_bytes(*pair)
                }
            })
            .collect();
        return Ok(String::from_utf16(&units)?);
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

fn xml(zip: &mut ZipArchive<File>, name: &str) -> AppResult<Option<String>> {
    match zip.by_name(name) {
        Ok(entry) => Ok(Some(read_text(entry)?)),
        Err(ZipError::FileNotFound) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn attr(tag: &BytesStart<'_>, key: &[u8]) -> AppResult<Option<String>> {
    for item in tag.attributes() {
        let item = item?;
        if item.key.local_name().as_ref() == key {
            return Ok(Some(
                item.normalized_value(XmlVersion::Implicit1_0)?.into_owned(),
            ));
        }
    }
    Ok(None)
}

fn find_tag(
    input: &str,
    name: &[u8],
    mut value: impl FnMut(&BytesStart<'_>) -> AppResult<Option<String>>,
) -> AppResult<Option<String>> {
    let mut reader = Reader::from_str(input);
    loop {
        match reader.read_event()? {
            Event::Start(tag) | Event::Empty(tag) if tag.local_name().as_ref() == name => {
                if let Some(found) = value(&tag)? {
                    return Ok(Some(found));
                }
            }
            Event::DocType(_) => return Err("XML bảng tính có DTD.".into()),
            Event::Eof => return Ok(None),
            _ => {}
        }
    }
}

fn elements(
    input: &str,
    name: &[u8],
    cancel: &Cancellation,
    mut element: impl FnMut(&BytesStart<'_>, &str) -> AppResult<()>,
) -> AppResult<()> {
    let mut reader = Reader::from_str(input);
    loop {
        cancel.check()?;
        match reader.read_event()? {
            Event::Start(tag) if tag.local_name().as_ref() == name => {
                let content = reader.read_text(tag.name())?;
                element(&tag, &content.decode()?)?;
            }
            Event::Empty(tag) if tag.local_name().as_ref() == name => element(&tag, "")?,
            Event::DocType(_) => return Err("XML bảng tính có DTD.".into()),
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

fn text_runs(body: &str, name: &[u8], cancel: &Cancellation) -> AppResult<String> {
    let mut text = String::new();
    elements(body, name, cancel, |_, content| {
        text.push_str(&quick_xml::escape::unescape(content)?);
        Ok(())
    })?;
    Ok(text)
}

fn cells(
    mut zip: ZipArchive<File>,
    cancel: &Cancellation,
    mut add: impl FnMut(&str) -> AppResult<()>,
) -> AppResult<()> {
    let workbook = xml(&mut zip, "xl/workbook.xml")?.ok_or("Bảng tính thiếu workbook.")?;
    let sheet_id = find_tag(&workbook, b"sheet", |tag| attr(tag, b"id"))?
        .ok_or("Bảng tính không có sheet.")?;
    let rels =
        xml(&mut zip, "xl/_rels/workbook.xml.rels")?.ok_or("Bảng tính thiếu quan hệ sheet.")?;
    let target = find_tag(&rels, b"Relationship", |tag| {
        if attr(tag, b"Id")?.as_deref() != Some(sheet_id.as_str())
            || attr(tag, b"TargetMode")?.as_deref() == Some("External")
        {
            return Ok(None);
        }
        attr(tag, b"Target")
    })?
    .ok_or("Không tìm thấy dữ liệu sheet đầu tiên.")?;
    let target = target.trim_start_matches('/');
    let target = target.strip_prefix("xl/").unwrap_or(target);
    if target
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
        || target.contains(['\\', ':'])
    {
        return Err("Đường dẫn sheet không hợp lệ.".into());
    }
    let sheet = xml(&mut zip, &format!("xl/{target}"))?.ok_or("Bảng tính thiếu XML của sheet.")?;
    let mut shared = Vec::new();
    if let Some(strings) = xml(&mut zip, "xl/sharedStrings.xml")? {
        elements(&strings, b"si", cancel, |_, body| {
            shared.push(text_runs(body, b"t", cancel)?);
            Ok(())
        })?;
    }
    elements(&sheet, b"c", cancel, |tag, body| {
        match attr(tag, b"t")?.as_deref() {
            Some("s") => {
                let index = text_runs(body, b"v", cancel)?.trim().parse::<usize>().ok();
                if let Some(value) = index.and_then(|index| shared.get(index)) {
                    add(value)?;
                }
            }
            Some("inlineStr") => add(&text_runs(body, b"t", cancel)?)?,
            _ => add(&text_runs(body, b"v", cancel)?)?,
        }
        Ok(())
    })
}
