use super::{Backend, DubbingRequest, Events};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_ai::worker::proto::{
    InpaintSubtitlesRequest, LocateSubtitlesRequest, PercentRect, TextTimelineRequest,
    inpaint_event, text_timeline_event,
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
};
use supermooo_infrastructure::{cancellation::Cancellation, tools::ToolKind};
use supermooo_media::{ffmpeg::Progress, overlay::PercentBox, probe::MediaInfo};
use supermooo_workflows::dubbing::BurnedText;

pub(super) const LOCATE: &str = "rust.dubbing.locate";

#[derive(Deserialize, Serialize)]
pub(super) struct LocateRequest {
    pub source: PathBuf,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TextBand {
    pub area: Option<PercentBox>,
    pub confidence: f64,
    pub frames_with_text: i32,
    pub frames_sampled: i32,
}

impl Backend {
    fn text_detector(&self) -> AppResult<String> {
        let path = self.paths.models.join("vision/text_det.onnx");
        if !path.is_file() {
            return Err("Thiếu model phát hiện chữ (text_det.onnx) trong Models/vision.".into());
        }
        Ok(path.to_string_lossy().into_owned())
    }

    pub(crate) fn submit_locate_subtitles(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        source: PathBuf,
        events: Events,
    ) -> AppResult<String> {
        if !source.is_file() {
            return Err("Chọn video nguồn trên máy để tìm vùng phụ đề.".into());
        }
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: LOCATE.into(),
                title: "Tìm vùng phụ đề gốc".into(),
                payload: serde_json::to_value(LocateRequest { source })?,
                lane: JobLane::AiWorker,
                priority: priority::INTERACTIVE,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S01".into()),
            },
            false,
            events,
        )
    }

    pub(super) async fn locate_burned_subtitles(
        &self,
        request: LocateRequest,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let source = request.source;
        let detector = self.text_detector()?;
        let info = self.probe.probe(&source, cancel).await?;
        if info.video.is_none()
            || !info.duration_seconds.is_finite()
            || info.duration_seconds <= 0.0
        {
            return Err("Nguồn không có video với thời lượng hợp lệ.".into());
        }
        let (width, height) = info.display_size();
        progress(0.0, "Đang lấy mẫu khung và dò chữ…");
        let result = self
            .ai
            .locate_subtitles(
                LocateSubtitlesRequest {
                    video_path: std::path::absolute(&source)?.to_string_lossy().into(),
                    ffmpeg_path: self
                        .tools
                        .resolve(ToolKind::Ffmpeg)?
                        .to_string_lossy()
                        .into(),
                    det_model_path: detector,
                    width,
                    height,
                    duration: info.duration_seconds,
                    sample_count: 48,
                },
                cancel,
            )
            .await?;
        let area = if result.found {
            let rect = result.r#box.ok_or("AI worker không trả vùng phụ đề.")?;
            Some(PercentBox {
                x: rect.x,
                y: rect.y,
                w: rect.w.min(100.0 - rect.x),
                h: rect.h.min(100.0 - rect.y),
            })
        } else {
            None
        };
        Ok(serde_json::to_value(TextBand {
            area,
            confidence: result.confidence,
            frames_with_text: result.frames_with_text,
            frames_sampled: result.frames_sampled,
        })?)
    }

    pub(super) async fn prepare_burned_text(
        &self,
        request: &DubbingRequest,
        info: &MediaInfo,
        work: &Path,
        progress: Option<&Progress>,
        cancel: &Cancellation,
    ) -> AppResult<BurnedText> {
        let video = info.video.as_ref().ok_or("Nguồn không có luồng video.")?;
        let detector = self.text_detector()?;
        let inpaint = self.paths.models.join("vision/migan.onnx");
        if request.inpaint_subtitles && !inpaint.is_file() {
            return Err("Thiếu model xoá phụ đề MI-GAN (migan.onnx) trong Models/vision.".into());
        }
        let ffmpeg = self
            .tools
            .resolve(ToolKind::Ffmpeg)?
            .to_string_lossy()
            .into_owned();
        let source = std::path::absolute(&request.source_path)?
            .to_string_lossy()
            .into_owned();
        let (width, height) = info.display_size();
        let duration = info.duration_seconds;
        let area = request
            .subtitle_blur
            .as_ref()
            .ok_or("Thiếu vùng phụ đề gốc.")?
            .area;
        let rect = PercentRect {
            x: area.x,
            y: area.y,
            w: area.w,
            h: area.h,
        };
        let _media = self.resources.acquire_media(cancel).await?;
        let scan_share = if request.inpaint_subtitles { 0.05 } else { 1.0 };
        let mut timeline = None;
        self.ai
            .text_timeline_events(
                TextTimelineRequest {
                    video_path: source.clone(),
                    ffmpeg_path: ffmpeg.clone(),
                    det_model_path: detector.clone(),
                    width,
                    height,
                    duration,
                    r#box: Some(rect),
                    step: 0.25,
                },
                cancel,
                |event| {
                    match event.event {
                        Some(text_timeline_event::Event::Progress(p)) => {
                            if let Some(report) = progress {
                                report(p.fraction * scan_share, &p.message);
                            }
                        }
                        Some(text_timeline_event::Event::Result(result)) => {
                            timeline = Some(result.segments)
                        }
                        None => {}
                    }
                    Ok(())
                },
            )
            .await?;
        let spans = timeline.ok_or("AI worker không trả kết quả dò lúc có chữ.")?;
        if spans.iter().any(|span| {
            !span.start.is_finite()
                || !span.end.is_finite()
                || span.start < 0.0
                || span.end <= span.start
                || span.end > duration + 0.001
        }) {
            return Err("AI worker trả mốc chữ ngoài thời lượng video.".into());
        }
        if !request.inpaint_subtitles || spans.is_empty() {
            return Ok(BurnedText::Timeline(
                spans.into_iter().map(|s| (s.start, s.end)).collect(),
            ));
        }

        let file = std::path::absolute(work.join("inpaint_patch.mp4"))?;
        let mut patch = None;
        self.ai
            .inpaint_subtitles_events(
                InpaintSubtitlesRequest {
                    video_path: source,
                    ffmpeg_path: ffmpeg,
                    det_model_path: detector,
                    inpaint_model_path: inpaint.to_string_lossy().into(),
                    width,
                    height,
                    duration,
                    fps: if video.fps > 0.0 { video.fps } else { 30.0 },
                    r#box: Some(rect),
                    segments: spans,
                    output_path: file.to_string_lossy().into(),
                    keyframe_every: if request.inpaint_fast { 3 } else { 1 },
                },
                cancel,
                |event| {
                    match event.event {
                        Some(inpaint_event::Event::Progress(p)) => {
                            if let Some(report) = progress {
                                report(scan_share + p.fraction * (1.0 - scan_share), &p.message);
                            }
                        }
                        Some(inpaint_event::Event::Completed(result)) => patch = Some(result),
                        None => {}
                    }
                    Ok(())
                },
            )
            .await?;
        let patch = patch.ok_or("AI worker không trả kết quả xoá phụ đề.")?;
        if patch.x < 0
            || patch.y < 0
            || patch.width <= 0
            || patch.height <= 0
            || patch.x.saturating_add(patch.width) > width
            || patch.y.saturating_add(patch.height) > height
            || !file.is_file()
        {
            return Err("AI worker trả patch xoá phụ đề không hợp lệ.".into());
        }
        Ok(BurnedText::Patch {
            file,
            x: patch.x,
            y: patch.y,
        })
    }
}
