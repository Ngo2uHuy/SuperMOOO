use crate::{
    subtitles::{self, SubtitleEntry},
    tts_studio,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc};
use supermooo_ai::tts::{native::TtsRequest, service::TtsService, tags, wav};
use supermooo_core::{AppResult, languages, paths::AppPaths, pipelines::StepOutput};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    pipelines::{StepContext, decode_options},
};
use supermooo_media::{
    dub::{self, DubSegment},
    ffmpeg::FfmpegRunner,
    speech,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TtsOptions {
    pub voice_id: String,
    pub language: Option<String>,
    pub speed: f64,
    pub pitch_semitones: f64,
    pub retries: u32,
    pub retry_delay_ms: u64,
    pub skip_failed: bool,
    pub defer_speed: bool,
}
impl Default for TtsOptions {
    fn default() -> Self {
        Self {
            voice_id: "cpp_vieneu_minh_quan_pro".into(),
            language: None,
            speed: 1.0,
            pitch_semitones: 0.0,
            retries: 2,
            retry_delay_ms: 500,
            skip_failed: false,
            defer_speed: false,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsItem {
    pub index: usize,
    pub start: Option<f64>,
    pub end: Option<f64>,
    pub text: String,
    pub path: PathBuf,
    pub seconds: f64,
    #[serde(default = "one")]
    pub pending_tempo: f64,
    #[serde(default)]
    pub ends_paragraph: bool,
    #[serde(default)]
    pub pause_after: Option<f64>,
}
fn one() -> f64 {
    1.0
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AssembleOptions {
    pub sample_rate: u32,
    pub gap_ms: u32,
    pub paragraph_gap_ms: u32,
    pub export: bool,
}
impl Default for AssembleOptions {
    fn default() -> Self {
        Self {
            sample_rate: 48000,
            gap_ms: 500,
            paragraph_gap_ms: 700,
            export: false,
        }
    }
}

pub async fn synthesize(
    tts: &TtsService,
    ffmpeg: &FfmpegRunner,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let o: TtsOptions = decode_options(options)?;
    if o.voice_id.trim().is_empty()
        || !o.speed.is_finite()
        || !(0.5..=2.0).contains(&o.speed)
        || !o.pitch_semitones.is_finite()
        || !(-12.0..=12.0).contains(&o.pitch_semitones)
        || o.retries > 5
        || o.retry_delay_ms > 10000
    {
        return Err(
            "Tuỳ chọn TTS không hợp lệ (tốc độ 0,5–2; cao độ ±12; thử lại 0–5; chờ 0–10.000 ms)."
                .into(),
        );
    }
    let mut items = if let Some(file) = c.state.get("segmentsFile") {
        let file = PathBuf::from(file);
        tokio::task::spawn_blocking(move || -> AppResult<Vec<TtsItem>> {
            Ok(subtitles::read(&file)?
                .into_iter()
                .filter(|e| !e.display().trim().is_empty())
                .enumerate()
                .map(|(i, e)| TtsItem {
                    index: i + 1,
                    start: Some(e.start),
                    end: Some(e.end),
                    text: e.display().trim().into(),
                    path: PathBuf::new(),
                    seconds: 0.0,
                    pending_tempo: 1.0,
                    ends_paragraph: false,
                    pause_after: None,
                })
                .collect())
        })
        .await??
    } else {
        let script = c
            .state
            .get("script")
            .map(String::as_str)
            .or_else(|| c.input.get("script").and_then(Value::as_str))
            .ok_or("Thiếu phụ đề hoặc kịch bản để tạo giọng đọc.")?;
        speech::split_speech(script)
            .into_iter()
            .enumerate()
            .map(|(i, b)| TtsItem {
                index: i + 1,
                start: None,
                end: None,
                text: b.text,
                path: PathBuf::new(),
                seconds: 0.0,
                pending_tempo: 1.0,
                ends_paragraph: b.ends_paragraph,
                pause_after: b.pause_after,
            })
            .collect()
    };
    if items.is_empty() {
        return Err("Không có câu nào để tạo giọng đọc.".into());
    }
    if let Some(language) = o
        .language
        .as_deref()
        .filter(|s| !s.is_empty() && *s != "auto")
    {
        for item in &items {
            if !languages::script_matches(&tags::strip(&item.text)?, language)? {
                return Err(format!(
                    "Câu {}/{} không phải {}; sửa nội dung hoặc chọn ngôn ngữ đọc phù hợp.",
                    item.index,
                    items.len(),
                    languages::text_language(language)?
                )
                .into());
            }
        }
    }
    let language = o.language.filter(|s| !s.is_empty() && s != "auto");
    let route = tts.route(&o.voice_id, language.as_deref(), cancel).await?;
    let supports_rate = tts.supports_rate(&route.1);
    let directory = c.work_folder.join("tts");
    tokio::fs::create_dir_all(&directory).await?;
    let count = items.len();
    let mut warnings = Vec::new();
    let mut completed = Vec::new();
    for mut item in items.drain(..) {
        cancel.check()?;
        let input = TtsRequest {
            text: item.text.clone(),
            voice_id: o.voice_id.clone(),
            output_path: directory.join(format!("seg_{:04}.wav", item.index)),
            language: language.clone(),
            rate: if supports_rate { o.speed } else { 1.0 },
            pitch_semitones: o.pitch_semitones,
        };
        let result = async {
            let mut audio = tts_studio::synthesize_with_policy(
                tts,
                &input,
                &route,
                o.retries,
                o.retry_delay_ms,
                cancel,
            )
            .await?;
            let pending = if !supports_rate && (o.speed - 1.0).abs() >= 0.001 {
                if o.defer_speed && item.start.is_some() && item.end.is_some() {
                    audio.duration_seconds /= o.speed;
                    o.speed
                } else {
                    audio = tts_studio::apply_speed(ffmpeg, audio, o.speed, cancel).await?;
                    1.0
                }
            } else {
                1.0
            };
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((audio, pending))
        }
        .await;
        match result {
            Ok((audio, pending)) => {
                item.path = audio.path;
                item.seconds = audio.duration_seconds;
                item.pending_tempo = pending;
                completed.push(item.clone());
            }
            Err(error) => {
                cancel.check()?;
                if o.skip_failed {
                    warnings.push(format!("Câu {}/{count} bị bỏ qua: {error}", item.index));
                } else {
                    return Err(
                        format!("Lỗi tạo giọng đọc câu {}/{count}: {error}", item.index).into(),
                    );
                }
            }
        }
        (c.progress)(
            item.index as f64 / count as f64,
            &format!("câu {}/{count}", item.index),
        );
    }
    if completed.is_empty() {
        return Err("Mọi câu đều tạo giọng thất bại.".into());
    }
    let file = c.work_folder.join("tts.json");
    subtitles::atomic_write(&file, &serde_json::to_vec(&completed)?)?;
    let mut values = std::collections::BTreeMap::from([
        ("ttsIndex".into(), file.to_string_lossy().into_owned()),
        ("ttsVoice".into(), o.voice_id),
        ("ttsLanguage".into(), language.unwrap_or_default()),
        ("ttsSpeed".into(), o.speed.to_string()),
        (
            "ttsSupportsRate".into(),
            if supports_rate { "True" } else { "False" }.into(),
        ),
        ("ttsProvider".into(), route.0),
        ("ttsRoutedVoice".into(), route.1),
        ("ttsCount".into(), completed.len().to_string()),
    ]);
    if !warnings.is_empty() {
        let mut all = read_warnings(c.state)?;
        all.extend(warnings);
        values.insert("warnings".into(), all.join("\n"));
    }
    let mut files = completed
        .into_iter()
        .map(|i| i.path.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    files.push(file.to_string_lossy().into_owned());
    Ok(StepOutput { values, files })
}
pub fn read_warnings(state: &supermooo_core::pipelines::PipelineState) -> AppResult<Vec<String>> {
    match state.get("warnings").filter(|s| !s.is_empty()) {
        Some(s) => Ok(serde_json::from_str::<Vec<String>>(s).unwrap_or_else(|_| {
            s.lines()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .collect()
        })),
        None => Ok(Vec::new()),
    }
}
pub async fn assemble(
    paths: &AppPaths,
    ffmpeg: &Arc<FfmpegRunner>,
    c: StepContext<'_>,
    options: Value,
    cancel: &Cancellation,
) -> AppResult<StepOutput> {
    let o: AssembleOptions = decode_options(options)?;
    if !(8000..=96000).contains(&o.sample_rate) || o.gap_ms > 5000 || o.paragraph_gap_ms > 5000 {
        return Err(
            "Tuỳ chọn ghép giọng không hợp lệ (8.000–96.000 Hz; khoảng nghỉ 0–5.000 ms).".into(),
        );
    }
    let file = c.state.get("ttsIndex").ok_or("Thiếu ttsIndex.")?;
    let items: Vec<TtsItem> = serde_json::from_slice(&tokio::fs::read(file).await?)?;
    if items.is_empty() {
        return Err("Danh sách TTS rỗng.".into());
    }
    for i in &items {
        if !i.path.is_file()
            || !i.seconds.is_finite()
            || i.seconds <= 0.0
            || i.start.is_some_and(|s| !s.is_finite() || s < 0.0)
            || i.pause_after
                .is_some_and(|s| !s.is_finite() || !(0.0..=10.0).contains(&s))
        {
            return Err("TTS index chứa đường dẫn hoặc thời lượng không hợp lệ.".into());
        }
        if (i.pending_tempo - 1.0).abs() > 0.001 {
            return Err("Cần chạy fit_tempo trước khi ghép giọng có PendingTempo.".into());
        }
    }
    let mut segments = Vec::new();
    let mut cues = Vec::new();
    let mut total = 0.0_f64;
    if items.iter().all(|i| i.start.is_some()) {
        total = c
            .state
            .get("duration")
            .map(|s| s.parse::<f64>())
            .transpose()?
            .unwrap_or(0.0);
        if !total.is_finite() || total < 0.0 {
            return Err("Thời lượng nguồn không hợp lệ.".into());
        }
        for item in &items {
            let start = item.start.ok_or("Thiếu mốc bắt đầu.")?;
            segments.push(DubSegment {
                path: item.path.clone(),
                start,
            });
            total = total.max(start + item.seconds);
        }
    } else {
        let audio = items.iter().map(|i| i.path.clone()).collect::<Vec<_>>();
        let edges = tokio::task::spawn_blocking(move || {
            audio
                .iter()
                .map(|p| wav::edge_silence(p, -40.0))
                .collect::<AppResult<Vec<_>>>()
        })
        .await??;
        for (n, item) in items.iter().enumerate() {
            segments.push(DubSegment {
                path: item.path.clone(),
                start: total,
            });
            let lines = speech::split_captions(&tags::strip(&item.text)?);
            let chars = lines
                .iter()
                .map(|s| s.encode_utf16().count())
                .sum::<usize>()
                .max(1);
            let (lead, tail) = edges[n];
            let spoken = (item.seconds - lead - tail).max(0.1);
            let mut at = total + if spoken > 0.1 { lead } else { 0.0 };
            for line in lines {
                let next = at + spoken * line.encode_utf16().count() as f64 / chars as f64;
                cues.push(SubtitleEntry {
                    start: subtitles::round_ms(at),
                    end: subtitles::round_ms(next),
                    text: line,
                    translation: String::new(),
                    words: None,
                });
                at = next;
            }
            total += item.seconds;
            if n + 1 < items.len() {
                let target = item.pause_after.unwrap_or(
                    f64::from(if item.ends_paragraph {
                        o.paragraph_gap_ms
                    } else {
                        o.gap_ms
                    }) / 1000.0,
                );
                total += (target - tail - edges[n + 1].0).max(0.0);
            }
        }
    }
    let output = c.work_folder.join("dub.wav");
    dub::assemble(
        paths,
        ffmpeg,
        &segments,
        total,
        &output,
        o.sample_rate,
        Some(c.progress),
        cancel,
    )
    .await?;
    let mut values = std::collections::BTreeMap::from([
        ("dubAudio".into(), output.to_string_lossy().into_owned()),
        ("dubSeconds".into(), total.to_string()),
    ]);
    let mut files = vec![output.to_string_lossy().into_owned()];
    if !cues.is_empty() {
        let file = c.work_folder.join("cues.json");
        subtitles::write_json(&file, &cues)?;
        values.insert("cuesFile".into(), file.to_string_lossy().into_owned());
        values.insert("segmentsFile".into(), file.to_string_lossy().into_owned());
        files.push(file.to_string_lossy().into_owned());
    }
    if o.export {
        let target = PathBuf::from(
            c.state
                .get("outputTarget")
                .ok_or("Thiếu thư mục xuất giọng đọc.")?,
        );
        let name = target
            .file_stem()
            .ok_or("Thiếu tên thành phẩm.")?
            .to_string_lossy();
        let target = crate::youtube_pipeline::available_output(
            &target.with_file_name(format!("{name}_dubbed.wav")),
        )?;
        crate::youtube_pipeline::copy_new(&output, &target, cancel).await?;
        values.insert("exportedDub".into(), target.to_string_lossy().into_owned());
        files.push(target.to_string_lossy().into_owned());
    }
    Ok(StepOutput { values, files })
}
