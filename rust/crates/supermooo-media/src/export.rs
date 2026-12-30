use crate::encoder::EncoderProfile;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExportSettings {
    #[serde(alias = "Target")]
    pub target: String,
    #[serde(alias = "Quality")]
    pub quality: String,
    #[serde(alias = "Fit")]
    pub fit: String,
}
impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            target: "original".into(),
            quality: "standard".into(),
            fit: "blur".into(),
        }
    }
}
pub const TARGETS: &[(&str, &str)] = &[
    ("original", "Giữ nguyên nguồn"),
    ("youtube", "YouTube · Video ngang 16:9"),
    ("youtube_shorts", "YouTube · Shorts 9:16"),
    ("tiktok", "TikTok · Video 9:16"),
    ("facebook_reels", "Facebook · Reels 9:16"),
    ("facebook_feed", "Facebook · Bài feed 4:5"),
    ("facebook_square", "Facebook · Vuông 1:1"),
    ("facebook_landscape", "Facebook · Video ngang 16:9"),
    ("instagram_reels", "Instagram · Reels 9:16"),
    ("instagram_feed", "Instagram · Bài feed 4:5"),
];
pub struct ExportPlan {
    pub width: i32,
    pub height: i32,
    pub video_kbps: i32,
    pub audio_kbps: i32,
    pub warnings: Vec<String>,
    crf: i32,
    preset: Option<&'static str>,
    fps: i32,
    keep_fps: bool,
    fit: String,
    target: String,
}
impl ExportPlan {
    pub fn resolve(settings: Option<&ExportSettings>, source: (i32, i32)) -> Option<Self> {
        Self::resolve_for(settings, source, 25.0, None)
    }
    pub fn resolve_for(
        settings: Option<&ExportSettings>,
        source: (i32, i32),
        source_fps: f64,
        canvas: Option<(i32, i32)>,
    ) -> Option<Self> {
        let settings = settings?;
        let (rw, rh) = match settings.target.as_str() {
            "youtube" | "facebook_landscape" => (16.0, 9.0),
            "youtube_shorts" | "tiktok" | "facebook_reels" | "instagram_reels" => (9.0, 16.0),
            "facebook_feed" | "instagram_feed" => (4.0, 5.0),
            "facebook_square" => (1.0, 1.0),
            _ => return None,
        };
        let mut warnings = Vec::new();
        let quality = if settings.quality == "4k" && settings.target != "youtube" {
            warnings.push("4K chỉ dùng cho YouTube ngang; xuất mức Cao.".into());
            "high"
        } else {
            &settings.quality
        };
        let short = match quality {
            "draft" => 720,
            "4k" => 2160,
            _ => 1080,
        };
        if quality == "4k" && source.0.min(source.1) > 0 && source.0.min(source.1) < 2160 {
            warnings.push(
                "Nguồn nhỏ hơn 4K: phóng lên 4K không nét hơn, chỉ nặng file; nên chọn mức Cao."
                    .into(),
            );
        }
        let (width, height) = canvas.unwrap_or_else(|| {
            (
                even(f64::from(short) * rw / rw.min(rh)),
                even(f64::from(short) * rh / rw.min(rh)),
            )
        });
        let keep_fps = source_fps > 0.0 && source_fps <= 60.0;
        let fps = if keep_fps {
            (source_fps.round_ties_even() as i32).max(1)
        } else {
            30
        };
        let high_fps = fps > 30;
        let (row, row_short) = match width.min(height) {
            ..=720 => (if high_fps { 7500.0 } else { 5000.0 }, 720.0_f64),
            721..=1080 => (if high_fps { 12000.0 } else { 8000.0 }, 1080.0),
            1081..=1440 => (if high_fps { 24000.0 } else { 16000.0 }, 1440.0),
            _ => (if high_fps { 60000.0 } else { 40000.0 }, 2160.0),
        };
        let pixels = f64::from(width) * f64::from(height) / (row_short.powi(2) * 16.0 / 9.0);
        let mut bitrate =
            ((row * pixels.min(1.0) / 500.0).round_ties_even() as i32 * 500).max(1000);
        let youtube = settings.target.starts_with("youtube");
        if quality == "high" {
            bitrate = (f64::from(bitrate) * if youtube { 1.5 } else { 1.25 } / 500.0)
                .round_ties_even() as i32
                * 500;
        }
        let audio = if youtube {
            [192, 256, 384]
        } else {
            [128, 192, 192]
        };
        let (crf, preset, index) = match quality {
            "draft" => (25, Some("veryfast"), 0),
            "high" => (19, Some("medium"), 2),
            "4k" => (20, None, 2),
            _ => (21, None, 1),
        };
        Some(Self {
            width,
            height,
            video_kbps: bitrate,
            audio_kbps: audio[index],
            crf,
            preset,
            fps,
            keep_fps,
            fit: settings.fit.clone(),
            target: settings.target.clone(),
            warnings,
        })
    }
    pub fn video_args(&self, encoder: EncoderProfile) -> Vec<OsString> {
        self.video_args_with_preset(encoder, "veryfast")
    }
    pub fn frame_rate(&self) -> i32 {
        self.fps
    }
    pub fn video_args_with_preset(&self, encoder: EncoderProfile, fallback: &str) -> Vec<OsString> {
        self.video_args_exact_preset(encoder, self.preset.unwrap_or(fallback))
    }
    pub fn video_args_exact_preset(&self, encoder: EncoderProfile, preset: &str) -> Vec<OsString> {
        let cpu = encoder == EncoderProfile::X264;
        let mut args = encoder.video_args(
            Some(preset),
            (!cpu).then_some(self.video_kbps as u32),
            self.crf,
        );
        if cpu {
            args.extend(["-profile:v".into(), "high".into()]);
        }
        if encoder == EncoderProfile::AMF {
            args.extend(["-rc".into(), "vbr_peak".into()]);
        }
        args.extend([
            "-maxrate".into(),
            format!(
                "{}k",
                if cpu {
                    self.video_kbps
                } else {
                    self.video_kbps * 3 / 2
                }
            )
            .into(),
            "-bufsize".into(),
            format!("{}k", self.video_kbps * 2).into(),
            "-g".into(),
            (self.fps * 2).max(1).to_string().into(),
        ]);
        if !self.keep_fps {
            args.extend(["-r".into(), self.fps.to_string().into()]);
        }
        args
    }
    pub fn audio_args(&self) -> Vec<OsString> {
        [
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            format!("{}k", self.audio_kbps).into(),
            "-ar".into(),
            "48000".into(),
        ]
        .to_vec()
    }
    pub fn fit_graph(&self, source: (i32, i32)) -> String {
        self.fit_graph_as("composite", "fitted", source)
    }
    pub fn fit_graph_as(&self, input: &str, output: &str, source: (i32, i32)) -> String {
        fit_graph_as(input, output, source, (self.width, self.height), &self.fit)
    }
}

pub fn fit_graph_as(
    input: &str,
    output: &str,
    source: (i32, i32),
    target: (i32, i32),
    fit: &str,
) -> String {
    let (w, h) = target;
    if fit == "crop" {
        return format!(
            "[{input}]scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},setsar=1[{output}]"
        );
    }
    let same =
        (f64::from(source.0) / f64::from(source.1) - f64::from(w) / f64::from(h)).abs() < 0.01;
    if fit != "pad" && !same {
        let (bw, bh) = (even(f64::from(w) / 8.0), even(f64::from(h) / 8.0));
        return format!(
            "[{input}]split=2[{output}bgsrc][{output}fgsrc];[{output}bgsrc]scale={bw}:{bh}:force_original_aspect_ratio=increase,crop={bw}:{bh},boxblur=3:2,scale={w}:{h}:flags=bilinear[{output}bg];[{output}fgsrc]scale={w}:{h}:force_original_aspect_ratio=decrease[{output}fg];[{output}bg][{output}fg]overlay=(W-w)/2:(H-h)/2,setsar=1[{output}]"
        );
    }
    format!(
        "[{input}]scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:black,setsar=1[{output}]"
    )
}
impl ExportPlan {
    pub fn limit_warnings(&self, seconds: f64, bytes: u64) -> Vec<String> {
        let max = match self.target.as_str() {
            "youtube_shorts" | "instagram_reels" => Some(180),
            "facebook_reels" => Some(90),
            "tiktok" => Some(600),
            _ => None,
        };
        let mut warnings = Vec::new();
        if let Some(max) = max
            && seconds > f64::from(max)
        {
            warnings.push(format!(
                "{}: video dài {:.0} giây, vượt giới hạn {max} giây.",
                self.target, seconds
            ));
        }
        if self.target == "tiktok" && bytes > 500 * 1024 * 1024 {
            warnings.push("TikTok: file vượt ~500 MB khi tải lên qua web.".into());
        }
        warnings
    }
}
pub fn even(value: f64) -> i32 {
    (value / 2.0).round_ties_even() as i32 * 2
}
