use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};
use supermooo_core::{AppResult, platform};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::overlay::TemporaryDirectory;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

mod url_list;
pub use url_list::read_url_list;

pub fn read_csv(text: &str, cancel: &Cancellation) -> AppResult<(Vec<String>, Vec<Vec<String>>)> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut value = String::new();
    let mut input = text.trim_start_matches('\u{feff}').chars().peekable();
    let mut quoted = false;
    let mut closed_quote = false;
    while let Some(ch) = input.next() {
        if quoted {
            if ch != '"' {
                value.push(ch);
            } else if input.next_if_eq(&'"').is_some() {
                value.push('"');
            } else {
                quoted = false;
                closed_quote = true;
            }
            continue;
        }
        match ch {
            '"' if value.is_empty() && !closed_quote => quoted = true,
            ',' => {
                row.push(std::mem::take(&mut value));
                closed_quote = false;
            }
            '\r' | '\n' => {
                if ch == '\r' {
                    input.next_if_eq(&'\n');
                }
                cancel.check()?;
                row.push(std::mem::take(&mut value));
                rows.push(std::mem::take(&mut row));
                closed_quote = false;
            }
            ' ' | '\t' if closed_quote => {}
            '"' => return Err("Dấu ngoặc kép trong CSV không đúng vị trí.".into()),
            _ if closed_quote => return Err("CSV thiếu dấu phân cách sau ô có ngoặc kép.".into()),
            _ => value.push(ch),
        }
    }
    if quoted {
        return Err("CSV có ô chưa đóng dấu ngoặc kép.".into());
    }
    if closed_quote || !value.is_empty() || !row.is_empty() {
        row.push(value);
        rows.push(row);
    }
    let mut rows = rows.into_iter();
    Ok((rows.next().unwrap_or_default(), rows.collect()))
}

pub fn write<const N: usize>(
    path: &Path,
    rows: &[[String; N]],
    cancel: &Cancellation,
) -> AppResult<()> {
    write_named(path, rows, "Comments & Leads", cancel)
}

pub fn write_named<const N: usize>(
    path: &Path,
    rows: &[[String; N]],
    sheet: &str,
    cancel: &Cancellation,
) -> AppResult<()> {
    let path = std::path::absolute(path)?;
    if path.exists() {
        return Err("File báo cáo đã tồn tại. Chọn tên khác.".into());
    }
    let work =
        TemporaryDirectory::new_in(path.parent().ok_or("Thiếu thư mục xuất.")?, "export-table")?;
    let working = work.path().join("report");
    let file = File::create(&working)?;
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("csv") => csv(file, rows, cancel)?,
        Some("xlsx") => xlsx(file, rows, sheet, cancel)?,
        _ => return Err("Chọn đuôi .csv hoặc .xlsx.".into()),
    }
    cancel.check()?;
    platform::publish_new(&working, &path)
}

fn csv<const N: usize>(file: File, rows: &[[String; N]], cancel: &Cancellation) -> AppResult<()> {
    let mut out = BufWriter::new(file);
    out.write_all(b"\xEF\xBB\xBF")?;
    for row in rows {
        cancel.check()?;
        for (i, cell) in row.iter().enumerate() {
            if i > 0 {
                out.write_all(b",")?;
            }
            let candidate = cell.trim_start_matches(char::is_whitespace);
            let protect =
                candidate.starts_with(['=', '+', '-', '@']) || cell.starts_with(['\t', '\r', '\n']);
            write!(
                out,
                "\"{}{}\"",
                if protect { "'" } else { "" },
                cell.replace('"', "\"\"")
            )?;
        }
        out.write_all(b"\r\n")?;
    }
    out.flush()?;
    Ok(())
}

fn xlsx<const N: usize>(
    file: File,
    rows: &[[String; N]],
    sheet: &str,
    cancel: &Cancellation,
) -> AppResult<()> {
    let mut zip = ZipWriter::new(BufWriter::new(file));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, xml) in [
        (
            "[Content_Types].xml",
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
    ] {
        zip.start_file(name, options)?;
        zip.write_all(xml.as_bytes())?;
    }
    zip.start_file("xl/workbook.xml", options)?;
    write!(
        zip,
        r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="{}" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        quick_xml::escape::escape(sheet)
    )?;
    zip.start_file("xl/worksheets/sheet1.xml", options)?;
    zip.write_all(br#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#)?;
    for (i, row) in rows.iter().enumerate() {
        cancel.check()?;
        write!(zip, "<row r=\"{}\">", i + 1)?;
        for cell in row {
            let text: String = cell.chars().filter(|&c| matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}'))
                .take(16_383).collect();
            write!(
                zip,
                "<c t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
                quick_xml::escape::partial_escape(&text)
            )?;
        }
        zip.write_all(b"</row>")?;
    }
    zip.write_all(b"</sheetData></worksheet>")?;
    zip.finish()?.flush()?;
    Ok(())
}
