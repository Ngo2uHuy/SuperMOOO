use crate::{
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    probe::MediaProbe,
    tools::format_number,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::AppResult;
use supermooo_core::{paths::AppPaths, platform};
use supermooo_infrastructure::cancellation::Cancellation;

pub const SAMPLE_RATE: u32 = 48_000;
pub const DUCK_DB: f64 = -11.0;
pub const LIGHT_DUCK_DB: f64 = -5.0;
// loudnorm của FFmpeg có thể sinh NaN trên tín hiệu im lặng; giữ nguyên mọi mẫu hữu hạn và thay mẫu lỗi bằng 0.
pub const FINITE_SAMPLES_FILTER: &str =
    "aeval=exprs=if(isnan(val(ch))+isinf(val(ch))\\,0\\,val(ch)):c=same";

pub struct PreparedWav {
    pub path: PathBuf,
    pub duration_seconds: f64,
    owned: bool,
}
impl Drop for PreparedWav {
    fn drop(&mut self) {
        if self.owned
            && let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("Không dọn được WAV tạm: {error}");
        }
    }
}

pub struct WavPreparer {
    paths: AppPaths,
    probe: Arc<MediaProbe>,
    ffmpeg: Arc<FfmpegRunner>,
}
impl WavPreparer {
    pub fn new(paths: AppPaths, probe: Arc<MediaProbe>, ffmpeg: Arc<FfmpegRunner>) -> Self {
        Self {
            paths,
            probe,
            ffmpeg,
        }
    }
    pub async fn prepare(
        &self,
        input: &Path,
        sample_rate: u32,
        cancel: &Cancellation,
    ) -> AppResult<PreparedWav> {
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err("Tần số WAV không hợp lệ.".into());
        }
        let info = self.probe.probe(input, cancel).await?;
        let audio = info
            .audio
            .ok_or("Tệp nguồn không có âm thanh để nhận diện.")?;
        if !info.duration_seconds.is_finite() || info.duration_seconds <= 0.0 {
            return Err("Không xác định được thời lượng âm thanh.".into());
        }
        if info.container.as_deref() == Some("wav")
            && audio.codec == "pcm_s16le"
            && audio.sample_rate == sample_rate as i32
            && audio.channels == 1
        {
            return Ok(PreparedWav {
                path: std::path::absolute(input)?,
                duration_seconds: info.duration_seconds,
                owned: false,
            });
        }
        let directory = self.paths.cache("worker");
        tokio::fs::create_dir_all(&directory).await?;
        let prepared = PreparedWav {
            path: directory.join(format!("{}.wav", platform::new_id()?)),
            duration_seconds: info.duration_seconds,
            owned: true,
        };
        let args = vec![
            "-i".into(),
            input.as_os_str().into(),
            "-vn".into(),
            "-ac".into(),
            "1".into(),
            "-ar".into(),
            sample_rate.to_string().into(),
            "-c:a".into(),
            "pcm_s16le".into(),
        ];
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    args,
                    Some(prepared.path.clone()),
                    Some(info.duration_seconds),
                    "Chuẩn bị WAV cho AI worker",
                ),
                None,
                cancel,
            )
            .await?;
        cancel.check()?;
        Ok(prepared)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MixRole {
    Voice,
    Original,
    Bgm,
}

pub struct MixInput {
    pub stream: String,
    pub role: MixRole,
    pub volume: f64,
    pub delay_seconds: f64,
    pub pre_filter: Option<String>,
}

impl MixInput {
    pub fn new(stream: impl Into<String>, role: MixRole, volume: f64) -> Self {
        Self {
            stream: stream.into(),
            role,
            volume,
            delay_seconds: 0.0,
            pre_filter: None,
        }
    }
}

pub struct MixGraph {
    pub filter: String,
    pub output_label: String,
}

pub fn build_graph(
    inputs: &[MixInput],
    duration: f64,
    smart_ducking: bool,
    output_label: &str,
    duck_db: f64,
) -> AppResult<MixGraph> {
    if inputs.is_empty() {
        return Err("Cần ít nhất một track.".into());
    }
    if !duration.is_finite() || duration <= 0.0 {
        return Err("Thời lượng trộn âm thanh phải là số dương hữu hạn.".into());
    }
    if !duck_db.is_finite() {
        return Err("Độ hạ âm thanh không hợp lệ.".into());
    }
    if !valid_label(output_label) {
        return Err("Tên luồng âm thanh đầu ra không hợp lệ.".into());
    }
    let d = format_number(duration, 3);
    let mut parts = Vec::new();
    for (i, input) in inputs.iter().enumerate() {
        if !valid_label(&input.stream)
            || !input.volume.is_finite()
            || input.volume < 0.0
            || !input.delay_seconds.is_finite()
        {
            return Err("Thông số track âm thanh không hợp lệ.".into());
        }
        let mut chain = vec![
            format!("aresample={SAMPLE_RATE}"),
            "aformat=sample_fmts=fltp:channel_layouts=stereo".into(),
        ];
        if let Some(filter) = &input.pre_filter
            && !filter.is_empty()
        {
            chain.push(filter.clone());
        }
        if input.delay_seconds > 0.0 {
            chain.push(format!(
                "adelay={}:all=1",
                (input.delay_seconds * 1000.0) as i64
            ));
        } else if input.delay_seconds < 0.0 {
            chain.push(format!(
                "atrim=start={},asetpts=PTS-STARTPTS",
                format_number(-input.delay_seconds, 3)
            ));
        }
        chain.extend([
            format!("volume={}", format_number(input.volume, 4)),
            "apad".into(),
            format!("atrim=duration={d}"),
            "asetpts=PTS-STARTPTS".into(),
        ]);
        parts.push(format!("[{}]{}[m{i}]", input.stream, chain.join(",")));
    }
    let mut labels: Vec<_> = (0..inputs.len()).map(|i| format!("[m{i}]")).collect();
    let key = inputs
        .iter()
        .position(|input| input.role == MixRole::Voice)
        .or_else(|| {
            inputs
                .iter()
                .position(|input| input.role == MixRole::Original)
        });
    if smart_ducking && let Some(key) = key {
        let ducked: Vec<_> = (0..inputs.len())
            .filter(|&i| {
                i != key
                    && inputs[i].role != MixRole::Voice
                    && !(inputs[key].role == MixRole::Original
                        && inputs[i].role == MixRole::Original)
            })
            .collect();
        if !ducked.is_empty() {
            let keys: String = ducked.iter().map(|i| format!("[k{i}]")).collect();
            parts.push(format!("[m{key}]asplit={}[mk]{keys}", ducked.len() + 1));
            labels[key] = "[mk]".into();
            for i in ducked {
                parts.push(if inputs[key].role == MixRole::Voice { voice_duck(i, duck_db) }
                    else { format!("[m{i}][k{i}]sidechaincompress=threshold=0.03:ratio=8:attack=20:release=250[dk{i}]") });
                labels[i] = format!("[dk{i}]");
            }
        }
    }
    parts.push(if inputs.len() == 1 { format!("{}alimiter=limit=0.95[{output_label}]", labels[0]) }
        else { format!("{}amix=inputs={}:duration=longest:normalize=0:dropout_transition=0,alimiter=limit=0.95[{output_label}]", labels.concat(), inputs.len()) });
    Ok(MixGraph {
        filter: parts.join(";"),
        output_label: output_label.into(),
    })
}

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b':')
}

fn voice_duck(i: usize, depth_db: f64) -> String {
    let mix = ((1.0 - 10_f64.powf(depth_db / 20.0)) / (1.0 - 0.0376)).clamp(0.0, 1.0);
    // Giữ khoá gate/khuếch đại/cắt cứng và envelope của bản C#: mức duck không đổi theo âm lượng giọng.
    format!(
        "[k{i}]agate=threshold=0.0056:range=0.001:ratio=20:attack=1:release=50,volume=40dB,asoftclip=type=hard,asplit=2[dka{i}][dkb{i}];\
        [dka{i}]aeval=exprs=1:c=same[dkc{i}];\
        [dkc{i}][dkb{i}]sidechaincompress=threshold=0.0316:ratio=20:attack=20:release=700:mix={},\
        aeval=exprs=1-val(0):c=same,lowpass=f=4:p=1,aeval=exprs=1-val(0):c=same[dkg{i}];\
        [m{i}][dkg{i}]amultiply[dk{i}]",
        format_number(mix, 4)
    )
}

pub async fn require_audio(
    probe: &MediaProbe,
    path: &Path,
    cancel: &Cancellation,
) -> AppResult<f64> {
    let info = probe.probe(path, cancel).await?;
    if info.audio.is_none() {
        return Err(format!("{} không có luồng âm thanh.", path.display()).into());
    }
    if info.duration_seconds <= 0.0 {
        return Err(format!("Không xác định được thời lượng của {}.", path.display()).into());
    }
    Ok(info.duration_seconds)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MixRequest {
    pub voice_path: Option<PathBuf>,
    pub original_path: Option<PathBuf>,
    pub bgm_path: Option<PathBuf>,
    pub output: PathBuf,
    pub original_volume: f64,
    pub voice_volume: f64,
    pub bgm_volume: f64,
    pub smart_ducking: bool,
    pub duration_seconds: Option<f64>,
    pub duck_db: f64,
}

impl Default for MixRequest {
    fn default() -> Self {
        Self {
            voice_path: None,
            original_path: None,
            bgm_path: None,
            output: PathBuf::new(),
            original_volume: 0.15,
            voice_volume: 1.0,
            bgm_volume: 0.12,
            smart_ducking: true,
            duration_seconds: None,
            duck_db: DUCK_DB,
        }
    }
}

pub struct AudioMixer {
    ffmpeg: Arc<FfmpegRunner>,
    probe: Arc<MediaProbe>,
}
impl AudioMixer {
    pub fn new(ffmpeg: Arc<FfmpegRunner>, probe: Arc<MediaProbe>) -> Arc<Self> {
        Arc::new(Self { ffmpeg, probe })
    }

    pub async fn mix(
        &self,
        request: MixRequest,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<PathBuf> {
        if request.output.as_os_str().is_empty() {
            return Err("Chọn tệp đầu ra cho âm thanh đã trộn.".into());
        }
        let (mut args, mut inputs) = (Vec::<OsString>::new(), Vec::new());
        let (mut voice_duration, mut original_duration) = (None, None);
        if let Some(path) = &request.voice_path {
            voice_duration = Some(require_audio(&self.probe, path, cancel).await?);
            inputs.push(MixInput::new(
                format!("{}:a", inputs.len()),
                MixRole::Voice,
                request.voice_volume,
            ));
            args.extend(["-i".into(), path.as_os_str().into()]);
        }
        if let Some(path) = &request.original_path
            && request.original_volume > 0.0
        {
            original_duration = Some(require_audio(&self.probe, path, cancel).await?);
            inputs.push(MixInput::new(
                format!("{}:a", inputs.len()),
                MixRole::Original,
                request.original_volume,
            ));
            args.extend(["-i".into(), path.as_os_str().into()]);
        }
        if let Some(path) = &request.bgm_path
            && request.bgm_volume > 0.0
        {
            require_audio(&self.probe, path, cancel).await?;
            inputs.push(MixInput::new(
                format!("{}:a", inputs.len()),
                MixRole::Bgm,
                request.bgm_volume,
            ));
            args.extend([
                "-stream_loop".into(),
                "-1".into(),
                "-i".into(),
                path.as_os_str().into(),
            ]);
        }
        if inputs.is_empty() {
            return Err("Không có nguồn âm thanh nào để trộn.".into());
        }
        let duration = request
            .duration_seconds
            .or(voice_duration)
            .or(original_duration)
            .ok_or("Cần thời lượng đầu ra khi chỉ có nhạc nền.")?;
        let graph = build_graph(
            &inputs,
            duration,
            request.smart_ducking,
            "aout",
            request.duck_db,
        )?;
        args.extend([
            "-filter_complex".into(),
            graph.filter.into(),
            "-map".into(),
            format!("[{}]", graph.output_label).into(),
            "-t".into(),
            format_number(duration, 3).into(),
        ]);
        if request
            .output
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("wav"))
        {
            args.extend([
                "-c:a".into(),
                "pcm_s16le".into(),
                "-ar".into(),
                SAMPLE_RATE.to_string().into(),
            ]);
        } else {
            args.extend(
                ["-c:a", "aac", "-b:a", "192k"]
                    .into_iter()
                    .map(OsString::from),
            );
        }
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    args,
                    Some(request.output.clone()),
                    Some(duration),
                    "Trộn âm thanh",
                ),
                progress,
                cancel,
            )
            .await?;
        Ok(request.output)
    }
}
