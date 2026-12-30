use quick_xml::{
    NsReader, XmlVersion,
    events::{BytesStart, Event},
    name::ResolveResult,
};
use supermooo_core::AppResult;
use supermooo_infrastructure::cancellation::Cancellation;

pub const FEED_SIZE: usize = 15;
const ATOM: &[u8] = b"http://www.w3.org/2005/Atom";
const YOUTUBE: &[u8] = b"http://www.youtube.com/xml/schemas/2015";
const MEDIA: &[u8] = b"http://search.yahoo.com/mrss/";

#[derive(Default)]
pub struct FeedVideo {
    pub id: String,
    pub title: String,
    pub author: String,
    pub published: String,
    pub url: Option<String>,
    pub thumbnail: Option<String>,
}

#[derive(Clone, Copy)]
enum Field {
    Id,
    Title,
    Author,
    Published,
}

impl Field {
    fn append(self, video: &mut FeedVideo, text: &str) {
        let target = match self {
            Self::Id => &mut video.id,
            Self::Title => &mut video.title,
            Self::Author => &mut video.author,
            Self::Published => &mut video.published,
        };
        target.push_str(text);
    }
}

fn attr(tag: &BytesStart<'_>, key: &[u8]) -> AppResult<Option<String>> {
    tag.try_get_attribute(key)?
        .map(|value| {
            Ok(value
                .normalized_value(XmlVersion::Implicit1_0)?
                .into_owned())
        })
        .transpose()
}

pub fn read(body: &[u8], cancel: &Cancellation) -> AppResult<Vec<FeedVideo>> {
    let text = std::str::from_utf8(body)?.trim_start_matches('\u{feff}');
    let mut reader = NsReader::from_str(text);
    reader.config_mut().expand_empty_elements = true;
    let mut depth = 0_usize;
    let mut feed = false;
    let mut author = false;
    let mut group = false;
    let mut item = None::<FeedVideo>;
    let mut active = None::<(usize, Field)>;
    let mut videos = Vec::new();

    loop {
        cancel.check()?;
        let (namespace, event) = reader.read_resolved_event()?;
        match event {
            Event::Start(tag) => {
                depth += 1;
                let element = tag.local_name();
                let ns = match &namespace {
                    ResolveResult::Bound(ns) => ns.as_ref(),
                    _ => &[],
                };
                let name = element.as_ref();
                if depth == 1 {
                    if feed || ns != ATOM || name != b"feed" {
                        return Err("Nguồn không phải RSS YouTube.".into());
                    }
                    feed = true;
                } else if depth == 2 && ns == ATOM && name == b"entry" {
                    item = Some(FeedVideo::default());
                } else if let Some(video) = &mut item {
                    let field = match (depth, ns, name) {
                        (3, YOUTUBE, b"videoId") => Some(Field::Id),
                        (3, ATOM, b"title") => Some(Field::Title),
                        (3, ATOM, b"published") => Some(Field::Published),
                        (4, ATOM, b"name") if author => Some(Field::Author),
                        (3, ATOM, b"author") => {
                            author = true;
                            None
                        }
                        (3, MEDIA, b"group") => {
                            group = true;
                            None
                        }
                        (3, ATOM, b"link") if video.url.is_none() => {
                            if attr(&tag, b"rel")?.is_none_or(|rel| rel == "alternate") {
                                video.url = attr(&tag, b"href")?;
                            }
                            None
                        }
                        (4, MEDIA, b"thumbnail") if group && video.thumbnail.is_none() => {
                            video.thumbnail = attr(&tag, b"url")?;
                            None
                        }
                        _ => None,
                    };
                    if let Some(field) = field {
                        active = Some((depth, field));
                    }
                }
                if depth > 64 {
                    return Err("RSS YouTube lồng nhau quá sâu.".into());
                }
            }
            Event::End(_) => {
                if active.is_some_and(|(level, _)| level == depth) {
                    active = None;
                }
                if depth == 3 {
                    author = false;
                    group = false;
                }
                if depth == 2
                    && let Some(mut video) = item.take()
                {
                    let id = video.id.trim();
                    if id.len() == 11
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    {
                        video.id = id.to_owned();
                        videos.push(video);
                    }
                }
                depth = depth.checked_sub(1).ok_or("RSS YouTube không hợp lệ.")?;
            }
            Event::Text(text) => {
                let text = text.xml10_content()?;
                if depth == 0 && !text.trim().is_empty() {
                    return Err("RSS YouTube có nội dung ngoài phần tử gốc.".into());
                }
                if let (Some((_, field)), Some(video)) = (active, &mut item) {
                    field.append(video, &text);
                }
            }
            Event::CData(text) => {
                if let (Some((_, field)), Some(video)) = (active, &mut item) {
                    field.append(video, &text.xml10_content()?);
                }
            }
            Event::GeneralRef(reference) => {
                if let (Some((_, field)), Some(video)) = (active, &mut item) {
                    if let Some(ch) = reference.resolve_char_ref()? {
                        let mut buffer = [0_u8; 4];
                        field.append(video, ch.encode_utf8(&mut buffer));
                    } else {
                        let name = reference.decode()?;
                        let value = quick_xml::escape::resolve_xml_entity(&name)
                            .ok_or("RSS YouTube chứa entity không hợp lệ.")?;
                        field.append(video, value);
                    }
                }
            }
            Event::DocType(_) => return Err("RSS YouTube chứa DTD.".into()),
            Event::Eof if depth == 0 && feed => return Ok(videos),
            Event::Eof => return Err("RSS YouTube không hoàn chỉnh.".into()),
            _ => {}
        }
    }
}
