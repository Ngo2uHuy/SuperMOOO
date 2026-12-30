use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path, time::UNIX_EPOCH};
use supermooo_core::{
    AppResult, now_ms, platform,
    publishing::{ConnectionMode, SocialPlatform},
};
use supermooo_data::{Database, settings::field};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftDestination {
    pub id: String,
    pub title: String,
    pub platform: String,
    pub enabled: bool,
    pub web: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftPublication {
    pub id: String,
    pub video_path: String,
    pub destination_id: String,
    pub destination_title: String,
    pub title: String,
    pub description: String,
    pub privacy: String,
    pub status: String,
    pub scheduled_at: Option<i64>,
    pub last_error: Option<String>,
    pub platform: String,
    pub remote_url: Option<String>,
    pub web: bool,
    pub pending_manual: bool,
    pub tags: Vec<String>,
    pub api_upload_available: bool,
    pub api_schedule_available: bool,
    #[serde(default)]
    pub native_schedule_available: bool,
    #[serde(default)]
    pub use_native_schedule: bool,
    pub reup_approval: bool,
    pub workflow_approval: bool,
    pub workflow_cancellable: bool,
}
#[derive(Clone)]
pub struct DraftStore {
    database: Database,
}

pub struct DraftRequest<'a> {
    pub video: &'a Path,
    pub images: Option<&'a [&'a Path]>,
    pub destination: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub privacy: &'a str,
    pub scheduled_at: Option<i64>,
    pub platform_settings: Option<&'a serde_json::Value>,
}

#[derive(Clone, Debug, Default)]
pub struct LibraryMetadata {
    pub title: String,
    pub caption: Option<String>,
    pub language: Option<String>,
    pub duration_ms: Option<i64>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub pipeline: bool,
    pub ai: bool,
    pub reupload: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryEntry {
    pub id: String,
    pub title: String,
    pub caption: String,
    pub language: String,
    pub tags: Vec<String>,
    pub path: String,
    pub source: String,
    pub archived: bool,
    pub ai: bool,
    pub reupload: bool,
}

pub fn video_path(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|ext| {
            [
                "mp4", "mov", "mkv", "webm", "avi", "wmv", "flv", "ts", "m4v", "mpeg", "mpg",
                "3gp", "mts",
            ]
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

pub(crate) struct FileIdentity {
    path: String,
    size: i64,
    changed: i64,
    sha: String,
}

impl FileIdentity {
    pub(crate) fn sha256(&self) -> &str {
        &self.sha
    }

    pub(crate) fn read(
        database: &Database,
        path: &Path,
        cancel: Option<&supermooo_infrastructure::cancellation::Cancellation>,
    ) -> AppResult<Self> {
        let absolute = std::path::absolute(path)?;
        let path = absolute
            .to_str()
            .ok_or("Đường dẫn media không hợp lệ.")?
            .to_owned();
        let mut file = std::fs::File::open(&absolute)?;
        let snapshot = file.metadata()?;
        let size = i64::try_from(snapshot.len())?;
        if !snapshot.is_file() || size <= 0 {
            return Err("Cần file media có dữ liệu.".into());
        }
        let changed = i64::try_from(snapshot.modified()?.duration_since(UNIX_EPOCH)?.as_millis())?;
        let cached=database.open_read_only()?.query_row("SELECT sha256 FROM pub_file_fingerprints WHERE path=?1 AND size_bytes=?2 AND last_write_at=?3",params![path,size,changed],|r|r.get::<_,String>(0)).optional()?;
        let sha = if let Some(value) = cached {
            value.to_ascii_uppercase()
        } else {
            let mut hash = Sha256::new();
            let mut buffer = vec![0u8; 1024 * 1024];
            loop {
                if let Some(cancel) = cancel {
                    cancel.check()?;
                }
                let read = file.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                hash.update(&buffer[..read]);
            }
            let after = file.metadata()?;
            if after.len() != snapshot.len() || after.modified()? != snapshot.modified()? {
                return Err("File media đang thay đổi. Hãy nhập lại khi ghi xong.".into());
            }
            format!("{:X}", hash.finalize())
        };
        Ok(Self {
            path,
            size,
            changed,
            sha,
        })
    }
}
fn platform_kind(platform: &str) -> SocialPlatform {
    match platform {
        "YouTube" => SocialPlatform::YouTube,
        "Facebook" => SocialPlatform::Facebook,
        "Instagram" => SocialPlatform::Instagram,
        "TikTok" => SocialPlatform::TikTok,
        _ => SocialPlatform::Other,
    }
}

fn web_mode(settings: &serde_json::Value, connection: &str) -> bool {
    let saved = field(settings, "Values")
        .and_then(|v| v.get(format!("publishing.connection_mode:{connection}")))
        .and_then(serde_json::Value::as_str);
    ConnectionMode::from_setting(saved).is_ok_and(|mode| mode == ConnectionMode::WebSession)
}

fn manual_remote(platform: &str, link: &str) -> AppResult<Option<String>> {
    let url = reqwest::Url::parse(link).map_err(|_| "Dán liên kết bài đăng đầy đủ.")?;
    let host = url.host_str().unwrap_or_default();
    let domain = |expected: &str| {
        host == expected
            || host
                .strip_suffix(expected)
                .is_some_and(|prefix| prefix.ends_with('.'))
    };
    let allowed = match platform {
        "YouTube" => domain("youtube.com") || domain("youtu.be"),
        "TikTok" => domain("tiktok.com"),
        "Facebook" => domain("facebook.com") || domain("fb.watch") || domain("fb.com"),
        "Instagram" => domain("instagram.com"),
        _ => false,
    };
    if !allowed
        || !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(format!("Dán liên kết bài đăng trên {platform}.").into());
    }
    let segments: Vec<_> = url
        .path_segments()
        .into_iter()
        .flatten()
        .filter(|segment| !segment.is_empty())
        .collect();
    let remote = match platform {
        "YouTube" => {
            let id = if domain("youtu.be") {
                segments.first().map(|v| (*v).to_owned())
            } else if segments.first() == Some(&"watch") {
                url.query_pairs()
                    .find(|(name, _)| name == "v")
                    .map(|(_, value)| value.into_owned())
            } else if matches!(segments.first(), Some(&("shorts" | "embed" | "live"))) {
                segments.get(1).map(|v| (*v).to_owned())
            } else {
                None
            };
            id.filter(|id| {
                id.len() == 11
                    && id
                        .bytes()
                        .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'_' | b'-'))
            })
        }
        "TikTok" => segments
            .windows(2)
            .find(|pair| {
                pair[0] == "video"
                    && pair[1].len() <= 32
                    && pair[1].bytes().all(|v| v.is_ascii_digit())
            })
            .map(|pair| pair[1].to_owned()),
        _ => None,
    };
    Ok(remote)
}

impl DraftStore {
    pub fn new(database: Database) -> Self {
        Self { database }
    }

    pub fn open_actions(&self) -> AppResult<Vec<PublishingAction>> {
        let db = self.database.open_read_only()?;
        let mut query = db.prepare(
            "SELECT id,kind,title,detail,created_at FROM action_item WHERE resolved_at IS NULL
             ORDER BY created_at DESC,id DESC LIMIT 50",
        )?;
        Ok(query
            .query_map([], |row| {
                Ok(PublishingAction {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    title: row.get(2)?,
                    detail: row.get(3)?,
                    created_at: row.get(4)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    pub fn resolve_action(&self, id: &str) -> AppResult<()> {
        self.database.open()?.execute(
            "UPDATE action_item SET resolved_at=?2 WHERE id=?1 AND resolved_at IS NULL",
            params![id, supermooo_core::now_ms()],
        )?;
        Ok(())
    }
    pub fn ingest_video(
        &self,
        path: &Path,
        meta: &LibraryMetadata,
        cancel: &supermooo_infrastructure::cancellation::Cancellation,
    ) -> AppResult<String> {
        if !video_path(path) {
            return Err("Kho đăng bài chỉ nhận file video được hỗ trợ.".into());
        }
        let video = FileIdentity::read(&self.database, path, Some(cancel))?;
        let mut cx = self.database.open()?;
        let tx = cx.transaction_with_behavior(TransactionBehavior::Immediate)?;
        cancel.check()?;
        let id = ingest(&tx, &video, meta)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn library(&self, filter: &str, offset: i64) -> AppResult<Vec<LibraryEntry>> {
        let cx = self.database.open_read_only()?;
        let mut query=cx.prepare("SELECT i.id,i.title,COALESCE(i.caption,''),COALESCE(i.language,''),i.tags_json,COALESCE((SELECT a.stored_path FROM pub_media_assets a WHERE a.content_item_id=i.id AND a.kind='Video' ORDER BY a.id LIMIT 1),i.original_path),COALESCE(s.name,''),i.status='Archived',i.is_ai_generated,i.is_reupload FROM pub_content_items i LEFT JOIN pub_content_sources s ON s.id=i.source_id WHERE ?1='' OR instr(lower(i.title),lower(?1))>0 OR instr(lower(i.original_path),lower(?1))>0 OR instr(lower(i.tags_json),lower(?1))>0 ORDER BY i.imported_at DESC,i.id LIMIT 50 OFFSET ?2")?;
        Ok(query
            .query_map(params![filter.trim(), offset.max(0)], |r| {
                Ok(LibraryEntry {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    caption: r.get(2)?,
                    language: r.get(3)?,
                    tags: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                    path: r.get(5)?,
                    source: r.get(6)?,
                    archived: r.get(7)?,
                    ai: r.get(8)?,
                    reupload: r.get(9)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    pub fn edit_library(&self, entry: &LibraryEntry) -> AppResult<()> {
        let title = entry.title.trim();
        if title.is_empty() || title.encode_utf16().count() > 200 {
            return Err("Tiêu đề video phải có từ 1 đến 200 ký tự.".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        let tags: Vec<_> = entry
            .tags
            .iter()
            .map(|tag| tag.trim())
            .filter(|tag| !tag.is_empty() && seen.insert(tag.to_lowercase()))
            .collect();
        let cx = self.database.open()?;
        let changed=cx.execute("UPDATE pub_content_items SET title=?2,caption=NULLIF(?3,''),language=NULLIF(?4,''),tags_json=?5,status=?6,is_ai_generated=?7,is_reupload=?8 WHERE id=?1",params![entry.id,title,entry.caption.trim(),entry.language.trim(),serde_json::to_string(&tags)?,if entry.archived{"Archived"}else{"Ready"},entry.ai,entry.reupload])?;
        if changed == 0 {
            return Err("Không tìm thấy video trong kho đăng bài.".into());
        }
        Ok(())
    }
    pub fn destinations(&self) -> AppResult<Vec<DraftDestination>> {
        let db = self.database.open_read_only()?;
        let settings = crate::connections::read_publish_settings(&db)?;
        let mut stmt=db.prepare("SELECT id,title,platform,enabled,connection_id,remote_id FROM pub_destinations WHERE removed_at IS NULL ORDER BY title COLLATE NOCASE,id")?;
        Ok(stmt
            .query_map([], |row| {
                let account: String = row.get(4)?;
                let remote_id: String = row.get(5)?;
                Ok(DraftDestination {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    platform: row.get(2)?,
                    enabled: row.get(3)?,
                    web: remote_id == "web-session" || web_mode(&settings, &account),
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    pub fn publications(&self, limit: usize) -> AppResult<Vec<DraftPublication>> {
        self.read_publications(limit.min(500) as i64, None)
    }

    pub fn workflow_publications(&self, job_id: &str) -> AppResult<Vec<DraftPublication>> {
        self.read_publications(-1, Some(job_id))
    }

    fn read_publications(
        &self,
        limit: i64,
        workflow_job: Option<&str>,
    ) -> AppResult<Vec<DraftPublication>> {
        let db = self.database.open_read_only()?;
        let settings = crate::connections::read_publish_settings(&db)?;
        let mut stmt=db.prepare("SELECT p.id,COALESCE((SELECT a.stored_path FROM pub_media_assets a WHERE a.content_item_id=c.id AND a.kind='Video' ORDER BY a.id LIMIT 1),(SELECT a.stored_path FROM pub_media_assets a WHERE a.content_item_id=c.id AND a.kind='Image' ORDER BY a.id LIMIT 1),c.original_path),p.destination_id,d.title,p.title,p.description,p.privacy,p.status,p.scheduled_at,p.last_error,d.platform,p.remote_url,d.connection_id,p.status='AwaitingUser' AND p.remote_id IS NULL AND p.upload_session_uri IS NULL AND p.final_chunk_sent_at IS NULL,p.tags_json,d.enabled AND d.removed_at IS NULL,
            d.remote_id='web-session', p.job_id IS NULL AND p.remote_id IS NULL AND p.final_chunk_sent_at IS NULL,
            p.campaign_id IS NULL, p.use_native_schedule,
            (EXISTS (SELECT 1 FROM pub_media_assets a WHERE a.content_item_id=p.content_item_id AND a.kind='Video')
             OR (d.platform IN ('Facebook','Instagram') AND EXISTS (SELECT 1 FROM pub_media_assets a WHERE a.content_item_id=p.content_item_id AND a.kind='Image'))),
            p.origin='auto_reup' AND p.status='Draft',
            p.origin='auto_workflow' AND p.status='Draft',
            p.origin='auto_workflow' AND p.status IN ('Draft','Validating','AwaitingApproval','Scheduled','AwaitingUser','RetryScheduled','NeedsAction','Failed')
                AND p.job_id IS NULL AND p.remote_id IS NULL AND p.final_chunk_sent_at IS NULL,
            p.privacy='Public' AND d.platform IN ('YouTube','Facebook') AND
                EXISTS (SELECT 1 FROM pub_media_assets a WHERE a.content_item_id=p.content_item_id AND a.kind='Video')
            FROM pub_publications p JOIN pub_content_items c ON c.id=p.content_item_id JOIN pub_destinations d ON d.id=p.destination_id
            WHERE ?2 IS NULL OR (p.origin='auto_workflow' AND p.origin_ref=?2)
            ORDER BY p.created_at DESC,p.id LIMIT ?1")?;
        let now = now_ms();
        Ok(stmt
            .query_map(params![limit, workflow_job], |row| {
                let account: String = row.get(12)?;
                let platform: String = row.get(10)?;
                let enabled: bool = row.get(15)?;
                let status: String = row.get(7)?;
                let scheduled_at: Option<i64> = row.get(8)?;
                let web = row.get::<_, bool>(16)? || web_mode(&settings, &account);
                let reup_approval: bool = row.get(20)?;
                let workflow_approval: bool = row.get(21)?;
                let use_native_schedule: bool = row.get(18)?;
                let api = enabled
                    && !reup_approval
                    && !workflow_approval
                    && !web
                    && crate::dispatch::supported(&platform)
                    && row.get::<_, bool>(17)?
                    && row.get::<_, bool>(19)?
                    && matches!(
                        status.as_str(),
                        "Draft" | "Scheduled" | "RetryScheduled" | "Failed"
                    );
                Ok(DraftPublication {
                    reup_approval,
                    workflow_approval,
                    workflow_cancellable: row.get(22)?,
                    id: row.get(0)?,
                    video_path: row.get(1)?,
                    destination_id: row.get(2)?,
                    destination_title: row.get(3)?,
                    title: row.get(4)?,
                    description: row.get(5)?,
                    privacy: row.get(6)?,
                    status,
                    scheduled_at,
                    last_error: row.get(9)?,
                    web: enabled && platform_kind(&platform).supports_web_session() && web,
                    platform,
                    remote_url: row.get(11)?,
                    pending_manual: row.get(13)?,
                    tags: serde_json::from_str(&row.get::<_, String>(14)?).unwrap_or_default(),
                    api_upload_available: api
                        && (use_native_schedule || scheduled_at.is_none_or(|at| at <= now)),
                    api_schedule_available: api && row.get::<_, bool>(23)?,
                    native_schedule_available: row.get(23)?,
                    use_native_schedule,
                })
            })?
            .collect::<Result<_, _>>()?)
    }
    pub fn queue_web(&self, id: &str, at: Option<i64>) -> AppResult<()> {
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (title,platform,connection,status,campaign):(String,String,String,String,Option<String>)=tx.query_row(
            "SELECT p.title,d.platform,d.connection_id,p.status,p.campaign_id FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id WHERE p.id=? AND p.origin<>'auto_reup' AND d.enabled=1 AND d.removed_at IS NULL AND p.job_id IS NULL AND p.remote_id IS NULL AND p.upload_session_uri IS NULL AND p.final_chunk_sent_at IS NULL",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?.ok_or("Bài hoặc kênh không còn phù hợp để đăng thủ công.")?;
        let settings = crate::connections::read_publish_settings(&tx)?;
        if !platform_kind(&platform).supports_web_session()
            || !web_mode(&settings, &connection)
            || status != "Draft"
            || campaign.is_some()
        {
            return Err(
                "Chỉ bài nháp của kênh dùng phiên web mới được chuyển theo cách này.".into(),
            );
        }
        let now = now_ms();
        if at.is_some_and(|v| v <= now) {
            return Err("Giờ hẹn phải sau thời điểm hiện tại.".into());
        }
        let state = if at.is_some() {
            "Scheduled"
        } else {
            "AwaitingUser"
        };
        tx.execute("UPDATE pub_publications SET status=?2,scheduled_at=?3,dispatch_at=?3,last_error=?4,updated_at=?5 WHERE id=?1",params![id,state,at,at.is_none().then_some("Chờ bạn đăng thủ công"),now])?;
        if at.is_none() {
            super::campaigns::raise(
                &tx,
                "PublishAwaitingUser",
                id,
                &format!("Đăng thủ công {title} lên {platform}"),
                "Mở trang đăng rồi dán liên kết bài sau khi đăng.",
                now,
            )?;
        }
        super::campaigns::audit(&tx, "ui", "publication.manual.queue", id, state, now)?;
        tx.commit()?;
        Ok(())
    }

    pub fn complete_web(&self, id: &str, link: &str) -> AppResult<()> {
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (destination,platform,title):(String,String,String)=tx.query_row("SELECT d.id,d.platform,p.title FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id WHERE p.id=? AND p.status='AwaitingUser' AND p.remote_id IS NULL AND p.upload_session_uri IS NULL AND p.final_chunk_sent_at IS NULL",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or("Bài không còn chờ đăng thủ công.")?;
        let link = link.trim();
        let remote = manual_remote(&platform, link)?;
        if let Some(remote) = &remote {
            let duplicate:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM pub_remote_posts WHERE destination_id=?1 AND remote_id=?2 UNION ALL SELECT 1 FROM pub_publications WHERE destination_id=?1 AND remote_id=?2 AND id<>?3)",params![destination,remote,id],|r|r.get(0))?;
            if duplicate {
                return Err("Video này đã gắn với một bài khác trên kênh.".into());
            }
        }
        let now = now_ms();
        tx.execute("UPDATE pub_publications SET status='Published',published_at=?2,remote_url=?3,remote_id=?4,last_error=NULL,blocked_reason=NULL,next_check_at=NULL,updated_at=?2 WHERE id=?1",params![id,now,link,remote])?;
        if let Some(remote) = remote {
            tx.execute("INSERT INTO pub_remote_posts(id,publication_id,destination_id,platform,remote_id,url,title,discovered_by,last_synced_at,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,'Manual',?8,?8)",params![platform::new_id()?,id,destination,platform,remote,link,title,now])?;
        }
        for kind in [
            "PublishAwaitingUser",
            "PublishAwaitingApproval",
            "PublishUnknown",
            "PublishFailed",
        ] {
            super::campaigns::resolve(&tx, kind, id, now)?;
        }
        super::campaigns::audit(&tx, "ui", "publication.manual.complete", id, "", now)?;
        tx.commit()?;
        Ok(())
    }
    pub fn create_draft(&self, request: DraftRequest<'_>) -> AppResult<String> {
        let DraftRequest {
            video,
            images,
            destination,
            title,
            description,
            privacy,
            scheduled_at,
            platform_settings,
        } = request;
        if !["Private", "Unlisted", "Public"].contains(&privacy) {
            return Err("Quyền riêng tư không hợp lệ.".into());
        }
        let image_files = if let Some(paths) = images {
            if !video.as_os_str().is_empty() {
                return Err("Chọn video hoặc album ảnh cho mỗi bài.".into());
            }
            Some(read_images(&self.database, paths)?)
        } else {
            None
        };
        let video_file = if image_files.is_none() {
            if !video.is_file() {
                return Err("Không tìm thấy video thành phẩm.".into());
            }
            Some(FileIdentity::read(&self.database, video, None)?)
        } else {
            None
        };
        let now = now_ms();
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let target: String = tx.query_row(
            "SELECT platform FROM pub_destinations WHERE id=?1 AND enabled=1 AND removed_at IS NULL",
            [destination],
            |row| row.get(0),
        ).optional()?.ok_or("Kênh đích đã bị tắt hoặc xoá.")?;
        let platform_settings_json = platform_settings.map(serde_json::Value::to_string);
        if let Some(settings) = platform_settings_json.as_deref() {
            if target != "TikTok" {
                return Err("Tuỳ chọn TikTok chỉ dùng cho kênh TikTok.".into());
            }
            super::tiktok_upload::validate_draft_settings(settings)?;
        }
        let content = if let Some(files) = image_files {
            if target != "Facebook" && target != "Instagram" {
                return Err("Ảnh/carousel chỉ hỗ trợ Facebook và Instagram.".into());
            }
            if privacy != "Public" {
                return Err("Bài ảnh Facebook/Instagram cần quyền Công khai.".into());
            }
            ingest_images(&tx, &files, title)?
        } else {
            ingest(
                &tx,
                video_file.as_ref().ok_or("Thiếu video thành phẩm.")?,
                &LibraryMetadata {
                    title: title.into(),
                    caption: Some(description.into()),
                    ..Default::default()
                },
            )?
        };
        let id = platform::new_id()?;
        tx.execute("INSERT INTO pub_publications(id,content_item_id,destination_id,title,description,tags_json,privacy,made_for_kids,contains_synthetic_media,scheduled_at,use_native_schedule,status,idempotency_key,platform_settings_json,origin,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,'[]',?6,0,0,?7,0,'Draft',?8,?9,'manual',?10,?10)",params![id,content,destination,title,description,privacy,scheduled_at,format!("manual:{content}:{destination}:{title}"),platform_settings_json,now])?;
        tx.commit()?;
        Ok(id)
    }
}

pub struct PublishingAction {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub created_at: i64,
}

pub(crate) fn ingest(
    cx: &rusqlite::Connection,
    file: &FileIdentity,
    meta: &LibraryMetadata,
) -> AppResult<String> {
    let now = now_ms();
    let (source, name, kind) = if meta.pipeline {
        ("sys-pipeline", "Pipeline SuperMOOO", "AIVideoStudio")
    } else {
        ("sys-manual", "Thêm thủ công", "Folder")
    };
    cx.execute("INSERT INTO pub_content_sources(id,name,kind,root_path,import_mode,enabled,created_at,updated_at) VALUES(?1,?2,?3,'','LooseFiles',0,?4,?4) ON CONFLICT(id) DO NOTHING",params![source,name,kind,now])?;
    let saved=cx.query_row("SELECT id,original_path FROM pub_content_items WHERE video_sha256 IN (?1,lower(?1)) ORDER BY imported_at,id LIMIT 1",[&file.sha],|r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?;
    let id = if let Some((id, path)) = saved {
        let current = if Path::new(&path).is_file() {
            path
        } else {
            file.path.clone()
        };
        cx.execute("UPDATE pub_content_items SET source_id=COALESCE(source_id,?2),caption=COALESCE(NULLIF(trim(caption),''),?3),language=COALESCE(NULLIF(trim(language),''),?4),duration_ms=COALESCE(duration_ms,?5),width=COALESCE(width,?6),height=COALESCE(height,?7),original_path=?8,is_ai_generated=MAX(is_ai_generated,?9),is_reupload=MAX(is_reupload,?10) WHERE id=?1",params![id,source,meta.caption,meta.language,meta.duration_ms,meta.width,meta.height,current,meta.ai,meta.reupload])?;
        id
    } else {
        let id = platform::new_id()?;
        let title = if meta.title.trim().is_empty() {
            Path::new(&file.path)
                .file_stem()
                .and_then(|n| n.to_str())
                .unwrap_or("Video")
        } else {
            meta.title.trim()
        };
        let title: String = title.chars().take(200).collect();
        cx.execute("INSERT INTO pub_content_items(id,source_id,title,caption,language,duration_ms,width,height,video_sha256,status,imported_at,original_path,is_ai_generated,is_reupload) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'Ready',?10,?11,?12,?13)",params![id,source,title,meta.caption,meta.language,meta.duration_ms,meta.width,meta.height,file.sha,now,file.path,meta.ai,meta.reupload])?;
        id
    };
    let asset=cx.query_row("SELECT id,stored_path FROM pub_media_assets WHERE content_item_id=? AND kind='Video' ORDER BY id LIMIT 1",[&id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?;
    match asset {
        Some((asset, path)) if !Path::new(&path).is_file() => {
            cx.execute("UPDATE pub_media_assets SET stored_path=?2,size_bytes=?3,sha256=?4,original_path=?2 WHERE id=?1",params![asset,file.path,file.size,file.sha])?;
        }
        None => {
            cx.execute("INSERT INTO pub_media_assets(id,content_item_id,kind,stored_path,size_bytes,sha256,original_path) VALUES(?1,?2,'Video',?3,?4,?5,?3)",params![platform::new_id()?,id,file.path,file.size,file.sha])?;
        }
        _ => {}
    }
    cx.execute("INSERT INTO pub_file_fingerprints(path,size_bytes,last_write_at,sha256) VALUES(?,?,?,?) ON CONFLICT(path) DO UPDATE SET size_bytes=excluded.size_bytes,last_write_at=excluded.last_write_at,sha256=excluded.sha256",params![file.path,file.size,file.changed,file.sha])?;
    Ok(id)
}

fn read_images(database: &Database, paths: &[&Path]) -> AppResult<Vec<FileIdentity>> {
    if !(1..=10).contains(&paths.len()) {
        return Err("Chọn từ 1 đến 10 ảnh cho một bài Facebook hoặc Instagram.".into());
    }
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        if !["jpg", "jpeg", "png", "webp"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
        {
            return Err("Chỉ nhận ảnh JPG, JPEG, PNG hoặc WebP.".into());
        }
        files.push(FileIdentity::read(database, path, None)?);
    }
    Ok(files)
}

fn ingest_images(
    cx: &rusqlite::Connection,
    files: &[FileIdentity],
    title: &str,
) -> AppResult<String> {
    // WPF tạo chữ ký từ danh sách hash thường, nối bằng LF theo thứ tự album.
    let hashes = files
        .iter()
        .map(|file| file.sha.to_ascii_lowercase())
        .collect::<Vec<_>>();
    let signature = format!(
        "{:x}",
        Sha256::digest(format!("images\n{}", hashes.join("\n")))
    );
    if let Some(id) = cx
        .query_row(
            "SELECT id FROM pub_content_items WHERE video_sha256 IN (?1,upper(?1)) ORDER BY imported_at,id LIMIT 1",
            [&signature],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    {
        return Ok(id);
    }
    let now = now_ms();
    cx.execute(
        "INSERT INTO pub_content_sources(id,name,kind,root_path,import_mode,enabled,created_at,updated_at)
         VALUES('sys-manual','Thêm thủ công','Folder','', 'LooseFiles',0,?1,?1)
         ON CONFLICT(id) DO NOTHING",
        [now],
    )?;
    let id = platform::new_id()?;
    let first = files.first().ok_or("Thiếu ảnh.")?;
    let default_title = Path::new(&first.path)
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("Carousel");
    let title = if title.trim().is_empty() {
        default_title
    } else {
        title.trim()
    };
    let title: String = title.chars().take(200).collect();
    cx.execute(
        "INSERT INTO pub_content_items(id,source_id,title,caption,language,duration_ms,width,height,video_sha256,status,imported_at,original_path,is_ai_generated,is_reupload)
         VALUES(?1,'sys-manual',?2,NULL,NULL,NULL,NULL,NULL,?3,'Ready',?4,?5,0,0)",
        params![id, title, signature, now, first.path],
    )?;
    for (index, file) in files.iter().enumerate() {
        cx.execute(
            "INSERT INTO pub_media_assets(id,content_item_id,kind,stored_path,size_bytes,sha256,original_path)
             VALUES(?1,?2,'Image',?3,?4,?5,?3)",
            params![format!("{id}_{index:03}"), id, file.path, file.size, hashes[index]],
        )?;
        cx.execute(
            "INSERT INTO pub_file_fingerprints(path,size_bytes,last_write_at,sha256)
             VALUES(?1,?2,?3,?4)
             ON CONFLICT(path) DO UPDATE SET size_bytes=excluded.size_bytes,last_write_at=excluded.last_write_at,sha256=excluded.sha256",
            params![file.path, file.size, file.changed, hashes[index]],
        )?;
    }
    Ok(id)
}
