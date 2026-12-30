use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use supermooo_core::{AppResult, platform};
use supermooo_data::live::Faq;

const STOP_WORDS: &[&str] = &[
    "a", "oi", "shop", "cho", "em", "minh", "anh", "chi", "ban", "vay", "the", "nhe", "nha", "voi",
    "la", "thi", "co", "khong", "duoc", "gi", "nao", "hoi", "inbox", "ad", "admin", "ha", "ne",
    "di", "luon", "nua", "ma", "cua", "nay", "do", "va", "sao", "nhung", "u", "nhi",
];

fn expansion(word: &str) -> &str {
    match word {
        "ko" | "k" | "kh" | "hong" | "hok" => "khong",
        "bn" | "bnhieu" | "nhiu" => "bao nhieu",
        "dc" | "dk" => "duoc",
        "sp" => "san pham",
        "ship" => "giao hang",
        "freeship" => "mien phi giao hang",
        "sz" => "size",
        "j" => "gi",
        "z" | "v" => "vay",
        "ak" | "ah" => "a",
        "ib" => "inbox",
        "sdt" => "so dien thoai",
        "bh" => "bao hanh",
        "tt" => "thanh toan",
        _ => word,
    }
}

pub fn normalize(text: &str) -> AppResult<String> {
    let lowered = text.to_lowercase().replace('đ', "d");
    let decomposed = platform::decompose_text(&lowered)?;
    let plain: String = decomposed
        .chars()
        .filter(|ch| !matches!(ch, '\u{0300}'..='\u{036f}'))
        .collect();
    Ok(plain
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(expansion)
        .collect::<Vec<_>>()
        .join(" "))
}

fn keywords(text: &str) -> AppResult<BTreeSet<String>> {
    Ok(normalize(text)?
        .split_whitespace()
        .filter(|word| !STOP_WORDS.contains(word))
        .map(str::to_owned)
        .collect())
}

fn retrieval(text: &str) -> AppResult<Vec<String>> {
    Ok(normalize(text)?
        .replace("bao hanh", "bao_hanh")
        .replace("bao nhieu", "bao_nhieu")
        .split_whitespace()
        .filter(|word| !STOP_WORDS.contains(word))
        .map(str::to_owned)
        .collect())
}

pub fn match_faq<'a>(question: &str, faqs: &'a [Faq]) -> AppResult<(Option<&'a Faq>, f64)> {
    let asked = keywords(question)?;
    if asked.is_empty() || faqs.is_empty() {
        return Ok((None, 0.0));
    }
    let known = faqs
        .iter()
        .map(|row| keywords(&row.question))
        .collect::<AppResult<Vec<_>>>()?;
    let mut frequency = BTreeMap::new();
    for words in &known {
        for word in words {
            *frequency.entry(word).or_insert(0u32) += 1;
        }
    }
    let count = faqs.len() as f64;
    let weight = |word: &String| {
        frequency
            .get(word)
            .map_or(0.5 * (1.0 + count).ln(), |value| {
                (1.0 + count / f64::from(*value)).ln()
            })
    };
    let total = asked.iter().map(weight).sum::<f64>();
    let mut best = (None, 0.0);
    for (faq, words) in faqs.iter().zip(&known) {
        if words.is_empty() {
            continue;
        }
        let shared = asked.intersection(words).map(weight).sum::<f64>();
        let score = 0.8 * shared / total + 0.2 * shared / words.iter().map(weight).sum::<f64>();
        if score > best.1 {
            best = (Some(faq), score);
        }
    }
    Ok((
        best.0.filter(|_| best.1 >= 0.5),
        (best.1 * 1000.0).round_ties_even() / 1000.0,
    ))
}

#[derive(Serialize)]
pub struct Source {
    pub id: String,
    pub text: String,
    pub score: f64,
}

pub fn sources(question: &str, facts: &str, faqs: &[Faq]) -> AppResult<Vec<Source>> {
    let mut documents = Vec::new();
    let mut paragraph_start = 0;
    let mut previous = ' ';
    for (index, ch) in facts.char_indices() {
        if ch == '\n' || (ch.is_whitespace() && matches!(previous, '.' | '!' | '?' | ';')) {
            append_facts(&facts[paragraph_start..index], &mut documents);
            paragraph_start = index + ch.len_utf8();
        }
        previous = ch;
    }
    append_facts(&facts[paragraph_start..], &mut documents);
    documents.extend(faqs.iter().enumerate().map(|(index, faq)| {
        (
            format!("faq-{}", index + 1),
            format!("{}\n{}", faq.question, faq.answer),
        )
    }));
    let asked: BTreeSet<_> = retrieval(question)?.into_iter().collect();
    if documents.is_empty() || asked.is_empty() {
        return Ok(Vec::new());
    }
    let tokens = documents
        .iter()
        .map(|(_, text)| retrieval(text))
        .collect::<AppResult<Vec<_>>>()?;
    let count = documents.len() as f64;
    let average =
        (tokens.iter().map(Vec::len).sum::<usize>() as f64 / count).max(f64::MIN_POSITIVE);
    let idf: Vec<_> = asked
        .iter()
        .map(|word| {
            let frequency = tokens.iter().filter(|tokens| tokens.contains(word)).count() as f64;
            (
                word,
                (1.0 + (count - frequency + 0.5) / (frequency + 0.5)).ln(),
            )
        })
        .collect();
    let mut result = Vec::new();
    for ((id, text), tokens) in documents.into_iter().zip(tokens) {
        let length = tokens.len() as f64;
        let mut score = 0.0;
        for (word, weight) in &idf {
            let occurrences = tokens.iter().filter(|token| *token == *word).count() as f64;
            score +=
                weight * occurrences * 2.2 / (occurrences + 1.2 * (0.25 + 0.75 * length / average));
        }
        if score > 0.0 {
            result.push(Source {
                id,
                text,
                score: (score * 10_000.0).round_ties_even() / 10_000.0,
            });
        }
    }
    result.sort_by(|a, b| b.score.total_cmp(&a.score));
    result.truncate(5);
    Ok(result)
}

fn append_facts(paragraph: &str, documents: &mut Vec<(String, String)>) {
    let mut chunk = String::new();
    let mut length = 0;
    for word in paragraph.split_whitespace() {
        let word_length = word.encode_utf16().count();
        if length > 0 && length + word_length + 1 > 450 {
            documents.push((
                format!("facts-{}", documents.len() + 1),
                std::mem::take(&mut chunk),
            ));
            length = 0;
        }
        if length > 0 {
            chunk.push(' ');
            length += 1;
        }
        chunk.push_str(word);
        length += word_length;
    }
    if length > 0 {
        documents.push((format!("facts-{}", documents.len() + 1), chunk));
    }
}
