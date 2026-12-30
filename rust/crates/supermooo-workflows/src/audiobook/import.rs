use super::{Chapter, MAX_CHAPTERS};
use quick_xml::{
    Reader,
    escape::resolve_html5_entity,
    events::{BytesStart, Event},
};
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    fs::File,
    io::{Read, Seek},
    path::{Path, PathBuf},
};
use supermooo_core::{AppResult, platform};
use supermooo_infrastructure::cancellation::Cancellation;
use zip::ZipArchive;

const MAX_ENTRY: u64 = 32 * 1024 * 1024;
const MAX_BOOK_TEXT: u64 = 48 * 1024 * 1024;
const MEDIA: &[&str] = &[
    "wav", "mp3", "flac", "m4a", "m4b", "ogg", "opus", "aac", "wma", "mp4", "mkv", "mov", "webm",
    "avi",
];

pub fn import(files: &[PathBuf], cancel: &Cancellation) -> AppResult<Vec<Chapter>> {
    let mut paths: Vec<_> = files.iter().collect();
    paths.sort_by(|a, b| {
        natural_compare(
            &a.file_name().unwrap_or_default().to_string_lossy(),
            &b.file_name().unwrap_or_default().to_string_lossy(),
        )
    });
    let mut chapters = Vec::new();
    let mut text_bytes = 0;
    for file in paths {
        cancel.check()?;
        let file = std::path::absolute(file)?;
        if !file.is_file() {
            return Err(format!("Không tìm thấy nguồn chương: {}", file.display()).into());
        }
        let title = file
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .replace('_', " ");
        let title = if title.trim().is_empty() {
            "Chương"
        } else {
            title.trim()
        };
        let ext = file
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        let imported = match ext.as_str() {
            "epub" => read_epub(&file, cancel)?,
            "txt" | "docx" => {
                if std::fs::metadata(&file)?.len() > MAX_ENTRY {
                    return Err("File văn bản vượt 32 MB.".into());
                }
                let text = if ext == "txt" {
                    normalize(&super::super::subtitles::read_text(&file)?)
                } else {
                    super::super::script_library::read(&file, 200_000, cancel)?
                };
                if text.is_empty() {
                    return Err(format!("File văn bản trống: {}", file.display()).into());
                }
                vec![(title.to_owned(), Some(text))]
            }
            ext if MEDIA.contains(&ext) => vec![(title.to_owned(), None)],
            _ => return Err(format!("Không hỗ trợ định dạng chương: {}", file.display()).into()),
        };
        for (title, text) in imported {
            text_bytes += text.as_ref().map_or(0, String::len) as u64;
            if chapters.len() == MAX_CHAPTERS || text_bytes > MAX_BOOK_TEXT {
                return Err("Lượt nhập tối đa 500 chương và 48 MB lời gốc.".into());
            }
            chapters.push(Chapter {
                id: platform::new_id()?,
                title,
                source_path: Some(file.clone()),
                is_text: text.is_some(),
                source_text: text.clone().unwrap_or_default(),
                text: text.unwrap_or_default(),
                ..Chapter::default()
            });
        }
    }
    if chapters.is_empty() {
        return Err("Chọn file nguồn cho sách nói.".into());
    }
    Ok(chapters)
}

pub fn natural_compare(a: &str, b: &str) -> Ordering {
    let a = a.to_lowercase();
    let b = b.to_lowercase();
    let mut a = a.as_bytes();
    let mut b = b.as_bytes();
    while let (Some(&left), Some(&right)) = (a.first(), b.first()) {
        if left.is_ascii_digit() && right.is_ascii_digit() {
            let (number_a, rest_a) =
                a.split_at(a.iter().take_while(|c| c.is_ascii_digit()).count());
            let (number_b, rest_b) =
                b.split_at(b.iter().take_while(|c| c.is_ascii_digit()).count());
            let number_a = &number_a[number_a.iter().take_while(|c| **c == b'0').count()..];
            let number_b = &number_b[number_b.iter().take_while(|c| **c == b'0').count()..];
            let order = number_a
                .len()
                .cmp(&number_b.len())
                .then_with(|| number_a.cmp(number_b));
            if order != Ordering::Equal {
                return order;
            }
            (a, b) = (rest_a, rest_b);
        } else {
            let order = left.cmp(&right);
            if order != Ordering::Equal {
                return order;
            }
            (a, b) = (&a[1..], &b[1..]);
        }
    }
    a.len().cmp(&b.len())
}

fn normalize(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines = text.trim().lines().collect::<Vec<_>>();
    let blank_lines = lines.iter().any(|line| line.trim().is_empty());
    let mut result = Vec::new();
    if blank_lines {
        for group in lines.split(|line| line.trim().is_empty()) {
            let paragraph = group
                .iter()
                .flat_map(|line| line.split_whitespace())
                .collect::<Vec<_>>()
                .join(" ");
            if !paragraph.is_empty() {
                result.push(paragraph);
            }
        }
    } else {
        result.extend(
            lines
                .iter()
                .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|line| !line.is_empty()),
        );
    }
    result.join("\n\n")
}

fn read_epub(path: &Path, cancel: &Cancellation) -> AppResult<Vec<(String, Option<String>)>> {
    let mut zip = ZipArchive::new(File::open(path)?)?;
    let mut budget = MAX_BOOK_TEXT;
    let container = entry(&mut zip, "META-INF/container.xml", &mut budget, cancel)?
        .ok_or("EPUB thiếu container.xml.")?;
    let mut root = None;
    elements(&container, cancel, |tag| {
        if tag.local_name().as_ref() == b"rootfile" && root.is_none() {
            root = attr(tag, b"full-path")?;
        }
        Ok(())
    })?;
    let opf_path = resolve("", root.as_deref().ok_or("EPUB thiếu đường dẫn rootfile.")?)?;
    let base = opf_path.rsplit_once('/').map_or("", |(base, _)| base);
    let opf = entry(&mut zip, &opf_path, &mut budget, cancel)?.ok_or("EPUB thiếu file OPF.")?;
    let mut manifest = HashMap::new();
    let mut spine = Vec::new();
    elements(&opf, cancel, |tag| {
        match tag.local_name().as_ref() {
            b"item" => {
                if let (Some(id), Some(href)) = (attr(tag, b"id")?, attr(tag, b"href")?) {
                    manifest.entry(id).or_insert(href);
                }
            }
            b"itemref" => {
                if let Some(id) = attr(tag, b"idref")? {
                    spine.push(id);
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for id in spine {
        cancel.check()?;
        let Some(href) = manifest.get(&id) else {
            continue;
        };
        let name = resolve(base, href)?;
        if !seen.insert(name.clone()) {
            continue;
        }
        let Some(html) = entry(&mut zip, &name, &mut budget, cancel)? else {
            continue;
        };
        let (title, text) = body(&html, cancel)?;
        if text.encode_utf16().count() < 200 {
            continue;
        }
        let title = title
            .filter(|title| title.encode_utf16().count() <= 200)
            .unwrap_or_else(|| format!("Chương {}", result.len() + 1));
        result.push((title, Some(text)));
        if result.len() == MAX_CHAPTERS {
            break;
        }
    }
    if result.is_empty() {
        return Err("EPUB không có trang nội dung đủ dài trong spine.".into());
    }
    Ok(result)
}

fn attr(tag: &BytesStart<'_>, key: &[u8]) -> AppResult<Option<String>> {
    for pair in tag.attributes() {
        let pair = pair?;
        if pair.key.local_name().as_ref() == key {
            return Ok(Some(
                pair.normalized_value(quick_xml::XmlVersion::Implicit1_0)?
                    .into_owned(),
            ));
        }
    }
    Ok(None)
}

fn elements(
    text: &str,
    cancel: &Cancellation,
    mut read: impl FnMut(&BytesStart<'_>) -> AppResult<()>,
) -> AppResult<()> {
    let mut parser = Reader::from_str(text);
    let mut depth = 0_usize;
    let mut roots = 0;
    loop {
        cancel.check()?;
        match parser.read_event()? {
            Event::Start(tag) => {
                if depth == 0 {
                    roots += 1;
                }
                depth += 1;
                if depth > 256 {
                    return Err("XML EPUB lồng nhau quá sâu.".into());
                }
                read(&tag)?;
            }
            Event::Empty(tag) => {
                if depth == 0 {
                    roots += 1;
                }
                read(&tag)?;
            }
            Event::End(_) => depth = depth.checked_sub(1).ok_or("XML EPUB đóng thẻ sai.")?,
            Event::Eof if roots == 1 && depth == 0 => return Ok(()),
            Event::Eof => return Err("XML EPUB thiếu cấu trúc hợp lệ.".into()),
            _ => {}
        }
    }
}

fn resolve(base: &str, href: &str) -> AppResult<String> {
    let href = href.split('#').next().unwrap_or_default();
    let mut raw = href.as_bytes();
    let mut decoded = Vec::with_capacity(raw.len());
    while let Some((&byte, rest)) = raw.split_first() {
        if byte == b'%' {
            let digits = rest
                .get(..2)
                .ok_or("Đường dẫn EPUB có mã escape không hợp lệ.")?;
            decoded.push(u8::from_str_radix(std::str::from_utf8(digits)?, 16)?);
            raw = &rest[2..];
        } else {
            decoded.push(byte);
            raw = rest;
        }
    }
    let decoded = std::str::from_utf8(&decoded)?;
    if decoded.is_empty() || decoded.starts_with('/') || decoded.contains([':', '\\', '\0', '?']) {
        return Err("EPUB cần đường dẫn tài nguyên nội bộ hợp lệ.".into());
    }
    let mut parts: Vec<_> = base.split('/').filter(|part| !part.is_empty()).collect();
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop().ok_or("Đường dẫn EPUB vượt thư mục gốc.")?;
            }
            part => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

fn entry<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    name: &str,
    budget: &mut u64,
    cancel: &Cancellation,
) -> AppResult<Option<String>> {
    let candidate = zip
        .file_names()
        .find(|candidate| *candidate == name)
        .or_else(|| {
            zip.file_names()
                .find(|candidate| candidate.eq_ignore_ascii_case(name))
        })
        .map(str::to_owned);
    let Some(candidate) = candidate else {
        return Ok(None);
    };
    let mut file = zip.by_name(&candidate)?;
    let limit = MAX_ENTRY.min(*budget);
    if file.size() > limit {
        return Err("Nội dung nén EPUB vượt giới hạn đọc.".into());
    }
    let mut bytes = Vec::new();
    let mut chunk = [0; 16 * 1024];
    loop {
        cancel.check()?;
        let size = file.read(&mut chunk)?;
        if size == 0 {
            break;
        }
        if bytes.len() as u64 + size as u64 > limit {
            return Err("Nội dung nén EPUB vượt giới hạn đọc.".into());
        }
        bytes.extend_from_slice(&chunk[..size]);
    }
    *budget -= bytes.len() as u64;
    let text = match bytes.as_slice() {
        [0xff, 0xfe, raw @ ..] | [0xfe, 0xff, raw @ ..] => {
            let little = bytes[0] == 0xff;
            let (units, tail) = raw.as_chunks::<2>();
            if !tail.is_empty() {
                return Err("UTF-16 trong EPUB không hợp lệ.".into());
            }
            String::from_utf16(
                &units
                    .iter()
                    .map(|unit| {
                        if little {
                            u16::from_le_bytes(*unit)
                        } else {
                            u16::from_be_bytes(*unit)
                        }
                    })
                    .collect::<Vec<_>>(),
            )?
        }
        _ => String::from_utf8(
            bytes
                .strip_prefix(&[0xef, 0xbb, 0xbf])
                .unwrap_or(&bytes)
                .to_vec(),
        )?,
    };
    Ok(Some(text))
}

fn body(html: &str, cancel: &Cancellation) -> AppResult<(Option<String>, String)> {
    let mut reader = Reader::from_str(html);
    let mut tags = Vec::new();
    let mut text = String::new();
    let mut title = String::new();
    let mut heading = String::new();
    let mut first_heading = None;
    let mut hidden = 0_usize;
    loop {
        cancel.check()?;
        let event = reader.read_event()?;
        let content = match event {
            Event::Start(tag) => {
                let name = tag.local_name().as_ref().to_ascii_lowercase();
                if matches!(name.as_slice(), b"head" | b"script" | b"style") {
                    hidden += 1;
                }
                if tags.len() >= 256 {
                    return Err("XHTML EPUB lồng nhau quá sâu.".into());
                }
                tags.push(name);
                continue;
            }
            Event::End(_) => {
                let name = tags.pop().ok_or("XHTML EPUB đóng thẻ sai.")?;
                match name.as_slice() {
                    b"head" | b"script" | b"style" => hidden -= 1,
                    b"h1" | b"h2" | b"h3"
                        if first_heading.is_none() && !heading.trim().is_empty() =>
                    {
                        first_heading =
                            Some(heading.split_whitespace().collect::<Vec<_>>().join(" "));
                    }
                    _ => {}
                }
                if hidden == 0
                    && matches!(
                        name.as_slice(),
                        b"p" | b"div"
                            | b"h1"
                            | b"h2"
                            | b"h3"
                            | b"h4"
                            | b"h5"
                            | b"h6"
                            | b"li"
                            | b"blockquote"
                            | b"section"
                            | b"tr"
                    )
                {
                    text.push('\n');
                }
                continue;
            }
            Event::Empty(tag)
                if hidden == 0 && tag.local_name().as_ref().eq_ignore_ascii_case(b"br") =>
            {
                text.push('\n');
                continue;
            }
            Event::Text(value) => value.xml10_content()?.into_owned(),
            Event::CData(value) => value.xml10_content()?.into_owned(),
            Event::GeneralRef(value) => {
                if let Some(character) = value.resolve_char_ref()? {
                    character.to_string()
                } else {
                    resolve_html5_entity(&value.decode()?).unwrap_or(" ").into()
                }
            }
            Event::Eof if tags.is_empty() => break,
            Event::Eof => return Err("XHTML EPUB thiếu thẻ đóng.".into()),
            _ => continue,
        };
        if tags.iter().any(|name| name == b"title") {
            title.push_str(&content);
        }
        if hidden == 0 {
            if first_heading.is_none()
                && tags
                    .iter()
                    .any(|name| matches!(name.as_slice(), b"h1" | b"h2" | b"h3"))
            {
                heading.push_str(&content);
            }
            text.push_str(&content);
        }
    }
    let title = first_heading.or_else(|| {
        (!title.trim().is_empty()).then(|| title.split_whitespace().collect::<Vec<_>>().join(" "))
    });
    let text = text
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    Ok((title, text))
}
