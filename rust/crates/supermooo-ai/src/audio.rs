use crate::worker::{AiWorkerClient, proto};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    tools::{ToolKind, ToolLocator},
};
use supermooo_media::{
    audio::WavPreparer,
    ffmpeg::{FfmpegRunner, Progress},
    probe::MediaProbe,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SpeechRegion {
    pub start: f64,
    pub end: f64,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SpeechDetectionOptions {
    pub threshold: f64,
    pub min_speech_ms: i32,
    pub min_silence_ms: i32,
    pub speech_pad_ms: i32,
}
impl SpeechDetectionOptions {
    pub fn validate(&self) -> AppResult<()> {
        if !self.threshold.is_finite()
            || !(0.0..=0.95).contains(&self.threshold)
            || self.min_speech_ms < 0
            || self.min_silence_ms < 0
            || self.speech_pad_ms < 0
        {
            return Err("Ngưỡng VAD cần từ 0 đến 0,95; thời gian VAD không được âm.".into());
        }
        Ok(())
    }
}
pub struct SpeechDetection {
    pub regions: Vec<SpeechRegion>,
    pub duration_seconds: f64,
}
pub struct AudioCleanup {
    worker: AiWorkerClient,
    wav: WavPreparer,
    paths: AppPaths,
    probe: Arc<MediaProbe>,
    tools: ToolLocator,
    threads: i32,
    separation_gate: tokio::sync::Mutex<()>,
}
impl AudioCleanup {
    pub fn new(
        worker: AiWorkerClient,
        paths: AppPaths,
        probe: Arc<MediaProbe>,
        ffmpeg: Arc<FfmpegRunner>,
        tools: ToolLocator,
        threads: i32,
    ) -> Arc<Self> {
        Arc::new(Self {
            worker,
            wav: WavPreparer::new(paths.clone(), probe.clone(), ffmpeg),
            paths,
            probe,
            tools,
            threads: threads.max(1),
            separation_gate: tokio::sync::Mutex::new(()),
        })
    }
    pub fn separation_models(&self, quality: &str) -> Vec<PathBuf> {
        let Ok(python) = self.tools.resolve(ToolKind::Python) else {
            return Vec::new();
        };
        let mut models = Vec::new();
        let roformer = self
            .paths
            .models
            .join("separation/mel_band_roformer_kim_vocals.ckpt");
        let python_root = python.parent().and_then(|parent| {
            if parent
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("Scripts"))
            {
                parent.parent()
            } else {
                Some(parent)
            }
        });
        if quality == "roformer"
            && roformer.is_file()
            && python_root
                .is_some_and(|root| root.join("Lib/site-packages/torch/__init__.py").is_file())
        {
            models.push(roformer);
        }
        let mdx = self.paths.models.join("separation/UVR-MDX-NET-Voc_FT.onnx");
        if mdx.is_file() {
            models.push(mdx);
        }
        models
    }
    pub async fn separate_vocals(
        &self,
        input: &Path,
        output: &Path,
        model: &Path,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let _guard = tokio::select! {biased;_=cancel.cancelled()=>{cancel.check()?;unreachable!()},guard=self.separation_gate.lock()=>guard};
        let duration = self.probe.probe(input, cancel).await?.duration_seconds;
        let output = std::path::absolute(output)?;
        if output.is_file()
            && self
                .validate_background(&output, duration, cancel)
                .await
                .is_ok()
        {
            return Ok(());
        }
        tokio::fs::create_dir_all(output.parent().ok_or("Thiếu thư mục nền đã tách giọng.")?)
            .await?;
        let mut completed = false;
        self.worker
            .separate_vocals_events(
                proto::SeparateVocalsRequest {
                    input_path: std::path::absolute(input)?.to_string_lossy().into_owned(),
                    output_path: output.to_string_lossy().into_owned(),
                    model_path: model.to_string_lossy().into_owned(),
                    threads: self.threads,
                },
                cancel,
                |event| {
                    if completed {
                        return Err("Worker gửi dữ liệu sau khi tách giọng hoàn tất.".into());
                    }
                    match event.event {
                        Some(proto::task_event::Event::Progress(value)) => {
                            if !value.fraction.is_finite() || !(0.0..=1.0).contains(&value.fraction)
                            {
                                return Err("Tiến độ tách giọng không hợp lệ.".into());
                            }
                            if let Some(progress) = &progress {
                                progress(value.fraction, &value.message);
                            }
                        }
                        Some(proto::task_event::Event::Completed(value)) => {
                            if !value.duration.is_finite()
                                || (value.duration - duration).abs() > 0.1
                                || !output
                                    .to_string_lossy()
                                    .eq_ignore_ascii_case(&value.output_path)
                            {
                                return Err("Kết quả tách giọng không hợp lệ.".into());
                            }
                            completed = true;
                        }
                        None => return Err("Worker trả sự kiện tách giọng rỗng.".into()),
                    }
                    Ok(())
                },
            )
            .await?;
        if !completed {
            return Err("Worker chưa báo tách giọng hoàn tất.".into());
        }
        self.validate_background(&output, duration, cancel).await
    }
    pub async fn validate_background(
        &self,
        path: &Path,
        duration: f64,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let info = self.probe.probe(path, cancel).await?;
        if (info.duration_seconds - duration).abs() > 0.1
            || !info.audio.is_some_and(|audio| {
                audio.codec == "pcm_s16le" && audio.sample_rate == 44100 && audio.channels == 2
            })
        {
            return Err("Track nền cần WAV PCM16 44.1 kHz stereo, khớp thời lượng nguồn.".into());
        }
        Ok(())
    }
    pub fn missing_separation_runtime(
        error: &(dyn std::error::Error + Send + Sync + 'static),
    ) -> bool {
        error
            .downcast_ref::<tonic::Status>()
            .is_some_and(|status| status.code() == tonic::Code::FailedPrecondition)
    }
    pub async fn detect_speech(
        &self,
        input: &Path,
        options: &SpeechDetectionOptions,
        cancel: &Cancellation,
    ) -> AppResult<SpeechDetection> {
        options.validate()?;
        let prepared = self.wav.prepare(input, 16000, cancel).await?;
        let response = self
            .worker
            .detect_speech(
                proto::DetectSpeechRequest {
                    audio_path: prepared.path.to_string_lossy().into_owned(),
                    threshold: options.threshold,
                    min_speech_ms: options.min_speech_ms,
                    min_silence_ms: options.min_silence_ms,
                    speech_pad_ms: options.speech_pad_ms,
                },
                cancel,
            )
            .await?;
        if !response.duration.is_finite()
            || response.duration <= 0.0
            || (response.duration - prepared.duration_seconds).abs() > 0.1
        {
            return Err("AI worker trả thời lượng VAD không hợp lệ.".into());
        }
        let mut end = 0.0;
        let mut regions = Vec::with_capacity(response.regions.len());
        for region in response.regions {
            if !region.start.is_finite()
                || !region.end.is_finite()
                || region.start < 0.0
                || region.end <= region.start
                || region.start < end - 0.001
                || region.end > response.duration + 0.05
            {
                return Err("AI worker trả vùng lời nói không hợp lệ.".into());
            }
            end = region.end;
            regions.push(SpeechRegion {
                start: region.start,
                end: region.end,
            });
        }
        Ok(SpeechDetection {
            regions,
            duration_seconds: response.duration,
        })
    }
    pub async fn denoise(
        &self,
        input: &Path,
        output: &Path,
        strength: f64,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        if !strength.is_finite() || !(0.0..=1.0).contains(&strength) {
            return Err("Mức khử nhiễu cần từ 0 đến 1.".into());
        }
        let prepared = self.wav.prepare(input, 44100, cancel).await?;
        let output = std::path::absolute(output)?;
        tokio::fs::create_dir_all(output.parent().ok_or("Thiếu thư mục audio khử nhiễu.")?).await?;
        let mut completed = false;
        self.worker
            .denoise_events(
                proto::DenoiseRequest {
                    input_path: prepared.path.to_string_lossy().into_owned(),
                    output_path: output.to_string_lossy().into_owned(),
                    model_path: self
                        .paths
                        .models
                        .join("denoise/denoiser.onnx")
                        .to_string_lossy()
                        .into_owned(),
                    strength,
                },
                cancel,
                |event| {
                    if completed {
                        return Err("AI worker gửi dữ liệu sau khi hoàn tất khử nhiễu.".into());
                    }
                    match event.event {
                        Some(proto::task_event::Event::Progress(value)) => {
                            if !value.fraction.is_finite() || !(0.0..=1.0).contains(&value.fraction)
                            {
                                return Err("Tiến độ khử nhiễu không hợp lệ.".into());
                            }
                            if let Some(progress) = &progress {
                                progress(value.fraction, &value.message);
                            }
                        }
                        Some(proto::task_event::Event::Completed(value)) => {
                            if !value.duration.is_finite()
                                || value.duration <= 0.0
                                || !output
                                    .to_string_lossy()
                                    .eq_ignore_ascii_case(&value.output_path)
                            {
                                return Err("AI worker trả kết quả khử nhiễu không hợp lệ.".into());
                            }
                            completed = true;
                        }
                        None => return Err("AI worker trả sự kiện khử nhiễu rỗng.".into()),
                    }
                    Ok(())
                },
            )
            .await?;
        if !completed {
            return Err("AI worker chưa báo hoàn tất khử nhiễu.".into());
        }
        let path = output.clone();
        tokio::task::spawn_blocking(move || crate::tts::wav::describe_file(&path)).await??;
        Ok(())
    }
}
