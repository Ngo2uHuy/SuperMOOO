use crate::tools::{format_number, tempo_chain};
use serde::Deserialize;
use std::sync::OnceLock;
use supermooo_core::AppResult;

#[derive(Clone, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct VoiceEffect {
    pub id: String,
    pub name: String,
    pub pitch_semitones: f64,
    pub tempo: f64,
    pub ffmpeg_filter: String,
}
impl Default for VoiceEffect {
    fn default() -> Self {
        Self {
            id: "None".into(),
            name: "Giữ nguyên".into(),
            pitch_semitones: 0.0,
            tempo: 1.0,
            ffmpeg_filter: String::new(),
        }
    }
}
pub fn presets() -> AppResult<&'static [VoiceEffect]> {
    static PRESETS: OnceLock<Result<Vec<VoiceEffect>, String>> = OnceLock::new();
    PRESETS
        .get_or_init(|| {
            serde_json::from_str(include_str!(
                "../../../../src/SuperMOOO.Media/Presets/voice_effects.json"
            ))
            .map_err(|error| error.to_string())
        })
        .as_ref()
        .map(Vec::as_slice)
        .map_err(|error| error.clone().into())
}
pub fn filter(
    effect_id: Option<&str>,
    extra_pitch: f64,
    sample_rate: u32,
) -> AppResult<Option<String>> {
    if !extra_pitch.is_finite() || extra_pitch.abs() > 12.0 || sample_rate == 0 {
        return Err("Cao độ hiệu ứng tối đa ±12 nửa cung; tần số lấy mẫu phải dương.".into());
    }
    let effects = presets()?;
    let effect = match effect_id.filter(|id| !id.trim().is_empty()) {
        None => effects.first(),
        Some(id) => effects
            .iter()
            .find(|effect| effect.id.eq_ignore_ascii_case(id)),
    }
    .ok_or("Hiệu ứng giọng không tồn tại.")?;
    if effect.id == "None" && extra_pitch.abs() <= 0.0001 {
        return Ok(None);
    }
    let mut chain = vec![format!("aresample={sample_rate}")];
    let pitch = effect.pitch_semitones + extra_pitch;
    if pitch.abs() > 0.0001 {
        let ratio = 2f64.powf(pitch / 12.0);
        chain.extend([
            format!("asetrate={sample_rate}*{}", format_number(ratio, 6)),
            format!("aresample={sample_rate}"),
            tempo_chain(1.0 / ratio)?,
        ]);
    }
    if (effect.tempo - 1.0).abs() > 0.0001 {
        chain.push(tempo_chain(effect.tempo)?);
    }
    if !effect.ffmpeg_filter.trim().is_empty() {
        chain.push(effect.ffmpeg_filter.clone());
    }
    Ok(Some(chain.join(",")))
}
