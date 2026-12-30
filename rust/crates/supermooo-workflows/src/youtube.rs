use crate::{script_library, tts_studio::StudioCue};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc};
use supermooo_ai::tts::service::TtsService;
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    export::ExportSettings,
    ffmpeg::{FfmpegJob, FfmpegRunner},
    probe::MediaProbe,
    stage::protect_output,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct YouTubeRequest {
    pub title: String,
    pub text: String,
    pub script_path: Option<PathBuf>,
    pub slide_path: Option<PathBuf>,
    pub voice_id: String,
    pub language: Option<String>,
    pub speed: f64,
    pub height: i32,
    pub ken_burns: bool,
    pub fade: bool,
    pub waveform: bool,
    pub waveform_color: String,
    pub intro_path: Option<PathBuf>,
    pub outro_path: Option<PathBuf>,
    pub export: Option<ExportSettings>,
    pub output_path: PathBuf,
}
impl Default for YouTubeRequest {
    fn default() -> Self {
        Self {
            title: "Video YouTube".into(),
            text: String::new(),
            script_path: None,
            slide_path: None,
            voice_id: "cpp_vieneu_ngoc_huyen".into(),
            language: Some("vi".into()),
            speed: 1.0,
            height: 1080,
            ken_burns: true,
            fade: true,
            waveform: true,
            waveform_color: "#00FFCC".into(),
            intro_path: None,
            outro_path: None,
            export: None,
            output_path: PathBuf::new(),
        }
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct YouTubeResult {
    pub path: PathBuf,
    pub duration_seconds: f64,
    pub slide_path: PathBuf,
    pub provider: String,
    pub voice_id: String,
    pub block_count: usize,
    pub cues: Vec<StudioCue>,
    pub qa_report: Option<PathBuf>,
    pub qa_errors: usize,
    pub exported_audio: Option<PathBuf>,
    pub warnings: Vec<String>,
}
pub fn validate(request: &YouTubeRequest) -> AppResult<()> {
    if request.voice_id.trim().is_empty() {
        return Err("Chưa chọn giọng đọc.".into());
    }
    if !request.speed.is_finite() || !(0.5..=2.0).contains(&request.speed) {
        return Err("Tốc độ đọc từ 0,5 đến 2,0.".into());
    }
    if ![720, 1080, 1440].contains(&request.height) {
        return Err("Độ phân giải 720p, 1080p hoặc 1440p.".into());
    }
    if request
        .waveform_color
        .strip_prefix('#')
        .is_none_or(|s| s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("Màu sóng âm phải có dạng #RRGGBB.".into());
    }
    if request.output_path.as_os_str().is_empty()
        || request
            .output_path
            .extension()
            .is_none_or(|e| !e.eq_ignore_ascii_case("mp4"))
    {
        return Err("Chọn file MP4 xuất video YouTube.".into());
    }
    if request.output_path.exists() || request.output_path.with_extension("qa.json").exists() {
        return Err(
            "File MP4 hoặc báo cáo QA đã tồn tại; chọn tên mới để giữ thành phẩm cũ.".into(),
        );
    }
    if request.text.trim().is_empty() && request.script_path.as_ref().is_none_or(|p| !p.is_file()) {
        return Err("Chọn kịch bản TXT/DOCX hoặc dán nội dung kịch bản.".into());
    }
    if !request.text.trim().is_empty() && request.text.trim().encode_utf16().count() > 20_000 {
        return Err("Kịch bản tối đa 20.000 ký tự.".into());
    }
    if let Some(slide) = &request.slide_path
        && (!slide.is_file() || !script_library::is_slide(slide))
    {
        return Err(format!(
            "Slide phải là ảnh JPG/PNG/WebP hoặc video MP4/MOV có thật: {}",
            slide.display()
        )
        .into());
    }
    for extra in [&request.intro_path, &request.outro_path]
        .into_iter()
        .flatten()
    {
        if !extra.is_file() {
            return Err(format!("Không tìm thấy intro/outro: {}", extra.display()).into());
        }
    }
    let mut inputs = Vec::new();
    inputs.extend(
        [
            request.script_path.as_deref(),
            request.slide_path.as_deref(),
            request.intro_path.as_deref(),
            request.outro_path.as_deref(),
        ]
        .into_iter()
        .flatten(),
    );
    protect_output(&request.output_path, &inputs)?;
    Ok(())
}
pub fn read_script(request: &YouTubeRequest, cancel: &Cancellation) -> AppResult<String> {
    cancel.check()?;
    if !request.text.trim().is_empty() {
        let text = request.text.trim();
        if text.encode_utf16().count() > 20_000 {
            return Err("Kịch bản tối đa 20.000 ký tự.".into());
        }
        Ok(text.to_owned())
    } else {
        script_library::read(
            request
                .script_path
                .as_deref()
                .ok_or("Thiếu kịch bản TXT/DOCX.")?,
            20_000,
            cancel,
        )
    }
}
pub struct YouTubeCreator<'a> {
    pub(crate) paths: &'a AppPaths,
    pub(crate) tts: &'a Arc<TtsService>,
    pub(crate) ffmpeg: &'a Arc<FfmpegRunner>,
    pub(crate) probe: &'a Arc<MediaProbe>,
}
impl<'a> YouTubeCreator<'a> {
    pub fn new(
        paths: &'a AppPaths,
        tts: &'a Arc<TtsService>,
        ffmpeg: &'a Arc<FfmpegRunner>,
        probe: &'a Arc<MediaProbe>,
    ) -> Self {
        Self {
            paths,
            tts,
            ffmpeg,
            probe,
        }
    }
    pub async fn default_slide(&self, cancel: &Cancellation) -> AppResult<PathBuf> {
        static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = tokio::select! {guard=GATE.lock()=>guard,_=cancel.cancelled()=>{cancel.check()?;unreachable!()}};
        let output = self.paths.cache("youtube").join("default_background.jpg");
        if output.is_file() {
            return Ok(output);
        }
        let mut job = FfmpegJob::new(
            [
                "-f",
                "lavfi",
                "-i",
                "color=c=0x111827:s=1920x1080:d=1",
                "-frames:v",
                "1",
            ]
            .into_iter()
            .map(Into::into)
            .collect(),
            Some(output.clone()),
            None,
            "Nền mặc định",
        );
        job.light = true;
        self.ffmpeg.run(job, None, cancel).await?;
        Ok(output)
    }
}
pub fn safe_name(title: &str, index: usize) -> String {
    let name = title
        .chars()
        .map(|c| {
            if c < ' ' || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect::<String>();
    let name = name.trim_matches([' ', '.']);
    if name.is_empty() {
        format!("Project_{}", index + 1)
    } else {
        name.to_owned()
    }
}
