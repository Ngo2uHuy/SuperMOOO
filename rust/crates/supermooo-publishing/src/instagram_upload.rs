use crate::{
    campaigns::{raise, resolve},
    connections::read_publish_settings,
    http::{ErrorKind, PlatformError},
    media_host::{MediaHost, object_key},
    meta_graph::{Graph, caption, id_valid, verify_source},
    oauth_connect::connection_mode,
    oauth_provider::{META_API, OAuthProvider},
    traffic::{BlockReason, RequestBlocked, TrafficController},
    upload::Progress,
};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use supermooo_core::{AppResult, now_ms, publishing::ConnectionMode};
use supermooo_data::{Database, settings::field};
use supermooo_infrastructure::{cancellation::Cancellation, network::account_route::AccountHttp};

const PLATFORM: &str = "Instagram";
const SCOPES: [&str; 3] = [
    "pages_read_engagement",
    "instagram_basic",
    "instagram_content_publish",
];
const MAX_BYTES: u64 = 300 * 1024 * 1024;

#[derive(Clone)]
pub struct InstagramUploader {
    database: Database,
    traffic: Arc<TrafficController>,
}

pub struct Reel {
    id: String,
    pub path: PathBuf,
    pub connection: String,
    pub destination: String,
    account: String,
    bytes: u64,
    sha256: String,
    caption: String,
    container: Option<String>,
    final_sent: bool,
    started_at: Option<i64>,
}

pub struct ImageAsset {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
}

pub struct ImagePost {
    pub id: String,
    pub images: Vec<ImageAsset>,
    pub connection: String,
    pub destination: String,
    account: String,
    caption: String,
    session: Option<String>,
    final_sent: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct ImageSession {
    children: Vec<String>,
    parent: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Container {
    Pending,
    Ready,
    Published,
    Expired,
    Error,
}

impl InstagramUploader {
    pub fn new(database: Database, traffic: Arc<TrafficController>) -> Self {
        Self { database, traffic }
    }

    pub fn video(&self, id: &str) -> AppResult<Reel> {
        let db = self.database.open_read_only()?;
        let (reel, status, scopes, attrs, privacy, native, saved_total): (Reel,String,Option<String>,String,String,bool,Option<i64>) = db.query_row(
            "SELECT a.stored_path,a.size_bytes,a.sha256,d.connection_id,d.id,d.remote_id,p.title,p.description,p.tags_json,
                    p.upload_session_uri,p.final_chunk_sent_at IS NOT NULL,p.upload_started_at,c.api_status,c.scopes,d.attributes_json,
                    p.privacy,p.use_native_schedule,p.upload_bytes_total
             FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id JOIN pub_connections c ON c.id=d.connection_id
             JOIN pub_media_assets a ON a.id=(SELECT id FROM pub_media_assets WHERE content_item_id=p.content_item_id AND kind='Video' ORDER BY id LIMIT 1)
             WHERE p.id=?1 AND d.platform='Instagram' AND c.platform IN ('Facebook','Instagram') AND d.enabled=1 AND d.removed_at IS NULL
               AND p.status IN ('Scheduled','RetryScheduled','Uploading') AND p.remote_id IS NULL",
            [id], |row| {
                let title: String = row.get(6)?;
                let description: String = row.get(7)?;
                let tags: String = row.get(8)?;
                Ok((Reel {
                    id: id.into(), path: PathBuf::from(row.get::<_,String>(0)?), bytes: row.get::<_,i64>(1)?.max(0) as u64,
                    sha256: row.get(2)?, connection: row.get(3)?, destination: row.get(4)?, account: row.get(5)?,
                    caption: caption(&title,&description,&tags), container: row.get(9)?, final_sent: row.get(10)?, started_at: row.get(11)?,
                }, row.get(12)?,row.get(13)?,row.get(14)?,row.get(15)?,row.get(16)?,row.get(17)?))
            },
        ).optional()?.ok_or("Bài Instagram thiếu video hoặc không còn chờ upload.")?;
        if status != "Connected" {
            return Err("Tài khoản Instagram cần kết nối lại ở S23.".into());
        }
        let scopes = scopes.as_deref().unwrap_or_default();
        for required in SCOPES {
            if !scopes
                .split(|ch: char| ch == ',' || ch.is_whitespace())
                .any(|scope| scope == required)
            {
                return Err(format!(
                    "Tài khoản Instagram thiếu quyền {required}. Kết nối lại ở S23."
                )
                .into());
            }
        }
        let attrs: Value = serde_json::from_str(&attrs)?;
        if field(&attrs, "canPublish")
            .is_some_and(|value| value == false || value.as_str() == Some("false"))
        {
            return Err("Tài khoản không có quyền đăng lên Instagram đã chọn.".into());
        }
        if !id_valid(&reel.account) || reel.container.as_deref().is_some_and(|id| !id_valid(id)) {
            return Err("Mã tài khoản hoặc container Instagram không hợp lệ.".into());
        }
        let is_video = reel
            .path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4") || ext.eq_ignore_ascii_case("mov"));
        if !is_video {
            return Err("Instagram Reels chỉ nhận MP4 hoặc MOV.".into());
        }
        if reel.bytes == 0
            || reel.bytes > MAX_BYTES
            || !std::fs::metadata(&reel.path)
                .is_ok_and(|file| file.is_file() && file.len() == reel.bytes)
            || saved_total.is_some_and(|total| total < 0 || total as u64 != reel.bytes)
        {
            return Err(
                "Instagram Reels cần video còn nguyên trong kho, dung lượng tối đa 300 MB.".into(),
            );
        }
        if privacy != "Public" {
            return Err("Bài Instagram phải để Công khai.".into());
        }
        if native {
            return Err("Instagram dùng lịch của ứng dụng để tạo container vào giờ đăng.".into());
        }
        let hashtags = reel
            .caption
            .split_whitespace()
            .filter(|word| {
                word.strip_prefix('#')
                    .and_then(|value| value.chars().next())
                    .is_some_and(|first| first.is_alphanumeric() || first == '_')
            })
            .count();
        if reel.caption.encode_utf16().count() > 2200 || hashtags > 30 {
            return Err("Caption Instagram tối đa 2.200 ký tự và 30 hashtag.".into());
        }
        Ok(reel)
    }

    pub fn images(&self, id: &str) -> AppResult<Option<ImagePost>> {
        let db = self.database.open_read_only()?;
        let row = db
            .query_row(
                "SELECT d.connection_id,d.id,d.remote_id,p.title,p.description,p.tags_json,
                        p.upload_session_uri,p.final_chunk_sent_at IS NOT NULL,p.upload_started_at,
                        c.api_status,c.scopes,d.attributes_json,p.privacy,p.use_native_schedule
                 FROM pub_publications p
                 JOIN pub_destinations d ON d.id=p.destination_id
                 JOIN pub_connections c ON c.id=d.connection_id
                 WHERE p.id=?1 AND d.platform='Instagram' AND c.platform IN ('Facebook','Instagram')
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
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, bool>(7)?,
                        row.get::<_, Option<i64>>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, Option<String>>(10)?,
                        row.get::<_, String>(11)?,
                        row.get::<_, String>(12)?,
                        row.get::<_, bool>(13)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            connection,
            destination,
            account,
            caption,
            session,
            final_sent,
            _started_at,
            account_status,
            scopes,
            attrs,
            privacy,
            native,
        )) = row
        else {
            return Ok(None);
        };
        if account_status != "Connected" {
            return Err("Tài khoản Instagram cần kết nối lại ở S23.".into());
        }
        let scopes = scopes.as_deref().unwrap_or_default();
        for required in SCOPES {
            if !scopes
                .split(|ch: char| ch == ',' || ch.is_whitespace())
                .any(|scope| scope == required)
            {
                return Err(format!(
                    "Tài khoản Instagram thiếu quyền {required}. Kết nối lại ở S23."
                )
                .into());
            }
        }
        let attrs: Value = serde_json::from_str(&attrs)?;
        if field(&attrs, "canPublish")
            .is_some_and(|value| value == false || value.as_str() == Some("false"))
        {
            return Err("Tài khoản không có quyền đăng lên Instagram đã chọn.".into());
        }
        if !id_valid(&account) {
            return Err("Mã tài khoản Instagram không hợp lệ.".into());
        }
        let mut query = db.prepare(
            "SELECT stored_path,size_bytes,sha256 FROM pub_media_assets
             WHERE content_item_id=(SELECT content_item_id FROM pub_publications WHERE id=?1)
               AND kind='Image' ORDER BY id",
        )?;
        let images = query
            .query_map([id], |row| {
                Ok(ImageAsset {
                    path: PathBuf::from(row.get::<_, String>(0)?),
                    bytes: row.get::<_, i64>(1)?.max(0) as u64,
                    sha256: row.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        if images.is_empty() || images.len() > 10 {
            return Err("Instagram nhận từ 1 đến 10 ảnh trong một bài.".into());
        }
        for image in &images {
            let is_jpeg = image
                .path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "jpg" | "jpeg"));
            if !is_jpeg
                || image.bytes == 0
                || image.bytes > 8 * 1024 * 1024
                || !std::fs::metadata(&image.path)
                    .is_ok_and(|meta| meta.is_file() && meta.len() == image.bytes)
            {
                return Err("Instagram chỉ nhận ảnh JPG/JPEG tối đa 8 MB mỗi ảnh.".into());
            }
        }
        if privacy != "Public" {
            return Err("Bài ảnh Instagram phải để Công khai.".into());
        }
        if native {
            return Err("Ảnh Instagram dùng lịch của ứng dụng.".into());
        }
        let hashtags = caption
            .split_whitespace()
            .filter(|word| {
                word.strip_prefix('#')
                    .and_then(|value| value.chars().next())
                    .is_some_and(|first| first.is_alphanumeric() || first == '_')
            })
            .count();
        if caption.encode_utf16().count() > 2200 || hashtags > 30 {
            return Err("Caption Instagram tối đa 2.200 ký tự và 30 hashtag.".into());
        }
        Ok(Some(ImagePost {
            id: id.into(),
            images,
            connection,
            destination,
            account,
            caption,
            session,
            final_sent,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upload(
        &self,
        reel: Reel,
        job: &str,
        host: &MediaHost,
        route: &AccountHttp,
        token: &str,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        route.ensure_account(&reel.connection)?;
        let context = self.traffic.scope(PLATFORM, &reel.connection, false);
        let graph = Graph {
            route,
            token,
            context: &context,
            cancel,
        };
        self.claim(&reel, job)?;
        route
            .run(self.transfer(&reel, job, host, &graph, progress), cancel)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upload_images(
        &self,
        post: ImagePost,
        job: &str,
        host: &MediaHost,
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
            .run(
                self.transfer_images(&post, job, host, &graph, progress),
                cancel,
            )
            .await
    }

    async fn transfer(
        &self,
        reel: &Reel,
        job: &str,
        host: &MediaHost,
        graph: &Graph<'_>,
        progress: Progress,
    ) -> AppResult<Value> {
        let page = graph
            .get(&format!(
                "{META_API}/me?fields=id,instagram_business_account{{id}}"
            ))
            .await?;
        if page
            .pointer("/instagram_business_account/id")
            .and_then(Value::as_str)
            != Some(&reel.account)
        {
            return Err(
                "Page token không thuộc tài khoản Instagram đã chọn. Đồng bộ lại ở S23.".into(),
            );
        }
        let mov = reel
            .path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mov"));
        let key = object_key(
            &reel.connection,
            &reel.id,
            &reel.sha256,
            if mov { ".mov" } else { ".mp4" },
        );
        let mut container = reel.container.clone();
        let mut status = None;
        if let Some(id) = container.as_deref() {
            status = Some(read_container(graph, id).await?);
            if matches!(status, Some(Container::Expired | Container::Error)) && !reel.final_sent {
                self.clear_container(&reel.id, job)?;
                if status == Some(Container::Error) {
                    cleanup(host, graph, &key).await;
                    return Err("Instagram không xử lý được container video.".into());
                }
                container = None;
            }
        } else if reel.final_sent {
            return Err("Mất mã container sau khi gửi lệnh đăng Instagram.".into());
        }

        let started = now_ms();
        let id = if let Some(id) = container {
            id
        } else {
            progress(0.08, "Kiểm tra giới hạn đăng Instagram");
            check_limit(graph, &reel.account, &reel.connection).await?;
            let file = verify_source(&reel.path, reel.bytes, &reel.sha256, graph.cancel).await?;
            progress(0.2, "Đưa video lên media host");
            let mime = if mov { "video/quicktime" } else { "video/mp4" };
            host.put(
                &graph.route.client,
                &key,
                file,
                reel.bytes,
                mime,
                graph.cancel,
            )
            .await?;
            let url = host.read_url(&key)?;
            let result = graph
                .post(
                    &format!("{META_API}/{}/media", reel.account),
                    &[
                        ("media_type", "REELS"),
                        ("video_url", url.as_str()),
                        ("caption", &reel.caption),
                        ("share_to_feed", "true"),
                    ],
                )
                .await?;
            let id = result["id"]
                .as_str()
                .filter(|id| id_valid(id))
                .ok_or("Instagram không trả mã container hợp lệ.")?;
            self.save_container(&reel.id, job, id, reel.bytes)?;
            status = Some(read_container(graph, id).await?);
            id.into()
        };

        let remote = match status.ok_or("Thiếu trạng thái container Instagram.")? {
            Container::Pending => {
                progress(0.6, "Instagram đang xử lý container video");
                return Err(RequestBlocked {
                    reason: BlockReason::RateLimited,
                    retry_at: Utc::now() + Duration::seconds(30),
                    connection_id: reel.connection.clone(),
                    message: "Instagram đang xử lý container video.".into(),
                }
                .into());
            }
            Container::Published => {
                let found = self
                    .reconcile(
                        graph,
                        &reel.destination,
                        &reel.account,
                        &reel.caption,
                        reel.started_at.unwrap_or(started),
                        false,
                    )
                    .await?;
                cleanup(host, graph, &key).await;
                found.ok_or("Container Instagram đã đăng, chưa xác định được mã bài. Cần đối soát trước khi đăng lại.")?
            }
            Container::Expired | Container::Error => {
                cleanup(host, graph, &key).await;
                return Err("Container Instagram hết hạn hoặc xử lý lỗi.".into());
            }
            Container::Ready => {
                if reel.final_sent {
                    return Err("Đã gửi lệnh đăng Instagram nhưng chưa có xác nhận. Cần đối soát trước khi đăng lại.".into());
                }
                check_limit(graph, &reel.account, &reel.connection).await?;
                graph.route.reverify(graph.cancel).await?;
                self.mark_final(&reel.id, job)?;
                progress(0.9, "Đang xuất bản Instagram Reels");
                let response = graph
                    .post(
                        &format!("{META_API}/{}/media_publish", reel.account),
                        &[("creation_id", &id)],
                    )
                    .await?;
                let remote = response["id"]
                    .as_str()
                    .filter(|id| id_valid(id))
                    .ok_or("Instagram chưa trả mã bài sau khi gửi lệnh đăng.")?;
                (remote.to_owned(), None)
            }
        };
        update(self.database.open()?.execute(
            "UPDATE pub_publications SET status='Processing',job_id=NULL,remote_id=?3,remote_url=?4,
               upload_bytes_confirmed=upload_bytes_total,upload_completed_at=COALESCE(upload_completed_at,?5),next_check_at=?5,last_error=NULL,updated_at=?5
             WHERE id=?1 AND job_id=?2 AND status='Uploading'",
            params![reel.id,job,remote.0,remote.1.as_deref().unwrap_or("https://www.instagram.com/"),now_ms()],
        )?)?;
        cleanup(host, graph, &key).await;
        Ok(json!({"publicationId":reel.id,"remoteId":remote.0,"status":"Processing"}))
    }

    async fn transfer_images(
        &self,
        post: &ImagePost,
        job: &str,
        host: &MediaHost,
        graph: &Graph<'_>,
        progress: Progress,
    ) -> AppResult<Value> {
        if post.final_sent {
            return Err("Đã gửi lệnh đăng Instagram. Cần đối soát trước khi đăng lại.".into());
        }
        let page = graph
            .get(&format!(
                "{META_API}/me?fields=id,instagram_business_account{{id}}"
            ))
            .await?;
        if page
            .pointer("/instagram_business_account/id")
            .and_then(Value::as_str)
            != Some(&post.account)
        {
            return Err(
                "Page token không thuộc tài khoản Instagram đã chọn. Đồng bộ lại ở S23.".into(),
            );
        }
        let mut session = post
            .session
            .as_deref()
            .map(|saved| {
                if id_valid(saved) {
                    Ok(ImageSession {
                        children: Vec::new(),
                        parent: Some(saved.into()),
                    })
                } else {
                    serde_json::from_str::<ImageSession>(saved)
                }
            })
            .transpose()?
            .unwrap_or_default();
        if session.children.len() > post.images.len()
            || !session.children.iter().all(|id| id_valid(id))
            || session.parent.as_deref().is_some_and(|id| !id_valid(id))
        {
            return Err("Số ảnh đã thay đổi trong lúc đăng Instagram.".into());
        }
        if session.parent.is_none() {
            for child in &session.children {
                match read_container(graph, child).await? {
                    Container::Ready => {}
                    Container::Error | Container::Expired => {
                        return Err("Instagram không xử lý được ảnh.".into());
                    }
                    Container::Pending => {
                        return Err(RequestBlocked {
                            reason: BlockReason::RateLimited,
                            retry_at: Utc::now() + Duration::seconds(30),
                            connection_id: post.connection.clone(),
                            message: "Instagram đang xử lý ảnh.".into(),
                        }
                        .into());
                    }
                    Container::Published => {}
                }
            }
            check_limit(graph, &post.account, &post.connection).await?;
            for (index, image) in post.images.iter().enumerate().skip(session.children.len()) {
                progress(
                    0.08 + 0.55 * index as f64 / post.images.len() as f64,
                    "Đưa ảnh lên media host",
                );
                let file =
                    verify_source(&image.path, image.bytes, &image.sha256, graph.cancel).await?;
                let extension = image
                    .path
                    .extension()
                    .and_then(|value| value.to_str())
                    .unwrap_or("jpg")
                    .to_ascii_lowercase();
                let key = object_key(
                    &post.connection,
                    &post.id,
                    &image.sha256,
                    &format!(".{extension}"),
                );
                host.put(
                    &graph.route.client,
                    &key,
                    file,
                    image.bytes,
                    "image/jpeg",
                    graph.cancel,
                )
                .await?;
                let url = host.read_url(&key)?;
                let mut fields = vec![("image_url", url.as_str())];
                if post.images.len() > 1 {
                    fields.push(("is_carousel_item", "true"));
                } else {
                    fields.push(("caption", post.caption.as_str()));
                }
                let result = graph
                    .post(&format!("{META_API}/{}/media", post.account), &fields)
                    .await?;
                let child = result["id"]
                    .as_str()
                    .filter(|value| id_valid(value))
                    .ok_or("Instagram không trả mã container ảnh.")?;
                session.children.push(child.to_owned());
                self.save_image_session(post, job, &session)?;
                let status = read_container(graph, child).await?;
                if status != Container::Ready {
                    if matches!(status, Container::Error | Container::Expired) {
                        return Err("Instagram không xử lý được ảnh.".into());
                    }
                    return Err(RequestBlocked {
                        reason: BlockReason::RateLimited,
                        retry_at: Utc::now() + Duration::seconds(30),
                        connection_id: post.connection.clone(),
                        message: "Instagram đang xử lý ảnh.".into(),
                    }
                    .into());
                }
            }
        }
        let creation_id = if let Some(parent) = session.parent {
            parent
        } else if post.images.len() == 1 {
            session
                .children
                .first()
                .ok_or("Thiếu container ảnh.")?
                .clone()
        } else {
            progress(0.7, "Tạo carousel Instagram");
            let children = session.children.join(",");
            let result = graph
                .post(
                    &format!("{META_API}/{}/media", post.account),
                    &[
                        ("media_type", "CAROUSEL"),
                        ("children", children.as_str()),
                        ("caption", post.caption.as_str()),
                    ],
                )
                .await?;
            let parent = result["id"]
                .as_str()
                .filter(|value| id_valid(value))
                .ok_or("Instagram không trả mã container carousel.")?
                .to_owned();
            session.parent = Some(parent.clone());
            self.save_image_session(post, job, &session)?;
            parent
        };
        let status = read_container(graph, &creation_id).await?;
        if status != Container::Ready {
            if matches!(status, Container::Error | Container::Expired) {
                return Err("Instagram không xử lý được carousel.".into());
            }
            return Err(RequestBlocked {
                reason: BlockReason::RateLimited,
                retry_at: Utc::now() + Duration::seconds(30),
                connection_id: post.connection.clone(),
                message: "Instagram đang xử lý carousel.".into(),
            }
            .into());
        }
        graph.route.reverify(graph.cancel).await?;
        self.mark_final(&post.id, job)?;
        progress(0.9, "Đang xuất bản ảnh Instagram");
        let response = graph
            .post(
                &format!("{META_API}/{}/media_publish", post.account),
                &[("creation_id", creation_id.as_str())],
            )
            .await?;
        let remote = response["id"]
            .as_str()
            .filter(|value| id_valid(value))
            .ok_or("Instagram chưa trả mã bài ảnh sau khi xuất bản.")?
            .to_owned();
        let now = now_ms();
        update(self.database.open()?.execute(
            "UPDATE pub_publications SET status='Processing',job_id=NULL,remote_id=?3,remote_url='https://www.instagram.com/',
               upload_bytes_confirmed=upload_bytes_total,upload_completed_at=COALESCE(upload_completed_at,?4),
               next_check_at=?4,last_error=NULL,updated_at=?4
             WHERE id=?1 AND job_id=?2 AND status='Uploading'",
            params![post.id, job, remote, now],
        )?)?;
        for image in &post.images {
            let extension = image
                .path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("jpg")
                .to_ascii_lowercase();
            let key = object_key(
                &post.connection,
                &post.id,
                &image.sha256,
                &format!(".{extension}"),
            );
            cleanup(host, graph, &key).await;
        }
        Ok(json!({"publicationId":post.id,"remoteId":remote,"status":"Processing"}))
    }

    pub fn due_processing(&self, now: i64) -> AppResult<Vec<(String, String, String)>> {
        let db = self.database.open_read_only()?;
        let mut query = db.prepare(
            "SELECT p.id,d.connection_id,d.id FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id
               JOIN pub_connections c ON c.id=d.connection_id WHERE d.platform='Instagram' AND c.api_status='Connected'
                 AND ((p.status='Processing' AND p.remote_id IS NOT NULL)
                     OR (p.status='Unknown' AND p.upload_session_uri IS NOT NULL))
                 AND p.next_check_at<=? ORDER BY p.next_check_at,p.id LIMIT 50",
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
        let (remote, container, destination, ig, caption, started, polls, is_image) = {
            let db = self.database.open_read_only()?;
            db.query_row(
                "SELECT p.remote_id,p.upload_session_uri,d.id,d.remote_id,p.title,p.description,p.tags_json,
                   COALESCE(p.upload_started_at,p.created_at),p.processing_polls,
                   EXISTS(SELECT 1 FROM pub_media_assets a WHERE a.content_item_id=p.content_item_id AND a.kind='Image')
                   FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id
                   WHERE p.id=?1 AND d.connection_id=?2 AND d.platform='Instagram' AND p.status IN ('Processing','Unknown')",
                params![id,account], |row| {
                    let title: String = row.get(4)?;
                    let description: String = row.get(5)?;
                    let tags: String = row.get(6)?;
                    Ok((row.get::<_,Option<String>>(0)?,row.get::<_,Option<String>>(1)?,row.get::<_,String>(2)?,row.get::<_,String>(3)?,
                        caption(&title,&description,&tags),row.get::<_,i64>(7)?,row.get::<_,u32>(8)?,row.get::<_,bool>(9)?))
                },
            )?
        };
        let container = container
            .as_deref()
            .map(|value| saved_container(value).ok_or("Mã container Instagram không hợp lệ."))
            .transpose()?;
        if !id_valid(&ig) || remote.as_deref().is_some_and(|id| !id_valid(id)) {
            return Err("Mã bài đăng Instagram không hợp lệ.".into());
        }
        let context = self.traffic.scope(PLATFORM, account, false);
        let graph = Graph {
            route,
            token,
            context: &context,
            cancel,
        };
        let outcome = if let Some(remote) = remote {
            match route
                .run(
                    graph.get(&format!(
                        "{META_API}/{remote}?fields=id,permalink,media_product_type"
                    )),
                    cancel,
                )
                .await
            {
                Ok(value) if value["id"].as_str() == Some(&remote) => {
                    Some((remote, permalink(&value)))
                }
                Ok(_) => return Err(PlatformError::bad_response(OAuthProvider::Meta).into()),
                Err(error)
                    if error
                        .downcast_ref::<PlatformError>()
                        .is_some_and(|error| error.kind == ErrorKind::NotFound) =>
                {
                    return self.removed(id, &remote);
                }
                Err(error) => return Err(error),
            }
        } else if let Some(container) = container {
            let reconcile = async {
                if read_container(&graph, &container).await? != Container::Published {
                    return Ok(None);
                }
                self.reconcile(&graph, &destination, &ig, &caption, started, is_image)
                    .await
            };
            route.run(reconcile, cancel).await?
        } else {
            None
        };
        let now = now_ms();
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = if let Some((remote, url)) = outcome {
            let count = tx.execute(
                "UPDATE pub_publications SET status='Published',remote_id=?2,remote_url=?3,published_at=COALESCE(published_at,?4),
                 next_check_at=NULL,last_error=NULL,updated_at=?4 WHERE id=?1 AND status IN ('Processing','Unknown')",
                params![id,remote,url.as_deref().unwrap_or("https://www.instagram.com/"),now],
            )?;
            if count == 1 {
                resolve(&tx, "PublishUnknown", id, now)?;
            }
            count
        } else {
            let next = (polls < 10).then_some(now + 60_000);
            tx.execute("UPDATE pub_publications SET next_check_at=?2,processing_polls=processing_polls+1,updated_at=?3 WHERE id=?1 AND status IN ('Processing','Unknown')",params![id,next,now])?
        };
        tx.commit()?;
        Ok(changed == 1)
    }

    async fn reconcile(
        &self,
        graph: &Graph<'_>,
        destination: &str,
        ig: &str,
        caption: &str,
        since: i64,
        is_image: bool,
    ) -> AppResult<Option<(String, Option<String>)>> {
        let from = since.saturating_sub(600_000) / 1000;
        let to = now_ms() / 1000 + 600;
        let data = graph.get(&format!("{META_API}/{ig}/media?fields=id,caption,timestamp,media_type,media_product_type,permalink&since={from}&limit=50")).await?;
        let db = self.database.open_read_only()?;
        let mut matches = Vec::new();
        for row in data["data"].as_array().into_iter().flatten() {
            let Some(id) = row["id"].as_str().filter(|id| id_valid(id)) else {
                continue;
            };
            let at = row["timestamp"].as_str().and_then(parse_time);
            let same_type = if is_image {
                matches!(row["media_type"].as_str(), Some("IMAGE" | "CAROUSEL_ALBUM"))
            } else {
                row["media_product_type"] == "REELS"
            };
            if !same_type
                || row["caption"].as_str().unwrap_or_default().trim() != caption.trim()
                || !at.is_some_and(|at| (from..=to).contains(&at.timestamp()))
            {
                continue;
            }
            let used: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM pub_publications WHERE destination_id=?1 AND remote_id=?2)",params![destination,id],|row| row.get(0))?;
            if !used {
                matches.push((id.to_owned(), permalink(row)));
            }
        }
        Ok(if matches.len() == 1 {
            matches.pop()
        } else {
            None
        })
    }

    fn removed(&self, id: &str, remote: &str) -> AppResult<bool> {
        let mut db = self.database.open()?;
        let tx = db.transaction()?;
        let detail = "Không tìm thấy bài trên Instagram.";
        let now = now_ms();
        let changed = tx.execute("UPDATE pub_publications SET status='Failed',last_error=?3,next_check_at=NULL,updated_at=?4
            WHERE id=?1 AND remote_id=?2 AND status='Processing'",params![id,remote,detail,now])?;
        if changed == 1 {
            raise(
                &tx,
                "PublishFailed",
                id,
                "Bài Instagram cần xử lý",
                detail,
                now,
            )?;
        }
        tx.commit()?;
        Ok(changed == 1)
    }

    fn claim(&self, reel: &Reel, job: &str) -> AppResult<()> {
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if connection_mode(&read_publish_settings(&tx)?, &reel.connection)? != ConnectionMode::OAuth
        {
            return Err("Tài khoản Instagram đã đổi phương án kết nối.".into());
        }
        update(tx.execute("UPDATE pub_publications SET status='Uploading',upload_bytes_total=?3,updated_at=?4
             WHERE id=?1 AND job_id=?2 AND status IN ('Scheduled','RetryScheduled','Uploading') AND remote_id IS NULL
               AND EXISTS(SELECT 1 FROM pub_destinations d JOIN pub_connections c ON c.id=d.connection_id
                  WHERE d.id=destination_id AND d.enabled=1 AND d.removed_at IS NULL AND c.id=?5 AND c.api_status='Connected')",
            params![reel.id,job,reel.bytes as i64,now_ms(),reel.connection])?)?;
        tx.commit()?;
        Ok(())
    }

    fn claim_images(&self, post: &ImagePost, job: &str) -> AppResult<()> {
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if connection_mode(&read_publish_settings(&tx)?, &post.connection)? != ConnectionMode::OAuth
        {
            return Err("Tài khoản Instagram đã đổi phương án kết nối.".into());
        }
        let total: u64 = post.images.iter().map(|image| image.bytes).sum();
        update(tx.execute(
            "UPDATE pub_publications SET status='Uploading',upload_bytes_total=?3,updated_at=?4
             WHERE id=?1 AND job_id=?2 AND status IN ('Scheduled','RetryScheduled','Uploading')
               AND remote_id IS NULL AND EXISTS(
                 SELECT 1 FROM pub_destinations d JOIN pub_connections c ON c.id=d.connection_id
                 WHERE d.id=destination_id AND d.enabled=1 AND d.removed_at IS NULL
                   AND c.id=?5 AND c.api_status='Connected')",
            params![post.id, job, total as i64, now_ms(), post.connection],
        )?)?;
        tx.commit()?;
        Ok(())
    }

    fn save_image_session(
        &self,
        post: &ImagePost,
        job: &str,
        session: &ImageSession,
    ) -> AppResult<()> {
        update(self.database.open()?.execute(
            "UPDATE pub_publications SET upload_session_uri=?3,upload_bytes_confirmed=?4,
               upload_started_at=COALESCE(upload_started_at,?5),updated_at=?5
             WHERE id=?1 AND job_id=?2 AND status='Uploading' AND final_chunk_sent_at IS NULL",
            params![
                    post.id,
                    job,
                    serde_json::to_string(session)?,
                    post.images
                        .iter()
                        .take(session.children.len())
                        .map(|image| image.bytes)
                        .sum::<u64>() as i64,
                    now_ms()
                ],
        )?)
    }

    fn save_container(&self, id: &str, job: &str, container: &str, bytes: u64) -> AppResult<()> {
        update(self.database.open()?.execute(
            "UPDATE pub_publications SET upload_session_uri=?3,upload_bytes_confirmed=?4,upload_started_at=?5,updated_at=?5
             WHERE id=?1 AND job_id=?2 AND status='Uploading' AND final_chunk_sent_at IS NULL",
            params![id,job,container,bytes as i64,now_ms()],
        )?)
    }

    fn clear_container(&self, id: &str, job: &str) -> AppResult<()> {
        update(self.database.open()?.execute(
            "UPDATE pub_publications SET upload_session_uri=NULL,upload_bytes_confirmed=0,updated_at=?3
             WHERE id=?1 AND job_id=?2 AND status='Uploading' AND final_chunk_sent_at IS NULL",
            params![id,job,now_ms()],
        )?)
    }

    fn mark_final(&self, id: &str, job: &str) -> AppResult<()> {
        update(self.database.open()?.execute(
            "UPDATE pub_publications SET final_chunk_sent_at=?3,updated_at=?3
             WHERE id=?1 AND job_id=?2 AND status='Uploading' AND upload_session_uri IS NOT NULL AND final_chunk_sent_at IS NULL",
            params![id,job,now_ms()],
        )?)
    }
}

async fn read_container(graph: &Graph<'_>, id: &str) -> AppResult<Container> {
    match graph
        .get(&format!("{META_API}/{id}?fields=status_code"))
        .await
    {
        Ok(result) => match result["status_code"].as_str() {
            Some("IN_PROGRESS") => Ok(Container::Pending),
            Some("FINISHED") => Ok(Container::Ready),
            Some("PUBLISHED") => Ok(Container::Published),
            Some("EXPIRED") => Ok(Container::Expired),
            Some("ERROR") => Ok(Container::Error),
            _ => Err(PlatformError::bad_response(OAuthProvider::Meta).into()),
        },
        Err(error)
            if error
                .downcast_ref::<PlatformError>()
                .is_some_and(|error| error.kind == ErrorKind::NotFound) =>
        {
            Ok(Container::Expired)
        }
        Err(error) => Err(error),
    }
}

async fn check_limit(graph: &Graph<'_>, account: &str, connection: &str) -> AppResult<()> {
    let now = Utc::now();
    let start = now - Duration::days(1);
    let result = graph
        .get(&format!(
            "{META_API}/{}/content_publishing_limit?fields=config,quota_usage",
            account
        ))
        .await?;
    let usage = result
        .pointer("/data/0/quota_usage")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let total = result
        .pointer("/data/0/config/quota_total")
        .and_then(Value::as_u64)
        .unwrap_or(50);
    if usage < total {
        return Ok(());
    }
    let list = graph
        .get(&format!(
            "{META_API}/{}/media?fields=id,timestamp&since={}&limit=100",
            account,
            start.timestamp()
        ))
        .await?;
    let at = list["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["timestamp"].as_str().and_then(parse_time))
        .filter(|at| *at > start)
        .min()
        .map_or(now + Duration::hours(1), |at| at + Duration::days(1))
        .max(now + Duration::minutes(1));
    Err(RequestBlocked {
        reason: BlockReason::RateLimited,
        retry_at: at,
        connection_id: connection.into(),
        message: format!("Instagram đã dùng {usage}/{total} lượt đăng API trong 24 giờ."),
    }
    .into())
}

pub(crate) fn saved_container(value: &str) -> Option<String> {
    if id_valid(value) {
        return Some(value.into());
    }
    let session: ImageSession = serde_json::from_str(value).ok()?;
    session
        .parent
        .or_else(|| {
            if session.children.len() == 1 {
                session.children.into_iter().next()
            } else {
                None
            }
        })
        .filter(|id| id_valid(id))
}

fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .or_else(|_| DateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%z"))
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

fn permalink(value: &Value) -> Option<String> {
    let url = reqwest::Url::parse(value["permalink"].as_str()?).ok()?;
    (url.scheme() == "https"
        && matches!(url.host_str(), Some("www.instagram.com" | "instagram.com"))
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none())
    .then(|| url.to_string())
}

fn update(rows: usize) -> AppResult<()> {
    if rows != 1 {
        return Err("Tác vụ không còn giữ bài Instagram.".into());
    }
    Ok(())
}

async fn cleanup(host: &MediaHost, graph: &Graph<'_>, key: &str) {
    if let Err(error) = host.delete(&graph.route.client, key, graph.cancel).await {
        eprintln!("Instagram chưa dọn được tệp tạm trên media host: {error}");
    }
}
