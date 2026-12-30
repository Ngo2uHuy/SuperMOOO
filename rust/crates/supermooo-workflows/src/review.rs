use crate::{
    storyboard::{ReviewScene, StoryboardOptions},
    subtitles, tts_studio,
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_ai::{
    asr::AsrOptions,
    tts::{native::TtsRequest, service::TtsService, wav},
};
use supermooo_core::{AppResult, languages};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    export::ExportSettings,
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    project::ExportMode,
    tools::tempo_chain,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReviewOptions {
    #[serde(alias = "Mode")]
    pub mode: String,
    #[serde(alias = "TargetSeconds")]
    pub target_seconds: f64,
    #[serde(alias = "Ai")]
    pub ai: bool,
    #[serde(alias = "Style")]
    pub style: String,
    #[serde(alias = "SourceLanguage")]
    pub source_language: String,
    #[serde(alias = "Language")]
    pub language: String,
    #[serde(alias = "ProviderId")]
    pub provider_id: Option<String>,
    #[serde(alias = "Model")]
    pub model: Option<String>,
    #[serde(alias = "Lessons")]
    pub lessons: Option<String>,
    #[serde(alias = "Translate")]
    pub translate: bool,
    #[serde(alias = "Narration")]
    pub narration: bool,
    #[serde(alias = "VoiceId")]
    pub voice_id: String,
    #[serde(alias = "DialogVoiceId")]
    pub dialog_voice_id: Option<String>,
    #[serde(alias = "Speed")]
    pub speed: f64,
    #[serde(alias = "Aspect")]
    pub aspect: String,
    #[serde(alias = "Fit")]
    pub fit: String,
    #[serde(alias = "Height")]
    pub height: i32,
    #[serde(alias = "Export")]
    pub export: Option<ExportSettings>,
    #[serde(alias = "Fade")]
    pub fade: f64,
    #[serde(alias = "Captions")]
    pub captions: bool,
    #[serde(alias = "CaptionColor")]
    pub caption_color: String,
    #[serde(alias = "CardCaptions")]
    pub card_captions: bool,
    #[serde(alias = "Volume")]
    pub volume: f64,
    #[serde(alias = "MusicPath")]
    pub music_path: Option<PathBuf>,
    #[serde(alias = "MusicVolume")]
    pub music_volume: f64,
    #[serde(alias = "ExportMode")]
    pub export_mode: ExportMode,
    #[serde(alias = "Thumbnail")]
    pub thumbnail: bool,
    #[serde(alias = "SegmentSeconds")]
    pub segment_seconds: f64,
    #[serde(alias = "SrtPath")]
    pub srt_path: Option<PathBuf>,
    #[serde(alias = "OutputFolder")]
    pub output_folder: Option<PathBuf>,
    #[serde(alias = "Delivery")]
    pub delivery: Option<serde_json::Value>,
    pub asr_provider: Option<String>,
    pub asr_model: String,
    pub translation_backend: Option<String>,
    pub fps: i32,
}
impl Default for ReviewOptions {
    fn default() -> Self {
        Self {
            mode: "review".into(),
            target_seconds: 60.0,
            ai: true,
            style: "Kịch tính".into(),
            source_language: "auto".into(),
            language: "vi".into(),
            provider_id: None,
            model: None,
            lessons: None,
            translate: false,
            narration: true,
            voice_id: "cpp_vieneu_ngoc_huyen".into(),
            dialog_voice_id: None,
            speed: 1.0,
            aspect: "Original".into(),
            fit: "Contain".into(),
            height: 720,
            export: None,
            fade: 0.25,
            captions: true,
            caption_color: "#FFCC00".into(),
            card_captions: true,
            volume: 1.0,
            music_path: None,
            music_volume: 0.12,
            export_mode: ExportMode::Montage,
            thumbnail: false,
            segment_seconds: 0.0,
            srt_path: None,
            output_folder: None,
            delivery: None,
            asr_provider: None,
            asr_model: String::new(),
            translation_backend: None,
            fps: 30,
        }
    }
}
impl ReviewOptions {
    pub fn asr_options(&self) -> AsrOptions {
        AsrOptions {
            provider: self.asr_provider.clone(),
            model: self.asr_model.clone(),
            language: self.source_language.clone(),
            word_timestamps: false,
            ..Default::default()
        }
    }

    pub fn storyboard(&self) -> StoryboardOptions {
        StoryboardOptions {
            mode: self.mode.clone(),
            target_seconds: self.target_seconds,
            ai: self.ai,
            style: self.style.clone(),
            language: self.language.clone(),
            provider_id: self.provider_id.clone(),
            model: self.model.clone(),
            lessons: self.lessons.clone(),
        }
    }
    pub fn validate(&self) -> AppResult<()> {
        if !["summary", "review", "highlights"].contains(&self.mode.as_str())
            || !self.target_seconds.is_finite()
            || !(5.0..=1800.0).contains(&self.target_seconds)
        {
            return Err("Chọn kiểu dựng và thời lượng từ 5 đến 1.800 giây.".into());
        }
        if !self.speed.is_finite()
            || !(0.5..=2.0).contains(&self.speed)
            || !(144..=2160).contains(&self.height)
            || !(15..=60).contains(&self.fps)
            || !self.fade.is_finite()
            || !(0.0..=2.0).contains(&self.fade)
            || !self.volume.is_finite()
            || !(0.0..=4.0).contains(&self.volume)
            || !self.music_volume.is_finite()
            || !(0.0..=1.0).contains(&self.music_volume)
        {
            return Err(
                "Tốc độ 0,5–2; độ cao 144–2160; fade 0–2; âm lượng nguồn 0–4, nhạc 0–1.".into(),
            );
        }
        if !self.segment_seconds.is_finite()
            || (self.segment_seconds != 0.0 && !(5.0..=600.0).contains(&self.segment_seconds))
        {
            return Err("Chia đều nguồn: tắt hoặc chọn độ dài 5–600 giây.".into());
        }
        if self
            .caption_color
            .strip_prefix('#')
            .is_none_or(|s| s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("Màu phụ đề phải có dạng #RRGGBB.".into());
        }
        languages::locale_code(&self.source_language)?;
        languages::locale_code(&self.language)?;
        if self.narration && self.voice_id.trim().is_empty() {
            return Err("Chưa chọn giọng lời bình.".into());
        }
        Ok(())
    }
    pub fn validate_inputs(&self) -> AppResult<()> {
        self.validate()?;
        for path in [self.music_path.as_ref(), self.srt_path.as_ref()]
            .into_iter()
            .flatten()
        {
            if !path.is_file() {
                return Err(format!("Không tìm thấy file {}.", path.display()).into());
            }
        }
        Ok(())
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReviewRequest {
    #[serde(alias = "sourcePath", alias = "Movie")]
    pub source: String,
    #[serde(alias = "Name")]
    pub name: String,
    #[serde(alias = "Scenes")]
    pub scenes: Option<Vec<ReviewScene>>,
    #[serde(alias = "Options")]
    pub options: ReviewOptions,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewResult {
    pub path: PathBuf,
    pub files: Vec<PathBuf>,
    pub duration_seconds: f64,
    pub scenes: Vec<ReviewScene>,
    pub qa_reports: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub publication_ids: Vec<String>,
    pub warnings: Vec<String>,
    pub source_path: PathBuf,
    pub source_url: Option<String>,
}
pub fn validate_scenes(scenes: &[ReviewScene], seconds: f64) -> AppResult<()> {
    if scenes.is_empty() || scenes.len() > 200 {
        return Err("Cần từ 1 đến 200 cảnh.".into());
    }
    for (i, s) in scenes.iter().enumerate() {
        if !s.start.is_finite()
            || !s.end.is_finite()
            || s.start < 0.0
            || s.end - s.start < 0.08
            || s.end > seconds + 0.02
        {
            return Err(format!(
                "Cảnh {}: mốc cắt không hợp lệ hoặc vượt thời lượng nguồn.",
                i + 1
            )
            .into());
        }
    }
    Ok(())
}
pub async fn narrate(
    tts: &TtsService,
    ffmpeg: &Arc<FfmpegRunner>,
    scenes: &[ReviewScene],
    o: &ReviewOptions,
    folder: &Path,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<Vec<Option<PathBuf>>> {
    validate_scenes(scenes, f64::MAX)?;
    if o.voice_id.trim().is_empty() || !o.speed.is_finite() || !(0.5..=2.0).contains(&o.speed) {
        return Err("Chọn giọng lời bình và tốc độ 0,5–2.".into());
    }
    let language = Some(o.language.clone()).filter(|s| s != "auto" && !s.is_empty());
    let mut routes = Vec::new();
    for (voice, needed) in [
        (
            &o.voice_id,
            scenes.iter().any(|s| !s.narration.trim().is_empty()),
        ),
        (
            o.dialog_voice_id
                .as_ref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&o.voice_id),
            scenes.iter().any(|s| !s.dialog.trim().is_empty()),
        ),
    ] {
        routes.push(if needed {
            Some(tts.route(voice, language.as_deref(), cancel).await?)
        } else {
            None
        });
    }
    let directory = folder.join("narration");
    tokio::fs::create_dir_all(&directory).await?;
    let mut files = Vec::new();
    for (i, scene) in scenes.iter().enumerate() {
        cancel.check()?;
        let mut parts = Vec::new();
        for (role, text, voice) in [
            (0, &scene.narration, &o.voice_id),
            (
                1,
                &scene.dialog,
                o.dialog_voice_id
                    .as_ref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&o.voice_id),
            ),
        ] {
            if text.trim().is_empty() {
                continue;
            }
            let route = routes[role]
                .as_ref()
                .ok_or("Chưa khoá giọng lời bình cho tác vụ.")?;
            let rate = tts.supports_rate(&route.1);
            let request = TtsRequest {
                text: text.clone(),
                voice_id: voice.clone(),
                output_path: directory.join(format!(
                    "scene_{:03}_{}.wav",
                    i + 1,
                    if role == 0 { "n" } else { "d" }
                )),
                language: language.clone(),
                rate: if rate { o.speed } else { 1.0 },
                pitch_semitones: 0.0,
            };
            let mut audio =
                tts_studio::synthesize_with_policy(tts, &request, route, 0, 500, cancel).await?;
            if !rate {
                audio = tts_studio::apply_speed(ffmpeg, audio, o.speed, cancel).await?;
            }
            parts.push(audio.path);
        }
        if parts.is_empty() {
            files.push(None);
        } else {
            let input = parts.clone();
            let spoken = tokio::task::spawn_blocking(move || -> AppResult<f64> {
                input
                    .iter()
                    .map(|p| wav::describe_file(p).map(|v| v.0))
                    .sum()
            })
            .await??;
            let length = scene.end - scene.start;
            if spoken <= 0.0 || spoken > length * 1.8 {
                return Err(format!("Lời bình cảnh {} quá dài ({spoken:.1}s cho cảnh {length:.1}s); rút ngắn lời bình hoặc tăng thời lượng cảnh.",i+1).into());
            }
            let mut args = Vec::new();
            for path in &parts {
                args.extend(["-i".into(), path.as_os_str().to_owned()]);
            }
            let mut graph = parts
                .iter()
                .enumerate()
                .map(|(k, _)| {
                    format!("[{k}:a]aformat=sample_rates=24000:channel_layouts=mono[a{k}];")
                })
                .collect::<String>();
            graph.push_str(
                &(0..parts.len())
                    .map(|k| format!("[a{k}]"))
                    .collect::<String>(),
            );
            graph.push_str(&format!(
                "concat=n={}:v=0:a=1[joined];[joined]{}[out]",
                parts.len(),
                if spoken > length {
                    tempo_chain(spoken / length)?
                } else {
                    "anull".into()
                }
            ));
            args.extend([
                "-filter_complex".into(),
                graph.into(),
                "-map".into(),
                "[out]".into(),
                "-c:a".into(),
                "pcm_s16le".into(),
            ]);
            let output = directory.join(format!("scene_{:03}.wav", i + 1));
            ffmpeg
                .run(
                    FfmpegJob::new(
                        args,
                        Some(output.clone()),
                        Some(spoken.min(length)),
                        "Lời bình cảnh",
                    ),
                    None,
                    cancel,
                )
                .await?;
            files.push(Some(output));
        }
        if let Some(progress) = &progress {
            progress(
                (i + 1) as f64 / scenes.len() as f64,
                &format!("cảnh {}/{}", i + 1, scenes.len()),
            );
        }
    }
    let file = folder.join("narration.json");
    subtitles::atomic_write(&file, &serde_json::to_vec(&files)?)?;
    Ok(files)
}
