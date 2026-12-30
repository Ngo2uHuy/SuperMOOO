use crate::tools::format_number;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use supermooo_core::{
    AppResult,
    paths::{AppPaths, TEMP_FOLDER},
    platform,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogoPosition {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
    Center,
}
impl LogoPosition {
    pub const fn code(self) -> &'static str {
        match self {
            Self::TopLeft => "TL",
            Self::TopRight => "TR",
            Self::BottomLeft => "BL",
            Self::BottomRight => "BR",
            Self::Center => "C",
        }
    }
}

pub struct LogoOverlay {
    pub position: LogoPosition,
    pub opacity: f64,
    pub max_width_percent: f64,
    pub x: Option<f64>,
    pub y: Option<f64>,
}

impl LogoOverlay {
    pub fn build(
        &self,
        width: i32,
        height: i32,
        logo_stream: &str,
        input: &str,
        output: &str,
    ) -> AppResult<String> {
        if width < 2
            || height < 2
            || !self.opacity.is_finite()
            || !self.max_width_percent.is_finite()
            || self.x.is_some_and(|value| !value.is_finite())
            || self.y.is_some_and(|value| !value.is_finite())
        {
            return Err("Kích thước hoặc vị trí logo không hợp lệ.".into());
        }
        let max_width = ((f64::from(width) * (self.max_width_percent / 100.0).clamp(0.05, 0.5)
            / 2.0)
            .round_ties_even() as i32
            * 2)
        .max(2);
        let position = match (self.x, self.y) {
            (Some(x), Some(y)) => format!(
                "W*{}/100:H*{}/100",
                format_number(
                    x.clamp(0.0, 100.0 - self.max_width_percent.clamp(5.0, 50.0)),
                    3
                ),
                format_number(y.clamp(0.0, 100.0), 3)
            ),
            _ => {
                let margin = (f64::from(width.min(height)) * 0.025)
                    .round_ties_even()
                    .max(12.0) as i32;
                match self.position {
                    LogoPosition::TopLeft => format!("{margin}:{margin}"),
                    LogoPosition::BottomLeft => format!("{margin}:H-h-{margin}"),
                    LogoPosition::BottomRight => format!("W-w-{margin}:H-h-{margin}"),
                    LogoPosition::Center => "(W-w)/2:(H-h)/2".into(),
                    LogoPosition::TopRight => format!("W-w-{margin}:{margin}"),
                }
            }
        };
        Ok(format!(
            "[{logo_stream}]scale={max_width}:-1,format=rgba,colorchannelmixer=aa={}[wm];[{input}][wm]overlay={position}:shortest=1,format=yuv420p[{output}]",
            format_number(self.opacity.clamp(0.0, 1.0), 3)
        ))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MaskStyle {
    #[default]
    Blur,
    Gradient,
    BlackBox,
    ColorBox,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MaskRegion {
    #[default]
    Bottom,
    BottomThick,
    Top,
    Center,
    Custom,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PercentBox {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}
impl Default for PercentBox {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 82.0,
            w: 100.0,
            h: 14.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MaskBox {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
impl MaskBox {
    pub fn from_percent(rect: PercentBox, width: i32, height: i32) -> AppResult<Self> {
        if width < 2
            || height < 2
            || [rect.x, rect.y, rect.w, rect.h]
                .into_iter()
                .any(|value| !value.is_finite())
        {
            return Err("Toạ độ hoặc kích thước vùng che không hợp lệ.".into());
        }
        let x = (rect.x * f64::from(width) / 100.0).round_ties_even() as i32;
        let y = (rect.y * f64::from(height) / 100.0).round_ties_even() as i32;
        let (x, y) = (x.clamp(0, width - 2), y.clamp(0, height - 2));
        let w = ((rect.w * f64::from(width) / 100.0).round_ties_even() as i32).clamp(2, width - x);
        let h =
            ((rect.h * f64::from(height) / 100.0).round_ties_even() as i32).clamp(2, height - y);
        Ok(Self { x, y, w, h })
    }

    pub fn preset(region: MaskRegion, width: i32, height: i32) -> AppResult<Self> {
        if width < 2 || height < 2 {
            return Err("Khung hình quá nhỏ để che phụ đề.".into());
        }
        let h = match region {
            MaskRegion::BottomThick => (f64::from(height) * 0.22) as i32,
            MaskRegion::Center => (f64::from(height) * 0.16) as i32,
            _ => (f64::from(height) * 0.15) as i32,
        }
        .max(2)
        .min(height);
        let y = match region {
            MaskRegion::BottomThick => height - h,
            MaskRegion::Top => ((f64::from(height) * 0.02) as i32).min(height - h),
            MaskRegion::Center => (height - h) / 2,
            _ => (height - h - (f64::from(height) * 0.015) as i32).max(0),
        };
        Ok(Self {
            x: 0,
            y,
            w: width,
            h,
        })
    }
}

pub struct MaskFilter<'a> {
    pub style: MaskStyle,
    pub key: &'a str,
    pub blur_strength: i32,
    pub feather: i32,
    pub enable: Option<&'a str>,
    pub color: &'a str,
}
impl Default for MaskFilter<'_> {
    fn default() -> Self {
        Self {
            style: MaskStyle::Blur,
            key: "m",
            blur_strength: 18,
            feather: 0,
            enable: None,
            color: "black@0.88",
        }
    }
}

impl MaskFilter<'_> {
    pub fn build(&self, input: &str, output: &str, rect: MaskBox) -> AppResult<String> {
        if rect.w < 2 || rect.h < 2 || rect.x < 0 || rect.y < 0 {
            return Err("Vùng che phải nằm trong khung và có kích thước từ 2 px.".into());
        }
        if self.style != MaskStyle::Blur {
            let fill = match self.style {
                MaskStyle::ColorBox => self.color,
                MaskStyle::Gradient => "black@0.9",
                _ => "black@0.88",
            };
            if fill.is_empty()
                || !fill
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"#_.@".contains(&byte))
            {
                return Err("Màu vùng che không hợp lệ.".into());
            }
            return Ok(format!(
                "[{input}]drawbox=x={}:y={}:w={}:h={}:color={fill}:t=fill[{output}]",
                rect.x, rect.y, rect.w, rect.h
            ));
        }
        let key = self.key;
        let crop_w = rect.w.max(2) & !1;
        let crop_h = rect.h.max(2) & !1;
        let radius = self.blur_strength.min(crop_w.min(crop_h) / 2 - 1).max(1);
        let gate = self
            .enable
            .map_or(String::new(), |enable| format!(":enable='{enable}'"));
        let prefix = format!(
            "[{input}]split[base{key}][crop{key}];[crop{key}]crop={crop_w}:{crop_h}:{}:{}:exact=1,format=yuv444p,boxblur={radius}:2",
            rect.x, rect.y
        );
        if self.feather <= 0 {
            Ok(format!(
                "{prefix}[blur{key}];[base{key}][blur{key}]overlay={}:{}{gate}[{output}]",
                rect.x, rect.y
            ))
        } else {
            Ok(format!(
                "{prefix},format=yuva444p[raw{key}];color=c=black:s={}x{}:r=1:d=1,format=gray,geq=lum='255*min(1,min(min(X,W-1-X),min(Y,H-1-Y))/{})'[alpha{key}];[raw{key}][alpha{key}]alphamerge[blur{key}];[base{key}][blur{key}]overlay={}:{}{gate}[{output}]",
                crop_w, crop_h, self.feather, rect.x, rect.y
            ))
        }
    }
}

pub fn path_for_filter(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .replace(':', "\\:")
        .replace('\'', "\\'")
}

pub struct TemporaryDirectory {
    path: PathBuf,
}
impl TemporaryDirectory {
    pub fn new(paths: &AppPaths, prefix: &str) -> AppResult<Self> {
        let root = paths
            .workspace
            .as_ref()
            .map_or_else(std::env::temp_dir, |workspace| workspace.join(TEMP_FOLDER));
        Self::new_in(&root, prefix)
    }
    pub fn new_in(root: &Path, prefix: &str) -> AppResult<Self> {
        if prefix.is_empty()
            || !prefix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err("Tiền tố thư mục tạm không hợp lệ.".into());
        }
        std::fs::create_dir_all(root)?;
        let path = root.join(format!("{prefix}-{}", platform::new_id()?));
        std::fs::create_dir(&path)?;
        Ok(Self { path })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}
impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("Không dọn được thư mục media tạm: {error}");
        }
    }
}
