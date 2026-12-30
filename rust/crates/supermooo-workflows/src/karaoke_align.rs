use supermooo_ai::asr::Transcript;
use supermooo_core::AppResult;
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::subtitles::{Cue, Word};

pub fn spaced(language: &str) -> bool {
    !matches!(
        language.split('-').next(),
        Some("zh" | "ja" | "th" | "km" | "lo" | "my" | "yue" | "bo")
    )
}

pub fn split_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn tokens(text: &str, spaced: bool) -> Vec<String> {
    if spaced {
        return text.split_whitespace().map(str::to_owned).collect();
    }
    let mut parts: Vec<String> = Vec::new();
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        if mark(c)
            && let Some(last) = parts.last_mut()
        {
            last.push(c);
        } else {
            parts.push(c.to_string());
        }
    }
    parts
}

fn mark(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036f}' | '\u{0e31}' | '\u{0e34}'..='\u{0e3a}' |
        '\u{0e47}'..='\u{0e4e}' | '\u{0eb1}' | '\u{0eb4}'..='\u{0ebc}' |
        '\u{0ec8}'..='\u{0ece}' | '\u{102b}'..='\u{103e}' | '\u{17b6}'..='\u{17d3}')
}

fn key(text: &str) -> Vec<char> {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric() || mark(*c))
        .collect()
}

fn score(a: &[char], b: &[char]) -> i32 {
    if a.is_empty() || b.is_empty() {
        return -2;
    }
    if a == b {
        return 3;
    }
    let max = a.len().max(b.len());
    let limit = max * 2 / 5;
    if limit == 0 || a.len().abs_diff(b.len()) > limit || max > 32 {
        return -2;
    }
    let mut row = [0; 33];
    for (i, cell) in row[..=b.len()].iter_mut().enumerate() {
        *cell = i;
    }
    for (i, c) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, d) in b.iter().enumerate() {
            let old = row[j + 1];
            row[j + 1] = (row[j].min(old) + 1).min(diagonal + usize::from(c != d));
            diagonal = old;
        }
    }
    if row[b.len()] <= limit { 1 } else { -2 }
}

fn matches(
    a: &[Vec<char>],
    b: &[Vec<char>],
    cancel: &Cancellation,
) -> AppResult<Vec<(usize, usize)>> {
    let stride = b.len() + 1;
    let size = (a.len() + 1)
        .checked_mul(stride)
        .filter(|n| *n <= 40_000_000)
        .ok_or("Lời quá dài để canh tự động. Hãy chia bài thành nhiều phần.")?;
    let mut trace = vec![0_u8; size];
    let mut prev: Vec<_> = (0..stride).map(|j| -(j as i32)).collect();
    let mut row = prev.clone();
    for (i, x) in a.iter().enumerate() {
        cancel.check()?;
        row[0] = -(i as i32 + 1);
        for (j, y) in b.iter().enumerate() {
            let (diag, up, left) = (prev[j] + score(x, y), prev[j + 1] - 1, row[j] - 1);
            let (value, direction) = if diag >= up && diag >= left {
                (diag, 0)
            } else if up >= left {
                (up, 1)
            } else {
                (left, 2)
            };
            row[j + 1] = value;
            trace[(i + 1) * stride + j + 1] = direction;
        }
        std::mem::swap(&mut prev, &mut row);
    }
    let (mut i, mut j) = (a.len(), b.len());
    let mut result = Vec::new();
    while i > 0 && j > 0 {
        match trace[i * stride + j] {
            0 => {
                i -= 1;
                j -= 1;
                if score(&a[i], &b[j]) > 0 {
                    result.push((i, j));
                }
            }
            1 => i -= 1,
            _ => j -= 1,
        }
    }
    result.reverse();
    Ok(result)
}

fn spread(tokens: Vec<String>, from: f64, to: f64) -> Vec<Word> {
    let total = tokens
        .iter()
        .map(|s| s.chars().count())
        .sum::<usize>()
        .max(1);
    let mut start = from;
    tokens
        .into_iter()
        .map(|text| {
            let end = start + (to - from) * text.chars().count() as f64 / total as f64;
            let word = Word { text, start, end };
            start = end;
            word
        })
        .collect()
}

fn cue(text: String, words: Vec<Word>, index: usize) -> Option<Cue> {
    let start = words.first()?.start;
    let end = words
        .iter()
        .map(|word| word.end)
        .fold(start + 0.01, f64::max);
    Some(Cue {
        index,
        start,
        end,
        text,
        words: Some(words),
        style: None,
    })
}

pub fn align(
    transcript: &Transcript,
    lines: &[String],
    starts: Option<&[f64]>,
    cancel: &Cancellation,
) -> AppResult<(Vec<Cue>, f64)> {
    let spaced = spaced(&transcript.language);
    let duration = transcript.duration_seconds;
    if !duration.is_finite() || duration <= 0.0 || duration > 14_400.0 {
        return Err("Thời lượng bài hát không hợp lệ.".into());
    }
    let mut by_segment = Vec::new();
    for segment in &transcript.segments {
        cancel.check()?;
        if !segment.start.is_finite() || !segment.end.is_finite() || segment.end <= segment.start {
            continue;
        }
        let mut words = Vec::new();
        for word in &segment.words {
            if word.start.is_finite() && word.end.is_finite() && word.end >= word.start {
                words.extend(spread(
                    tokens(&word.text, spaced),
                    word.start.clamp(0.0, duration),
                    word.end.clamp(0.0, duration),
                ));
            }
        }
        if words.is_empty() {
            words = spread(
                tokens(&segment.text, spaced),
                segment.start.clamp(0.0, duration),
                segment.end.clamp(0.0, duration),
            );
        }
        by_segment.push(words);
    }
    if lines.is_empty() {
        let mut cues = Vec::new();
        let join = if spaced { " " } else { "" };
        for segment in by_segment {
            let max = if spaced { 10 } else { 18 };
            let mut remaining = segment.as_slice();
            while !remaining.is_empty() {
                let end = remaining
                    .windows(2)
                    .take(max - 1)
                    .position(|pair| pair[1].start - pair[0].end > 1.5)
                    .map_or(remaining.len().min(max), |i| i + 1);
                let (chunk, rest) = remaining.split_at(end);
                let text = chunk
                    .iter()
                    .map(|w| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(join);
                if let Some(c) = cue(text, chunk.to_vec(), cues.len() + 1) {
                    cues.push(c);
                }
                remaining = rest;
            }
        }
        return Ok((cues, 1.0));
    }
    let mut heard: Vec<_> = by_segment.into_iter().flatten().collect();
    heard.sort_by(|a, b| a.start.total_cmp(&b.start));
    let split: Vec<_> = lines.iter().map(|line| tokens(line, spaced)).collect();
    let all: Vec<_> = split.iter().flatten().cloned().collect();
    if all.is_empty() {
        return Ok((Vec::new(), 0.0));
    }
    let pairs = matches(
        &all.iter().map(|text| key(text)).collect::<Vec<_>>(),
        &heard.iter().map(|word| key(&word.text)).collect::<Vec<_>>(),
        cancel,
    )?;
    let mut times = vec![None; all.len()];
    for &(i, j) in &pairs {
        times[i] = Some((heard[j].start, heard[j].end));
    }
    let line_indices: Vec<_> = split
        .iter()
        .scan(0, |offset, tokens| {
            let index = *offset;
            *offset += tokens.len();
            Some(index)
        })
        .collect();
    if let Some(starts) = starts.filter(|s| s.len() == split.len()) {
        let mut differences: Vec<_> = line_indices
            .iter()
            .zip(starts)
            .filter_map(|(&i, &at)| times.get(i)?.map(|(t, _)| t - at))
            .collect();
        differences.sort_by(f64::total_cmp);
        let shift = if differences.len() >= 3 {
            differences[differences.len() / 2]
        } else {
            0.0
        };
        for (line, (&i, &at)) in line_indices.iter().zip(starts).enumerate() {
            if split[line].is_empty() {
                continue;
            }
            let at = (at + shift).clamp(0.0, duration);
            let bound = starts
                .get(line + 1)
                .map_or(duration, |t| (t + shift).clamp(at, duration));
            let end = i + split[line].len();
            for time in &mut times[i..end] {
                if time.is_some_and(|(start, _)| start < at - 0.6 || start > bound + 0.6) {
                    *time = None;
                }
            }
            if times[i].is_none() {
                let upper = times[i + 1..end]
                    .iter()
                    .flatten()
                    .next()
                    .map_or(bound, |(t, _)| *t)
                    .max(at);
                times[i] = Some((at, (at + 0.4).min(upper)));
            }
        }
    }
    let start = heard.first().map_or(0.0, |w| w.start);
    let end = heard
        .iter()
        .map(|w| w.end)
        .reduce(f64::max)
        .unwrap_or(duration);
    let mut i = 0;
    while i < times.len() {
        if times[i].is_some() {
            i += 1;
            continue;
        }
        let j = times[i..]
            .iter()
            .position(Option::is_some)
            .map_or(times.len(), |n| i + n);
        let before = i
            .checked_sub(1)
            .and_then(|n| times[n])
            .map_or(start, |(_, t)| t);
        let after = times
            .get(j)
            .and_then(|t| *t)
            .map_or(end.max(before), |(t, _)| t);
        let before = before.min(after);
        let natural = (j - i) as f64 * 0.35;
        let left = if j == times.len() || pairs.is_empty() {
            before
        } else {
            before.max(after - natural)
        };
        for (time, word) in times[i..j]
            .iter_mut()
            .zip(spread(all[i..j].to_vec(), left, after))
        {
            *time = Some((word.start, word.end));
        }
        i = j;
    }
    let mut cues = Vec::new();
    let mut last = 0.0_f64;
    for ((text, units), index) in lines.iter().zip(&split).zip(line_indices) {
        let words = units
            .iter()
            .zip(&times[index..index + units.len()])
            .filter_map(|(text, time)| {
                let (start, end) = (*time)?;
                let start = last.max(start).min(duration);
                last = start;
                Some(Word {
                    text: text.clone(),
                    start,
                    end: end.clamp(start, duration),
                })
            })
            .collect();
        if let Some(c) = cue(text.clone(), words, cues.len() + 1) {
            cues.push(c);
        }
    }
    Ok((cues, pairs.len() as f64 / all.len() as f64))
}
