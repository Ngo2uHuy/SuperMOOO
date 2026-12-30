use super::egui;
use crate::backend::{Backend, Event, Events, keyword_backend::USER_AGENT};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    time::Duration,
};
use supermooo_core::AppResult;
use supermooo_infrastructure::{
    cancellation::Cancellation,
    network::{account_route::read_body, router::parse_web_url},
    process::StdinWriter,
};
use supermooo_media::{ffmpeg::FfmpegJob, overlay::TemporaryDirectory};
use tokio::io::AsyncWriteExt;

const WIDTH: usize = 200;
const HEIGHT: usize = 112;
const MAX_CONCURRENT: usize = 6;
const MAX_BATCH: usize = 100;
const MAX_CACHED: usize = 500;

#[derive(Default)]
pub(super) struct State {
    pending: VecDeque<String>,
    running: HashSet<String>,
    images: HashMap<String, egui::TextureHandle>,
    cached: VecDeque<String>,
    cancel: Cancellation,
}

impl Drop for State {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl State {
    pub(super) fn clear_pending(&mut self) {
        self.pending.clear();
    }

    pub(super) fn queue(&mut self, rows: &[Value]) {
        for url in rows.iter().filter_map(thumbnail_url).take(MAX_BATCH) {
            if self.pending.len() >= MAX_CACHED {
                break;
            }
            if !self.images.contains_key(url)
                && !self.running.contains(url)
                && !self.pending.iter().any(|queued| queued == url)
            {
                self.pending.push_back(url.to_owned());
            }
        }
    }

    pub(super) fn start(
        &mut self,
        backend: &Arc<Backend>,
        runtime: &tokio::runtime::Handle,
        events: &Events,
    ) {
        while self.running.len() < MAX_CONCURRENT {
            let Some(url) = self.pending.pop_front() else {
                break;
            };
            self.running.insert(url.clone());
            let backend = backend.clone();
            let events = events.clone();
            let cancel = self.cancel.clone();
            runtime.spawn(async move {
                let image = fetch(&backend, &url, &cancel).await.ok();
                events.send(Event::DownloadThumbnail(url, image));
            });
        }
    }

    pub(super) fn received(
        &mut self,
        context: &egui::Context,
        url: String,
        image: Option<egui::ColorImage>,
    ) {
        self.running.remove(&url);
        if let Some(image) = image {
            if self.cached.len() == MAX_CACHED
                && let Some(oldest) = self.cached.pop_front()
            {
                self.images.remove(&oldest);
            }
            let texture =
                context.load_texture("Ảnh video S09", image, egui::TextureOptions::LINEAR);
            self.cached.push_back(url.clone());
            self.images.insert(url, texture);
        }
    }

    pub(super) fn show(&self, ui: &mut egui::Ui, row: &Value) {
        let size = egui::vec2(WIDTH as f32 / 2.0, HEIGHT as f32 / 2.0);
        if let Some(texture) = thumbnail_url(row).and_then(|url| self.images.get(url)) {
            ui.image((texture.id(), size));
        } else {
            ui.allocate_space(size);
        }
    }
}

fn thumbnail_url(row: &Value) -> Option<&str> {
    if row["directory"].as_bool() == Some(true) {
        return None;
    }
    row["thumbnail"]
        .as_str()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            row["thumbnails"]
                .as_array()?
                .iter()
                .rev()
                .find_map(|item| item["url"].as_str().filter(|value| !value.is_empty()))
        })
        .filter(|value| value.len() <= 8192)
}

async fn fetch(backend: &Backend, url: &str, cancel: &Cancellation) -> AppResult<egui::ColorImage> {
    let url = parse_web_url(url)?;
    let body = {
        let lease = backend.network.acquire(cancel).await?;
        let request = lease
            .client
            .get(url)
            .header("User-Agent", USER_AGENT)
            .timeout(Duration::from_secs(20));
        lease
            .run(read_body(request, 4 * 1024 * 1024, cancel), cancel)
            .await?
    };
    let format = match body.as_slice() {
        [0xff, 0xd8, 0xff, ..] => "jpeg_pipe",
        [137, 80, 78, 71, 13, 10, 26, 10, ..] => "png_pipe",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => "webp_pipe",
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => "gif",
        _ => return Err("Định dạng ảnh thu nhỏ chưa hỗ trợ.".into()),
    };
    let work = TemporaryDirectory::new(&backend.paths, "aivs-download-thumb")?;
    let output = work.path().join("thumb.rgb");
    let scale = format!(
        "scale={WIDTH}:{HEIGHT}:force_original_aspect_ratio=decrease,pad={WIDTH}:{HEIGHT}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1"
    );
    let args = [
        "-protocol_whitelist",
        "pipe",
        "-max_pixels",
        "16777216",
        "-f",
        format,
        "-threads",
        "1",
        "-filter_threads",
        "1",
        "-i",
        "pipe:0",
        "-frames:v",
        "1",
        "-vf",
        &scale,
        "-an",
        "-c:v",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-f",
        "rawvideo",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    let mut job = FfmpegJob::new(args, Some(output.clone()), None, "Ảnh video S09");
    job.light = true;
    let writer: StdinWriter = Box::new(move |mut pipe| {
        Box::pin(async move {
            if let Err(error) = pipe.write_all(&body).await
                && error.kind() != std::io::ErrorKind::BrokenPipe
            {
                return Err(error.into());
            }
            Ok(())
        })
    });
    tokio::time::timeout(
        Duration::from_secs(10),
        backend
            .ffmpeg
            .run_with_stdin(job, None, cancel, Some(writer)),
    )
    .await??;
    let pixels = tokio::fs::read(output).await?;
    if pixels.len() != WIDTH * HEIGHT * 3 {
        return Err("Dữ liệu ảnh thu nhỏ không hợp lệ.".into());
    }
    Ok(egui::ColorImage::from_rgb([WIDTH, HEIGHT], &pixels))
}
