use super::{Backend, whiteboard_backend::image_decoder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{ffi::OsString, sync::Arc};
use supermooo_core::{AppResult, platform};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    ffmpeg::{FfmpegJob, Progress},
    overlay::TemporaryDirectory,
};

pub(super) const JOB: &str = "livegame.theme";

#[derive(Clone, Deserialize, Serialize)]
pub struct BackgroundRequest {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

impl Backend {
    pub(super) async fn build_livegame_backgrounds(
        &self,
        request: BackgroundRequest,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let theme = self.paths.data_root.join("themes/temple");
        let work = TemporaryDirectory::new_in(&theme, "temple-bg")?;
        let folder = platform::new_id()?;
        let output = theme.join(&folder);
        let modes = [
            ("morning", "soft morning sunlight"),
            ("afternoon", "warm late afternoon sunlight"),
            ("night", "quiet night with glowing lanterns and candles"),
        ];
        for (index, (mode, light)) in modes.into_iter().enumerate() {
            cancel.check()?;
            let base = index as f64 / 3.0;
            if let Some(progress) = &progress {
                progress(base, &format!("Tạo nền {}/3", index + 1));
            }
            let prompt = format!(
                "Vertical Vietnamese Buddhist temple courtyard at {light}, tranquil hand painted cinematic illustration, symmetrical front view, distant golden Buddha altar centered at upper third, stone courtyard empty in lower half for game characters, no people, no text, no watermark, muted jade and antique gold palette"
            );
            let fetched = self
                .generate_image(
                    &prompt,
                    (1080, 1920),
                    (
                        request.provider.as_deref(),
                        request.model.as_deref(),
                        Some(24001),
                    ),
                    work.path(),
                    cancel,
                )
                .await?;
            let extension = match image_decoder(&fetched)? {
                "mjpeg" => "jpg",
                format => format,
            };
            let image = work.path().join(format!("{mode}.{extension}"));
            tokio::fs::rename(&fetched, &image).await?;
            let label = format!("Dựng nền {}/3", index + 1);
            let mut args: Vec<OsString> =
                ["-loop", "1", "-i"].into_iter().map(Into::into).collect();
            args.push(image.into_os_string());
            args.extend([
                "-an", "-vf", "scale=1080:1920:force_original_aspect_ratio=increase,crop=1080:1920,zoompan=z='1.015-0.015*cos(2*PI*on/600)':x='iw/2-iw/zoom/2':y='ih/2-ih/zoom/2':d=1:s=1080x1920:fps=30",
                "-t", "20", "-c:v", "libx264", "-preset", "veryfast", "-crf", "23",
                "-pix_fmt", "yuv420p", "-movflags", "+faststart",
            ].into_iter().map(OsString::from));
            let video = work.path().join(format!("{mode}.mp4"));
            let mut job = FfmpegJob::new(args, Some(video.clone()), Some(20.0), &label);
            job.replace_existing = false;
            let render_progress: Option<Progress> = progress.as_ref().map(|report| {
                let report = report.clone();
                Arc::new(move |fraction: f64, _: &str| {
                    report(base + (0.2 + 0.8 * fraction.clamp(0., 1.)) / 3.0, &label)
                }) as Progress
            });
            self.ffmpeg.run(job, render_progress, cancel).await?;
            let size = tokio::fs::metadata(video).await?.len();
            if !(1..=200 << 20).contains(&size) {
                return Err(format!("Video nền {mode} vượt giới hạn của overlay.").into());
            }
        }
        cancel.check()?;
        // Overlay đang mở giữ gói hiện tại. Phiên tiếp theo chỉ thấy thư mục đã dựng đủ ba nền.
        tokio::fs::rename(work.path(), &output).await?;
        cancel.check()?;
        supermooo_workflows::subtitles::atomic_write(
            &theme.join("active.json"),
            &serde_json::to_vec(&json!({ "folder":folder }))?,
        )?;
        if let Some(progress) = &progress {
            progress(1., "Đã tạo ba nền. Bắt đầu lại phiên để dùng gói mới.");
        }
        Ok(json!({"liveGame":"backgroundsCreated","folder":output}))
    }
}
