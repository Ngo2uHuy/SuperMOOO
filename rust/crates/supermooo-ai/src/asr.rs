use crate::worker::{AiWorkerClient, proto};
use serde::{Deserialize, Serialize};
use std::{path::Path, sync::Arc};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::cancellation::Cancellation;

mod service;
pub use service::{AsrProvider, AsrService};

pub type AsrProgress = Arc<dyn Fn(f64, &str) + Send + Sync>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AsrOptions {
    #[serde(alias = "Provider")]
    pub provider: Option<String>,
    pub model: String,
    pub language: String,
    pub word_timestamps: bool,
    pub vad_filter: bool,
    pub prompt: String,
    pub condition_on_previous_text: Option<bool>,
    pub hallucination_silence_threshold: Option<f32>,
}
impl Default for AsrOptions {
    fn default() -> Self {
        Self {
            provider: None,
            model: String::new(),
            language: String::new(),
            word_timestamps: true,
            vad_filter: true,
            prompt: String::new(),
            condition_on_previous_text: None,
            hallucination_silence_threshold: None,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Transcript {
    pub language: String,
    pub duration_seconds: f64,
    pub segments: Vec<TranscriptSegment>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSegment {
    pub index: i32,
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub words: Vec<WordTiming>,
    pub avg_logprob: f64,
    pub no_speech_prob: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WordTiming {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub probability: f64,
}
impl Transcript {
    pub fn srt(&self) -> String {
        let timestamp = |seconds: f64| {
            let ms = (seconds.max(0.0) * 1000.0).round() as u64;
            format!(
                "{:02}:{:02}:{:02},{:03}",
                ms / 3_600_000,
                (ms / 60_000) % 60,
                (ms / 1000) % 60,
                ms % 1000
            )
        };
        self.segments
            .iter()
            .enumerate()
            .map(|(index, segment)| {
                format!(
                    "{}\r\n{} --> {}\r\n{}\r\n\r\n",
                    index + 1,
                    timestamp(segment.start),
                    timestamp(segment.end),
                    segment.text.trim()
                )
            })
            .collect()
    }
}

#[derive(Clone)]
pub struct LocalWhisperAsr {
    worker: AiWorkerClient,
    paths: AppPaths,
}
impl LocalWhisperAsr {
    pub fn new(worker: AiWorkerClient, paths: AppPaths) -> Self {
        Self { worker, paths }
    }
    pub async fn transcribe(
        &self,
        audio: &Path,
        options: &AsrOptions,
        progress: Option<AsrProgress>,
        cancel: &Cancellation,
    ) -> AppResult<Transcript> {
        cancel.check()?;
        if !audio.is_absolute() || !audio.is_file() {
            return Err("AI worker cần đường dẫn WAV tuyệt đối có thật.".into());
        }
        if options
            .hallucination_silence_threshold
            .is_some_and(|value| !value.is_finite() || value <= 0.0)
        {
            return Err("Ngưỡng khoảng lặng phải là số dương hữu hạn.".into());
        }
        let request = proto::TranscribeRequest {
            audio_path: audio
                .to_str()
                .ok_or("Đường dẫn WAV không phải UTF-8.")?
                .into(),
            model: if options.model.trim().is_empty() {
                "turbo".into()
            } else {
                options.model.trim().into()
            },
            language: options.language.trim().into(),
            task: "transcribe".into(),
            word_timestamps: options.word_timestamps,
            vad_filter: options.vad_filter,
            initial_prompt: options.prompt.clone(),
            models_dir: self
                .paths
                .models
                .to_str()
                .ok_or("Đường dẫn Models không phải UTF-8.")?
                .into(),
            condition_on_previous_text: options.condition_on_previous_text,
            hallucination_silence_threshold: options.hallucination_silence_threshold,
            ..Default::default()
        };
        let mut completed = None;
        let mut segments = Vec::new();
        self.worker
            .transcribe_events(request, cancel, |event| {
                if completed.is_some() {
                    return Err("AI worker gửi dữ liệu sau khi báo hoàn tất nhận diện.".into());
                }
                match event.event {
                    Some(proto::transcribe_event::Event::Progress(value)) => {
                        if !value.fraction.is_finite() {
                            return Err("AI worker trả tiến độ nhận diện không hợp lệ.".into());
                        }
                        if let Some(progress) = &progress {
                            progress(value.fraction, &value.message);
                        }
                    }
                    Some(proto::transcribe_event::Event::Segment(segment)) => {
                        if !valid_range(segment.start, segment.end)
                            || !segment.avg_logprob.is_finite()
                            || !segment.no_speech_prob.is_finite()
                            || segment.words.iter().any(|word| {
                                !valid_range(word.start, word.end) || !word.probability.is_finite()
                            })
                        {
                            return Err(
                                "AI worker trả mốc hoặc độ tin cậy nhận diện không hợp lệ.".into(),
                            );
                        }
                        segments.push(TranscriptSegment {
                            index: segment.index,
                            start: segment.start,
                            end: segment.end,
                            text: segment.text,
                            words: segment
                                .words
                                .into_iter()
                                .map(|word| WordTiming {
                                    start: word.start,
                                    end: word.end,
                                    text: word.text,
                                    probability: word.probability,
                                })
                                .collect(),
                            avg_logprob: segment.avg_logprob,
                            no_speech_prob: segment.no_speech_prob,
                        });
                    }
                    Some(proto::transcribe_event::Event::Completed(value)) => {
                        completed = Some(value)
                    }
                    None => return Err("AI worker trả sự kiện nhận diện trống.".into()),
                }
                Ok(())
            })
            .await?;
        let completed = completed.ok_or("AI worker kết thúc nhận diện mà không báo hoàn tất.")?;
        if !completed.duration.is_finite() || completed.duration < 0.0 {
            return Err("AI worker trả thời lượng nhận diện không hợp lệ.".into());
        }
        if completed.segment_count < 0 || completed.segment_count as usize != segments.len() {
            return Err("AI worker báo số câu nhận diện không khớp.".into());
        }
        if completed.duration > 0.0 {
            // Cắt câu Whisper bịa vượt đuôi audio, giống AsrService.ClampToDuration của bản C#.
            segments.retain_mut(|segment| {
                segment.end = segment.end.min(completed.duration);
                segment.words.retain_mut(|word| {
                    word.end = word.end.min(completed.duration);
                    word.start < completed.duration && word.end > word.start
                });
                segment.start < completed.duration && segment.end > segment.start
            });
        }
        Ok(Transcript {
            language: completed.language,
            duration_seconds: completed.duration,
            segments,
        })
    }
}

fn valid_range(start: f64, end: f64) -> bool {
    start.is_finite() && end.is_finite() && start >= 0.0 && end >= start
}
