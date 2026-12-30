use quick_xml::{NsReader, events::Event, name::ResolveResult};
use supermooo_core::AppResult;
use supermooo_infrastructure::cancellation::Cancellation;

const TRENDS_NS: &[u8] = b"https://trends.google.com/trending/rss";

#[derive(Default)]
pub struct Search {
    pub query: String,
    pub traffic: String,
    pub started: String,
    pub news_title: String,
    pub news_url: String,
}

#[derive(Clone, Copy)]
enum Field {
    Query,
    Traffic,
    Started,
    NewsTitle,
    NewsUrl,
}

impl Field {
    fn append(self, search: &mut Search, text: &str) {
        let output = match self {
            Self::Query => &mut search.query,
            Self::Traffic => &mut search.traffic,
            Self::Started => &mut search.started,
            Self::NewsTitle => &mut search.news_title,
            Self::NewsUrl => &mut search.news_url,
        };
        output.push_str(text);
    }
}

pub fn read(body: &[u8], cancel: &Cancellation) -> AppResult<Vec<Search>> {
    let text = std::str::from_utf8(body)?.trim_start_matches('\u{feff}');
    let mut reader = NsReader::from_str(text);
    let mut depth = 0_usize;
    let mut channel = false;
    let mut seen_channel = false;
    let mut root = false;
    let mut news = false;
    let mut seen_news = false;
    let mut item = None;
    let mut active = None::<(usize, Field)>;
    let mut rows = Vec::new();
    loop {
        cancel.check()?;
        let (namespace, event) = reader.read_resolved_event()?;
        let bare = matches!(namespace, ResolveResult::Unbound);
        let trends = matches!(namespace, ResolveResult::Bound(ns) if ns.as_ref() == TRENDS_NS);
        match event {
            Event::Start(element) => {
                depth += 1;
                let name = element.local_name();
                match (depth, name.as_ref()) {
                    (1, b"rss") if bare && !root => root = true,
                    (1, _) => return Err("Google Trends trả nguồn không phải RSS.".into()),
                    (2, b"channel") if bare => {
                        channel = true;
                        seen_channel = true;
                    }
                    (3, b"item") if bare && channel => {
                        item = Some(Search::default());
                        seen_news = false;
                    }
                    (4, name) if item.is_some() => {
                        let field = match name {
                            b"title" if bare => Some(Field::Query),
                            b"pubDate" if bare => Some(Field::Started),
                            b"approx_traffic" if trends => Some(Field::Traffic),
                            b"news_item" if trends && !seen_news => {
                                news = true;
                                seen_news = true;
                                None
                            }
                            _ => None,
                        };
                        active = field.map(|field| (depth, field));
                    }
                    (5, b"news_item_title") if news && trends => {
                        active = Some((depth, Field::NewsTitle))
                    }
                    (5, b"news_item_url") if news && trends => {
                        active = Some((depth, Field::NewsUrl))
                    }
                    _ => {}
                }
                if depth > 64 {
                    return Err("RSS Google Trends lồng nhau quá sâu.".into());
                }
            }
            Event::End(_) => {
                if active.is_some_and(|(at, _)| at == depth) {
                    active = None;
                }
                if depth == 4 {
                    news = false;
                }
                if depth == 3
                    && let Some(search) = item.take()
                    && !search.query.trim().is_empty()
                {
                    rows.push(search);
                }
                if depth == 2 {
                    channel = false;
                }
                depth = depth.checked_sub(1).ok_or("Thẻ RSS không hợp lệ.")?;
            }
            Event::Empty(element) if depth == 0 => {
                if root || !bare || element.local_name().as_ref() != b"rss" {
                    return Err("Google Trends trả nguồn không phải RSS.".into());
                }
                root = true;
            }
            Event::Empty(element)
                if depth == 1 && bare && element.local_name().as_ref() == b"channel" =>
            {
                seen_channel = true;
            }
            Event::Empty(element)
                if depth == 3 && trends && element.local_name().as_ref() == b"news_item" =>
            {
                seen_news = true;
            }
            Event::Text(text) if depth == 0 && !text.xml10_content()?.trim().is_empty() => {
                return Err("RSS có nội dung ngoài phần tử gốc.".into());
            }
            Event::Text(text) => {
                if let (Some((_, field)), Some(item)) = (active, &mut item) {
                    field.append(item, &text.xml10_content()?);
                }
            }
            Event::CData(text) => {
                if let (Some((_, field)), Some(item)) = (active, &mut item) {
                    field.append(item, &text.xml10_content()?);
                }
            }
            Event::GeneralRef(reference) => {
                if let (Some((_, field)), Some(item)) = (active, &mut item) {
                    if let Some(ch) = reference.resolve_char_ref()? {
                        let mut buffer = [0_u8; 4];
                        field.append(item, ch.encode_utf8(&mut buffer));
                    } else {
                        let name = reference.decode()?;
                        let value = quick_xml::escape::resolve_xml_entity(&name)
                            .ok_or("RSS chứa entity không hợp lệ.")?;
                        field.append(item, value);
                    }
                }
            }
            Event::DocType(_) => return Err("RSS Google Trends có DTD không được hỗ trợ.".into()),
            Event::Eof if depth == 0 && root && seen_channel => return Ok(rows),
            Event::Eof => return Err("Nguồn RSS Google Trends không hoàn chỉnh.".into()),
            _ => {}
        }
    }
}
