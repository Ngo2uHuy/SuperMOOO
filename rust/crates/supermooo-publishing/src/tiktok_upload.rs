use crate::{
    campaigns::{raise, resolve},
    connections::read_publish_settings,
    http::{ErrorKind, PlatformError, read_response, request_json},
    oauth_connect::connection_mode,
    oauth_provider::OAuthProvider,
    traffic::{RequestBlocked, RequestContext, TrafficController},
    upload::Progress,
};
use reqwest::{
    StatusCode, Url,
    header::{CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, HeaderValue},
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use supermooo_core::{AppResult, now_ms, publishing::ConnectionMode};
use supermooo_data::{Database, settings::field};
use supermooo_infrastructure::{cancellation::Cancellation, network::account_route::AccountHttp};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, SeekFrom},
};

const API: &str = "https://open.tiktokapis.com/v2/post/publish";
const PROVIDER: OAuthProvider = OAuthProvider::TikTok;
const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const CHUNK_BYTES: u64 = 10 * 1024 * 1024;
const INBOX_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;
const INBOX_DETAIL: &str = "Mở thông báo trong app TikTok để hoàn tất bài đăng trong 24 giờ.";

#[derive(Clone)]
pub struct TikTokUploader {
    database: Database,
    traffic: Arc<TrafficController>,
}

#[derive(Deserialize)]
pub struct CreatorInfo {
    #[serde(default)]
    pub creator_nickname: String,
    #[serde(default)]
    pub creator_username: String,
    pub privacy_level_options: Vec<String>,
    pub comment_disabled: bool,
    pub duet_disabled: bool,
    pub stitch_disabled: bool,
    pub max_video_post_duration_sec: Option<u64>,
}

fn direct_post_audited(settings: &Value) -> bool {
    field(settings, "Values")
        .and_then(|values| values.get("tiktok_direct_post_audited"))
        .is_some_and(|value| {
            value.as_bool().unwrap_or_else(|| {
                value
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("true"))
            })
        })
}

fn has_scope(scopes: &str, required: &str) -> bool {
    scopes
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .any(|scope| scope == required)
}

pub(crate) fn validate_draft_settings(json: &str) -> AppResult<()> {
    if !serde_json::from_str::<Value>(json)?.is_object() {
        return Err("Cấu hình bài TikTok không hợp lệ.".into());
    }
    Direct::from_publication(Some(json)).map(|_| ())
}

pub struct Video {
    pub connection_id: String,
    pub path: PathBuf,
    asset_bytes: u64,
    hash: String,
    caption: String,
    account_external: String,
    target_external: String,
    scopes: String,
    account_status: String,
    native_schedule: bool,
    when: Option<i64>,
    synthetic: bool,
    direct: Option<Direct>,
    audited: bool,
    session: Option<String>,
    final_sent: bool,
    saved_total: Option<u64>,
}

#[derive(Clone)]
struct Direct {
    privacy: String,
    allow_comment: bool,
    allow_duet: bool,
    allow_stitch: bool,
    commercial: bool,
    your_brand: bool,
    branded: bool,
    consent: bool,
}

impl Direct {
    fn from_publication(settings: Option<&str>) -> AppResult<Option<Self>> {
        let value: Value = settings
            .filter(|s| !s.trim().is_empty())
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default();
        let Some(tiktok) = field(&value, "TikTok").filter(|value| !value.is_null()) else {
            return Ok(None);
        };
        if !tiktok.is_object() {
            return Err("Cấu hình bài TikTok không hợp lệ.".into());
        }
        match field(tiktok, "Mode")
            .and_then(Value::as_str)
            .unwrap_or("Inbox")
        {
            "Inbox" => Ok(None),
            "DirectPost" => {
                let enabled = |key| field(tiktok, key).and_then(Value::as_bool) == Some(true);
                Ok(Some(Self {
                    privacy: field(tiktok, "PrivacyLevel")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .into(),
                    allow_comment: enabled("AllowComment"),
                    allow_duet: enabled("AllowDuet"),
                    allow_stitch: enabled("AllowStitch"),
                    commercial: enabled("DiscloseContent"),
                    your_brand: enabled("YourBrand"),
                    branded: enabled("BrandedContent"),
                    consent: enabled("UserConsented"),
                }))
            }
            _ => Err("Chế độ đăng TikTok không hợp lệ.".into()),
        }
    }

    fn validate(&self, audited: bool) -> AppResult<()> {
        if !self.consent {
            return Err(
                "Cần xác nhận điều khoản âm nhạc và nội dung TikTok trước khi đăng trực tiếp."
                    .into(),
            );
        }
        if !matches!(
            self.privacy.as_str(),
            "PUBLIC_TO_EVERYONE" | "MUTUAL_FOLLOW_FRIENDS" | "FOLLOWER_OF_CREATOR" | "SELF_ONLY"
        ) {
            return Err("Chọn quyền riêng tư Direct Post trước khi đăng TikTok.".into());
        }
        if !audited && self.privacy != "SELF_ONLY" {
            return Err(
                "Ứng dụng TikTok chưa qua audit, Direct Post chỉ dùng quyền Chỉ mình tôi.".into(),
            );
        }
        if self.commercial && !(self.your_brand || self.branded) {
            return Err("Chọn loại công bố nội dung thương mại cho bài TikTok.".into());
        }
        if self.commercial && self.branded && self.privacy == "SELF_ONLY" {
            return Err("Nội dung tài trợ TikTok cần quyền riêng tư khác Chỉ mình tôi.".into());
        }
        Ok(())
    }
}

impl Video {
    pub fn validate(&self, duration: Option<f64>) -> AppResult<()> {
        if self.account_status != "Connected"
            || self.account_external.is_empty()
            || self.account_external != self.target_external
        {
            return Err(
                "Kênh TikTok chưa kết nối đúng tài khoản OAuth. Đồng bộ tài khoản ở S23.".into(),
            );
        }
        if self.native_schedule {
            return Err("TikTok không hỗ trợ hẹn giờ trên nền tảng.".into());
        }
        if self.when.is_some_and(|at| at > now_ms()) {
            return Err("Bài TikTok chưa đến thời điểm đăng.".into());
        }
        let required = if self.direct.is_some() {
            "video.publish"
        } else {
            "video.upload"
        };
        if !has_scope(&self.scopes, required) {
            return Err(
                format!("Tài khoản TikTok thiếu quyền {required}. Kết nối lại ở S23.").into(),
            );
        }
        if self.caption.encode_utf16().count() > 2200 {
            return Err("Caption TikTok tối đa 2200 ký tự.".into());
        }
        if let Some(direct) = &self.direct {
            direct.validate(self.audited)?;
        }
        if self.direct.is_none() && duration.is_some_and(|seconds| seconds > 600.0) {
            return Err("TikTok Inbox nhận video tối đa 10 phút.".into());
        }
        if duration.is_some_and(|seconds| !seconds.is_finite() || seconds <= 0.0) {
            return Err("Không xác định được thời lượng video TikTok.".into());
        }
        if self.asset_bytes == 0 || self.asset_bytes > MAX_BYTES {
            return Err("TikTok nhận video tối đa 4 GB và cần file có dữ liệu.".into());
        }
        if self
            .saved_total
            .is_some_and(|total| total != self.asset_bytes)
        {
            return Err("Kích thước video TikTok khác với phiên upload đã lưu.".into());
        }
        mime(&self.path)?;
        if std::fs::metadata(&self.path)
            .is_ok_and(|file| file.is_file() && file.len() == self.asset_bytes)
        {
            Ok(())
        } else {
            Err("Không tìm thấy file video TikTok hoặc kích thước đã thay đổi.".into())
        }
    }
}

struct ChunkPlan {
    total: u64,
    size: u64,
    count: u64,
}
impl ChunkPlan {
    fn new(total: u64) -> Self {
        let size = total.min(CHUNK_BYTES);
        Self {
            total,
            size,
            count: total / size,
        }
    }
    fn bounds(&self, index: u64) -> (u64, u64) {
        let start = index * self.size;
        let end = if index + 1 == self.count {
            self.total
        } else {
            start + self.size
        };
        (start, end)
    }
    fn index(&self, bytes: u64) -> u64 {
        (bytes / self.size).min(self.count - 1)
    }
}

struct Session {
    id: String,
    upload: Option<Url>,
}

pub(crate) fn valid_id(value: &str) -> bool {
    let suffix = value
        .strip_prefix("v_pub_")
        .or_else(|| value.strip_prefix("v_inbox_"));
    suffix.is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 60
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_~.-".contains(&b))
    })
}

fn upload_url(text: &str) -> AppResult<Url> {
    let url = Url::parse(text).map_err(|_| "Địa chỉ upload TikTok không hợp lệ.")?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || !url
            .host_str()
            .is_some_and(|host| host == "tiktokapis.com" || host.ends_with(".tiktokapis.com"))
    {
        return Err("Địa chỉ upload không thuộc TikTok API.".into());
    }
    Ok(url)
}

impl Session {
    fn load(value: &str) -> AppResult<Self> {
        let (id, url) = value
            .split_once(' ')
            .map_or((value, None), |(id, url)| (id, Some(url)));
        if !valid_id(id) {
            return Err("Mã phiên upload TikTok không hợp lệ.".into());
        }
        Ok(Self {
            id: id.into(),
            upload: url.map(upload_url).transpose()?,
        })
    }
    fn checkpoint(&self) -> AppResult<String> {
        Ok(format!(
            "{} {}",
            self.id,
            self.upload
                .as_ref()
                .ok_or("Thiếu địa chỉ phiên upload TikTok.")?
        ))
    }
}

struct Status {
    name: String,
    bytes: Option<u64>,
    public_post: Option<String>,
}

fn mime(path: &Path) -> AppResult<&'static str> {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "mp4" => Ok("video/mp4"),
        "mov" => Ok("video/quicktime"),
        "webm" => Ok("video/webm"),
        _ => Err("TikTok nhận video MP4, MOV hoặc WebM.".into()),
    }
}

fn caption(title: &str, description: &str, tags: &[String]) -> String {
    let mut text = if description.trim().is_empty() {
        title.trim()
    } else {
        description.trim()
    }
    .to_owned();
    let mut seen = std::collections::HashSet::new();
    for tag in tags {
        let tag = format!(
            "#{}",
            tag.chars()
                .filter(|ch| !ch.is_whitespace() && *ch != '#')
                .collect::<String>()
        );
        let key = tag.to_lowercase();
        if tag.len() > 1
            && !text
                .to_lowercase()
                .split_whitespace()
                .any(|token| token == key)
            && seen.insert(key)
        {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&tag);
        }
    }
    text
}

impl TikTokUploader {
    pub fn new(database: Database, traffic: Arc<TrafficController>) -> Self {
        Self { database, traffic }
    }

    pub fn creator_account(&self, destination: &str) -> AppResult<(String, bool)> {
        let db = self.database.open_read_only()?;
        let (account, scopes) = db.query_row(
            "SELECT c.id,COALESCE(c.scopes,'') FROM pub_destinations d JOIN pub_connections c ON c.id=d.connection_id
             WHERE d.id=?1 AND d.platform='TikTok' AND c.platform='TikTok' AND d.enabled=1 AND d.removed_at IS NULL
             AND c.api_status='Connected' AND d.remote_id<>'web-session' AND d.remote_id=c.external_account_id",
            [destination], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        ).optional()?.ok_or("Kênh TikTok chưa kết nối đúng tài khoản OAuth. Đồng bộ tài khoản ở S23.")?;
        let settings = read_publish_settings(&db)?;
        if connection_mode(&settings, &account)? != ConnectionMode::OAuth {
            return Err("Kênh TikTok dùng phiên web. Hãy chọn kênh đã kết nối API.".into());
        }
        if !has_scope(&scopes, "video.publish") {
            return Err("Tài khoản TikTok thiếu quyền video.publish. Kết nối lại ở S23.".into());
        }
        Ok((account, direct_post_audited(&settings)))
    }

    pub async fn creator_info(
        &self,
        route: &AccountHttp,
        token: &str,
        account: &str,
        audited: bool,
        cancel: &Cancellation,
    ) -> AppResult<CreatorInfo> {
        route.ensure_account(account)?;
        let context = self.traffic.scope("TikTok", account, true);
        let wire = Wire {
            route,
            token,
            context: &context,
            cancel,
        };
        let mut creator = route.run(wire.creator(), cancel).await?;
        if !audited {
            creator
                .privacy_level_options
                .retain(|value| value == "SELF_ONLY");
        }
        Ok(creator)
    }

    pub fn video(&self, id: &str) -> AppResult<Video> {
        let db = self.database.open_read_only()?;
        let settings = read_publish_settings(&db)?;
        let audited = direct_post_audited(&settings);
        let row = db.query_row(
            "SELECT d.connection_id,a.stored_path,a.size_bytes,a.sha256,p.title,p.description,p.tags_json,
                    c.external_account_id,d.remote_id,c.scopes,c.api_status,p.use_native_schedule,p.scheduled_at,
                    p.contains_synthetic_media,p.platform_settings_json,p.upload_session_uri,p.final_chunk_sent_at IS NOT NULL,p.upload_bytes_total
             FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id JOIN pub_connections c ON c.id=d.connection_id
             JOIN pub_media_assets a ON a.id=(SELECT m.id FROM pub_media_assets m WHERE m.kind='Video' AND m.content_item_id=p.content_item_id ORDER BY m.id LIMIT 1)
             WHERE p.id=?1 AND d.platform='TikTok' AND c.platform='TikTok' AND d.enabled=1 AND d.removed_at IS NULL
             AND p.status IN ('Draft','Scheduled','Uploading','RetryScheduled') AND p.remote_id IS NULL",
            [id],|r| Ok((Video { connection_id:r.get(0)?, path:PathBuf::from(r.get::<_,String>(1)?),asset_bytes:r.get::<_,i64>(2)?.max(0) as u64,hash:r.get(3)?,
                caption:String::new(),account_external:r.get::<_,Option<String>>(7)?.unwrap_or_default(),target_external:r.get(8)?,
                scopes:r.get::<_,Option<String>>(9)?.unwrap_or_default(),account_status:r.get(10)?,native_schedule:r.get(11)?,when:r.get(12)?,
                synthetic:r.get(13)?,direct:None,audited,session:r.get(15)?,final_sent:r.get(16)?,saved_total:r.get::<_,Option<i64>>(17)?.map(|size|size.max(0) as u64),
            },r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,Option<String>>(14)?)))
            .optional()?.ok_or("Bài TikTok thiếu video hoặc không còn ở trạng thái cho phép tải lên.")?;
        let (mut video, title, description, tags, platform_settings) = row;
        if connection_mode(&settings, &video.connection_id)? != ConnectionMode::OAuth {
            return Err("Bài TikTok này dùng phiên web.".into());
        }
        video.caption = caption(
            &title,
            &description,
            &serde_json::from_str::<Vec<String>>(&tags)?,
        );
        video.direct = Direct::from_publication(platform_settings.as_deref())?;
        video.validate(None)?;
        Ok(video)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upload(
        &self,
        id: &str,
        job_id: &str,
        video: Video,
        duration: f64,
        route: &AccountHttp,
        token: &str,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        route.ensure_account(&video.connection_id)?;
        video.validate(Some(duration))?;
        let mime = mime(&video.path)?;
        let mut file = File::open(&video.path).await?;
        let modified = file.metadata().await?.modified()?;
        validate_file(&mut file, &video, cancel).await?;
        let plan = ChunkPlan::new(video.asset_bytes);
        self.claim(id, job_id, &video.connection_id, plan.total)?;
        let context = self.traffic.scope("TikTok", &video.connection_id, false);
        let wire = Wire {
            route,
            token,
            context: &context,
            cancel,
        };
        let result = route
            .run(
                self.transfer(
                    &wire, id, job_id, &video, duration, &mut file, modified, mime, &plan, progress,
                ),
                cancel,
            )
            .await;
        match result {
            Ok(result) => {
                self.complete(id, job_id, &result, plan.total)?;
                Ok(json!({"publicationId":id,"remoteId":result,"status":"Processing"}))
            }
            Err(error) => {
                if let Err(checkpoint_error) = self.record_failure(id, job_id, &error.to_string()) {
                    return Err(format!(
                        "{error}; không cập nhật được trạng thái TikTok: {checkpoint_error}"
                    )
                    .into());
                }
                Err(error)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn transfer(
        &self,
        wire: &Wire<'_>,
        id: &str,
        job_id: &str,
        video: &Video,
        duration: f64,
        file: &mut File,
        modified: std::time::SystemTime,
        mime: &str,
        plan: &ChunkPlan,
        progress: Option<Progress>,
    ) -> AppResult<String> {
        let mut session = video.session.as_deref().map(Session::load).transpose()?;
        let mut sent_final = video.final_sent;
        if sent_final && session.is_none() {
            return Err(
                "Mất phiên TikTok sau khi gửi chunk cuối. Cần kiểm tra trong app TikTok.".into(),
            );
        }
        for _ in 0..2 {
            let mut index = 0;
            if let Some(saved) = &session {
                match wire.status(&saved.id).await {
                    Ok(status)
                        if status.name == "PROCESSING_UPLOAD"
                            && status.bytes.unwrap_or_default() < plan.total
                            && saved.upload.is_some() =>
                    {
                        if sent_final {
                            return Err("TikTok chưa xác nhận chunk cuối của phiên đã lưu. Đang chờ đối soát.".into());
                        }
                        index = plan.index(status.bytes.unwrap_or_default());
                    }
                    Ok(status)
                        if status.name != "PROCESSING_UPLOAD"
                            || status.bytes.is_some_and(|bytes| bytes >= plan.total) =>
                    {
                        if status.name == "FAILED" && !sent_final {
                            self.clear_session(id, job_id)?;
                            session = None;
                        } else {
                            return Ok(saved.id.clone());
                        }
                    }
                    Err(error)
                        if kind(error.as_ref()) == Some(ErrorKind::NotFound) && !sent_final =>
                    {
                        self.clear_session(id, job_id)?;
                        session = None;
                    }
                    Err(error) => return Err(error),
                    _ if !sent_final => {
                        self.clear_session(id, job_id)?;
                        session = None;
                    }
                    _ => return Err("Mất địa chỉ upload TikTok sau khi gửi chunk cuối.".into()),
                }
            }
            if session.is_none() {
                let created = wire.init(video, duration, plan).await?;
                self.save_session(id, job_id, &created, plan.total)?;
                session = Some(created);
                sent_final = false;
            }
            let current = session.as_ref().ok_or("Thiếu phiên TikTok.")?;
            let upload = current
                .upload
                .as_ref()
                .ok_or("Thiếu địa chỉ upload TikTok.")?;
            let mut synced = false;
            while index < plan.count {
                wire.cancel.check()?;
                let (start, end) = plan.bounds(index);
                let final_chunk = index + 1 == plan.count;
                file.seek(SeekFrom::Start(start)).await?;
                let mut bytes = vec![0; usize::try_from(end - start)?];
                file.read_exact(&mut bytes).await?;
                if final_chunk {
                    let metadata = file.metadata().await?;
                    if metadata.len() != plan.total || metadata.modified()? != modified {
                        return Err("File video TikTok đã đổi giữa lúc tải lên.".into());
                    }
                    wire.route.reverify(wire.cancel).await?;
                    self.mark_final(id, job_id)?;
                    sent_final = true;
                }
                match wire
                    .chunk(upload, mime, bytes, start, end, plan.total)
                    .await
                {
                    Ok(StatusCode::CREATED) => return Ok(current.id.clone()),
                    Ok(StatusCode::OK) if final_chunk => return Ok(current.id.clone()),
                    Ok(StatusCode::PARTIAL_CONTENT | StatusCode::OK) if !final_chunk => {
                        self.save_progress(id, job_id, end)?;
                        if let Some(progress) = &progress {
                            progress(end as f64 / plan.total as f64, "Đang tải lên TikTok");
                        }
                        index += 1;
                    }
                    Ok(StatusCode::RANGE_NOT_SATISFIABLE) if !synced => {
                        synced = true;
                        let status = wire.status(&current.id).await?;
                        if status.name != "PROCESSING_UPLOAD"
                            || status.bytes.is_some_and(|bytes| bytes >= plan.total)
                        {
                            return Ok(current.id.clone());
                        }
                        if sent_final {
                            return Err("TikTok chưa xác nhận byte cuối khi đối soát.".into());
                        }
                        index =
                            plan.index(status.bytes.ok_or("TikTok không trả số byte đã nhận.")?);
                    }
                    Ok(StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) if !sent_final => {
                        self.clear_session(id, job_id)?;
                        session = None;
                        break;
                    }
                    error if sent_final => {
                        if let Ok(status) = wire.status(&current.id).await
                            && (status.name != "PROCESSING_UPLOAD"
                                || status.bytes.is_some_and(|bytes| bytes >= plan.total))
                        {
                            return Ok(current.id.clone());
                        }
                        return Err(match error {
                            Err(error) => error,
                            Ok(_) => "TikTok chưa xác nhận đã nhận byte cuối.".into(),
                        });
                    }
                    Err(error) => return Err(error),
                    Ok(code) => return Err(format!("TikTok trả HTTP {code} khi tải chunk.").into()),
                }
            }
        }
        Err("Không thể tiếp tục phiên upload TikTok đã hết hạn.".into())
    }
}

fn kind(error: &(dyn std::error::Error + Send + Sync + 'static)) -> Option<ErrorKind> {
    error.downcast_ref::<PlatformError>().map(|e| e.kind)
}

async fn validate_file(file: &mut File, video: &Video, cancel: &Cancellation) -> AppResult<()> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    let mut bytes = 0_u64;
    loop {
        cancel.check()?;
        let n = file.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        if bytes > video.asset_bytes {
            return Err("Video TikTok đã thay đổi kích thước.".into());
        }
        hash.update(&buffer[..n]);
    }
    if bytes != video.asset_bytes
        || !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(&video.hash)
    {
        return Err(
            "Video TikTok khác file đã lưu trong kho. Tạo bản nháp từ file hiện tại.".into(),
        );
    }
    Ok(())
}

struct Wire<'a> {
    route: &'a AccountHttp,
    token: &'a str,
    context: &'a RequestContext,
    cancel: &'a Cancellation,
}

impl Wire<'_> {
    async fn post(&self, path: &str, body: Value) -> AppResult<Value> {
        let mut auth = HeaderValue::try_from(format!("Bearer {}", self.token))
            .map_err(|_| "Token TikTok không hợp lệ.")?;
        auth.set_sensitive(true);
        let response = request_json(
            self.route
                .client
                .post(format!("{API}{path}"))
                .header(reqwest::header::AUTHORIZATION, auth)
                .json(&body)
                .timeout(Duration::from_secs(60)),
            PROVIDER,
            1024 * 1024,
            self.cancel,
            Some(self.context),
        )
        .await?;
        response
            .get("data")
            .filter(|data| data.is_object())
            .cloned()
            .ok_or_else(|| PlatformError::bad_response(PROVIDER).into())
    }

    async fn creator(&self) -> AppResult<CreatorInfo> {
        let data = self.post("/creator_info/query/", json!({})).await?;
        serde_json::from_value(data).map_err(|_| PlatformError::bad_response(PROVIDER).into())
    }

    async fn init(&self, video: &Video, duration: f64, plan: &ChunkPlan) -> AppResult<Session> {
        let source = json!({"source":"FILE_UPLOAD","video_size":plan.total,"chunk_size":plan.size,"total_chunk_count":plan.count});
        let (path, body) = if let Some(direct) = &video.direct {
            let creator = self.creator().await?;
            if !creator.privacy_level_options.contains(&direct.privacy) {
                return Err(
                    "Quyền riêng tư đã chọn không có trong cài đặt TikTok của tài khoản.".into(),
                );
            }
            if creator
                .max_video_post_duration_sec
                .is_some_and(|max| duration > max as f64)
            {
                return Err("Video vượt thời lượng đăng trực tiếp của tài khoản TikTok.".into());
            }
            (
                "/video/init/",
                json!({"source_info":source,"post_info":{
                    "title":video.caption,"privacy_level":direct.privacy,
                    "disable_comment":!direct.allow_comment || creator.comment_disabled,
                    "disable_duet":!direct.allow_duet || creator.duet_disabled,
                    "disable_stitch":!direct.allow_stitch || creator.stitch_disabled,
                    "brand_organic_toggle":direct.commercial && direct.your_brand,
                    "brand_content_toggle":direct.commercial && direct.branded,"is_aigc":video.synthetic
                }}),
            )
        } else {
            ("/inbox/video/init/", json!({"source_info":source}))
        };
        let data = self.post(path, body).await?;
        let id = data["publish_id"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or_else(|| PlatformError::bad_response(PROVIDER))?;
        let url = data["upload_url"]
            .as_str()
            .ok_or_else(|| PlatformError::bad_response(PROVIDER))?;
        Ok(Session {
            id: id.into(),
            upload: Some(upload_url(url)?),
        })
    }

    async fn status(&self, id: &str) -> AppResult<Status> {
        if !valid_id(id) {
            return Err("Mã publish_id TikTok không hợp lệ.".into());
        }
        let data = self
            .post("/status/fetch/", json!({"publish_id":id}))
            .await?;
        let name = data["status"]
            .as_str()
            .filter(|c| {
                matches!(
                    *c,
                    "PROCESSING_UPLOAD"
                        | "PROCESSING_DOWNLOAD"
                        | "SEND_TO_USER_INBOX"
                        | "PUBLISH_COMPLETE"
                        | "FAILED"
                )
            })
            .ok_or_else(|| PlatformError::bad_response(PROVIDER))?;
        let post_id = data
            .get("publicaly_available_post_id")
            .or_else(|| data.get("publicly_available_post_id"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find_map(|id| {
                let digits = id
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| id.as_u64().map(|id| id.to_string()))?;
                (!digits.is_empty()
                    && digits.len() <= 24
                    && digits.bytes().all(|d| d.is_ascii_digit()))
                .then_some(digits)
            });
        Ok(Status {
            name: name.into(),
            bytes: data["uploaded_bytes"].as_u64(),
            public_post: post_id,
        })
    }

    async fn chunk(
        &self,
        url: &Url,
        mime: &str,
        bytes: Vec<u8>,
        start: u64,
        end: u64,
        total: u64,
    ) -> AppResult<StatusCode> {
        let mut permit = self.context.begin()?;
        // URL đã ký của TikTok cấp quyền tải; không gửi Bearer token vào request nhị phân.
        let request = self
            .route
            .client
            .put(url.clone())
            .header(CONTENT_TYPE, mime)
            .header(CONTENT_LENGTH, end - start)
            .header(CONTENT_RANGE, format!("bytes {start}-{}/{total}", end - 1))
            .body(bytes)
            .timeout(Duration::from_secs(600));
        let response = match request.send().await {
            Ok(response) => {
                permit.response(&response);
                response
            }
            Err(error) => {
                if !self.cancel.is_cancelled() {
                    permit.network_failure();
                }
                return Err(PlatformError::network(PROVIDER, &error).into());
            }
        };
        let code = response.status();
        if matches!(
            code,
            StatusCode::OK
                | StatusCode::CREATED
                | StatusCode::PARTIAL_CONTENT
                | StatusCode::RANGE_NOT_SATISFIABLE
                | StatusCode::FORBIDDEN
                | StatusCode::NOT_FOUND
        ) {
            return Ok(code);
        }
        read_response(response, PROVIDER, 65536).await?;
        Ok(code)
    }
}

fn change(count: usize) -> AppResult<()> {
    if count != 1 {
        return Err("Tác vụ không còn giữ bài đăng TikTok.".into());
    }
    Ok(())
}

impl TikTokUploader {
    fn claim(&self, id: &str, job: &str, account: &str, total: u64) -> AppResult<()> {
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if connection_mode(&read_publish_settings(&tx)?, account)? != ConnectionMode::OAuth {
            return Err("Tài khoản TikTok đã chuyển sang phiên web.".into());
        }
        change(tx.execute("UPDATE pub_publications SET status='Uploading',job_id=?2,upload_bytes_total=?3,last_error=NULL,blocked_reason=NULL,updated_at=?4
          WHERE id=?1 AND (job_id IS NULL OR job_id=?2) AND status IN ('Draft','Scheduled','RetryScheduled','Uploading') AND remote_id IS NULL
          AND EXISTS (SELECT 1 FROM pub_destinations d JOIN pub_connections c ON c.id=d.connection_id WHERE d.id=destination_id
            AND d.enabled=1 AND d.removed_at IS NULL AND d.connection_id=?5 AND d.remote_id=c.external_account_id AND c.api_status='Connected')",
            params![id,job,total as i64,now_ms(),account])?)?;
        tx.commit()?;
        Ok(())
    }

    fn clear_session(&self, id: &str, job: &str) -> AppResult<()> {
        change(self.database.open()?.execute("UPDATE pub_publications SET upload_session_uri=NULL,upload_bytes_confirmed=0,updated_at=?3
          WHERE id=?1 AND job_id=?2 AND status='Uploading' AND final_chunk_sent_at IS NULL",params![id,job,now_ms()])?)
    }

    fn save_session(&self, id: &str, job: &str, session: &Session, total: u64) -> AppResult<()> {
        change(self.database.open()?.execute("UPDATE pub_publications SET upload_session_uri=?3,upload_bytes_total=?4,upload_bytes_confirmed=0,upload_started_at=COALESCE(upload_started_at,?5),updated_at=?5
          WHERE id=?1 AND job_id=?2 AND status='Uploading' AND final_chunk_sent_at IS NULL",params![id,job,session.checkpoint()?,total as i64,now_ms()])?)
    }

    fn mark_final(&self, id: &str, job: &str) -> AppResult<()> {
        change(self.database.open()?.execute("UPDATE pub_publications SET final_chunk_sent_at=COALESCE(final_chunk_sent_at,?3),updated_at=?3
          WHERE id=?1 AND job_id=?2 AND status='Uploading' AND upload_session_uri IS NOT NULL",params![id,job,now_ms()])?)
    }

    fn save_progress(&self, id: &str, job: &str, offset: u64) -> AppResult<()> {
        change(self.database.open()?.execute("UPDATE pub_publications SET upload_bytes_confirmed=?3,updated_at=?4 WHERE id=?1 AND job_id=?2 AND status='Uploading'",
            params![id,job,offset as i64,now_ms()])?)
    }

    fn complete(&self, id: &str, job: &str, remote: &str, total: u64) -> AppResult<()> {
        change(self.database.open()?.execute("UPDATE pub_publications SET status='Processing',remote_id=?3,remote_url='https://www.tiktok.com/',upload_bytes_confirmed=?4,
          upload_completed_at=COALESCE(upload_completed_at,?5),next_check_at=?5,upload_session_uri=NULL,job_id=NULL,last_error=NULL,blocked_reason=NULL,updated_at=?5
          WHERE id=?1 AND job_id=?2 AND status='Uploading'",params![id,job,remote,total as i64,now_ms()])?)
    }

    fn record_failure(&self, id: &str, job: &str, detail: &str) -> AppResult<()> {
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (title,session,final_sent):(String,Option<String>,bool)=tx.query_row(
            "SELECT title,upload_session_uri,final_chunk_sent_at IS NOT NULL FROM pub_publications WHERE id=?1 AND job_id=?2 AND status='Uploading'",
            [id,job],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
        let now = now_ms();
        if final_sent {
            let remote = session
                .as_deref()
                .and_then(|value| value.split_whitespace().next())
                .filter(|id| valid_id(id));
            let summary =
                "Chưa rõ TikTok đã nhận chunk cuối. Kiểm tra trạng thái trước khi đăng lại.";
            change(tx.execute("UPDATE pub_publications SET status='Unknown',job_id=NULL,remote_id=?2,next_check_at=?3,last_error=?4,updated_at=?5 WHERE id=?1",
                params![id,remote,remote.map(|_|now),summary,now])?)?;
            raise(
                &tx,
                "PublishUnknown",
                id,
                &format!("Đối soát TikTok · {title}"),
                summary,
                now,
            )?;
        } else {
            change(tx.execute(
                "UPDATE pub_publications SET last_error=?3,updated_at=?4 WHERE id=?1 AND job_id=?2",
                params![id, job, detail, now],
            )?)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn due_processing(&self, now: i64) -> AppResult<Vec<(String, String)>> {
        let db = self.database.open_read_only()?;
        let mut query=db.prepare("SELECT p.id,d.connection_id FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id JOIN pub_connections c ON c.id=d.connection_id
          WHERE d.platform='TikTok' AND c.api_status='Connected' AND p.remote_id IS NOT NULL
          AND p.status IN ('Processing','AwaitingUser','Unknown') AND (p.next_check_at<=?1 OR (p.next_check_at IS NULL AND p.status<>'Unknown'))
          ORDER BY p.next_check_at,p.id LIMIT 50")?;
        Ok(query
            .query_map([now], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?)
    }

    pub async fn poll(
        &self,
        id: &str,
        route: &AccountHttp,
        token: &str,
        cancel: &Cancellation,
    ) -> AppResult<bool> {
        let (remote,account,current,completed):(String,String,String,i64)=self.database.open_read_only()?.query_row(
            "SELECT p.remote_id,d.connection_id,p.status,COALESCE(p.upload_completed_at,p.final_chunk_sent_at,p.updated_at)
              FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id WHERE p.id=?1 AND d.platform='TikTok'
              AND p.status IN ('Processing','AwaitingUser','Unknown') AND p.remote_id IS NOT NULL",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
        route.ensure_account(&account)?;
        let context = self.traffic.scope("TikTok", &account, false);
        let wire = Wire {
            route,
            token,
            context: &context,
            cancel,
        };
        let now = now_ms();
        self.delay_poll(id, now + 60_000)?;
        let status = match route.run(wire.status(&remote), cancel).await {
            Ok(status) => status,
            Err(error) if kind(error.as_ref()) == Some(ErrorKind::NotFound) => {
                return self.apply_poll(
                    id,
                    &current,
                    &remote,
                    PollUpdate {
                        status: "Unknown",
                        message: Some(
                            "TikTok không còn mã theo dõi bài. Kiểm tra trong app TikTok.",
                        ),
                        url: None,
                        next: None,
                    },
                    now,
                );
            }
            Err(error) => {
                let at = error
                    .downcast_ref::<PlatformError>()
                    .and_then(|p| p.retry_at)
                    .or_else(|| {
                        error
                            .downcast_ref::<RequestBlocked>()
                            .map(|blocked| blocked.retry_at)
                    });
                if let Some(at) = at {
                    self.delay_poll(id, at.timestamp_millis().max(now + 60_000))?;
                }
                return Err(error);
            }
        };
        let mut url = None;
        let (state, detail, next) = match status.name.as_str() {
            "SEND_TO_USER_INBOX" if now >= completed + INBOX_WINDOW_MS => (
                "Failed",
                Some("Đã quá 24 giờ để hoàn tất bài trong hộp thư TikTok."),
                None,
            ),
            "SEND_TO_USER_INBOX" => ("AwaitingUser", Some(INBOX_DETAIL), Some(now + 600_000)),
            "PUBLISH_COMPLETE" => {
                url = status
                    .public_post
                    .map(|post| format!("https://www.tiktok.com/@_/video/{post}"));
                ("Published", None, None)
            }
            "FAILED" => ("Failed", Some("TikTok báo xử lý video thất bại."), None),
            "PROCESSING_UPLOAD" if current == "Unknown" => {
                let next = (now < completed + INBOX_WINDOW_MS).then_some(now + 600_000);
                (
                    "Unknown",
                    Some("TikTok chưa xác nhận đã nhận đủ video. Cần đối soát trước khi đăng lại."),
                    next,
                )
            }
            _ => ("Processing", None, Some(now + 60_000)),
        };
        self.apply_poll(
            id,
            &current,
            &remote,
            PollUpdate {
                status: state,
                message: detail,
                url: url.as_deref(),
                next,
            },
            now,
        )
    }

    fn delay_poll(&self, id: &str, at: i64) -> AppResult<()> {
        self.database.open()?.execute("UPDATE pub_publications SET next_check_at=?2 WHERE id=?1 AND status IN ('Processing','AwaitingUser','Unknown')",params![id,at])?;
        Ok(())
    }

    fn apply_poll(
        &self,
        id: &str,
        previous: &str,
        remote: &str,
        update: PollUpdate<'_>,
        now: i64,
    ) -> AppResult<bool> {
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed=tx.execute("UPDATE pub_publications SET status=?4,last_error=?5,next_check_at=?6,remote_url=COALESCE(?7,remote_url),
          processing_polls=processing_polls+1,published_at=CASE WHEN ?4='Published' THEN COALESCE(published_at,?8) ELSE published_at END,updated_at=?8
          WHERE id=?1 AND status=?2 AND remote_id=?3",params![id,previous,remote,update.status,update.message,update.next,update.url,now])? > 0;
        if changed && update.status != previous {
            let title: String = tx.query_row(
                "SELECT title FROM pub_publications WHERE id=?1",
                [id],
                |r| r.get(0),
            )?;
            for (state, kind) in [
                ("AwaitingUser", "PublishAwaitingUser"),
                ("Unknown", "PublishUnknown"),
                ("Failed", "PublishFailed"),
            ] {
                if update.status == state {
                    raise(
                        &tx,
                        kind,
                        id,
                        &format!("TikTok · {title}"),
                        update.message.unwrap_or_default(),
                        now,
                    )?;
                } else {
                    resolve(&tx, kind, id, now)?;
                }
            }
        }
        tx.commit()?;
        Ok(changed)
    }
}

struct PollUpdate<'a> {
    status: &'a str,
    message: Option<&'a str>,
    url: Option<&'a str>,
    next: Option<i64>,
}
