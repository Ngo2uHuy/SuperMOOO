#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechBlock {
    pub text: String,
    pub ends_paragraph: bool,
    pub pause_after: Option<f64>,
}
pub fn split_captions(text: &str) -> Vec<String> {
    let mut boundaries = Vec::new();
    let mut start = 0;
    let chars = text.char_indices().collect::<Vec<_>>();
    for (n, &(at, ch)) in chars.iter().enumerate() {
        let next = chars.get(n + 1).map(|(_, ch)| *ch);
        if ch == '\n'
            || (".?!;。！？".contains(ch) && next.is_some_and(char::is_whitespace))
            || ("。！？។៕".contains(ch) && next.is_none_or(|c| !"」』）".contains(c)))
        {
            boundaries.push(&text[start..at + ch.len_utf8()]);
            start = at + ch.len_utf8();
        }
    }
    boundaries.push(&text[start..]);
    let mut lines = Vec::new();
    for part in boundaries {
        let clean = part.trim();
        if clean.is_empty() {
            continue;
        }
        if let Some(language) = supermooo_core::text::unspaced_language(clean) {
            if supermooo_core::text::width(clean) <= 60 {
                lines.push(clean.to_owned());
            } else {
                lines.extend(supermooo_core::text::wrap(clean, 45, language));
            }
        } else if clean.encode_utf16().count() <= 60 {
            lines.push(clean.to_owned());
        } else {
            let mut line = String::new();
            for word in clean.split_whitespace() {
                if !line.is_empty()
                    && line.encode_utf16().count() + 1 + word.encode_utf16().count() > 45
                {
                    lines.push(std::mem::take(&mut line));
                }
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(word);
            }
            if !line.is_empty() {
                lines.push(line);
            }
        }
    }
    lines
}
pub fn split_speech(text: &str) -> Vec<SpeechBlock> {
    let mut result = Vec::new();
    let mut cursor = 0;
    let mut search = 0;
    while let Some(start) = text[search..].find('[').map(|at| at + search) {
        if let Some(end) = text[start + 1..].find(']').map(|at| at + start + 1)
            && let Some(seconds) = pause(&text[start + 1..end])
        {
            append(&text[cursor..start], &mut result);
            if let Some(block) = result.last_mut() {
                block.pause_after = Some((block.pause_after.unwrap_or(0.0) + seconds).min(10.0));
            }
            cursor = end + 1;
            search = cursor;
        } else {
            search = start + 1;
        }
    }
    append(&text[cursor..], &mut result);
    result
}
fn pause(text: &str) -> Option<f64> {
    let value = text.trim().to_lowercase();
    let (tag, rest) = value.split_once(char::is_whitespace)?;
    if !["nghỉ", "nghi", "pause"].contains(&tag) {
        return None;
    }
    let rest = rest.trim();
    let milliseconds = rest.ends_with("ms");
    let number = if milliseconds {
        rest.strip_suffix("ms")?
    } else {
        rest.strip_suffix('s').unwrap_or(rest)
    }
    .trim();
    let parts: Vec<_> = number.split(['.', ',']).collect();
    if parts.len() > 2
        || parts
            .iter()
            .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let seconds = number.replace(',', ".").parse::<f64>().ok()?;
    Some(
        (if milliseconds {
            seconds / 1000.0
        } else {
            seconds
        })
        .min(10.0),
    )
}
fn append(text: &str, blocks: &mut Vec<SpeechBlock>) {
    let paragraphs: Vec<_> = text
        .split('\n')
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .collect();
    let mut carry = String::new();
    for (index, paragraph) in paragraphs.iter().enumerate() {
        let paragraph = if carry.is_empty() {
            (*paragraph).to_owned()
        } else {
            format!("{} {paragraph}", std::mem::take(&mut carry))
        };
        if paragraph.encode_utf16().count() < 40 && index + 1 < paragraphs.len() {
            carry = paragraph;
            continue;
        }
        let mut current = String::new();
        for sentence in split_after(&paragraph, ".?!;。！？") {
            let pieces = if sentence.encode_utf16().count() <= 300 {
                vec![sentence.to_owned()]
            } else {
                combine_clauses(sentence)
            };
            for piece in pieces {
                if !current.is_empty()
                    && current.encode_utf16().count() + 1 + piece.encode_utf16().count() > 300
                {
                    blocks.push(SpeechBlock {
                        text: std::mem::take(&mut current),
                        ends_paragraph: false,
                        pause_after: None,
                    });
                }
                if !current.is_empty() {
                    current.push(' ');
                }
                current.push_str(&piece);
            }
        }
        if !current.is_empty() {
            blocks.push(SpeechBlock {
                text: current,
                ends_paragraph: true,
                pause_after: None,
            });
        }
    }
}
fn combine_clauses(sentence: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut current = String::new();
    for clause in split_after(sentence, ",，、") {
        if !current.is_empty()
            && current.encode_utf16().count() + 1 + clause.encode_utf16().count() > 300
        {
            pieces.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(clause);
    }
    if !current.is_empty() {
        pieces.push(current);
    }
    pieces
}
pub fn split_after<'a>(text: &'a str, punctuation: &str) -> Vec<&'a str> {
    let mut result = Vec::new();
    let mut start = 0;
    let mut previous = '\0';
    let mut chars = text.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        if ch.is_whitespace() && punctuation.contains(previous) {
            let sentence = text[start..at].trim();
            if !sentence.is_empty() {
                result.push(sentence);
            }
            while chars.peek().is_some_and(|(_, ch)| ch.is_whitespace()) {
                chars.next();
            }
            start = chars.peek().map_or(text.len(), |(at, _)| *at);
            previous = '\0';
        } else {
            previous = ch;
        }
    }
    let rest = text[start..].trim();
    if !rest.is_empty() {
        result.push(rest);
    }
    result
}
