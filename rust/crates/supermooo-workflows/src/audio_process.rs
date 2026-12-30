use super::tts_studio::scaled;
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc};
use supermooo_ai::audio::{AudioCleanup, SpeechDetectionOptions, SpeechRegion};
use supermooo_core::{AppResult, paths::AppPaths, platform};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    overlay::TemporaryDirectory,
    probe::MediaProbe,
    tools::format_number,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioProcessRequest {
    pub source_path: PathBuf,
    pub output_path: PathBuf,
    pub denoise: bool,
    pub denoise_mode: String,
    pub trim_silence: bool,
    pub detect_speech: bool,
    pub format: String,
    pub strength: f64,
    pub pad_ms: u32,
    pub vad: SpeechDetectionOptions,
}
impl Default for AudioProcessRequest {
    fn default() -> Self {
        Self {
            source_path: PathBuf::new(),
            output_path: PathBuf::new(),
            denoise: false,
            denoise_mode: "Ai".into(),
            trim_silence: false,
            detect_speech: false,
            format: "wav".into(),
            strength: 0.8,
            pad_ms: 0,
            vad: SpeechDetectionOptions::default(),
        }
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioProcessResult {
    pub path: PathBuf,
    pub preview_path: Option<PathBuf>,
    pub duration_seconds: f64,
    pub size_bytes: u64,
    pub message: String,
    pub processed_audio_path: Option<PathBuf>,
    pub speech_regions_path: Option<PathBuf>,
    pub speech_regions: Vec<SpeechRegion>,
    pub speech_seconds: f64,
    pub regions_duration_seconds: Option<f64>,
}
pub async fn execute(
    paths: &AppPaths,
    cleanup: &AudioCleanup,
    ffmpeg: &Arc<FfmpegRunner>,
    probe: &Arc<MediaProbe>,
    request: &AudioProcessRequest,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<AudioProcessResult> {
    validate(request)?;
    let info = probe.probe(&request.source_path, cancel).await?;
    let duration = info.duration_seconds;
    if info.audio.is_none() {
        return Err("File nguồn không có âm thanh.".into());
    }
    if !duration.is_finite() || duration <= 0.0 {
        return Err("Không xác định được thời lượng audio.".into());
    }
    let output = std::path::absolute(&request.output_path)?;
    let export_audio = request.denoise || request.trim_silence;
    let work = TemporaryDirectory::new(paths, "aivs-audio")?;
    let mut audio = work.path().join("audio.wav");
    ffmpeg
        .run(
            FfmpegJob::new(
                vec![
                    "-i".into(),
                    request.source_path.as_os_str().to_owned(),
                    "-vn".into(),
                    "-map".into(),
                    "0:a:0".into(),
                    "-ar".into(),
                    "44100".into(),
                    "-c:a".into(),
                    "pcm_s16le".into(),
                ],
                Some(audio.clone()),
                Some(duration),
                "Tách âm thanh",
            ),
            scaled(&progress, 0.0, 0.1),
            cancel,
        )
        .await?;
    if request.denoise {
        let denoised = work.path().join("denoised.wav");
        if request.denoise_mode.eq_ignore_ascii_case("ai") {
            cleanup
                .denoise(
                    &audio,
                    &denoised,
                    request.strength,
                    scaled(&progress, 0.1, 0.4),
                    cancel,
                )
                .await?;
        } else {
            ffmpeg
                .run(
                    FfmpegJob::new(
                        vec![
                            "-i".into(),
                            audio.as_os_str().to_owned(),
                            "-af".into(),
                            "afftdn=nf=-25".into(),
                            "-c:a".into(),
                            "pcm_s16le".into(),
                        ],
                        Some(denoised.clone()),
                        Some(duration),
                        "Khử nhiễu nhanh",
                    ),
                    scaled(&progress, 0.1, 0.4),
                    cancel,
                )
                .await?;
        }
        audio = denoised;
    }
    let detection = if request.detect_speech || request.trim_silence {
        if let Some(progress) = &progress {
            progress(0.5, "Phát hiện vùng lời nói bằng Silero VAD…");
        }
        Some(cleanup.detect_speech(&audio, &request.vad, cancel).await?)
    } else {
        None
    };
    let regions = detection
        .as_ref()
        .map(|detection| detection.regions.clone())
        .unwrap_or_default();
    if request.trim_silence {
        if regions.is_empty() {
            return Err("Không phát hiện lời nói nên không có gì để giữ lại.".into());
        }
        let pad = f64::from(request.pad_ms) / 1000.0;
        let mut graph = format!(
            "[0:a]asplit={}{};",
            regions.len(),
            (0..regions.len())
                .map(|index| format!("[s{index}]"))
                .collect::<String>()
        );
        for (index, region) in regions.iter().enumerate() {
            graph.push_str(&format!(
                "[s{index}]atrim=start={}:end={},asetpts=PTS-STARTPTS[a{index}];",
                format_number((region.start - pad).max(0.0), 3),
                format_number(region.end + pad, 3)
            ));
        }
        graph.push_str(
            &(0..regions.len())
                .map(|index| format!("[a{index}]"))
                .collect::<String>(),
        );
        graph.push_str(&format!("concat=n={}:v=0:a=1[out]", regions.len()));
        let filter = work.path().join("trim.filter");
        tokio::fs::write(&filter, graph).await?;
        let trimmed = work.path().join("trimmed.wav");
        ffmpeg
            .run(
                FfmpegJob::new(
                    vec![
                        "-i".into(),
                        audio.as_os_str().to_owned(),
                        "-/filter_complex".into(),
                        filter.into_os_string(),
                        "-map".into(),
                        "[out]".into(),
                        "-c:a".into(),
                        "pcm_s16le".into(),
                    ],
                    Some(trimmed.clone()),
                    Some(duration),
                    "Cắt khoảng lặng theo lời nói",
                ),
                scaled(&progress, 0.6, 0.2),
                cancel,
            )
            .await?;
        audio = trimmed;
    }
    let duration_seconds = if export_audio {
        let codec: &[&str] = match request.format.as_str() {
            "wav" => &["-c:a", "pcm_s16le"],
            "mp3" => &["-c:a", "libmp3lame", "-b:a", "192k"],
            _ => &["-c:a", "flac"],
        };
        let mut args = vec!["-i".into(), audio.as_os_str().to_owned(), "-vn".into()];
        args.extend(codec.iter().map(|value| (*value).into()));
        ffmpeg
            .run(
                FfmpegJob::new(
                    args,
                    Some(output.clone()),
                    Some(duration),
                    "Xuất audio đã xử lý",
                ),
                scaled(&progress, 0.8, 0.2),
                cancel,
            )
            .await?;
        probe.probe(&output, cancel).await?.duration_seconds
    } else {
        duration
    };
    let speech_regions_path = if let Some(detection) = &detection {
        let file = if export_audio {
            let stem = output.file_stem().unwrap_or_default().to_string_lossy();
            output.with_file_name(format!("{stem}_speech_{}.json", platform::new_id()?))
        } else {
            output.clone()
        };
        let (path, bytes) = (file.clone(), serde_json::to_vec_pretty(&detection.regions)?);
        tokio::task::spawn_blocking(move || super::subtitles::atomic_write(&path, &bytes))
            .await??;
        Some(file)
    } else {
        None
    };
    let size = tokio::fs::metadata(&output).await?.len();
    let speech_seconds = regions.iter().map(|region| region.end - region.start).sum();
    let preview_path = if export_audio {
        super::tts_studio::preview_wav(paths, &audio, &output, &request.format).await
    } else {
        None
    };
    Ok(AudioProcessResult {
        path: output.clone(),
        preview_path,
        duration_seconds,
        size_bytes: size,
        processed_audio_path: export_audio.then_some(output),
        speech_regions_path,
        speech_regions: regions,
        speech_seconds,
        regions_duration_seconds: detection.map(|detection| detection.duration_seconds),
        message: if export_audio {
            "Đã xử lý và xuất audio.".into()
        } else {
            "Đã xuất mốc lời nói.".into()
        },
    })
}
fn validate(request: &AudioProcessRequest) -> AppResult<()> {
    if !request.source_path.is_file() {
        return Err("Không tìm thấy file audio nguồn.".into());
    }
    if !request.denoise && !request.trim_silence && !request.detect_speech {
        return Err("Chọn ít nhất một thao tác xử lý audio.".into());
    }
    if request.output_path.as_os_str().is_empty() {
        return Err("Chọn đường dẫn xuất audio hoặc mốc lời nói.".into());
    }
    if !request.strength.is_finite()
        || !(0.0..=1.0).contains(&request.strength)
        || request.pad_ms > 2000
    {
        return Err("Mức khử nhiễu cần từ 0 đến 1, đệm lời nói từ 0 đến 2000 ms.".into());
    }
    if request.denoise
        && !request.denoise_mode.eq_ignore_ascii_case("Fast")
        && !request.denoise_mode.eq_ignore_ascii_case("Ai")
    {
        return Err("Chọn khử nhiễu Nhanh hoặc AI.".into());
    }
    let audio = request.denoise || request.trim_silence;
    let extension = if audio {
        if !["wav", "mp3", "flac"].contains(&request.format.as_str()) {
            return Err("Định dạng phải là wav, mp3 hoặc flac.".into());
        }
        request.format.as_str()
    } else {
        "json"
    };
    if !request
        .output_path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
    {
        return Err(format!("Đường dẫn xuất cần có đuôi .{extension}.").into());
    }
    if std::path::absolute(&request.source_path)?
        .to_string_lossy()
        .eq_ignore_ascii_case(&std::path::absolute(&request.output_path)?.to_string_lossy())
    {
        return Err("Chọn file xuất khác với audio gốc.".into());
    }
    request.vad.validate()
}
