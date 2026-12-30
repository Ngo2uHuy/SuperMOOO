use supermooo_core::{AppResult, platform};

#[derive(Clone, Copy)]
enum Kind {
    Laugh,
    Giggle,
    Sigh,
    Breath,
    Cough,
    Throat,
    Surprise,
    Hmm,
}
fn kind(value: &str) -> Option<Kind> {
    Some(match value {
        "cười" | "laugh" | "laughter" | "haha" => Kind::Laugh,
        "cười khúc khích" | "cười khẽ" | "giggle" | "chuckle" => Kind::Giggle,
        "thở dài" | "sigh" => Kind::Sigh,
        "thở" | "hít thở" | "breath" => Kind::Breath,
        "ho" | "cough" => Kind::Cough,
        "hắng giọng" | "clear throat" | "clear_throat" => Kind::Throat,
        "ngạc nhiên" | "surprised" | "surprise" | "surprise-ah" => Kind::Surprise,
        "hừm" | "hmm" | "dissatisfaction-hnn" => Kind::Hmm,
        _ => return None,
    })
}
fn native(family: &str, kind: Kind) -> &'static str {
    match (family, kind) {
        ("omnivoice" | "cosyvoice3", Kind::Laugh | Kind::Giggle) | ("chatterbox", Kind::Laugh) => {
            "[laughter]"
        }
        ("omnivoice" | "cosyvoice3" | "chatterbox", Kind::Sigh) => "[sigh]",
        ("omnivoice", Kind::Surprise) => "[surprise-ah]",
        ("omnivoice", Kind::Hmm) => "[dissatisfaction-hnn]",
        ("cosyvoice3", Kind::Breath) => "[breath]",
        ("chatterbox", Kind::Giggle) => "[giggle]",
        ("chatterbox", Kind::Throat) => "[clear_throat]",
        ("chatterbox", Kind::Cough) => "[cough]",
        ("irodori", Kind::Laugh | Kind::Giggle) => "🤭",
        ("irodori", Kind::Cough) => "🤧",
        ("irodori", Kind::Breath) => "🌬️",
        _ => "",
    }
}
fn is_pause(value: &str) -> bool {
    let Some((name, rest)) = value.split_once(char::is_whitespace) else {
        return false;
    };
    if !["nghỉ", "nghi", "pause"].contains(&name) {
        return false;
    }
    let rest = rest.trim();
    let rest = rest
        .strip_suffix("ms")
        .or_else(|| rest.strip_suffix('s'))
        .unwrap_or(rest)
        .trim();
    let parts: Vec<_> = rest.split(['.', ',']).collect();
    parts.len() <= 2
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|character| character.is_numeric()))
}
pub fn render(text: &str, family: Option<&str>) -> AppResult<String> {
    if !text.contains('[') {
        return Ok(text.into());
    }
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut changed = false;
    while let Some(at) = text[cursor..].find('[').map(|at| at + cursor) {
        output.push_str(&text[cursor..at]);
        if let Some(end) = text[at + 1..].find(']').map(|end| end + at + 1) {
            let tag = platform::normalize_text(text[at + 1..end].trim())?.to_lowercase();
            let pause = is_pause(&tag);
            let known = if tag.chars().count() <= 24
                && !tag.contains('[')
                && !tag.chars().any(char::is_numeric)
            {
                kind(&tag.split_whitespace().collect::<Vec<_>>().join(" "))
            } else {
                None
            };
            if pause || known.is_some() {
                output.push(' ');
                if let Some(known) = known {
                    output.push_str(native(family.unwrap_or(""), known));
                }
                output.push(' ');
                changed = true;
                cursor = end + 1;
                continue;
            }
        }
        output.push('[');
        cursor = at + 1;
    }
    if !changed {
        return Ok(text.into());
    }
    output.push_str(&text[cursor..]);
    let mut cleaned = String::with_capacity(output.len());
    let mut characters = output.chars().peekable();
    while let Some(character) = characters.next() {
        if character == ' ' || character == '\t' {
            let mut count = 1;
            while characters
                .peek()
                .is_some_and(|ch| *ch == ' ' || *ch == '\t')
            {
                characters.next();
                count += 1;
            }
            if !characters
                .peek()
                .is_some_and(|ch| ",.!?;:…。！？，".contains(*ch))
            {
                cleaned.push(if count > 1 { ' ' } else { character });
            }
        } else {
            cleaned.push(character);
        }
    }
    Ok(cleaned.trim().into())
}
pub fn strip(text: &str) -> AppResult<String> {
    render(text, None)
}
pub fn minimum_duration(text: &str) -> f64 {
    let units: usize = text.chars().map(|ch| if matches!(ch,'\u{3040}'..='\u{30ff}'|'\u{3400}'..='\u{9fff}'|'\u{ac00}'..='\u{d7af}'|'\u{f900}'..='\u{faff}') { 3 } else { usize::from(ch.is_alphanumeric()) }).sum();
    (units as f64 * 0.03).min(1.0)
}
