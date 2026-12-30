use super::{Backend, Events};
pub use dispatch::{JOB, PublishUpload};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use supermooo_core::AppResult;
use supermooo_infrastructure::{
    cancellation::{Cancellation, Cancelled},
    job_queue::{DeferredJob, PermanentJobError},
};
use supermooo_media::ffmpeg::Progress;
use supermooo_publishing::{
    dispatch,
    facebook_upload::FacebookUploader,
    http::{ErrorKind, PlatformError},
    instagram_upload::InstagramUploader,
    media_host::{self, MediaHost},
    tiktok_upload::TikTokUploader,
    traffic::RequestBlocked,
    upload::YouTubeUploader,
};

impl Backend {
    pub fn load_tiktok_creator(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        destination: String,
        events: Events,
    ) {
        let backend = self.clone();
        runtime.spawn(async move {
            let cancel = Cancellation::default();
            let result = async {
                let uploader =
                    TikTokUploader::new(backend.database.clone(), backend.oauth.traffic().clone());
                let (account, audited) = uploader.creator_account(&destination)?;
                let (route, token) = backend.oauth.authenticated_route(&account, &cancel).await?;
                let result = uploader
                    .creator_info(&route, &token, &account, audited, &cancel)
                    .await;
                let released = route.release().await;
                match (result, released) {
                    (Ok(info), Ok(())) => Ok(info),
                    (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
                    (Err(error), Err(release)) => {
                        Err(format!("{error}; giải phóng tuyến mạng: {release}").into())
                    }
                }
            }
            .await;
            events.send(super::Event::TikTokCreatorInfo(
                destination,
                result.map_err(|error: Box<dyn std::error::Error + Send + Sync>| error.to_string()),
            ));
        });
    }
    pub fn submit_publish_upload(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        publication_id: &str,
        events: Events,
    ) -> AppResult<String> {
        self.ensure_queue(runtime, events);
        self.enqueue_publish(&PublishUpload {
            publication_id: publication_id.into(),
            automatic: false,
        })
    }

    fn enqueue_publish(&self, request: &PublishUpload) -> AppResult<String> {
        let job_id = supermooo_core::platform::new_id()?;
        self.queue.enqueue_transactional(&job_id, || {
            dispatch::enqueue(&self.database, request, &job_id)
        })?;
        Ok(job_id)
    }

    pub fn start_publish_dispatch_scheduler(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
    ) -> tokio::task::JoinHandle<()> {
        let backend = self.clone();
        runtime.spawn(async move {
            let period = Duration::from_secs(15);
            let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                timer.tick().await;
                let backend = backend.clone();
                let tick = tokio::task::spawn_blocking(move || -> AppResult<usize> {
                    let mut changed = dispatch::recover_ended(&backend.database)?;
                    for publication_id in
                        dispatch::due(&backend.database, supermooo_core::now_ms())?
                    {
                        let request = PublishUpload {
                            publication_id,
                            automatic: true,
                        };
                        match backend.enqueue_publish(&request) {
                            Ok(_) => changed += 1,
                            Err(error) => {
                                eprintln!("Không xếp bài {}: {error}", request.publication_id)
                            }
                        }
                    }
                    Ok(changed)
                })
                .await;
                match tick {
                    Ok(Ok(0)) => {}
                    Ok(Ok(_)) => events.send(super::Event::PublishingChanged),
                    Ok(Err(error)) => eprintln!("Không điều phối được bài đăng: {error}"),
                    Err(error) => eprintln!("Điều phối bài đăng bị gián đoạn: {error}"),
                }
            }
        })
    }

    pub async fn execute_publish_upload(
        &self,
        request: PublishUpload,
        job_id: &str,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let result = self
            .run_publish_upload(request, job_id, progress, cancel)
            .await;
        result.map_err(|error| {
            if error.is::<DeferredJob>() || error.is::<Cancelled>() || cancel.is_cancelled() {
                return error;
            }
            if let Some(blocked) = error.downcast_ref::<RequestBlocked>() {
                return DeferredJob {
                    at: blocked.retry_at.timestamp_millis(),
                    reason: blocked.to_string(),
                }
                .into();
            }
            if let Some(at) = error
                .downcast_ref::<PlatformError>()
                .and_then(|error| error.retry_at)
                && error.downcast_ref::<PlatformError>().is_some_and(|error| {
                    matches!(
                        error.kind,
                        ErrorKind::RateLimited | ErrorKind::QuotaExceeded
                    )
                })
            {
                return DeferredJob {
                    at: at.timestamp_millis(),
                    reason: error.to_string(),
                }
                .into();
            }
            if error.downcast_ref::<PlatformError>().is_some_and(|error| {
                matches!(error.kind, ErrorKind::Transient | ErrorKind::Timeout)
            }) {
                return error;
            }
            PermanentJobError(error.to_string()).into()
        })
    }

    async fn run_publish_upload(
        &self,
        request: PublishUpload,
        job_id: &str,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let id = &request.publication_id;
        let target = dispatch::target(&self.database, &request, job_id)?;
        if let Some(reason) = target.defer {
            return Err(DeferredJob {
                at: supermooo_core::now_ms() + 300_000,
                reason: reason.into(),
            }
            .into());
        }
        if target.min_free_mb > 0
            && let Ok(bytes) = supermooo_core::platform::disk_free_bytes(&self.paths.data_root)
            && bytes / 1_048_576 < target.min_free_mb
        {
            return Err(DeferredJob {
                at: supermooo_core::now_ms() + 600_000,
                reason: format!(
                    "Ổ dữ liệu còn {} MB (tối thiểu {} MB); tạm dừng upload.",
                    bytes / 1_048_576,
                    target.min_free_mb
                ),
            }
            .into());
        }
        let circuit = self.oauth.breaker().peek(&target.platform, &target.account);
        if !circuit.allowed {
            let at = circuit
                .retry_at
                .map(chrono::DateTime::<chrono::Utc>::from)
                .map(|at| at.timestamp_millis())
                .unwrap_or_else(|| supermooo_core::now_ms() + 60_000);
            return Err(DeferredJob {
                at,
                reason: circuit
                    .reason
                    .unwrap_or_else(|| "Tài khoản đang tạm ngắt.".into()),
            }
            .into());
        }
        if target.platform == "TikTok" {
            return self
                .execute_tiktok_upload(id, job_id, progress, cancel)
                .await;
        }
        if target.platform == "Facebook" {
            return self
                .execute_facebook_upload(id, job_id, progress, cancel)
                .await;
        }
        if target.platform == "Instagram" {
            return self
                .execute_instagram_upload(id, job_id, progress, cancel)
                .await;
        }
        let uploader = YouTubeUploader::new(self.database.clone());
        let (route, token) = self
            .oauth
            .authenticated_route(&target.account, cancel)
            .await?;
        let result = uploader
            .upload(
                &request.publication_id,
                job_id,
                &route,
                &token,
                Some(progress),
                cancel,
            )
            .await;
        let released = route.release().await;
        match (result, released) {
            (Ok(value), Ok(())) => Ok(value),
            (Err(error), Ok(())) => Err(error),
            (Ok(_), Err(error)) => Err(error),
            (Err(error), Err(release)) => {
                Err(format!("{error}; giải phóng tuyến mạng: {release}").into())
            }
        }
    }

    async fn execute_tiktok_upload(
        &self,
        id: &str,
        job_id: &str,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let uploader = TikTokUploader::new(self.database.clone(), self.oauth.traffic().clone());
        let video = uploader.video(id)?;
        let media = self.probe.probe(&video.path, cancel).await?;
        if media.video.is_none() {
            return Err("Tệp được chọn không có hình video TikTok.".into());
        }
        video.validate(Some(media.duration_seconds))?;
        let (route, token) = self
            .oauth
            .authenticated_route(&video.connection_id, cancel)
            .await?;
        let result = uploader
            .upload(
                id,
                job_id,
                video,
                media.duration_seconds,
                &route,
                &token,
                Some(progress),
                cancel,
            )
            .await;
        let released = route.release().await;
        match (result, released) {
            (Ok(value), Ok(())) => Ok(value),
            (Err(error), Ok(())) => Err(error),
            (Ok(_), Err(error)) => Err(error),
            (Err(error), Err(release)) => {
                Err(format!("{error}; giải phóng tuyến mạng: {release}").into())
            }
        }
    }

    async fn execute_facebook_upload(
        &self,
        id: &str,
        job_id: &str,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let uploader = FacebookUploader::new(self.database.clone(), self.oauth.traffic().clone());
        if let Some(post) = uploader.images(id)? {
            let (route, token) = self
                .oauth
                .authenticated_destination_route(&post.connection, &post.destination, cancel)
                .await?;
            let result = uploader
                .upload_images(post, job_id, &route, &token, progress, cancel)
                .await;
            let released = route.release().await;
            return match (result, released) {
                (Ok(value), Ok(())) => Ok(value),
                (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
                (Err(error), Err(release)) => {
                    Err(format!("{error}; giải phóng tuyến mạng: {release}").into())
                }
            };
        }
        let video = uploader.video(id)?;
        let media = self.probe.probe(&video.path, cancel).await?;
        if media.video.is_none() || !(3.0..=90.0).contains(&media.duration_seconds) {
            return Err("Facebook Reels cần hình video và thời lượng từ 3 đến 90 giây.".into());
        }
        let (route, token) = self
            .oauth
            .authenticated_destination_route(&video.connection, &video.destination, cancel)
            .await?;
        let result = uploader
            .upload(video, job_id, &route, &token, progress, cancel)
            .await;
        let released = route.release().await;
        match (result, released) {
            (Ok(value), Ok(())) => Ok(value),
            (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
            (Err(error), Err(release)) => {
                Err(format!("{error}; giải phóng tuyến mạng: {release}").into())
            }
        }
    }

    async fn execute_instagram_upload(
        &self,
        id: &str,
        job_id: &str,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let uploader = InstagramUploader::new(self.database.clone(), self.oauth.traffic().clone());
        let host = MediaHost::load(&self.database)?.ok_or(media_host::MISSING)?;
        if let Some(post) = uploader.images(id)? {
            let (route, token) = self
                .oauth
                .authenticated_destination_route(&post.connection, &post.destination, cancel)
                .await?;
            let result = uploader
                .upload_images(post, job_id, &host, &route, &token, progress, cancel)
                .await;
            let released = route.release().await;
            return match (result, released) {
                (Ok(value), Ok(())) => Ok(value),
                (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
                (Err(error), Err(release)) => {
                    Err(format!("{error}; giải phóng tuyến mạng: {release}").into())
                }
            };
        }
        let reel = uploader.video(id)?;
        let media = self.probe.probe(&reel.path, cancel).await?;
        if media.video.is_none() || !(3.0..=900.0).contains(&media.duration_seconds) {
            return Err(
                "Instagram Reels cần hình video và thời lượng từ 3 giây đến 15 phút.".into(),
            );
        }
        let (route, token) = self
            .oauth
            .authenticated_destination_route(&reel.connection, &reel.destination, cancel)
            .await?;
        let result = uploader
            .upload(reel, job_id, &host, &route, &token, progress, cancel)
            .await;
        let released = route.release().await;
        match (result, released) {
            (Ok(value), Ok(())) => Ok(value),
            (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
            (Err(error), Err(release)) => {
                Err(format!("{error}; giải phóng tuyến mạng: {release}").into())
            }
        }
    }

    pub fn start_publish_status_scheduler(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
    ) -> tokio::task::JoinHandle<()> {
        let backend = self.clone();
        runtime.spawn(async move {
            let mut timer = tokio::time::interval(Duration::from_secs(60));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                timer.tick().await;
                let youtube = YouTubeUploader::new(backend.database.clone());
                let tiktok =
                    TikTokUploader::new(backend.database.clone(), backend.oauth.traffic().clone());
                let facebook = FacebookUploader::new(
                    backend.database.clone(),
                    backend.oauth.traffic().clone(),
                );
                let instagram = InstagramUploader::new(
                    backend.database.clone(),
                    backend.oauth.traffic().clone(),
                );
                let read_youtube = youtube.clone();
                let read_tiktok = tiktok.clone();
                let read_facebook = facebook.clone();
                let read_instagram = instagram.clone();
                let due = match tokio::task::spawn_blocking(move || {
                    let now = supermooo_core::now_ms();
                    let mut due = Vec::new();
                    for (platform, rows) in [
                        ("YouTube", read_youtube.due_processing(now)),
                        ("TikTok", read_tiktok.due_processing(now)),
                    ] {
                        match rows {
                            Ok(rows) => due.extend(
                                rows.into_iter()
                                    .map(|(id, account)| (platform, id, account, None)),
                            ),
                            Err(error) => {
                                eprintln!("Không đọc được danh sách {platform} đang xử lý: {error}")
                            }
                        }
                    }
                    for (platform, rows) in [
                        ("Facebook", read_facebook.due_processing(now)),
                        ("Instagram", read_instagram.due_processing(now)),
                    ] {
                        match rows {
                            Ok(rows) => {
                                due.extend(rows.into_iter().map(|(id, account, destination)| {
                                    (platform, id, account, Some(destination))
                                }))
                            }
                            Err(error) => {
                                eprintln!("Không đọc được danh sách {platform} đang xử lý: {error}")
                            }
                        }
                    }
                    due
                })
                .await
                {
                    Ok(due) => due,
                    Err(error) => {
                        eprintln!("Theo dõi bài đăng bị gián đoạn: {error}");
                        continue;
                    }
                };
                for (platform, publication_id, connection_id, destination) in due {
                    let cancel = Cancellation::default();
                    let auth = if let Some(destination) = destination {
                        backend
                            .oauth
                            .authenticated_destination_route(&connection_id, &destination, &cancel)
                            .await
                    } else {
                        backend
                            .oauth
                            .authenticated_route(&connection_id, &cancel)
                            .await
                    };
                    let (route, token) = match auth {
                        Ok(value) => value,
                        Err(error) => {
                            eprintln!("Không đọc được token {platform}: {error}");
                            continue;
                        }
                    };
                    let changed = match platform {
                        "TikTok" => tiktok.poll(&publication_id, &route, &token, &cancel).await,
                        "Facebook" => {
                            facebook
                                .poll(&publication_id, &connection_id, &route, &token, &cancel)
                                .await
                        }
                        "Instagram" => {
                            instagram
                                .poll(&publication_id, &connection_id, &route, &token, &cancel)
                                .await
                        }
                        _ => {
                            youtube
                                .poll_status(&publication_id, &route, &token, &cancel)
                                .await
                        }
                    };
                    let _ = route.release().await;
                    match changed {
                        Ok(true) => events.send(super::Event::PublishingChanged),
                        Ok(false) => {}
                        Err(error) => eprintln!("Không cập nhật trạng thái {platform}: {error}"),
                    }
                }
            }
        })
    }
}
