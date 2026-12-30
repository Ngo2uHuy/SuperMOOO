use crate::{
    ffmpeg::{FfmpegJob, FfmpegRunner},
    tools::{format_number, tempo_chain},
};
use serde::{Deserialize, Serialize};
use std::path::Path;
use supermooo_core::AppResult;
use supermooo_infrastructure::cancellation::Cancellation;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TempoOptions {
    pub max_tempo: f64,
    pub borrow_gap_seconds: f64,
    pub min_tempo: f64,
    pub tolerance: f64,
}
impl Default for TempoOptions {
    fn default() -> Self {
        Self {
            max_tempo: 1.8,
            borrow_gap_seconds: 0.6,
            min_tempo: 1.0,
            tolerance: 0.05,
        }
    }
}
impl TempoOptions {
    pub fn validate(&self) -> AppResult<()> {
        if !self.max_tempo.is_finite()
            || !(1.0..=3.0).contains(&self.max_tempo)
            || !self.borrow_gap_seconds.is_finite()
            || !(0.0..=3.0).contains(&self.borrow_gap_seconds)
            || !self.min_tempo.is_finite()
            || !(0.5..=1.0).contains(&self.min_tempo)
            || !self.tolerance.is_finite()
            || !(0.0..=0.1).contains(&self.tolerance)
        {
            return Err("Tuỳ chọn khớp thời lượng câu không hợp lệ.".into());
        }
        Ok(())
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TempoAction {
    PadOnly,
    Keep,
    Atempo,
    Resynthesize,
    Truncate,
}
pub struct TempoPlan {
    pub action: TempoAction,
    pub tempo: f64,
    pub output_seconds: f64,
    pub limit_seconds: f64,
    pub resynth_rate_factor: f64,
    pub warning: Option<String>,
}
pub fn plan(
    tts_seconds: f64,
    slot: f64,
    gap_after: f64,
    options: &TempoOptions,
    allow_resynth: bool,
) -> AppResult<TempoPlan> {
    options.validate()?;
    if !tts_seconds.is_finite()
        || tts_seconds <= 0.0
        || !slot.is_finite()
        || slot <= 0.0
        || !gap_after.is_finite()
    {
        return Err("Thời lượng câu và ô thoại phải hữu hạn, lớn hơn 0.".into());
    }
    let ratio = tts_seconds / slot;
    let mut result = TempoPlan {
        action: TempoAction::PadOnly,
        tempo: 1.0,
        output_seconds: tts_seconds,
        limit_seconds: slot,
        resynth_rate_factor: 1.0,
        warning: None,
    };
    if ratio <= 1.0 {
        let slow = ratio.clamp(options.min_tempo, 1.0);
        if slow < 1.0 {
            result.action = TempoAction::Atempo;
            result.tempo = slow;
            result.output_seconds = tts_seconds / slow;
        }
        return Ok(result);
    }
    let limit = slot + gap_after.clamp(0.0, options.borrow_gap_seconds);
    result.limit_seconds = limit;
    if ratio <= 1.0 + options.tolerance {
        result.action = TempoAction::Keep;
        result.limit_seconds = limit.max(tts_seconds);
        return Ok(result);
    }
    let ratio = tts_seconds / limit;
    if ratio <= 1.0 + options.tolerance {
        result.action = TempoAction::Keep;
        return Ok(result);
    }
    result.tempo = ratio.clamp(1.0, options.max_tempo);
    result.output_seconds = tts_seconds / result.tempo;
    result.action = if result.output_seconds <= limit + 0.01 {
        TempoAction::Atempo
    } else if allow_resynth {
        result.resynth_rate_factor = ratio / options.max_tempo;
        TempoAction::Resynthesize
    } else {
        result.warning = Some(format!(
            "Câu TTS dài {tts_seconds:.2}s vượt ô {limit:.2}s dù đã tăng tốc {:.2}×: đã cắt bớt.",
            result.tempo
        ));
        result.output_seconds = limit;
        TempoAction::Truncate
    };
    Ok(result)
}
pub async fn apply(
    ffmpeg: &FfmpegRunner,
    input: &Path,
    output: &Path,
    plan: &TempoPlan,
    slot: f64,
    extra_tempo: f64,
    cancel: &Cancellation,
) -> AppResult<()> {
    if !slot.is_finite() || slot <= 0.0 || !extra_tempo.is_finite() || extra_tempo <= 0.0 {
        return Err("Tốc độ hoặc ô thoại không hợp lệ.".into());
    }
    let mut filters = Vec::new();
    let tempo = if matches!(plan.action, TempoAction::Atempo | TempoAction::Truncate) {
        plan.tempo
    } else {
        1.0
    } * extra_tempo;
    if (tempo - 1.0).abs() > 1e-6 {
        filters.push(tempo_chain(tempo)?);
    }
    if plan.action == TempoAction::Truncate {
        filters.push(format!(
            "atrim=duration={},afade=t=out:st={}:d=0.08",
            format_number(plan.limit_seconds, 3),
            format_number((plan.limit_seconds - 0.08).max(0.0), 3)
        ));
    }
    if matches!(
        plan.action,
        TempoAction::PadOnly | TempoAction::Atempo | TempoAction::Truncate
    ) {
        filters.push(format!("apad=whole_dur={}", format_number(slot, 3)));
    }
    if filters.is_empty() {
        filters.push("anull".into());
    }
    ffmpeg
        .run(
            FfmpegJob::new(
                vec![
                    "-i".into(),
                    input.as_os_str().to_owned(),
                    "-af".into(),
                    filters.join(",").into(),
                    "-c:a".into(),
                    "pcm_s16le".into(),
                ],
                Some(output.to_owned()),
                Some(slot.max(plan.output_seconds)),
                "Khớp thời lượng câu",
            ),
            None,
            cancel,
        )
        .await?;
    Ok(())
}
