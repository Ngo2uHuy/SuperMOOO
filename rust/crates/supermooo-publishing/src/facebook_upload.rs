use crate::{
    campaigns::raise,
    connections::read_publish_settings,
    http::{ErrorKind, PlatformError, request_json},
    meta_graph::{Graph, RESPONSE_LIMIT, caption, id_valid, verify_source},
    oauth_connect::connection_mode,
    oauth_provider::{META_API, OAuthProvider},
    traffic::{BlockReason, RequestBlocked, TrafficController},
    upload::Progress,
};
use chrono::{DateTime, Utc};
use reqwest::{
    Body,
    header::{CONTENT_LENGTH, CONTENT_TYPE, HeaderValue},
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use std::{path::PathBuf, sync::Arc, time::Duration};
use supermooo_core::{AppResult, now_ms, publishing::ConnectionMode};
use supermooo_data::{Database, settings::field};
use supermooo_infrastructure::{cancellation::Cancellation, network::account_route::AccountHttp};
use tokio::{
    fs::File,
    io::{AsyncSeekExt, SeekFrom},
};

const RUPLOAD: &str = "https://rupload.facebook.com/video-upload/v26.0";
const PLATFORM: &str = "Facebook";

const REQUIRED_SCOPES: [&str; 3] = [
    "pages_show_list",
    "pages_read_engagement",
    "pages_manage_posts",
];

#[derive(Clone)]
pub struct FacebookUploader {
    database: Database,
    traffic: Arc<TrafficController>,
}

pub struct Video {
    id: String,
    pub path: PathBuf,
    pub connection: String,
    pub destination: String,
    page: String,
    size: u64,
    sha256: String,
    title: String,
    caption: String,
    privacy: String,
    publish_at: Option<i64>,
    session: Option<String>,
    final_sent: bool,
    synthetic: bool,
}

pub struct ImageAsset {
    pub path: PathBuf,
    pub size: u64,
    mime: Option<&'static str>,
    sha256: String,
}

pub struct ImagePost {
    pub id: String,
    pub images: Vec<ImageAsset>,
    pub connection: String,
    pub destination: String,
    page: String,
    caption: String,
    session: Option<String>,
    final_sent: bool,
}

#[derive(Default)]
struct VideoStatus {
    bytes: u64,
    video: String,
    processing: String,
    publishing: String,
    publication: String,
    failed: bool,
}

impl VideoStatus {
    fn from_response(response: &Value) -> Option<Self> {
        let status = response.get("status")?.as_object()?;
        let text = |key: &str| {
            status
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let phase = |name: &str, key: &str| {
            status
                .get(name)
                .and_then(|value| value.get(key))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let uploading = status.get("uploading_phase");
        let bytes = uploading
            .and_then(|phase| {
                phase
                    .get("bytes_transfered")
                    .or_else(|| phase.get("bytes_transferred"))
            })
            .and_then(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()))
            .unwrap_or_default();
        let video = text("video_status");
        let processing = phase("processing_phase", "status");
        let publishing = phase("publishing_phase", "status");
        let publication = phase("publishing_phase", "publish_status");
        let failed = matches!(video.as_str(), "error" | "upload_failed")
            || [
                processing.as_str(),
                publishing.as_str(),
                publication.as_str(),
            ]
            .contains(&"error")
            || phase("uploading_phase", "status") == "error"
            || ["processing_phase", "publishing_phase"].iter().any(|key| {
                status
                    .get(*key)
                    .and_then(|phase| phase.get("error"))
                    .is_some_and(|value| !value.is_null())
            });
        Some(Self {
            bytes,
            video,
            processing,
            publishing,
            publication,
            failed,
        })
    }

    fn publish_requested(&self) -> bool {
        matches!(
            self.publishing.as_str(),
            "in_progress" | "complete" | "completed"
        ) || matches!(self.publication.as_str(), "published" | "scheduled")
            || self.draft_ready()
    }

    fn draft_ready(&self) -> bool {
        self.processed()
            && self.publication == "draft"
            && matches!(self.publishing.as_str(), "" | "not_started")
    }

    fn processed(&self) -> bool {
        self.video == "ready" || matches!(self.processing.as_str(), "complete" | "completed")
    }
}

impl FacebookUploader {
    pub fn new(database: Database, traffic: Arc<TrafficController>) -> Self {
        Self { database, traffic }
    }

    pub fn video(&self, id: &str) -> AppResult<Video> {
        let db = self.database.open_read_only()?;
        let (video, account_status, scopes, attributes, confirmed_total): (Video, String, Option<String>, String, Option<i64>) = db.query_row(
            "SELECT a.stored_path,a.size_bytes,a.sha256,d.connection_id,d.id,d.remote_id,p.title,p.description,p.tags_json,p.privacy,
                    CASE WHEN p.use_native_schedule=1 THEN p.scheduled_at END,p.upload_session_uri,p.final_chunk_sent_at IS NOT NULL,
                    p.contains_synthetic_media,c.api_status,c.scopes,d.attributes_json,p.upload_bytes_total
             FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id JOIN pub_connections c ON c.id=d.connection_id
             JOIN pub_media_assets a ON a.id=(SELECT id FROM pub_media_assets WHERE content_item_id=p.content_item_id AND kind='Video' ORDER BY id LIMIT 1)
             WHERE p.id=?1 AND d.platform='Facebook' AND c.platform='Facebook' AND d.enabled=1 AND d.removed_at IS NULL
               AND p.status IN ('Scheduled','RetryScheduled','Uploading') AND p.remote_id IS NULL",
            [id], |row| {
                let title: String = row.get(6)?;
                let description: String = row.get(7)?;
                let tags: String = row.get(8)?;
                Ok((Video {
                    id: id.into(), path: PathBuf::from(row.get::<_,String>(0)?), size: row.get::<_,i64>(1)?.max(0) as u64,
                    sha256: row.get(2)?, connection: row.get(3)?, destination: row.get(4)?, page: row.get(5)?,
                    caption: caption(&title, &description, &tags), title,
                    privacy: row.get(9)?, publish_at: row.get(10)?, session: row.get(11)?,
                    final_sent: row.get(12)?, synthetic: row.get(13)?,
                }, row.get(14)?, row.get(15)?, row.get(16)?, row.get(17)?))
            },
        ).optional()?.ok_or("Bài Facebook thiếu video hoặc không còn chờ upload.")?;
        if account_status != "Connected" {
            return Err("Tài khoản Facebook chưa kết nối API hoặc cần kết nối lại ở S23.".into());
        }
        let scopes = scopes.as_deref().unwrap_or_default();
        for required in REQUIRED_SCOPES {
            if !scopes
                .split(|ch: char| ch == ',' || ch.is_whitespace())
                .any(|scope| scope == required)
            {
                return Err(format!(
                    "Tài khoản Facebook thiếu quyền {required}. Kết nối lại ở S23."
                )
                .into());
            }
        }
        let attributes: Value = serde_json::from_str(&attributes)?;
        if field(&attributes, "canPublish")
            .is_some_and(|value| value == false || value.as_str() == Some("false"))
        {
            return Err("Tài khoản không có quyền tạo nội dung cho Page Facebook.".into());
        }
        if !id_valid(&video.page) {
            return Err("Mã Page Facebook đã lưu không hợp lệ.".into());
        }
        let is_video = video
            .path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("mp4") || extension.eq_ignore_ascii_case("mov")
            });
        if !is_video
            || video.size == 0
            || !std::fs::metadata(&video.path)
                .is_ok_and(|meta| meta.is_file() && meta.len() == video.size)
            || confirmed_total.is_some_and(|total| total < 0 || total as u64 != video.size)
        {
            return Err(
                "Facebook Reels cần file MP4 hoặc MOV còn nguyên và đúng kích thước trong kho."
                    .into(),
            );
        }
        if !matches!(video.privacy.as_str(), "Public" | "Private") {
            return Err("Facebook Page chỉ nhận bài Công khai hoặc Riêng tư (bản nháp).".into());
        }
        if video.caption.is_empty() {
            return Err("Cần tiêu đề hoặc mô tả cho Facebook Reels.".into());
        }
        if let Some(at) = video.publish_at {
            if video.privacy != "Public" {
                return Err("Giờ hẹn Facebook chỉ dùng cho bài Công khai.".into());
            }
            if video.session.is_none()
                && !(10 * 60_000..=29 * 86_400_000).contains(&at.saturating_sub(now_ms()))
            {
                return Err("Facebook chỉ cho hẹn giờ từ 10 phút đến 29 ngày tới.".into());
            }
        }
        Ok(video)
    }

    pub fn images(&self, id: &str) -> AppResult<Option<ImagePost>> {
        let db = self.database.open_read_only()?;
        let row = db
            .query_row(
                "SELECT d.connection_id,d.id,d.remote_id,p.title,p.description,p.tags_json,
                        p.privacy,p.upload_session_uri,p.final_chunk_sent_at IS NOT NULL,
                        c.api_status,c.scopes,d.attributes_json,p.use_native_schedule
                 FROM pub_publications p
                 JOIN pub_destinations d ON d.id=p.destination_id
                 JOIN pub_connections c ON c.id=d.connection_id
                 WHERE p.id=?1 AND d.platform='Facebook' AND c.platform='Facebook'
                   AND d.enabled=1 AND d.removed_at IS NULL
                   AND p.status IN ('Scheduled','RetryScheduled','Uploading') AND p.remote_id IS NULL
                   AND EXISTS (SELECT 1 FROM pub_media_assets a
                               WHERE a.content_item_id=p.content_item_id AND a.kind='Image')",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        caption(
                            &row.get::<_, String>(3)?,
                            &row.get::<_, String>(4)?,
                            &row.get::<_, String>(5)?,
                        ),
                        row.get::<_, String>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, bool>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, Option<String>>(10)?,
                        row.get::<_, String>(11)?,
                        row.get::<_, bool>(12)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            connection,
            destination,
            page,
            caption,
            privacy,
            session,
            final_sent,
            account_status,
            scopes,
            attrs,
            native,
        )) = row
        else {
            return Ok(None);
        };
        if account_status != "Connected" {
            return Err("Tài khoản Facebook chưa kết nối API hoặc cần kết nối lại ở S23.".into());
        }
        let scopes = scopes.as_deref().unwrap_or_default();
        for required in REQUIRED_SCOPES {
            if !scopes
                .split(|ch: char| ch == ',' || ch.is_whitespace())
                .any(|scope| scope == required)
            {
                return Err(format!(
                    "Tài khoản Facebook thiếu quyền {required}. Kết nối lại ở S23."
                )
                .into());
            }
        }
        let attrs: Value = serde_json::from_str(&attrs)?;
        if field(&attrs, "canPublish")
            .is_some_and(|value| value == false || value.as_str() == Some("false"))
        {
            return Err("Tài khoản không có quyền tạo nội dung cho Page Facebook.".into());
        }
        if !id_valid(&page) {
            return Err("Mã Page Facebook không hợp lệ.".into());
        }
        if privacy != "Public" {
            return Err("Ảnh đăng lên Page Facebook phải để Công khai.".into());
        }
        if native {
            return Err("Ảnh Facebook dùng lịch của ứng dụng.".into());
        }
        if caption.is_empty() {
            return Err("Cần tiêu đề hoặc mô tả cho bài ảnh Facebook.".into());
        }
        let mut query = db.prepare(
            "SELECT stored_path,size_bytes,sha256 FROM pub_media_assets
             WHERE content_item_id=(SELECT content_item_id FROM pub_publications WHERE id=?1)
               AND kind='Image' ORDER BY id",
        )?;
        let images = query
            .query_map([id], |row| {
                let path = PathBuf::from(row.get::<_, String>(0)?);
                let size = row.get::<_, i64>(1)?.max(0) as u64;
                let mime = match path
                    .extension()
                    .and_then(|value| value.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "jpg" | "jpeg" => Some("image/jpeg"),
                    "png" => Some("image/png"),
                    _ => None,
                };
                Ok(ImageAsset {
                    path,
                    size,
                    mime,
                    sha256: row.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        if images.is_empty() || images.len() > 10 {
            return Err("Facebook nhận từ 1 đến 10 ảnh trong một bài.".into());
        }
        if images.iter().any(|image| {
            image.mime.is_none()
                || image.size == 0
                || image.size > 10 * 1024 * 1024
                || !std::fs::metadata(&image.path)
                    .is_ok_and(|meta| meta.is_file() && meta.len() == image.size)
        }) {
            return Err("Ảnh Facebook phải là JPG/JPEG/PNG và tối đa 10 MB mỗi ảnh.".into());
        }
        Ok(Some(ImagePost {
            id: id.into(),
            images,
            connection,
            destination,
            page,
            caption,
            session,
            final_sent,
        }))
    }

    pub async fn upload(
        &self,
        video: Video,
        job: &str,
        route: &AccountHttp,
        token: &str,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        route.ensure_account(&video.connection)?;
        let context = self.traffic.scope(PLATFORM, &video.connection, false);
        let graph = Graph {
            route,
            token,
            context: &context,
            cancel,
        };
        let file = verify_source(&video.path, video.size, &video.sha256, cancel).await?;
        self.claim(&video, job)?;
        let remote = route
            .run(self.transfer(&video, job, &graph, file, progress), cancel)
            .await?;
        self.complete(&video.id, job, &remote)?;
        Ok(json!({"publicationId":video.id,"remoteId":remote,"status":"Processing"}))
    }

    pub async fn upload_images(
        &self,
        post: ImagePost,
        job: &str,
        route: &AccountHttp,
        token: &str,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        route.ensure_account(&post.connection)?;
        let context = self.traffic.scope(PLATFORM, &post.connection, false);
        let graph = Graph {
            route,
            token,
            context: &context,
            cancel,
        };
        self.claim_images(&post, job)?;
        route
            .run(self.transfer_images(&post, job, &graph, progress), cancel)
            .await
    }

    async fn transfer_images(
        &self,
        post: &ImagePost,
        job: &str,
        graph: &Graph<'_>,
        progress: Progress,
    ) -> AppResult<Value> {
        if post.final_sent {
            return Err("Đã gửi lệnh đăng ảnh Facebook. Kiểm tra Page trước khi đăng lại.".into());
        }
        let page = graph
            .get(&format!("{META_API}/me?fields=id,category"))
            .await?;
        if page["id"].as_str() != Some(&post.page) || page.get("category").is_none() {
            return Err("Page token Facebook không thuộc Page đã chọn. Đồng bộ lại ở S23.".into());
        }
        let mut uploaded = match post.session.as_deref() {
            None => Vec::new(),
            Some(value) => {
                let value = value
                    .strip_prefix("photos:")
                    .ok_or("Phiên đăng ảnh Facebook không hợp lệ.")?;
                serde_json::from_str(value)?
            }
        };
        if uploaded.len() > post.images.len() || !uploaded.iter().all(|id: &String| id_valid(id)) {
            return Err("Số ảnh Facebook đã thay đổi trong lúc đăng.".into());
        }
        let total: u64 = post.images.iter().map(|image| image.size).sum();
        for (index, image) in post.images.iter().enumerate().skip(uploaded.len()) {
            progress(
                0.08 + 0.65 * index as f64 / post.images.len() as f64,
                "Đưa ảnh lên Facebook",
            );
            let file = verify_source(&image.path, image.size, &image.sha256, graph.cancel).await?;
            let result = graph
                .upload_file(
                    &format!("{META_API}/{}/photos", post.page),
                    "source",
                    &image.path,
                    (
                        file,
                        image.size,
                        image.mime.ok_or("Định dạng ảnh Facebook không hợp lệ.")?,
                    ),
                    &[("published", "false")],
                )
                .await?;
            let photo = result["id"]
                .as_str()
                .filter(|value| id_valid(value))
                .ok_or("Facebook không trả mã ảnh.")?;
            uploaded.push(photo.to_owned());
            self.save_image_session(post, job, &uploaded, total)?;
        }
        graph.route.reverify(graph.cancel).await?;
        self.mark_final(&post.id, job)?;
        progress(0.9, "Đang xuất bản ảnh Facebook");
        let attached = serde_json::to_string(
            &uploaded
                .iter()
                .map(|id| json!({"media_fbid": id}))
                .collect::<Vec<_>>(),
        )?;
        let response = graph
            .post(
                &format!("{META_API}/{}/feed", post.page),
                &[
                    ("message", post.caption.as_str()),
                    ("attached_media", attached.as_str()),
                ],
            )
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                return Err(format!(
                    "Mất phản hồi lệnh đăng ảnh Facebook; kiểm tra Page trước khi đăng lại: {error}"
                )
                .into());
            }
        };
        let remote = response["id"]
            .as_str()
            .filter(|value| id_valid(value) || image_post_id(value).is_some())
            .ok_or("Facebook không trả mã bài ảnh.")?;
        let remote = if remote.contains('_') {
            remote.to_owned()
        } else {
            format!("{}_{}", post.page, remote)
        };
        self.complete_image(&post.id, job, &remote)?;
        Ok(json!({"publicationId":post.id,"remoteId":remote,"status":"Processing"}))
    }

    async fn transfer(
        &self,
        video: &Video,
        job: &str,
        graph: &Graph<'_>,
        mut file: File,
        progress: Progress,
    ) -> AppResult<String> {
        let page = graph
            .get(&format!("{META_API}/me?fields=id,category"))
            .await?;
        if page["id"].as_str() != Some(&video.page) || page.get("category").is_none() {
            return Err("Page token Facebook không thuộc Page đã chọn. Đồng bộ lại ở S23.".into());
        }
        let mut session = video
            .session
            .as_deref()
            .map(parse_session)
            .transpose()?
            .map(str::to_owned);
        let mut offset = 0;
        if let Some(id) = session.as_deref() {
            let status = graph.status(id).await?;
            if let Some(status) = status
                .filter(|status| !matches!(status.video.as_str(), "expired" | "upload_failed"))
            {
                if status.failed {
                    return Err("Facebook không xử lý được video Reels.".into());
                }
                if status.publish_requested() {
                    return Ok(id.into());
                }
                offset = status.bytes.min(video.size);
            } else if video.final_sent {
                return Err("Phiên Reels không còn sau khi gửi lệnh xuất bản. Cần đối soát trước khi đăng lại.".into());
            } else {
                self.clear_session(&video.id, job)?;
                session = None;
            }
        } else if video.final_sent {
            return Err("Mất mã Reels sau khi gửi lệnh xuất bản.".into());
        }

        let endpoint = format!("{META_API}/{}/video_reels", video.page);
        let remote = if let Some(id) = session {
            id
        } else {
            graph.check_budget(&video.page, &video.connection).await?;
            let init = graph.post(&endpoint, &[("upload_phase", "start")]).await?;
            let id = init["video_id"]
                .as_str()
                .filter(|id| id_valid(id))
                .ok_or("Facebook không trả video_id hợp lệ khi khởi tạo Reels.")?;
            self.save_session(&video.id, job, id, video.size)?;
            id.into()
        };

        if offset < video.size {
            progress(
                offset as f64 / video.size as f64,
                "Đang tải lên Facebook Reels",
            );
            file.seek(SeekFrom::Start(offset)).await?;
            if let Err(error) = graph.upload_bytes(&remote, file, offset, video.size).await
                && (graph.cancel.is_cancelled()
                    || !graph.status(&remote).await.is_ok_and(|status| {
                        status.is_some_and(|status| status.bytes >= video.size && !status.failed)
                    }))
            {
                return Err(error);
            }
            self.save_progress(&video.id, job, video.size)?;
        }

        graph.route.reverify(graph.cancel).await?;
        self.mark_final(&video.id, job)?;
        let state = if video.privacy == "Private" {
            "DRAFT"
        } else if video.publish_at.is_some() {
            "SCHEDULED"
        } else {
            "PUBLISHED"
        };
        let mut form = vec![
            ("upload_phase", "finish"),
            ("video_id", remote.as_str()),
            ("title", video.title.trim()),
            ("description", video.caption.as_str()),
            ("video_state", state),
            (
                "is_ai_generated",
                if video.synthetic { "true" } else { "false" },
            ),
        ];
        let publish_at = video.publish_at.map(|at| (at / 1000).to_string());
        if let Some(at) = publish_at.as_deref() {
            form.push(("scheduled_publish_time", at));
        }
        let finished = graph.post(&endpoint, &form).await;
        match finished {
            Ok(response) if response["success"] == true => Ok(remote),
            result => {
                if !graph.cancel.is_cancelled()
                    && graph
                        .status(&remote)
                        .await
                        .is_ok_and(|status| status.is_some_and(|status| status.publish_requested()))
                {
                    return Ok(remote);
                }
                Err(result
                    .err()
                    .unwrap_or_else(|| "Facebook không xác nhận lệnh xuất bản Reels.".into()))
            }
        }
    }

    pub fn due_processing(&self, now: i64) -> AppResult<Vec<(String, String, String)>> {
        let db = self.database.open_read_only()?;
        let mut query = db.prepare(
            "SELECT p.id,d.connection_id,d.id FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id
             JOIN pub_connections c ON c.id=d.connection_id WHERE d.platform='Facebook' AND c.api_status='Connected'
               AND p.status IN ('Processing','Unknown') AND p.remote_id IS NOT NULL AND p.next_check_at<=?
             ORDER BY p.next_check_at,p.id LIMIT 50",
        )?;
        Ok(query
            .query_map([now], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<_, _>>()?)
    }

    pub async fn poll(
        &self,
        id: &str,
        account: &str,
        route: &AccountHttp,
        token: &str,
        cancel: &Cancellation,
    ) -> AppResult<bool> {
        route.ensure_account(account)?;
        let remote: String = self.database.open_read_only()?.query_row(
            "SELECT p.remote_id FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id
             WHERE p.id=?1 AND p.status IN ('Processing','Unknown') AND d.platform='Facebook' AND d.connection_id=?2",
            params![id,account], |row| row.get(0),
        )?;
        let context = self.traffic.scope(PLATFORM, account, false);
        let graph = Graph {
            route,
            token,
            context: &context,
            cancel,
        };
        let image = image_post_id(&remote).is_some();
        let outcome = if image {
            route.run(graph.image_status(&remote), cancel).await?
        } else {
            let status = route
                .run(graph.status(parse_session(&remote)?), cancel)
                .await?;
            reel_outcome(status)
        };
        let now = now_ms();
        let mut db = self.database.open()?;
        let tx = db.transaction()?;
        let changed = if let Some((state, detail)) = outcome {
            let changed = tx.execute(
                "UPDATE pub_publications SET status=?3,published_at=CASE WHEN ?3='Published' THEN COALESCE(published_at,?4) ELSE published_at END,
                   next_check_at=NULL,last_error=?5,updated_at=?4 WHERE id=?1 AND remote_id=?2 AND status IN ('Processing','Unknown')",
                params![id,remote,state,now,detail],
            )?;
            if changed == 1 {
                crate::campaigns::resolve(&tx, "PublishUnknown", id, now)?;
                if state == "Failed" {
                    raise(
                        &tx,
                        "PublishFailed",
                        id,
                        "Bài Facebook cần xử lý",
                        detail.unwrap_or_default(),
                        now,
                    )?;
                }
            }
            changed
        } else {
            tx.execute(
                "UPDATE pub_publications SET next_check_at=?3,processing_polls=processing_polls+1,updated_at=?4
                 WHERE id=?1 AND remote_id=?2 AND status IN ('Processing','Unknown')",
                params![id,remote,now+60_000,now],
            )?
        };
        tx.commit()?;
        Ok(changed == 1)
    }

    fn claim(&self, video: &Video, job: &str) -> AppResult<()> {
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if connection_mode(&read_publish_settings(&tx)?, &video.connection)?
            != ConnectionMode::OAuth
        {
            return Err("Tài khoản Facebook đã chuyển sang phiên web.".into());
        }
        changed(tx.execute(
            "UPDATE pub_publications SET status='Uploading',upload_bytes_total=?3,last_error=NULL,updated_at=?4
             WHERE id=?1 AND job_id=?2 AND remote_id IS NULL AND status IN ('Scheduled','RetryScheduled','Uploading')
               AND EXISTS (SELECT 1 FROM pub_destinations d JOIN pub_connections c ON c.id=d.connection_id
                           WHERE d.id=destination_id AND d.enabled=1 AND d.removed_at IS NULL AND d.connection_id=?5 AND c.api_status='Connected')",
            params![video.id,job,video.size as i64,now_ms(),video.connection],
        )?)?;
        tx.commit()?;
        Ok(())
    }

    fn claim_images(&self, post: &ImagePost, job: &str) -> AppResult<()> {
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if connection_mode(&read_publish_settings(&tx)?, &post.connection)? != ConnectionMode::OAuth
        {
            return Err("Tài khoản Facebook đã chuyển sang phiên web.".into());
        }
        let total: u64 = post.images.iter().map(|image| image.size).sum();
        changed(tx.execute(
            "UPDATE pub_publications SET status='Uploading',upload_bytes_total=?3,last_error=NULL,updated_at=?4
             WHERE id=?1 AND job_id=?2 AND remote_id IS NULL AND status IN ('Scheduled','RetryScheduled','Uploading')
               AND EXISTS (SELECT 1 FROM pub_destinations d JOIN pub_connections c ON c.id=d.connection_id
                           WHERE d.id=destination_id AND d.enabled=1 AND d.removed_at IS NULL AND d.connection_id=?5 AND c.api_status='Connected')",
            params![post.id,job,total as i64,now_ms(),post.connection],
        )?)?;
        tx.commit()?;
        Ok(())
    }

    fn save_image_session(
        &self,
        post: &ImagePost,
        job: &str,
        uploaded: &[String],
        total: u64,
    ) -> AppResult<()> {
        changed(self.database.open()?.execute(
            "UPDATE pub_publications SET upload_session_uri=?3,upload_bytes_total=?4,upload_bytes_confirmed=?5,
               upload_started_at=COALESCE(upload_started_at,?6),updated_at=?6
             WHERE id=?1 AND job_id=?2 AND status='Uploading' AND final_chunk_sent_at IS NULL",
            params![
                post.id,
                job,
                format!("photos:{}", serde_json::to_string(uploaded)?),
                total as i64,
                uploaded
                    .iter()
                    .enumerate()
                    .take(post.images.len())
                    .map(|(index, _)| post.images[index].size)
                    .sum::<u64>() as i64,
                now_ms()
            ],
        )?)
    }

    fn save_session(&self, id: &str, job: &str, session: &str, size: u64) -> AppResult<()> {
        changed(self.database.open()?.execute(
            "UPDATE pub_publications SET upload_session_uri=?3,upload_bytes_total=?4,upload_bytes_confirmed=0,upload_started_at=COALESCE(upload_started_at,?5),updated_at=?5
             WHERE id=?1 AND job_id=?2 AND status='Uploading' AND final_chunk_sent_at IS NULL",
            params![id,job,session,size as i64,now_ms()],
        )?)
    }

    fn save_progress(&self, id: &str, job: &str, offset: u64) -> AppResult<()> {
        changed(self.database.open()?.execute(
            "UPDATE pub_publications SET upload_bytes_confirmed=?3,updated_at=?4 WHERE id=?1 AND job_id=?2 AND status='Uploading'",
            params![id,job,offset as i64,now_ms()],
        )?)
    }

    fn mark_final(&self, id: &str, job: &str) -> AppResult<()> {
        changed(self.database.open()?.execute(
            "UPDATE pub_publications SET final_chunk_sent_at=COALESCE(final_chunk_sent_at,?3),updated_at=?3
             WHERE id=?1 AND job_id=?2 AND status='Uploading' AND upload_session_uri IS NOT NULL",
            params![id,job,now_ms()],
        )?)
    }

    fn clear_session(&self, id: &str, job: &str) -> AppResult<()> {
        changed(self.database.open()?.execute(
            "UPDATE pub_publications SET upload_session_uri=NULL,upload_bytes_confirmed=0,updated_at=?3
             WHERE id=?1 AND job_id=?2 AND status='Uploading' AND final_chunk_sent_at IS NULL",
            params![id,job,now_ms()],
        )?)
    }

    fn complete(&self, id: &str, job: &str, remote: &str) -> AppResult<()> {
        changed(self.database.open()?.execute(
            "UPDATE pub_publications SET status='Processing',remote_id=?3,remote_url=?4,job_id=NULL,upload_session_uri=NULL,
               upload_bytes_confirmed=upload_bytes_total,upload_completed_at=COALESCE(upload_completed_at,?5),next_check_at=?5,last_error=NULL,updated_at=?5
             WHERE id=?1 AND job_id=?2 AND status='Uploading'",
            params![id,job,remote,format!("https://www.facebook.com/reel/{remote}"),now_ms()],
        )?)
    }

    fn complete_image(&self, id: &str, job: &str, remote: &str) -> AppResult<()> {
        changed(self.database.open()?.execute(
            "UPDATE pub_publications SET status='Processing',remote_id=?3,remote_url=?4,job_id=NULL,
               upload_session_uri=NULL,upload_bytes_confirmed=upload_bytes_total,
               upload_completed_at=COALESCE(upload_completed_at,?5),next_check_at=?5,last_error=NULL,updated_at=?5
             WHERE id=?1 AND job_id=?2 AND status='Uploading'",
            params![
                id,
                job,
                remote,
                format!("https://www.facebook.com/{remote}"),
                now_ms()
            ],
        )?)
    }
}

impl Graph<'_> {
    async fn image_status(
        &self,
        id: &str,
    ) -> AppResult<Option<(&'static str, Option<&'static str>)>> {
        let result = self
            .get(&format!("{META_API}/{id}?fields=id,is_published"))
            .await;
        match result {
            Ok(value) if value["id"].as_str() == Some(id) => {
                Ok((value["is_published"] == true).then_some(("Published", None)))
            }
            Ok(_) => Err(PlatformError::bad_response(OAuthProvider::Meta).into()),
            Err(error)
                if error
                    .downcast_ref::<PlatformError>()
                    .is_some_and(|error| error.kind == ErrorKind::NotFound) =>
            {
                Ok(Some((
                    "Failed",
                    Some("Không tìm thấy bài ảnh trên Facebook."),
                )))
            }
            Err(error) => Err(error),
        }
    }

    async fn status(&self, id: &str) -> AppResult<Option<VideoStatus>> {
        match self.get(&format!("{META_API}/{id}?fields=status")).await {
            Ok(value) => Ok(VideoStatus::from_response(&value)),
            Err(error)
                if error
                    .downcast_ref::<PlatformError>()
                    .is_some_and(|error| error.kind == ErrorKind::NotFound) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    async fn upload_bytes(&self, id: &str, file: File, offset: u64, total: u64) -> AppResult<()> {
        let mut auth = HeaderValue::try_from(format!("OAuth {}", self.token))?;
        auth.set_sensitive(true);
        let request = self
            .route
            .client
            .post(format!("{RUPLOAD}/{id}"))
            .header(reqwest::header::AUTHORIZATION, auth)
            .header(CONTENT_TYPE, "application/octet-stream")
            .header(CONTENT_LENGTH, total - offset)
            .header("offset", offset)
            .header("file_size", total)
            .timeout(Duration::from_secs(1800))
            .body(Body::from(file));
        let result = request_json(
            request,
            OAuthProvider::Meta,
            RESPONSE_LIMIT,
            self.cancel,
            Some(self.context),
        )
        .await?;
        if result["success"] != true {
            return Err(PlatformError {
                provider: OAuthProvider::Meta,
                kind: ErrorKind::Transient,
                status: None,
                code: None,
                retry_at: None,
            }
            .into());
        }
        Ok(())
    }

    async fn check_budget(&self, page: &str, account: &str) -> AppResult<()> {
        let now = Utc::now();
        let start = now - chrono::Duration::days(1);
        let mut next = format!(
            "{META_API}/{page}/video_reels?fields=id,created_time,updated_time&since={}&limit=100",
            start.timestamp()
        );
        let mut dates = Vec::new();
        for _ in 0..20 {
            let result = self.get(&next).await?;
            let Some(items) = result["data"].as_array() else {
                break;
            };
            let mut exhausted = items.is_empty();
            for item in items {
                if let Some(at) = item["created_time"]
                    .as_str()
                    .or_else(|| item["updated_time"].as_str())
                    .and_then(|value| {
                        DateTime::parse_from_rfc3339(value)
                            .or_else(|_| DateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%z"))
                            .ok()
                    })
                {
                    let at = at.with_timezone(&Utc);
                    if at > start {
                        dates.push(at);
                    } else {
                        exhausted = true;
                    }
                }
            }
            if exhausted {
                break;
            }
            let Some(url) = result.pointer("/paging/next").and_then(Value::as_str) else {
                break;
            };
            if url == next {
                break;
            }
            next = url.into();
        }
        if dates.len() >= 30 {
            dates.sort_unstable();
            return Err(RequestBlocked {
                reason: BlockReason::RateLimited,
                retry_at: (dates[dates.len() - 30] + chrono::Duration::days(1))
                    .max(now + chrono::Duration::minutes(1)),
                connection_id: account.into(),
                message: "Page Facebook đã đạt giới hạn Reels trong 24 giờ.".into(),
            }
            .into());
        }
        Ok(())
    }
}

pub(crate) fn parse_session(value: &str) -> AppResult<&str> {
    let id = value.strip_prefix("fb:").unwrap_or(value);
    if !id_valid(id) {
        return Err("Mã phiên Facebook Reels không hợp lệ.".into());
    }
    Ok(id)
}

fn image_post_id(value: &str) -> Option<&str> {
    let (page, post) = value.split_once('_')?;
    (id_valid(page) && id_valid(post)).then_some(value)
}

fn reel_outcome(status: Option<VideoStatus>) -> Option<(&'static str, Option<&'static str>)> {
    match status {
        Some(status) if status.failed || status.video == "expired" => Some((
            "Failed",
            Some("Facebook xử lý Reels thất bại hoặc phiên đã hết hạn."),
        )),
        None => Some(("Failed", Some("Không tìm thấy Reels trên Facebook."))),
        Some(status)
            if status.processed()
                && (status.draft_ready()
                    || status.publication == "scheduled"
                    || (status.publication == "published"
                        && matches!(
                            status.publishing.as_str(),
                            "" | "complete" | "completed"
                        ))) =>
        {
            Some((
                "Published",
                status
                    .draft_ready()
                    .then_some("Video ở dạng bản nháp của Page."),
            ))
        }
        _ => None,
    }
}
fn changed(rows: usize) -> AppResult<()> {
    if rows != 1 {
        return Err("Tác vụ không còn giữ bài Facebook.".into());
    }
    Ok(())
}
