use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};
use supermooo_core::{AppResult, paths::AppPaths, platform};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    process::{self, LineSink, ProcessSpec},
    resources::RuntimeResources,
    tools::{ToolKind, ToolLocator},
};
use supermooo_media::{
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    overlay::TemporaryDirectory,
    probe::MediaProbe,
};
use tokio::{fs, sync::Mutex};

#[path = "avatar_setup.rs"]
mod setup;

pub const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "webm", "mkv"];
pub const AUDIO_EXTENSIONS: &[&str] = &["wav", "mp3", "m4a", "aac", "flac", "ogg"];
pub const MAX_BYTES: u64 = 250 * 1024 * 1024;
pub const MAX_SECONDS: f64 = 180.0;
pub const MAX_TEXT: usize = 2500;
const SCALE: &str = "scale='min(1280,iw)':'min(1280,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2,fps=25";
const WEIGHTS: &[&str] = &[
    "musetalkV15/unet.pth",
    "musetalkV15/musetalk.json",
    "sd-vae/config.json",
    "sd-vae/diffusion_pytorch_model.bin",
    "whisper/config.json",
    "whisper/pytorch_model.bin",
    "whisper/preprocessor_config.json",
    "dwpose/dw-ll_ucoco_384.pth",
    "face-parse-bisent/79999_iter.pth",
    "face-parse-bisent/resnet18-5c106cde.pth",
];
const SOURCE_FILES: &[&str] = &[
    "scripts/inference.py",
    "musetalk/models/vae.py",
    "musetalk/models/unet.py",
];

pub fn library(paths: &AppPaths) -> PathBuf {
    paths.data_root.join("lipsync").join("avatars")
}

fn bucket(seconds: f64) -> u32 {
    [5, 10, 20, 40, 80, 180]
        .into_iter()
        .find(|v| f64::from(*v) >= seconds)
        .unwrap_or(180)
}

pub struct MuseTalk {
    paths: AppPaths,
    tools: ToolLocator,
    probe: Arc<MediaProbe>,
    ffmpeg: Arc<FfmpegRunner>,
    resources: Arc<RuntimeResources>,
    gate: Mutex<()>,
}

impl MuseTalk {
    pub fn new(
        paths: AppPaths,
        tools: ToolLocator,
        probe: Arc<MediaProbe>,
        ffmpeg: Arc<FfmpegRunner>,
        resources: Arc<RuntimeResources>,
    ) -> Self {
        Self {
            paths,
            tools,
            probe,
            ffmpeg,
            resources,
            gate: Mutex::new(()),
        }
    }

    fn source(&self) -> PathBuf {
        self.paths.data_root.join("lipsync/musetalk/src")
    }

    fn python(&self) -> PathBuf {
        self.paths
            .data_root
            .join("lipsync/musetalk/venv/Scripts/python.exe")
    }

    fn weights(&self) -> PathBuf {
        self.paths.models.join("musetalk")
    }

    pub fn status(&self) -> AppResult<()> {
        let mut missing = Vec::new();
        if !self.python().is_file() {
            missing.push("Python 3.10 (venv)");
        }
        if SOURCE_FILES
            .iter()
            .any(|file| !self.source().join(file).is_file())
        {
            missing.push("mã MuseTalk");
        }
        if WEIGHTS
            .iter()
            .any(|file| !self.weights().join(file).is_file())
        {
            missing.push("weights MuseTalk");
        }
        if self.tools.resolve(ToolKind::Ffmpeg).is_err() {
            missing.push("FFmpeg");
        }
        if !missing.is_empty() {
            return Err(format!("Chưa đủ: {}.", missing.join(", ")).into());
        }
        Ok(())
    }

    fn cache(&self, video: &Path, seconds: u32) -> AppResult<PathBuf> {
        let video = std::path::absolute(video)?;
        let library = std::path::absolute(library(&self.paths))?;
        let inside = video.parent().and_then(Path::parent).is_some_and(|dir| {
            dir == library
                || dir
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&library.to_string_lossy())
        });
        let dir = if inside {
            video
                .parent()
                .ok_or("Thiếu thư mục avatar.")?
                .join("musetalk")
        } else {
            let meta = std::fs::metadata(&video)?;
            let ticks = meta.modified()?.duration_since(UNIX_EPOCH)?.as_nanos() / 100
                + 621_355_968_000_000_000;
            let key = format!("{}|{}|{ticks}", video.display(), meta.len());
            let hash = format!("{:X}", Sha256::digest(key.as_bytes()));
            self.paths
                .data_root
                .join("lipsync/avatar_cache")
                .join(&hash[..32])
        };
        Ok(dir.join(format!("b{seconds}_s1280")))
    }

    fn perf_file(&self) -> PathBuf {
        self.paths.data_root.join("lipsync/perf.json")
    }

    fn rates(&self) -> BTreeMap<String, f64> {
        std::fs::read(self.perf_file())
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default()
    }

    pub fn estimate(&self, video: &Path, seconds: f64) -> AppResult<(f64, bool)> {
        let detect = !self
            .cache(video, bucket(seconds))?
            .with_extension("pkl")
            .is_file();
        let rates = self.rates();
        Ok((
            eta(
                &rates,
                seconds,
                if detect {
                    f64::from(bucket(seconds))
                } else {
                    0.0
                },
            ),
            detect,
        ))
    }

    pub async fn normalize(
        &self,
        video: &Path,
        output: &Path,
        duration: f64,
        trim: Option<f64>,
        preset: &str,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let mut args = vec!["-i".into(), video.as_os_str().to_owned()];
        if let Some(seconds) = trim {
            args.extend(["-t".into(), format!("{seconds:.2}").into()]);
        }
        args.extend(
            [
                "-an",
                "-vf",
                SCALE,
                "-c:v",
                "libx264",
                "-preset",
                preset,
                "-crf",
                "16",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
            ]
            .map(OsString::from),
        );
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    args,
                    Some(output.into()),
                    Some(duration),
                    "Chuẩn hoá avatar",
                ),
                None,
                cancel,
            )
            .await?;
        Ok(())
    }

    pub async fn prepare(
        &self,
        video: &Path,
        seconds: u32,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        if !(1..=180).contains(&seconds) {
            return Err("Thời lượng dò mặt phải từ 1 đến 180 giây.".into());
        }
        let work = TemporaryDirectory::new(&self.paths, "aivs-avatar-silence")?;
        let audio = work.path().join("silence.wav");
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    [
                        "-f",
                        "lavfi",
                        "-i",
                        "anullsrc=r=16000:cl=mono",
                        "-t",
                        "1",
                        "-c:a",
                        "pcm_s16le",
                    ]
                    .map(OsString::from)
                    .to_vec(),
                    Some(audio.clone()),
                    Some(1.0),
                    "Tạo âm thanh để dò mặt",
                ),
                None,
                cancel,
            )
            .await?;
        self.execute(video, &audio, f64::from(seconds), None, progress, cancel)
            .await
    }

    pub async fn render(
        &self,
        video: &Path,
        audio: &Path,
        output: &Path,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<f64> {
        let info = self.probe.probe(audio, cancel).await?;
        if info.audio.is_none()
            || !(0.0..=MAX_SECONDS).contains(&info.duration_seconds)
            || info.duration_seconds == 0.0
        {
            return Err("Cần file âm thanh hợp lệ, dài tối đa 3 phút.".into());
        }
        self.execute(
            video,
            audio,
            info.duration_seconds,
            Some(output),
            progress,
            cancel,
        )
        .await?;
        Ok(self.probe.probe(output, cancel).await?.duration_seconds)
    }

    async fn execute(
        &self,
        video: &Path,
        audio: &Path,
        seconds: f64,
        output: Option<&Path>,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        self.status()?;
        let _guard = tokio::select! { guard = self.gate.lock() => guard, _ = cancel.cancelled() => return Err(supermooo_infrastructure::cancellation::Cancelled.into()) };
        let source = self.source();
        self.link_models(&source, cancel).await?;
        let bucket = bucket(seconds);
        let info = self.probe.probe(video, cancel).await?;
        if info.video.is_none()
            || !info.duration_seconds.is_finite()
            || info.duration_seconds <= 0.0
        {
            return Err("Video avatar không hợp lệ.".into());
        }
        let video_seconds = info.duration_seconds.min(f64::from(bucket));
        let cache = self.cache(video, bucket)?;
        let cached_video = cache.with_extension("mp4");
        let coords = cache.with_extension("pkl");
        let cached = coords.is_file();
        let detect = if cached { 0.0 } else { video_seconds };
        let audio_seconds = if output.is_some() { seconds } else { 1.0 };
        let machine = platform::machine_resources()?;
        let cores = if machine.physical_cores > 0 {
            machine.physical_cores
        } else {
            (machine.logical_processors / 2).max(1)
        };
        let threads = (cores - 1).clamp(1, 16).to_string();
        let memory = if machine.available_memory_bytes > 0 {
            machine.available_memory_bytes as f64 / 1_073_741_824.0
        } else {
            4.0
        };
        let batch = if memory < 6.0 {
            "1"
        } else if memory < 10.0 {
            "2"
        } else if memory < 16.0 {
            "4"
        } else {
            "8"
        };
        let preset = if cores <= 4 || memory < 6.0 {
            "veryfast"
        } else {
            "fast"
        };
        let rates = self.rates();
        let estimated = eta(&rates, audio_seconds, detect);
        let timeout = ((estimated * 3.0).round() as u64)
            .saturating_add(300)
            .max(600);
        let staging = TemporaryDirectory::new_in(&source.join("work"), "avatar")?;
        let relative = format!(
            "work/{}",
            staging
                .path()
                .file_name()
                .ok_or("Thiếu thư mục MuseTalk.")?
                .to_string_lossy()
        );
        progress(-1.0, "Chuẩn hoá video và âm thanh");
        if !cached_video.is_file() {
            self.normalize(
                video,
                &cached_video,
                video_seconds,
                Some(video_seconds),
                preset,
                cancel,
            )
            .await?;
        }
        fs::copy(&cached_video, staging.path().join("avatar.mp4")).await?;
        if cached {
            fs::copy(&coords, staging.path().join("avatar.pkl")).await?;
        }
        let mut args = vec!["-i".into(), audio.as_os_str().to_owned()];
        args.extend(["-vn", "-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"].map(OsString::from));
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    args,
                    Some(staging.path().join("speech.wav")),
                    Some(audio_seconds),
                    "Chuẩn hoá lời thoại",
                ),
                None,
                cancel,
            )
            .await?;
        let request = json!({"avatar": {"video_path": format!("{relative}/avatar.mp4"), "audio_path": format!("{relative}/speech.wav"), "result_name": "output.mp4"}});
        fs::write(
            staging.path().join("request.json"),
            serde_json::to_vec(&request)?,
        )
        .await?;

        let ffmpeg = self.tools.resolve(ToolKind::Ffmpeg)?;
        let bin = if ffmpeg
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("ffmpeg.exe"))
        {
            ffmpeg
                .parent()
                .ok_or("Thiếu thư mục FFmpeg.")?
                .to_path_buf()
        } else {
            let bin = staging.path().join("bin");
            fs::create_dir(&bin).await?;
            fs::copy(ffmpeg, bin.join("ffmpeg.exe")).await?;
            bin
        };
        let mut spec = ProcessSpec::new(
            self.python(),
            [
                "-m",
                "scripts.inference",
                "--inference_config",
                &format!("{relative}/request.json"),
                "--result_dir",
                &format!("{relative}/results"),
                "--unet_model_path",
                "models/musetalkV15/unet.pth",
                "--unet_config",
                "models/musetalkV15/musetalk.json",
                "--version",
                "v15",
                "--batch_size",
                batch,
                "--ffmpeg_path",
                &bin.to_string_lossy(),
                "--saved_coord",
                "--use_saved_coord",
            ],
        );
        spec.working_directory = Some(source);
        spec.heavy = true;
        spec.environment = self.paths.child_environment();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path)))?;
        spec.environment
            .insert("PATH".into(), path.to_string_lossy().into_owned());
        for (key, value) in [
            ("PYTHONUTF8", "1"),
            ("PYTHONUNBUFFERED", "1"),
            ("OMP_NUM_THREADS", &threads),
            ("MKL_NUM_THREADS", &threads),
            ("OPENBLAS_NUM_THREADS", &threads),
        ] {
            spec.environment.insert(key.into(), value.into());
        }
        if memory < 4.0 {
            progress(-1.0, &format!("RAM trống chỉ còn {memory:.1} GB."));
        }
        progress(
            -1.0,
            &format!(
                "MuseTalk đang tạo khẩu hình · ước tính {} phút",
                (estimated / 60.0).round().max(1.0)
            ),
        );
        let report = progress.clone();
        let lines: LineSink = Arc::new(move |line| {
            if let Some((prefix, _)) = line.split_once("%|")
                && let Some(percent) = prefix
                    .split_whitespace()
                    .last()
                    .and_then(|v| v.parse::<u8>().ok())
                    .filter(|v| *v <= 100)
            {
                report(f64::from(percent) / 100.0, &format!("MuseTalk {percent}%"));
            }
        });
        let started = Instant::now();
        let child_cancel = Cancellation::default();
        let process = process::run(spec, Some(lines), &child_cancel, Some(&self.resources));
        tokio::pin!(process);
        let result = tokio::select! {
            result = &mut process => result?,
            _ = cancel.cancelled() => { child_cancel.cancel(); let _ = process.await; return Err(supermooo_infrastructure::cancellation::Cancelled.into()); },
            _ = tokio::time::sleep(Duration::from_secs(timeout)) => { child_cancel.cancel(); let _ = process.await; return Err(format!("MuseTalk quá {} phút chưa xong.", timeout / 60).into()); },
        };
        let generated = staging.path().join("results/v15/output.mp4");
        if result.exit_code != 0 || !generated.is_file() {
            let tail = &result.output_tail[result.output_tail.len().saturating_sub(4)..];
            return Err(format!(
                "MuseTalk lỗi (mã {}): {}",
                result.exit_code,
                tail.join(" | ")
            )
            .into());
        }
        let generated_coords = staging.path().join("avatar.pkl");
        if !cached {
            if generated_coords.is_file() {
                let temp_coords = cache.with_extension("part.pkl");
                fs::copy(generated_coords, &temp_coords).await?;
                fs::rename(temp_coords, coords).await?;
            } else if output.is_none() {
                return Err("MuseTalk không lưu được toạ độ mặt.".into());
            }
        }
        self.record_rate(
            rates,
            audio_seconds,
            started.elapsed().as_secs_f64(),
            detect,
        )
        .await?;
        if let Some(output) = output {
            self.mux(&generated, audio, output, audio_seconds, progress, cancel)
                .await?;
        }
        Ok(())
    }

    async fn link_models(&self, source: &Path, cancel: &Cancellation) -> AppResult<()> {
        let link = source.join("models");
        if link.is_dir() {
            return Ok(());
        }
        let mut spec = ProcessSpec::new(
            "powershell.exe".into(),
            [
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:SUPERMOOO_MUSETALK_LINK -Target $env:SUPERMOOO_MUSETALK_WEIGHTS | Out-Null",
            ],
        );
        spec.environment.insert(
            "SUPERMOOO_MUSETALK_LINK".into(),
            link.to_string_lossy().into_owned(),
        );
        spec.environment.insert(
            "SUPERMOOO_MUSETALK_WEIGHTS".into(),
            self.weights().to_string_lossy().into_owned(),
        );
        let result = process::run(spec, None, cancel, None).await?;
        if result.exit_code != 0 || !link.is_dir() {
            return Err(format!(
                "Không tạo được liên kết tới weights MuseTalk: {}",
                result.output_tail.join(" | ")
            )
            .into());
        }
        Ok(())
    }

    async fn record_rate(
        &self,
        mut rates: BTreeMap<String, f64>,
        audio: f64,
        elapsed: f64,
        detect: f64,
    ) -> AppResult<()> {
        let (key, measured) = if detect > 0.0 {
            (
                "cpu-landmarks",
                (elapsed - rate(&rates, "cpu", 40.0) * audio).max(0.0) / detect,
            )
        } else {
            ("cpu", elapsed / audio)
        };
        let rate = rates
            .get(key)
            .map_or(measured, |prior| 0.3 * measured + 0.7 * prior);
        rates.insert(key.into(), (rate * 1000.0).round() / 1000.0);
        let file = self.perf_file();
        fs::create_dir_all(file.parent().ok_or("Thiếu thư mục cấu hình MuseTalk.")?).await?;
        let staged = file.with_extension("json.part");
        fs::write(&staged, serde_json::to_vec(&rates)?).await?;
        fs::rename(staged, file).await?;
        Ok(())
    }

    async fn mux(
        &self,
        generated: &Path,
        audio: &Path,
        output: &Path,
        seconds: f64,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        if self.probe.probe(generated, cancel).await?.duration_seconds + 0.15 < seconds {
            return Err(
                "Video MuseTalk ngắn hơn lời thoại. Không xuất kết quả vì sẽ mất lời thoại.".into(),
            );
        }
        let dir = output.parent().ok_or("Thiếu thư mục xuất avatar.")?;
        let work = TemporaryDirectory::new_in(dir, "avatar-mux")?;
        let staged = work.path().join("output.mp4");
        let mut args: Vec<OsString> = vec![
            "-i".into(),
            generated.as_os_str().to_owned(),
            "-i".into(),
            audio.as_os_str().to_owned(),
        ];
        args.extend(
            [
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-af",
                "asetpts=PTS-STARTPTS",
                "-c:v",
                "copy",
                "-avoid_negative_ts",
                "make_zero",
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-shortest",
                "-movflags",
                "+faststart",
            ]
            .map(OsString::from),
        );
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    args,
                    Some(staged.clone()),
                    Some(seconds),
                    "Ghép video và lời thoại",
                ),
                Some(progress),
                cancel,
            )
            .await?;
        let duration = self.probe.probe(&staged, cancel).await?.duration_seconds;
        if (duration - seconds).abs() > 0.25 {
            return Err("Thời lượng đầu ra lệch lời thoại quá 250 ms.".into());
        }
        cancel.check()?;
        fs::rename(staged, output).await?;
        Ok(())
    }
}

fn rate(rates: &BTreeMap<String, f64>, name: &str, default: f64) -> f64 {
    rates
        .get(name)
        .copied()
        .filter(|value| value.is_finite() && *value >= 0.0)
        .unwrap_or(default)
}

fn eta(rates: &BTreeMap<String, f64>, audio: f64, detect: f64) -> f64 {
    rate(rates, "cpu", 40.0) * audio + rate(rates, "cpu-landmarks", 70.0) * detect
}
