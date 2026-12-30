use std::path::Path;
use supermooo_ai::asr::{AsrOptions, AsrProvider, AsrService};
use supermooo_core::{AppResult, platform};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    quality::{QaItem, QaLevel, QaReport},
};

const MAX_CELLS: usize = 40_000_000;
const ERROR: f64 = 0.5;
const WARNING: f64 = 0.2;

pub struct SpeechQuality<'a> {
    pub ffmpeg: &'a FfmpegRunner,
    pub asr: &'a AsrService,
    pub language: &'a str,
    pub temp: &'a Path,
}

impl SpeechQuality<'_> {
    pub async fn compare(
        &self,
        report: &mut QaReport,
        expected: &[(f64, String)],
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        if expected.is_empty() || report.duration <= 0.0 {
            return Ok(());
        }
        let wav = self.temp.join("speech-qa.wav");
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    vec![
                        "-i".into(),
                        report.video.as_os_str().to_owned(),
                        "-vn".into(),
                        "-ac".into(),
                        "1".into(),
                        "-ar".into(),
                        "16000".into(),
                        "-c:a".into(),
                        "pcm_s16le".into(),
                    ],
                    Some(wav.clone()),
                    Some(report.duration),
                    "Tách tiếng để so lời",
                ),
                None,
                cancel,
            )
            .await?;
        let provider = AsrProvider::Whisper;
        let transcript = self
            .asr
            .transcribe(
                &wav,
                &AsrOptions {
                    provider: Some(provider.id().into()),
                    model: provider.default_model().into(),
                    language: self
                        .language
                        .split('-')
                        .next()
                        .unwrap_or(self.language)
                        .into(),
                    word_timestamps: false,
                    ..Default::default()
                },
                Some(progress),
                cancel,
            )
            .await?;
        let character_mode = expected.iter().any(|(_, text)| text.chars().any(is_cjk));
        let lines = expected
            .iter()
            .map(|(_, text)| tokens(text, character_mode))
            .collect::<AppResult<Vec<_>>>()?;
        let expected_tokens = lines
            .iter()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>();
        if expected_tokens.is_empty() {
            return Ok(());
        }
        let heard = tokens(
            &transcript
                .segments
                .into_iter()
                .map(|s| s.text)
                .collect::<Vec<_>>()
                .join(" "),
            character_mode,
        )?;
        if (expected_tokens.len() + 1).saturating_mul(heard.len() + 1) > MAX_CELLS {
            report.items.push(item(
                QaLevel::Ok,
                "Lời quá dài để so từng câu: bỏ qua so lời.",
                None,
            ));
            return Ok(());
        }
        let (wrong, matched) = align(&expected_tokens, &heard, cancel)?;
        let rate = wrong as f64 / expected_tokens.len() as f64;
        report.speech_error_rate = Some((rate * 10000.0).round() / 10000.0);
        report.items.retain(|item| {
            item.level != QaLevel::Ok || !item.message.starts_with("Không phát hiện")
        });
        let unit = if character_mode { "ký tự" } else { "từ" };
        let fraction = format!("sai/thiếu {:.0}% số {unit}", rate * 100.0);
        let (level, message) = if rate > ERROR {
            (
                QaLevel::Error,
                format!(
                    "Lời nghe được khác hẳn kịch bản ({fraction}): sai ngôn ngữ, giọng hỏng hoặc mất tiếng đọc."
                ),
            )
        } else if rate > WARNING {
            (
                QaLevel::Warning,
                format!("Lời nghe được lệch kịch bản nhiều ({fraction})."),
            )
        } else {
            (
                QaLevel::Ok,
                format!("Lời khớp kịch bản ({fraction}, gồm cả chỗ ASR nghe nhầm)."),
            )
        };
        report.items.push(item(level, &message, None));
        if rate <= ERROR {
            let mut offset = 0;
            let mut mismatched = 0;
            for (index, words) in lines.iter().enumerate() {
                let len = words.len();
                let hits = matched[offset..offset + len].iter().filter(|&&m| m).count();
                offset += len;
                if len >= 3 && 2 * hits < len {
                    mismatched += 1;
                    if mismatched <= 8 {
                        let (at, text) = &expected[index];
                        let short: String = text.chars().take(57).collect();
                        report.items.push(item(
                            QaLevel::Warning,
                            &format!(
                                "Câu {}/{} đọc sai hoặc bị cắt: {short}",
                                index + 1,
                                expected.len()
                            ),
                            Some(*at),
                        ));
                    }
                }
            }
            if mismatched > 8 {
                report.items.push(item(
                    QaLevel::Warning,
                    &format!("Còn {} câu khác nghe không khớp.", mismatched - 8),
                    None,
                ));
            }
        }
        Ok(())
    }
}

fn item(level: QaLevel, message: &str, at: Option<f64>) -> QaItem {
    QaItem {
        level,
        message: message.into(),
        at,
        end: None,
    }
}

pub fn warn(report: &mut QaReport, error: &str) {
    report.items.push(item(
        QaLevel::Warning,
        &format!("Không so được lời: {error}"),
        None,
    ));
}

fn is_cjk(c: char) -> bool {
    matches!(c,'\u{3040}'..='\u{30ff}'|'\u{3400}'..='\u{4dbf}'|'\u{4e00}'..='\u{9fff}'|'\u{f900}'..='\u{faff}')
}

fn tokens(text: &str, characters: bool) -> AppResult<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    for c in platform::normalize_text(text)?.to_lowercase().chars() {
        let one = characters && is_cjk(c);
        if c.is_alphanumeric() && !one {
            word.push(c);
        } else {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            if one {
                words.push(c.to_string());
            }
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    Ok(words)
}

fn align(
    expected: &[&str],
    heard: &[String],
    cancel: &Cancellation,
) -> AppResult<(usize, Vec<bool>)> {
    const MATCH: u8 = 0;
    const SUBSTITUTE: u8 = 1;
    const DELETE: u8 = 2;
    const INSERT: u8 = 3;
    let stride = heard.len() + 1;
    let mut trace = vec![INSERT; (expected.len() + 1) * stride];
    let mut previous = (0..stride).collect::<Vec<_>>();
    let mut current = vec![0; stride];
    for (row, &wanted) in expected.iter().enumerate() {
        cancel.check()?;
        let i = row + 1;
        current[0] = i;
        trace[i * stride] = DELETE;
        for (col, actual) in heard.iter().enumerate() {
            let j = col + 1;
            let same = wanted == actual;
            let (mut cost, mut op) = (
                previous[j - 1] + usize::from(!same),
                if same { MATCH } else { SUBSTITUTE },
            );
            if previous[j] + 1 < cost {
                (cost, op) = (previous[j] + 1, DELETE);
            }
            if current[j - 1] + 1 < cost {
                (cost, op) = (current[j - 1] + 1, INSERT);
            }
            current[j] = cost;
            trace[i * stride + j] = op;
        }
        std::mem::swap(&mut current, &mut previous);
    }
    let (mut row, mut col) = (expected.len(), heard.len());
    let mut matched = vec![false; row];
    let mut wrong = 0;
    while row > 0 {
        match trace[row * stride + col] {
            MATCH => {
                matched[row - 1] = true;
                row -= 1;
                col -= 1;
            }
            SUBSTITUTE => {
                wrong += 1;
                row -= 1;
                col -= 1;
            }
            DELETE => {
                wrong += 1;
                row -= 1;
            }
            _ => col -= 1,
        }
    }
    Ok((wrong, matched))
}
