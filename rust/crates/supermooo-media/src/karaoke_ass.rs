use crate::subtitles::{Cue, color, escape, stamp};
use std::fmt::Write;

pub struct Layout<'a> {
    pub width: i32,
    pub height: i32,
    pub font: &'a str,
    pub text_color: &'a str,
    pub sung_color: &'a str,
    pub spaced: bool,
    pub title: Option<&'a str>,
}

pub fn write(cues: &[Cue], l: &Layout<'_>) -> String {
    let size = (f64::from(l.width.min(l.height)) / 15.0).round() as i32;
    let side = (f64::from(l.width) * 0.08).round() as i32;
    let bottom = (f64::from(l.height) * 0.07).round() as i32;
    let row = (f64::from(size) * 1.45).round() as i32;
    let sung = color(l.sung_color, 0, "#FF6600");
    let text = color(l.text_color, 0, "#FFFFFF");
    let font = l.font.replace([',', '\r', '\n'], " ");
    let mut out = format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: {}\nPlayResY: {}\nWrapStyle: 2\nScaledBorderAndShadow: yes\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n",
        l.width, l.height
    );
    for (name, size, align, margin, primary) in [
        ("KTop", size, 1, bottom + row, &sung),
        ("KBot", size, 3, bottom, &sung),
        ("KCount", size * 3 / 5, 1, bottom + row * 2, &sung),
        ("KTitle", size * 6 / 5, 5, 0, &text),
    ] {
        let outline = (size / 18).max(2);
        let _ = writeln!(
            out,
            "Style: {name},{font},{size},{primary},{text},&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,{outline},1,{align},{side},{side},{margin},1"
        );
    }
    out.push_str("\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
    let mut slot = 0;
    let mut last_end = [f64::NEG_INFINITY; 2];
    let mut previous = 0.0;
    let mut pair_show: Option<f64> = None;
    let mut events = Vec::with_capacity(cues.len());
    for (i, cue) in cues.iter().enumerate() {
        let gap = cue.start - previous;
        let show = if i == 0 || gap >= 4.0 {
            slot = 0;
            let lower = if i == 0 { 0.0 } else { previous + 0.3 };
            let show = (cue.start - 3.0).max(lower);
            pair_show = Some(show);
            if gap >= 4.0 {
                for n in (1..=3).rev() {
                    let start = cue.start - f64::from(n as u32);
                    event(
                        &mut out,
                        show.max(start),
                        start + 1.0,
                        "KCount",
                        ["●", "● ●", "● ● ●"][n - 1],
                    );
                }
            }
            show
        } else {
            let earliest = last_end[slot] + 0.05;
            let show = (cue.start - 1.5).max(earliest);
            pair_show
                .take()
                .map_or(show, |at| show.min(at.max(earliest)))
        }
        .clamp(0.0, cue.start);
        events.push((slot, show));
        last_end[slot] = cue.end;
        slot = 1 - slot;
        previous = cue.end;
    }
    let mut next_show = [None; 2];
    let mut hide = vec![0.0; cues.len()];
    for (i, &(slot, show)) in events.iter().enumerate().rev() {
        let end = cues[i].end;
        hide[i] =
            next_show[slot].map_or(end + 1.2, |next: f64| (next - 0.01).min(end + 0.6).max(end));
        next_show[slot] = Some(show);
    }
    for (i, (cue, &(slot, show))) in cues.iter().zip(&events).enumerate() {
        let Some(words) = cue.words.as_ref().filter(|w| !w.is_empty()) else {
            continue;
        };
        let width = cue
            .text
            .chars()
            .map(|c| if c >= '\u{2e80}' { 1.0 } else { 0.58 })
            .sum::<f64>()
            * f64::from(size);
        let available = f64::from(l.width - 2 * side);
        let mut body = "{\\fad(150,150)".to_owned();
        if width > available {
            let scale = (100.0 * available / width).floor().clamp(50.0, 100.0) as u32;
            let _ = write!(body, "\\fscx{scale}\\fscy{scale}");
        }
        body.push('}');
        if words[0].start > show + 0.01 {
            let _ = write!(body, "{{\\k{}}}", centis(words[0].start - show));
        }
        for (n, word) in words.iter().enumerate() {
            let after = words.get(n + 1).map_or(cue.end, |w| w.start);
            let time = (after - word.start).max(0.01);
            let own = (word.end - word.start).clamp(0.01, time);
            let pause = time - own;
            let _ = write!(
                body,
                "{{\\kf{}}}{}",
                centis(if pause < 0.25 { time } else { own }),
                escape(&word.text)
            );
            if n + 1 < words.len() {
                if l.spaced {
                    body.push(' ');
                }
                if pause >= 0.25 {
                    let _ = write!(body, "{{\\k{}}}", centis(pause));
                }
            }
        }
        event(
            &mut out,
            show,
            hide[i],
            if slot == 0 { "KTop" } else { "KBot" },
            &body,
        );
    }
    if let Some(title) = l.title.filter(|t| !t.trim().is_empty()) {
        let end = events
            .first()
            .map_or(4.0, |(_, at)| (at - 0.2).clamp(1.5, 4.0));
        event(
            &mut out,
            0.0,
            end,
            "KTitle",
            &format!("{{\\fad(300,300)}}{}", escape(title)),
        );
    }
    out
}

pub fn lrc(cues: &[Cue], spaced: bool, title: Option<&str>) -> String {
    let clock = |t: f64| {
        let cs = centis(t);
        format!("{:02}:{:02}.{:02}", cs / 6000, cs / 100 % 60, cs % 100)
    };
    let clean = |t: &str| t.replace(['[', ']', '<', '>', '\r', '\n'], "");
    let mut out = String::new();
    if let Some(title) = title {
        let _ = writeln!(out, "[ti:{}]", clean(title));
    }
    for cue in cues {
        let _ = write!(out, "[{}]", clock(cue.start));
        if let Some(words) = &cue.words {
            for (i, word) in words.iter().enumerate() {
                if spaced && i > 0 {
                    out.push(' ');
                }
                let _ = write!(out, "<{}>{}", clock(word.start), clean(&word.text));
            }
            let _ = write!(out, "<{}>", clock(cue.end));
        } else {
            out.push_str(&clean(&cue.text));
        }
        out.push('\n');
    }
    out
}

fn centis(time: f64) -> u64 {
    (time.max(0.0) * 100.0).round() as u64
}

fn event(out: &mut String, from: f64, to: f64, style: &str, text: &str) {
    if to - from >= 0.01 {
        let _ = writeln!(
            out,
            "Dialogue: 0,{},{},{style},,0,0,0,,{text}",
            stamp(from),
            stamp(to)
        );
    }
}
