use std::{ffi::OsString, sync::Arc};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    process::{self, ProcessSpec},
    resources::RuntimeResources,
    tools::{ToolKind, ToolLocator},
};
use tokio::sync::OnceCell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncoderProfile {
    pub key: &'static str,
    pub codec: &'static str,
    pub presets: &'static [&'static str],
    pub default_preset: &'static str,
    pub pixel_format: &'static str,
}

impl EncoderProfile {
    pub const X264: Self = Self {
        key: "x264",
        codec: "libx264",
        presets: &[
            "ultrafast",
            "superfast",
            "veryfast",
            "faster",
            "fast",
            "medium",
            "slow",
            "slower",
            "veryslow",
        ],
        default_preset: "medium",
        pixel_format: "yuv420p",
    };
    pub const NVENC: Self = Self {
        key: "nvenc",
        codec: "h264_nvenc",
        presets: &["p1", "p2", "p3", "p4", "p5", "p6", "p7"],
        default_preset: "p4",
        pixel_format: "yuv420p",
    };
    pub const QSV: Self = Self {
        key: "qsv",
        codec: "h264_qsv",
        presets: &[
            "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow",
        ],
        default_preset: "medium",
        pixel_format: "nv12",
    };
    pub const AMF: Self = Self {
        key: "amf",
        codec: "h264_amf",
        presets: &["speed", "balanced", "quality"],
        default_preset: "balanced",
        pixel_format: "nv12",
    };

    pub fn from_key(key: Option<&str>) -> AppResult<Self> {
        match key.unwrap_or("x264").trim().to_ascii_lowercase().as_str() {
            "x264" | "libx264" | "cpu" | "auto" => Ok(Self::X264),
            "nvenc" | "h264_nvenc" => Ok(Self::NVENC),
            "qsv" | "h264_qsv" => Ok(Self::QSV),
            "amf" | "h264_amf" => Ok(Self::AMF),
            _ => Err(format!("Encoder không hỗ trợ: {}", key.unwrap_or_default()).into()),
        }
    }

    pub fn normalize_preset(self, preset: Option<&str>) -> String {
        let preset = preset.unwrap_or_default().trim().to_ascii_lowercase();
        if self.presets.contains(&preset.as_str()) {
            return preset;
        }
        let mapped = match self.key {
            "nvenc" => match preset.as_str() {
                "ultrafast" | "superfast" => "p1",
                "veryfast" => "p2",
                "faster" | "fast" => "p3",
                "medium" => "p4",
                "slow" => "p5",
                "slower" => "p6",
                "veryslow" => "p7",
                _ => self.default_preset,
            },
            "amf" => match preset.as_str() {
                "ultrafast" | "superfast" | "veryfast" => "speed",
                "slow" | "slower" | "veryslow" => "quality",
                _ => self.default_preset,
            },
            _ => self.default_preset,
        };
        mapped.into()
    }

    pub fn video_args(
        self,
        preset: Option<&str>,
        bitrate_kbps: Option<u32>,
        quality: i32,
    ) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec![
            "-c:v".into(),
            self.codec.into(),
            "-preset".into(),
            self.normalize_preset(preset).into(),
        ];
        if let Some(bitrate) = bitrate_kbps.filter(|value| *value > 0) {
            args.extend(["-b:v".into(), format!("{bitrate}k").into()]);
        } else {
            let quality = quality.to_string();
            match self.key {
                "nvenc" => args.extend(
                    ["-rc", "vbr", "-cq", &quality, "-b:v", "0"]
                        .into_iter()
                        .map(OsString::from),
                ),
                "amf" => args.extend(
                    ["-rc", "cqp", "-qp_i", &quality, "-qp_p", &quality]
                        .into_iter()
                        .map(OsString::from),
                ),
                "qsv" => args.extend(["-global_quality".into(), quality.into()]),
                _ => args.extend(["-crf".into(), quality.into()]),
            }
        }
        args.extend(["-pix_fmt".into(), self.pixel_format.into()]);
        args
    }
}

pub struct EncoderDetector {
    paths: AppPaths,
    tools: ToolLocator,
    resources: Arc<RuntimeResources>,
    available: OnceCell<Vec<EncoderProfile>>,
}

impl EncoderDetector {
    pub fn new(paths: AppPaths, tools: ToolLocator, resources: Arc<RuntimeResources>) -> Arc<Self> {
        Arc::new(Self {
            paths,
            tools,
            resources,
            available: OnceCell::new(),
        })
    }

    pub async fn available(&self, cancel: &Cancellation) -> AppResult<&[EncoderProfile]> {
        let available = self
            .available
            .get_or_try_init(|| self.detect(cancel))
            .await?;
        Ok(available)
    }

    async fn detect(&self, cancel: &Cancellation) -> AppResult<Vec<EncoderProfile>> {
        let _lease = self.resources.acquire_media(cancel).await?;
        let executable = self.tools.resolve(ToolKind::Ffmpeg)?;
        let mut listing = ProcessSpec::new(
            executable.clone(),
            ["-nostdin", "-hide_banner", "-encoders"],
        );
        listing.environment = self.paths.child_environment();
        listing.capture_stdout = true;
        let listing = process::run(listing, None, cancel, Some(&self.resources)).await?;
        if listing.exit_code != 0 {
            return Err(format!(
                "Không đọc được danh sách encoder FFmpeg (mã {}): {}",
                listing.exit_code,
                listing.output_tail.join(" | ")
            )
            .into());
        }
        let mut available = vec![EncoderProfile::X264];
        for profile in [
            EncoderProfile::NVENC,
            EncoderProfile::QSV,
            EncoderProfile::AMF,
        ] {
            if !listing.stdout.contains(profile.codec) {
                continue;
            }
            let mut spec = ProcessSpec::new(
                executable.clone(),
                [
                    "-nostdin",
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=black:s=256x256:d=0.2:r=25",
                    "-frames:v",
                    "5",
                    "-c:v",
                    profile.codec,
                    "-pix_fmt",
                    profile.pixel_format,
                    "-f",
                    "null",
                    "-",
                ],
            );
            spec.environment = self.paths.child_environment();
            spec.heavy = true;
            if process::run(spec, None, cancel, Some(&self.resources))
                .await?
                .exit_code
                == 0
            {
                available.push(profile);
            }
        }
        Ok(available)
    }

    pub async fn select(
        &self,
        preference: &str,
        cancel: &Cancellation,
    ) -> AppResult<EncoderProfile> {
        if preference == "x264" {
            return Ok(EncoderProfile::X264);
        }
        let available = self.available(cancel).await?;
        if preference == "auto" {
            return Ok(best_of(available));
        }
        Ok(available
            .iter()
            .copied()
            .find(|profile| profile.key == preference)
            .unwrap_or(EncoderProfile::X264))
    }

    pub async fn best(&self, cancel: &Cancellation) -> AppResult<EncoderProfile> {
        Ok(best_of(self.available(cancel).await?))
    }
}

fn best_of(available: &[EncoderProfile]) -> EncoderProfile {
    [
        EncoderProfile::NVENC,
        EncoderProfile::QSV,
        EncoderProfile::AMF,
    ]
    .into_iter()
    .find(|profile| available.contains(profile))
    .unwrap_or(EncoderProfile::X264)
}
