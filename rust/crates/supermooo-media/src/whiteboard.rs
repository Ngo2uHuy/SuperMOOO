use crate::ffmpeg::{FfmpegJob, FfmpegRunner};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::AppResult;
use supermooo_infrastructure::{cancellation::Cancellation, process::StdinWriter};
use tokio::io::AsyncWriteExt;

pub const GOLD_PEN: &[u8] =
    include_bytes!("../../../../src/SuperMOOO.Media/Assets/whiteboard/hand_gold_pen.png");
const GOLD_PEN_TIP: (f64, f64) = (150.0, 130.0);
const CELL: usize = 8;

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Hand {
    None,
    #[default]
    GoldPen,
    Custom,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DrawingOptions {
    pub draw_speed: f64,
    pub color_fade_sec: f64,
    pub tail_hold_sec: f64,
    pub hand: Hand,
    pub custom_hand_path: Option<PathBuf>,
}

impl Default for DrawingOptions {
    fn default() -> Self {
        Self {
            draw_speed: 1.0,
            color_fade_sec: 0.8,
            tail_hold_sec: 0.4,
            hand: Hand::GoldPen,
            custom_hand_path: None,
        }
    }
}

impl DrawingOptions {
    pub fn validate(&self) -> AppResult<()> {
        if !(0.5..=3.0).contains(&self.draw_speed)
            || !(0.0..=3.0).contains(&self.color_fade_sec)
            || !(0.0..=2.0).contains(&self.tail_hold_sec)
        {
            return Err(
                "Tốc độ vẽ, thời gian chuyển màu hoặc giữ cuối cảnh ngoài giới hạn.".into(),
            );
        }
        if self.hand == Hand::Custom
            && !self
                .custom_hand_path
                .as_ref()
                .is_some_and(|path| path.is_file())
        {
            return Err("Chọn ảnh tay vẽ tùy chỉnh.".into());
        }
        Ok(())
    }
}

pub struct Drawing<'a> {
    pub image: &'a Path,
    pub decoder: &'static str,
    pub size: (usize, usize),
    pub fps: i32,
    pub narration_seconds: f64,
    pub options: &'a DrawingOptions,
    pub work: &'a Path,
}

pub async fn prepare(
    ffmpeg: &FfmpegRunner,
    drawing: Drawing<'_>,
    hand: Option<Arc<HandSprite>>,
    cancel: &Cancellation,
) -> AppResult<StdinWriter> {
    let (w, h) = drawing.size;
    let args = vec![
        "-f".into(), "lavfi".into(), "-i".into(), format!("color=white:s={w}x{h}:d=1").into(),
        "-f".into(), "image2".into(), "-pattern_type".into(), "none".into(),
        "-c:v".into(), drawing.decoder.into(), "-i".into(), drawing.image.as_os_str().into(),
        "-filter_complex".into(),
        format!("[1:v]scale={w}:{h}:force_original_aspect_ratio=decrease[art];[0:v][art]overlay=(W-w)/2:(H-h)/2:format=auto,format=bgra").into(),
    ];
    let color = read_bgra(
        ffmpeg,
        args,
        drawing.work.join("art.bgra"),
        w * h * 4,
        cancel,
    )
    .await?;
    let fps = f64::from(drawing.fps);
    let seconds = drawing.narration_seconds + drawing.options.tail_hold_sec;
    let total_frames = (seconds * fps).ceil() as usize;
    let fade = drawing.options.color_fade_sec;
    let draw = ((drawing.narration_seconds * 0.6).clamp(1.2, 10.0) / drawing.options.draw_speed)
        .min(seconds - fade - 0.2)
        .max(0.5);
    let fade = fade.min((seconds - draw - 0.1).max(0.0));
    let motion_frames = (((draw + fade) * fps).ceil() as usize).min(total_frames.saturating_sub(1));
    let cancel = cancel.clone();
    Ok(Box::new(move |mut stdin| {
        Box::pin(async move {
            let mut canvas = Canvas::new(color, w, h, hand, &cancel)?;
            for frame in 0..motion_frames {
                cancel.check()?;
                let time = frame as f64 / fps;
                canvas.compose(frame, time, draw, fade);
                stdin.write_all(&canvas.output).await?;
            }
            stdin.write_all(&canvas.color).await?;
            Ok(())
        })
    }))
}

pub struct HandSprite {
    pixels: Vec<u8>,
    width: usize,
    height: usize,
    tip: (f64, f64),
}

pub async fn read_hand(
    ffmpeg: &FfmpegRunner,
    probe: &crate::probe::MediaProbe,
    options: &DrawingOptions,
    work: &Path,
    cancel: &Cancellation,
) -> AppResult<Option<Arc<HandSprite>>> {
    let (path, tip) = match options.hand {
        Hand::None => return Ok(None),
        Hand::GoldPen => {
            let path = work.join("hand-gold.png");
            tokio::fs::write(&path, GOLD_PEN).await?;
            (path, GOLD_PEN_TIP)
        }
        Hand::Custom => {
            let path = options
                .custom_hand_path
                .as_ref()
                .ok_or("Chọn ảnh tay vẽ tùy chỉnh.")?;
            let tip = read_tip(&path.with_extension("json")).await?;
            (path.clone(), tip)
        }
    };
    let source = probe
        .probe(&path, cancel)
        .await?
        .video
        .ok_or("Ảnh tay vẽ không hợp lệ.")?;
    if source.width <= 0 || source.height <= 0 {
        return Err("Kích thước ảnh tay vẽ không hợp lệ.".into());
    }
    let scale = (540.0 / f64::from(source.height)).min(1920.0 / f64::from(source.width));
    let width = (f64::from(source.width) * scale).round().max(1.0) as usize;
    let height = (f64::from(source.height) * scale).round().max(1.0) as usize;
    let args = vec![
        "-i".into(),
        path.into_os_string(),
        "-vf".into(),
        format!("scale={width}:{height}:flags=lanczos,format=bgra").into(),
    ];
    let pixels = read_bgra(
        ffmpeg,
        args,
        work.join("hand.bgra"),
        width * height * 4,
        cancel,
    )
    .await?;
    Ok(Some(Arc::new(HandSprite {
        pixels,
        width,
        height,
        tip: (tip.0 * scale, tip.1 * scale),
    })))
}

async fn read_tip(path: &Path) -> AppResult<(f64, f64)> {
    let data = match tokio::fs::metadata(path).await {
        Ok(info) if info.len() <= 4096 => tokio::fs::read(path).await?,
        Ok(_) => return Err("Cấu hình đầu bút vượt 4 KiB.".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((0.0, 0.0)),
        Err(error) => return Err(error.into()),
    };
    let value: serde_json::Value = serde_json::from_slice(&data)?;
    Ok((
        value["tipX"].as_f64().unwrap_or(0.0).clamp(0.0, 16_384.0),
        value["tipY"].as_f64().unwrap_or(0.0).clamp(0.0, 16_384.0),
    ))
}

async fn read_bgra(
    ffmpeg: &FfmpegRunner,
    mut args: Vec<OsString>,
    output: PathBuf,
    len: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<u8>> {
    args.extend(
        [
            "-frames:v",
            "1",
            "-an",
            "-pix_fmt",
            "bgra",
            "-threads:v",
            "1",
            "-f",
            "rawvideo",
        ]
        .map(Into::into),
    );
    let mut job = FfmpegJob::new(args, Some(output.clone()), None, "Giải mã ảnh vẽ tay");
    job.light = true;
    ffmpeg.run(job, None, cancel).await?;
    let pixels = tokio::fs::read(output).await?;
    if pixels.len() != len {
        return Err("FFmpeg trả khung BGRA sai kích thước.".into());
    }
    Ok(pixels)
}

fn sketch(
    bgra: &[u8],
    width: usize,
    height: usize,
    cancel: &Cancellation,
) -> AppResult<(Vec<u8>, Vec<usize>)> {
    let luminance: Vec<u8> = bgra
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| {
            ((77 * u16::from(pixel[2]) + 150 * u16::from(pixel[1]) + 29 * u16::from(pixel[0])) >> 8)
                as u8
        })
        .collect();
    let columns = width.div_ceil(CELL);
    let rows = height.div_ceil(CELL);
    let mut occupied = vec![false; columns * rows];
    let mut ink = vec![255; width * height];
    for y in 0..height {
        cancel.check()?;
        for x in 0..width {
            let index = y * width + x;
            let luminance_at = |index| i32::from(luminance[index]);
            let interior = x > 0 && x + 1 < width && y > 0 && y + 1 < height;
            let edge = || {
                let a = luminance_at(index - width - 1);
                let b = luminance_at(index - width);
                let c = luminance_at(index - width + 1);
                let d = luminance_at(index - 1);
                let f = luminance_at(index + 1);
                let g = luminance_at(index + width - 1);
                let h = luminance_at(index + width);
                let k = luminance_at(index + width + 1);
                let gx = c + 2 * f + k - a - 2 * d - g;
                let gy = g + 2 * h + k - a - 2 * b - c;
                gx.abs() + gy.abs() > 90
            };
            if luminance[index] < 110 || interior && edge() {
                ink[index] = luminance[index].min(50);
                occupied[y / CELL * columns + x / CELL] = true;
            }
        }
    }
    let order = stroke_order(occupied, columns, rows, cancel)?;
    Ok((ink, order))
}

fn stroke_order(
    mut occupied: Vec<bool>,
    columns: usize,
    rows: usize,
    cancel: &Cancellation,
) -> AppResult<Vec<usize>> {
    const DIRECTIONS: [(i32, i32); 8] = [
        (1, 0),
        (0, 1),
        (-1, 0),
        (0, -1),
        (1, 1),
        (-1, 1),
        (1, -1),
        (-1, -1),
    ];
    let mut remaining = occupied.iter().filter(|cell| **cell).count();
    let mut ordered = Vec::with_capacity(remaining);
    let Some(mut current) = occupied.iter().position(|cell| *cell) else {
        return Ok(ordered);
    };
    let (mut dx, mut dy) = (0, 0);
    loop {
        cancel.check()?;
        occupied[current] = false;
        ordered.push(current);
        remaining -= 1;
        if remaining == 0 {
            return Ok(ordered);
        }
        let (cx, cy) = ((current % columns) as i32, (current / columns) as i32);
        let candidate = |x: i32, y: i32| {
            if x < 0 || y < 0 || x >= columns as i32 || y >= rows as i32 {
                return None;
            }
            let i = y as usize * columns + x as usize;
            occupied[i].then_some(i)
        };
        let mut best = None;
        let mut score = f64::NEG_INFINITY;
        for (x, y) in DIRECTIONS {
            if let Some(index) = candidate(cx + x, cy + y) {
                let diagonal = x != 0 && y != 0;
                let value = f64::from(x * dx + y * dy) / f64::from(x * x + y * y).sqrt()
                    - if diagonal { 0.15 } else { 0.0 };
                if value > score {
                    score = value;
                    best = Some((index, x, y));
                }
            }
        }
        if let Some((index, x, y)) = best {
            (current, dx, dy) = (index, x, y);
            continue;
        }
        for radius in 2..=columns.max(rows) as i32 {
            let horizontal =
                (-radius..=radius).flat_map(|offset| [(offset, -radius), (offset, radius)]);
            let vertical =
                (-radius + 1..radius).flat_map(|offset| [(-radius, offset), (radius, offset)]);
            if let Some((_, index)) = horizontal
                .chain(vertical)
                .filter_map(|(x, y)| Some((x * x + y * y, candidate(cx + x, cy + y)?)))
                .min_by_key(|(distance, _)| *distance)
            {
                best = Some((index, 0, 0));
                break;
            }
        }
        (current, dx, dy) = best.ok_or("Không xác định được thứ tự nét vẽ.")?;
    }
}

struct Canvas {
    width: usize,
    height: usize,
    color: Vec<u8>,
    output: Vec<u8>,
    paper: Vec<u8>,
    ink: Vec<u8>,
    order: Vec<usize>,
    shown: usize,
    target: (f64, f64),
    pen: (f64, f64),
    last_tip: (f64, f64),
    hand: Option<Arc<HandSprite>>,
    previous_hand: Option<(usize, usize, usize, usize)>,
}

impl Canvas {
    fn new(
        color: Vec<u8>,
        width: usize,
        height: usize,
        hand: Option<Arc<HandSprite>>,
        cancel: &Cancellation,
    ) -> AppResult<Self> {
        let (ink, order) = sketch(&color, width, height, cancel)?;
        let start = (
            width as f64 * 0.95,
            height as f64 + hand.as_ref().map_or(0.0, |hand| hand.tip.1 * 0.3),
        );
        Ok(Self {
            width,
            height,
            ink,
            order,
            output: vec![255; color.len()],
            paper: vec![255; color.len()],
            color,
            shown: 0,
            pen: start,
            target: start,
            last_tip: start,
            hand,
            previous_hand: None,
        })
    }

    fn compose(&mut self, frame: usize, time: f64, draw: f64, fade: f64) {
        if time < draw {
            if let Some((x, y, end_x, end_y)) = self.previous_hand.take() {
                for row in y..end_y {
                    let start = (row * self.width + x) * 4;
                    let end = (row * self.width + end_x) * 4;
                    self.output[start..end].copy_from_slice(&self.paper[start..end]);
                }
            }
            let p = (time / draw).clamp(0.0, 1.0);
            let count = ((0.5 * p + 0.5 * smooth(p)) * self.order.len() as f64).round() as usize;
            self.draw_until(count);
            if self.hand.is_some() {
                self.pen.0 += (self.target.0 - self.pen.0) * 0.45;
                self.pen.1 += (self.target.1 - self.pen.1) * 0.45;
                self.last_tip = (
                    self.pen.0 + (frame as f64 * 0.9).sin() * 3.0,
                    self.pen.1 + (frame as f64 * 1.3).cos() * 3.0,
                );
                self.draw_hand(self.last_tip);
            }
        } else {
            self.draw_until(self.order.len());
            let alpha = if fade > 0.0 {
                ((time - draw) / fade).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let weight = (alpha * 256.0).round() as u16;
            for ((dst, &paper), &color) in self.output.iter_mut().zip(&self.paper).zip(&self.color)
            {
                *dst = ((u16::from(paper) * (256 - weight) + u16::from(color) * weight) >> 8) as u8;
            }
            if let Some(hand) = &self.hand {
                let p = smooth(alpha);
                let x =
                    self.last_tip.0 + (self.width as f64 + hand.tip.0 + 20.0 - self.last_tip.0) * p;
                let y = self.last_tip.1
                    + (self.height as f64 + hand.tip.1 + 20.0 - self.last_tip.1) * p;
                self.draw_hand((x, y));
            }
        }
    }

    fn draw_until(&mut self, count: usize) {
        let columns = self.width.div_ceil(CELL);
        let radius = CELL as f64 * 1.05;
        let inner = (radius - 0.5).powi(2);
        let outer = (radius + 0.5).powi(2);
        for &cell in &self.order[self.shown..count] {
            let (cx, cy) = (
                cell % columns * CELL + CELL / 2,
                cell / columns * CELL + CELL / 2,
            );
            for y in cy.saturating_sub(CELL + 2)..(cy + CELL + 2).min(self.height) {
                for x in cx.saturating_sub(CELL + 2)..(cx + CELL + 2).min(self.width) {
                    let pixel = y * self.width + x;
                    let ink = self.ink[pixel];
                    let squared =
                        (x as f64 + 0.5 - cx as f64).powi(2) + (y as f64 + 0.5 - cy as f64).powi(2);
                    if ink == 255 || squared >= outer {
                        continue;
                    }
                    let alpha = if squared <= inner {
                        255
                    } else {
                        ((radius + 0.5 - squared.sqrt()) * 255.0) as u16
                    };
                    let offset = pixel * 4;
                    let color = blend(ink, self.paper[offset], alpha);
                    self.paper[offset..offset + 3].fill(color);
                    self.output[offset..offset + 3].fill(color);
                }
            }
            self.target = (cx as f64, cy as f64);
        }
        self.shown = count;
    }

    fn draw_hand(&mut self, tip: (f64, f64)) {
        let Some(hand) = &self.hand else {
            return;
        };
        let origin_x = (tip.0 - hand.tip.0).round() as i32;
        let origin_y = (tip.1 - hand.tip.1).round() as i32;
        let x0 = origin_x.max(0) as usize;
        let y0 = origin_y.max(0) as usize;
        let x1 = (origin_x + hand.width as i32).clamp(0, self.width as i32) as usize;
        let y1 = (origin_y + hand.height as i32).clamp(0, self.height as i32) as usize;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        for y in y0..y1 {
            let src_y = (y as i32 - origin_y) as usize;
            for x in x0..x1 {
                let src = (src_y * hand.width + (x as i32 - origin_x) as usize) * 4;
                let dst = (y * self.width + x) * 4;
                let alpha = u16::from(hand.pixels[src + 3]);
                if alpha != 0 {
                    for c in 0..3 {
                        self.output[dst + c] =
                            blend(hand.pixels[src + c], self.output[dst + c], alpha);
                    }
                }
            }
        }
        self.previous_hand = Some((x0, y0, x1, y1));
    }
}

fn blend(foreground: u8, background: u8, alpha: u16) -> u8 {
    ((u16::from(foreground) * alpha + u16::from(background) * (255 - alpha) + 127) / 255) as u8
}

fn smooth(p: f64) -> f64 {
    p * p * (3.0 - 2.0 * p)
}
