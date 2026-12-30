use chrono::{DateTime, Utc};
use reqwest::header::{
    AUTHORIZATION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, HeaderValue, LOCATION,
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::Arc,
};
use supermooo_core::{AppResult, now_ms};
use supermooo_data::Database;
use supermooo_infrastructure::{cancellation::Cancellation, network::account_route::AccountHttp};
pub type Progress = Arc<dyn Fn(f64, &str) + Send + Sync>;

const UPLOAD_API: &str = "https://www.googleapis.com/upload/youtube/v3";
const CHUNK_SIZE: usize = 8 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024 * 1024;

#[derive(Clone)]
pub struct YouTubeUploader {
    database: Database,
}

#[derive(Clone)]
struct Publication {
    id: String,
    video_path: String,
    connection_id: String,
    title: String,
    description: String,
    tags: Vec<String>,
    privacy: String,
    publish_at: Option<i64>,
    session_uri: Option<String>,
    confirmed: u64,
    final_chunk_sent: bool,
}

impl YouTubeUploader {
    pub fn new(database: Database) -> Self {
        Self { database }
    }

    pub fn due_processing(&self, now: i64) -> AppResult<Vec<(String, String)>> {
        let connection = self.database.open_read_only()?;
        let mut statement = connection.prepare(
            "SELECT p.id,d.connection_id FROM pub_publications p
             JOIN pub_destinations d ON d.id=p.destination_id
             WHERE d.platform='YouTube' AND p.status='Processing' AND p.remote_id IS NOT NULL
             AND (p.next_check_at IS NULL OR p.next_check_at<=?) ORDER BY p.next_check_at,p.id LIMIT 50",
        )?;
        Ok(statement
            .query_map([now], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?)
    }

    pub async fn poll_status(
        &self,
        publication_id: &str,
        route: &AccountHttp,
        token: &str,
        cancel: &Cancellation,
    ) -> AppResult<bool> {
        let (remote_id, connection_id): (String, String) = self.database.open_read_only()?.query_row(
            "SELECT p.remote_id,d.connection_id FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id
             WHERE p.id=?1 AND p.status='Processing' AND d.platform='YouTube'",
            [publication_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if connection_id.is_empty() || remote_id.is_empty() {
            return Ok(false);
        }
        let auth = HeaderValue::try_from(format!("Bearer {token}"))?;
        let response = route
            .client
            .get(format!(
                "https://www.googleapis.com/youtube/v3/videos?part=status,processingDetails&id={remote_id}"
            ))
            .header(AUTHORIZATION, auth)
            .send()
            .await
            .map_err(|error| format!("Không hỏi được trạng thái YouTube: {error}"))?;
        cancel.check()?;
        if !response.status().is_success() {
            return Err(
                format!("YouTube trả HTTP {} khi đọc trạng thái.", response.status()).into(),
            );
        }
        let body: Value = response
            .json()
            .await
            .map_err(|_| "YouTube trả trạng thái không hợp lệ.")?;
        let Some(item) = body
            .get("items")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
        else {
            self.reschedule(
                publication_id,
                "YouTube chưa trả video trong danh sách trạng thái.",
            )?;
            return Ok(true);
        };
        let upload = item.pointer("/status/uploadStatus").and_then(Value::as_str);
        let processing = item
            .pointer("/processingDetails/processingStatus")
            .and_then(Value::as_str);
        let changed = match upload {
            Some("processed") => self.mark_published(publication_id),
            Some("failed") => self.mark_failed(publication_id, "YouTube xử lý video thất bại."),
            Some("rejected") => self.mark_failed(publication_id, "YouTube từ chối video."),
            Some("deleted") => self.mark_failed(publication_id, "Video đã bị xóa trên YouTube."),
            _ if matches!(processing, Some("failed" | "terminated")) => {
                self.mark_failed(publication_id, "YouTube dừng xử lý video.")
            }
            _ => self.reschedule(publication_id, processing.unwrap_or("processing")),
        }?;
        Ok(changed)
    }

    pub async fn upload(
        &self,
        publication_id: &str,
        job_id: &str,
        route: &AccountHttp,
        token: &str,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let publication = self.load(publication_id)?;
        if publication.connection_id.is_empty() {
            return Err("Publication chưa gắn tài khoản YouTube.".into());
        }
        route.ensure_account(&publication.connection_id)?;
        if !Path::new(&publication.video_path).is_file() {
            return Err("Không tìm thấy file video trong kho đăng bài.".into());
        }
        let metadata = std::fs::metadata(&publication.video_path)?;
        if metadata.len() == 0 || metadata.len() > MAX_FILE_BYTES {
            return Err("File video rỗng hoặc vượt giới hạn 256 GB của YouTube.".into());
        }
        validate(&publication)?;
        let total = metadata.len();
        self.begin(&publication.id, job_id, total)?;
        let publication = self.load(publication_id)?;
        route
            .run(
                self.upload_loop(publication, total, route, token, progress, cancel),
                cancel,
            )
            .await
    }

    async fn upload_loop(
        &self,
        mut publication: Publication,
        total: u64,
        route: &AccountHttp,
        token: &str,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let client = &route.client;
        let mut auth = HeaderValue::try_from(format!("Bearer {token}"))?;
        auth.set_sensitive(true);
        let mime = mime_for(&publication.video_path);
        let mut session = publication.session_uri.take();
        let mut offset = publication.confirmed.min(total);
        let mut final_sent = publication.final_chunk_sent;

        if let Some(uri) = &session {
            validate_session_uri(uri)?;
            match probe(client, uri, &auth, total, cancel).await? {
                Probe::Done(id) => return self.complete(&publication.id, &id),
                Probe::Partial(confirmed) => {
                    offset = confirmed.min(total);
                    self.save_progress(&publication.id, offset)?;
                }
                Probe::Expired if final_sent => {
                    return Err(
                        "YouTube đã nhận byte cuối nhưng phiên hết hạn trước khi trả video id."
                            .into(),
                    );
                }
                Probe::Expired => {
                    self.clear_session(&publication.id)?;
                    session = None;
                    offset = 0;
                    final_sent = false;
                }
            }
        }

        let mut file = File::open(&publication.video_path)?;
        while offset < total {
            cancel.check()?;
            if session.is_none() {
                let uri = initialize(client, &auth, &publication, total, mime, cancel).await?;
                self.save_session(&publication.id, &uri, total)?;
                session = Some(uri);
                offset = 0;
                final_sent = false;
            }
            file.seek(SeekFrom::Start(offset))?;
            let length = (total - offset).min(CHUNK_SIZE as u64) as usize;
            let mut bytes = vec![0u8; length];
            file.read_exact(&mut bytes)?;
            let end = offset + length as u64 - 1;
            let is_final = end + 1 >= total;
            if is_final && !final_sent {
                route.reverify(cancel).await?;
                self.mark_final(&publication.id)?;
                final_sent = true;
            }
            let response = send_chunk(
                client,
                session.as_deref().ok_or("Thiếu phiên upload YouTube.")?,
                &auth,
                bytes,
                offset,
                end,
                total,
                mime,
                cancel,
            )
            .await?;
            match response {
                Probe::Done(id) => return self.complete(&publication.id, &id),
                Probe::Partial(confirmed) => {
                    offset = confirmed.min(total);
                    self.save_progress(&publication.id, offset)?;
                    report(&progress, offset, total, "Đang upload YouTube");
                }
                Probe::Expired if final_sent => {
                    return Err(
                        "YouTube đã nhận byte cuối nhưng chưa trả video id. Không tự upload lại."
                            .into(),
                    );
                }
                Probe::Expired => {
                    self.clear_session(&publication.id)?;
                    session = None;
                    offset = 0;
                    final_sent = false;
                }
            }
        }
        Err("YouTube đã nhận đủ file nhưng chưa trả video id.".into())
    }

    fn load(&self, id: &str) -> AppResult<Publication> {
        let connection = self.database.open_read_only()?;
        connection
            .query_row(
                "SELECT p.id,COALESCE((SELECT a.stored_path FROM pub_media_assets a WHERE a.content_item_id=p.content_item_id AND a.kind='Video' ORDER BY a.id LIMIT 1),c.original_path),d.connection_id,p.title,p.description,p.tags_json,p.privacy,CASE WHEN p.use_native_schedule=1 THEN p.scheduled_at END,p.upload_session_uri,COALESCE(p.upload_bytes_confirmed,0),p.final_chunk_sent_at IS NOT NULL
                 FROM pub_publications p JOIN pub_content_items c ON c.id=p.content_item_id JOIN pub_destinations d ON d.id=p.destination_id
                 WHERE p.id=?1 AND d.platform='YouTube' AND p.status IN ('Draft','Scheduled','Uploading','RetryScheduled')",
                [id],
                |row| {
                    Ok(Publication {
                        id: row.get(0)?,
                        video_path: row.get(1)?,
                        connection_id: row.get(2)?,
                        title: row.get(3)?,
                        description: row.get(4)?,
                        tags: serde_json::from_str(&row.get::<_, String>(5)?).unwrap_or_default(),
                        privacy: row.get(6)?,
                        publish_at: row.get(7)?,
                        session_uri: row.get(8)?,
                        confirmed: row.get::<_, i64>(9)?.max(0) as u64,
                        final_chunk_sent: row.get(10)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| "Publication YouTube không còn ở trạng thái có thể upload.".into())
    }

    fn begin(&self, id: &str, job_id: &str, total: u64) -> AppResult<()> {
        let changed = self.database.open()?.execute(
            "UPDATE pub_publications SET status='Uploading',job_id=?2,upload_bytes_total=?3,last_error=NULL,updated_at=?4
             WHERE id=?1 AND (job_id IS NULL OR job_id=?2) AND status IN ('Draft','Scheduled','Uploading','RetryScheduled')",
            params![id, job_id, i64::try_from(total)?, now_ms()],
        )?;
        if changed == 0 {
            return Err("Publication đang được tác vụ khác xử lý.".into());
        }
        Ok(())
    }

    fn save_session(&self, id: &str, uri: &str, total: u64) -> AppResult<()> {
        self.database.open()?.execute(
            "UPDATE pub_publications SET upload_session_uri=?2,upload_bytes_total=?3,upload_bytes_confirmed=0,upload_started_at=COALESCE(upload_started_at,?4),updated_at=?4 WHERE id=?1",
            params![id, uri, i64::try_from(total)?, now_ms()],
        )?;
        Ok(())
    }
    fn save_progress(&self, id: &str, confirmed: u64) -> AppResult<()> {
        self.database.open()?.execute(
            "UPDATE pub_publications SET upload_bytes_confirmed=?2,updated_at=?3 WHERE id=?1",
            params![id, i64::try_from(confirmed)?, now_ms()],
        )?;
        Ok(())
    }
    fn mark_final(&self, id: &str) -> AppResult<()> {
        self.database.open()?.execute(
            "UPDATE pub_publications SET final_chunk_sent_at=?2,updated_at=?2 WHERE id=?1",
            params![id, now_ms()],
        )?;
        Ok(())
    }
    fn clear_session(&self, id: &str) -> AppResult<()> {
        self.database.open()?.execute(
            "UPDATE pub_publications SET upload_session_uri=NULL,upload_bytes_total=NULL,upload_bytes_confirmed=0,final_chunk_sent_at=NULL,updated_at=?2 WHERE id=?1",
            params![id, now_ms()],
        )?;
        Ok(())
    }
    fn complete(&self, id: &str, remote_id: &str) -> AppResult<Value> {
        let now = now_ms();
        self.database.open()?.execute(
            "UPDATE pub_publications SET status='Processing',remote_id=?2,remote_url=?3,upload_completed_at=?4,job_id=NULL,last_error=NULL,next_check_at=?4,updated_at=?4 WHERE id=?1",
            params![id, remote_id, format!("https://youtu.be/{remote_id}"), now],
        )?;
        Ok(json!({"publicationId":id,"remoteId":remote_id,"status":"Processing"}))
    }

    fn reschedule(&self, id: &str, detail: &str) -> AppResult<bool> {
        let now = now_ms();
        Ok(self.database.open()?.execute(
            "UPDATE pub_publications SET next_check_at=?2,processing_polls=processing_polls+1,last_error=?3,updated_at=?2 WHERE id=?1 AND status='Processing'",
            params![id, now + 60_000, detail,],
        )? > 0)
    }

    fn mark_published(&self, id: &str) -> AppResult<bool> {
        let now = now_ms();
        Ok(self.database.open()?.execute(
            "UPDATE pub_publications SET status='Published',published_at=?2,next_check_at=NULL,last_error=NULL,updated_at=?2 WHERE id=?1 AND status='Processing'",
            params![id, now],
        )? > 0)
    }

    fn mark_failed(&self, id: &str, detail: &str) -> AppResult<bool> {
        let now = now_ms();
        Ok(self.database.open()?.execute(
            "UPDATE pub_publications SET status='Failed',next_check_at=NULL,last_error=?2,updated_at=?3 WHERE id=?1 AND status='Processing'",
            params![id, detail, now],
        )? > 0)
    }
}

#[derive(Debug)]
enum Probe {
    Done(String),
    Partial(u64),
    Expired,
}

async fn initialize(
    client: &reqwest::Client,
    auth: &HeaderValue,
    publication: &Publication,
    total: u64,
    mime: &str,
    cancel: &Cancellation,
) -> AppResult<String> {
    let mut status = json!({
        "privacyStatus": publication.privacy.to_ascii_lowercase(),
        "selfDeclaredMadeForKids": false
    });
    if let Some(scheduled) = publication.publish_at
        && publication.privacy == "Public"
    {
        let due = DateTime::<Utc>::from_timestamp_millis(scheduled)
            .ok_or("Giờ hẹn publication không hợp lệ.")?;
        status["publishAt"] = Value::String(due.to_rfc3339());
        status["privacyStatus"] = Value::String("private".into());
    }
    let body = json!({
        "snippet": {
            "title": publication.title,
            "description": publication.description,
            "tags": publication.tags,
            "categoryId": "22"
        },
        "status": status
    });
    let response = client
        .post(format!(
            "{UPLOAD_API}/videos?part=snippet,status&uploadType=resumable"
        ))
        .header(AUTHORIZATION, auth)
        .header(CONTENT_TYPE, "application/json; charset=UTF-8")
        .header("X-Upload-Content-Length", total)
        .header("X-Upload-Content-Type", mime)
        .json(&body)
        .send()
        .await
        .map_err(|error| format!("Không khởi tạo phiên YouTube: {error}"))?;
    cancel.check()?;
    if !response.status().is_success() {
        return Err(format!(
            "YouTube từ chối khởi tạo upload (HTTP {}).",
            response.status()
        )
        .into());
    }
    let uri = response
        .headers()
        .get(LOCATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
        .ok_or("YouTube không trả URL phiên resumable.")?;
    validate_session_uri(&uri)?;
    Ok(uri)
}

fn validate_session_uri(uri: &str) -> AppResult<()> {
    let url = reqwest::Url::parse(uri).map_err(|_| "URL phiên upload YouTube không hợp lệ.")?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || !matches!(
            url.host_str(),
            Some("www.googleapis.com" | "youtube.googleapis.com" | "upload.youtube.com")
        )
    {
        return Err("URL phiên upload không thuộc YouTube API.".into());
    }
    Ok(())
}

async fn probe(
    client: &reqwest::Client,
    uri: &str,
    auth: &HeaderValue,
    total: u64,
    cancel: &Cancellation,
) -> AppResult<Probe> {
    let response = client
        .put(uri)
        .header(AUTHORIZATION, auth)
        .header(CONTENT_LENGTH, 0)
        .header(CONTENT_RANGE, format!("bytes */{total}"))
        .send()
        .await
        .map_err(|error| format!("Không hỏi được tiến độ upload YouTube: {error}"))?;
    cancel.check()?;
    parse_probe(response).await
}

#[allow(clippy::too_many_arguments)]
async fn send_chunk(
    client: &reqwest::Client,
    uri: &str,
    auth: &HeaderValue,
    bytes: Vec<u8>,
    offset: u64,
    end: u64,
    total: u64,
    mime: &str,
    cancel: &Cancellation,
) -> AppResult<Probe> {
    let response = client
        .put(uri)
        .header(AUTHORIZATION, auth)
        .header(CONTENT_TYPE, mime)
        .header(CONTENT_LENGTH, bytes.len())
        .header(CONTENT_RANGE, format!("bytes {offset}-{end}/{total}"))
        .body(bytes)
        .send()
        .await
        .map_err(|error| format!("Upload chunk YouTube lỗi: {error}"))?;
    cancel.check()?;
    parse_probe(response).await
}

async fn parse_probe(response: reqwest::Response) -> AppResult<Probe> {
    let status = response.status();
    if status == reqwest::StatusCode::PERMANENT_REDIRECT {
        let confirmed = response
            .headers()
            .get("Range")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.rsplit('-').next())
            .and_then(|value| value.parse::<u64>().ok())
            .map_or(0, |last| last.saturating_add(1));
        return Ok(Probe::Partial(confirmed));
    }
    if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::GONE {
        return Ok(Probe::Expired);
    }
    if !status.is_success() {
        return Err(format!("YouTube trả HTTP {status} khi upload.").into());
    }
    let body: Value = response
        .json()
        .await
        .map_err(|_| "YouTube trả phản hồi upload không hợp lệ.")?;
    body.get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(|id| Probe::Done(id.to_owned()))
        .ok_or_else(|| "YouTube trả đủ byte nhưng thiếu video id.".into())
}

fn mime_for(path: &str) -> &'static str {
    match Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "mp4" => "video/mp4",
        "m4v" => "video/x-m4v",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "wmv" => "video/x-ms-wmv",
        "flv" => "video/x-flv",
        "3gp" => "video/3gpp",
        "mpg" => "video/mpeg",
        "mpeg" => "video/mpeg",
        _ => "application/octet-stream",
    }
}

fn validate(publication: &Publication) -> AppResult<()> {
    let title = publication.title.trim();
    if title.is_empty() || title.chars().count() > 100 || title.contains(['<', '>']) {
        return Err("Tiêu đề YouTube phải có từ 1 đến 100 ký tự và không chứa < hoặc >.".into());
    }
    if publication.description.len() > 5_000 || publication.description.contains(['<', '>']) {
        return Err("Mô tả YouTube vượt 5.000 byte hoặc chứa < hoặc >.".into());
    }
    if publication
        .tags
        .iter()
        .any(|tag| tag.trim().is_empty() || tag.contains([',', '<', '>']))
        || publication
            .tags
            .iter()
            .map(|tag| tag.len() + usize::from(tag.contains(' ')) * 2)
            .sum::<usize>()
            + publication.tags.len().saturating_sub(1)
            > 500
    {
        return Err("Thẻ YouTube không hợp lệ hoặc vượt 500 ký tự.".into());
    }
    if mime_for(&publication.video_path) == "application/octet-stream" {
        return Err("Định dạng file không nằm trong danh sách YouTube hỗ trợ.".into());
    }
    Ok(())
}

fn report(progress: &Option<Progress>, offset: u64, total: u64, message: &str) {
    if let Some(progress) = progress {
        progress(offset as f64 / total as f64, message);
    }
}
