use crate::{
    campaigns::{raise, resolve},
    connections::read_publish_settings,
    oauth_connect::connection_mode,
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
    now_ms,
    publishing::ConnectionMode,
};
use supermooo_data::{Database, jobs::JobRepository, settings::field};

pub const JOB: &str = "rust.publishing.upload";

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishUpload {
    #[serde(alias = "PublicationId")]
    pub publication_id: String,
    #[serde(default, alias = "Automatic")]
    pub automatic: bool,
}

pub fn adopt_pending(database: &Database) -> AppResult<()> {
    let mut db = database.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let rows = {
        let mut query = tx.prepare(
            "SELECT j.id,p.id,p.job_id,d.connection_id,d.platform,j.payload_json
             FROM job j
             JOIN pub_publications p ON p.id=CASE WHEN json_valid(j.payload_json)
                 THEN COALESCE(json_extract(j.payload_json,'$.publicationId'),json_extract(j.payload_json,'$.PublicationId')) END
             JOIN pub_destinations d ON d.id=p.destination_id
             WHERE j.type IN ('publish.upload','rust.publishing.upload') AND json_valid(j.payload_json)
               AND j.status IN ('Queued','Running','WaitingManualRetry')
               AND COALESCE(json_extract(j.payload_json,'$.preserveOnShutdown'),0)=0
               AND (p.job_id=j.id OR (j.type='rust.publishing.upload' AND p.job_id IS NULL AND p.remote_id IS NULL AND p.final_chunk_sent_at IS NULL))
               AND p.status IN ('Draft','Scheduled','RetryScheduled','Uploading')
               AND d.enabled=1 AND d.removed_at IS NULL AND d.remote_id<>'web-session' AND d.platform IN ('YouTube','TikTok','Facebook','Instagram')
               AND (EXISTS (SELECT 1 FROM pub_media_assets a WHERE a.content_item_id=p.content_item_id AND a.kind='Video')
                    OR (d.platform IN ('Facebook','Instagram') AND EXISTS (SELECT 1 FROM pub_media_assets a WHERE a.content_item_id=p.content_item_id AND a.kind='Image')))
             ORDER BY j.created_at,j.id",
        )?;
        query
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    if rows.is_empty() {
        return Ok(());
    }
    let settings = read_publish_settings(&tx)?;
    let now = now_ms();
    for (job, publication, bound, account, platform, payload) in rows {
        if connection_mode(&settings, &account)? != ConnectionMode::OAuth {
            continue;
        }
        let payload: Value = serde_json::from_str(&payload)?;
        let changed = tx.execute(
            "UPDATE pub_publications SET job_id=?2,status=CASE WHEN status='Draft' THEN 'Scheduled' ELSE status END
             WHERE id=?1 AND (job_id IS NULL OR job_id=?2)",
            params![publication, job],
        )?;
        if changed != 1 {
            continue;
        }
        let payload = json!({
            "publicationId": publication, "connectionId": account, "platform": platform,
            "automatic": field(&payload, "Automatic").and_then(Value::as_bool).unwrap_or(false),
            "concurrencyKey": format!("publish-account:{account}"),
            "manualRetryOnInterrupted": false, "preserveOnShutdown": true
        });
        tx.execute(
            "UPDATE job SET type=?2,payload_json=?3,updated_at=?4 WHERE id=?1",
            params![job, JOB, payload.to_string(), now],
        )?;
        if bound.is_none() {
            resolve(&tx, "PublishFailed", &publication, now)?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn supported(platform: &str) -> bool {
    matches!(platform, "YouTube" | "TikTok" | "Facebook" | "Instagram")
}

fn flag(settings: &Value, key: &str) -> bool {
    field(settings, "Values")
        .and_then(|values| values.get(key))
        .is_some_and(|value| {
            value.as_bool().unwrap_or_else(|| {
                value
                    .as_str()
                    .is_some_and(|text| text.eq_ignore_ascii_case("true"))
            })
        })
}

fn paused(settings: &Value, automatic: bool, account: &str) -> Option<&'static str> {
    if flag(settings, &format!("account.paused:{account}")) {
        Some("Tài khoản đang tạm dừng đăng bài.")
    } else if automatic && flag(settings, "automation_paused") {
        Some("Đăng tự động đang tạm dừng.")
    } else {
        None
    }
}

pub fn due(database: &Database, now: i64) -> AppResult<Vec<String>> {
    let db = database.open_read_only()?;
    let settings = read_publish_settings(&db)?;
    if flag(&settings, "automation_paused") {
        return Ok(Vec::new());
    }
    let mut rows = db.prepare(
        "SELECT p.id,d.connection_id FROM pub_publications p
         JOIN pub_destinations d ON d.id=p.destination_id
         LEFT JOIN pub_campaigns c ON c.id=p.campaign_id
         WHERE p.status IN ('Scheduled','RetryScheduled') AND p.job_id IS NULL AND p.dispatch_at<=?1
           AND (p.use_native_schedule=1 OR p.scheduled_at IS NULL OR p.scheduled_at<=?1)
           AND (p.campaign_id IS NULL OR c.status='Active')
           AND d.enabled=1 AND d.removed_at IS NULL AND d.remote_id<>'web-session'
           AND d.platform IN ('YouTube','TikTok','Facebook','Instagram')
           AND (EXISTS (SELECT 1 FROM pub_media_assets a WHERE a.content_item_id=p.content_item_id AND a.kind='Video')
                OR (d.platform IN ('Facebook','Instagram') AND EXISTS (SELECT 1 FROM pub_media_assets a WHERE a.content_item_id=p.content_item_id AND a.kind='Image')))
         ORDER BY p.dispatch_at,p.id"
    )?;
    let rows = rows.query_map([now], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut ready = Vec::new();
    for row in rows {
        let (id, account) = row?;
        if connection_mode(&settings, &account)? == ConnectionMode::OAuth
            && paused(&settings, true, &account).is_none()
        {
            ready.push(id);
            if ready.len() == 50 {
                break;
            }
        }
    }
    Ok(ready)
}

pub fn enqueue(database: &Database, request: &PublishUpload, job_id: &str) -> AppResult<()> {
    let now = now_ms();
    let mut db = database.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let id = &request.publication_id;
    let (platform, account, title, campaign): (String, String, String, Option<String>) = tx
        .query_row(
            "SELECT d.platform,d.connection_id,p.title,p.campaign_id FROM pub_publications p
         JOIN pub_destinations d ON d.id=p.destination_id
         WHERE p.id=?1 AND d.enabled=1 AND d.removed_at IS NULL AND d.remote_id<>'web-session'",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?
        .ok_or("Bài đăng hoặc kênh đích đã bị tắt, xoá hoặc dùng phiên web.")?;
    let settings = read_publish_settings(&tx)?;
    if connection_mode(&settings, &account)? != ConnectionMode::OAuth {
        return Err("Bài của phiên web cần thực hiện theo luồng đăng thủ công.".into());
    }
    if !supported(&platform) {
        return Err("Nền tảng này chưa có tải video qua API trong bản Rust.".into());
    }
    if request.automatic && paused(&settings, true, &account).is_some() {
        return Err("Đăng tự động đang tạm dừng.".into());
    }
    let changed = tx.execute(
        "UPDATE pub_publications SET job_id=?2,updated_at=?3,
           status=CASE WHEN status IN ('Draft','Failed') THEN 'Scheduled' ELSE status END,
           dispatch_at=CASE WHEN ?4 THEN dispatch_at ELSE ?3 END,
           last_error=NULL,blocked_reason=NULL
         WHERE id=?1 AND job_id IS NULL AND remote_id IS NULL AND final_chunk_sent_at IS NULL
           AND (origin NOT IN ('auto_reup','auto_workflow') OR status<>'Draft')
           AND (status IN ('Scheduled','RetryScheduled') OR (NOT ?4 AND status IN ('Draft','Failed')))
           AND (NOT ?4 OR (dispatch_at<=?3 AND (campaign_id IS NULL OR EXISTS
               (SELECT 1 FROM pub_campaigns WHERE id=campaign_id AND status='Active'))))
           AND (use_native_schedule=1 OR scheduled_at IS NULL OR scheduled_at<=?3)
           AND (EXISTS (SELECT 1 FROM pub_media_assets a WHERE a.content_item_id=pub_publications.content_item_id AND a.kind='Video')
                OR EXISTS (SELECT 1 FROM pub_destinations d WHERE d.id=pub_publications.destination_id AND d.platform IN ('Facebook','Instagram')
                           AND EXISTS (SELECT 1 FROM pub_media_assets a WHERE a.content_item_id=pub_publications.content_item_id AND a.kind='Image')))",
        params![id, job_id, now, request.automatic],
    )?;
    if changed != 1 {
        return Err("Bài thiếu video, chưa tới giờ hoặc đã được tác vụ khác giữ.".into());
    }
    let title: String = title.chars().take(60).collect();
    let owner = campaign.map_or_else(|| "screen:S14".into(), |id| format!("campaign:{id}"));
    let payload = json!({
        "publicationId": id, "connectionId": account, "platform": platform,
        "automatic": request.automatic, "concurrencyKey": format!("publish-account:{account}"),
        "manualRetryOnInterrupted": false, "preserveOnShutdown": true
    });
    JobRepository::insert_on(
        &tx,
        job_id,
        &JobRequest {
            job_type: JOB.into(),
            title: format!("Đăng {platform}: {title}"),
            payload,
            lane: JobLane::Publish,
            priority: if request.automatic {
                priority::NORMAL
            } else {
                3
            },
            max_attempts: 8,
            not_before: None,
            parent_id: None,
            owner: Some(owner),
        },
    )?;
    resolve(&tx, "PublishFailed", id, now)?;
    tx.commit()?;
    Ok(())
}

pub fn schedule(database: &Database, id: &str, at: i64, native: bool) -> AppResult<()> {
    let now = now_ms();
    if at <= now {
        return Err("Giờ hẹn phải sau thời điểm hiện tại.".into());
    }
    let mut db = database.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (account, platform, privacy, video): (String, String, String, bool) = tx.query_row(
        "SELECT d.connection_id,d.platform,p.privacy,
                EXISTS(SELECT 1 FROM pub_media_assets a WHERE a.content_item_id=p.content_item_id AND a.kind='Video')
         FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id
         WHERE p.id=?1 AND d.enabled=1 AND d.removed_at IS NULL AND d.remote_id<>'web-session'
           AND d.platform IN ('YouTube','TikTok','Facebook','Instagram')",
        [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    ).optional()?.ok_or("Kênh đích không hỗ trợ hẹn giờ qua API.")?;
    if connection_mode(&read_publish_settings(&tx)?, &account)? != ConnectionMode::OAuth {
        return Err("Kênh dùng phiên web, hãy hẹn giờ đăng thủ công.".into());
    }
    if native {
        if !matches!(platform.as_str(), "YouTube" | "Facebook") || privacy != "Public" || !video {
            return Err(
                "Lịch phía nền tảng chỉ hỗ trợ video Công khai trên YouTube và Facebook.".into(),
            );
        }
        if at < now + 15 * 60 * 1000 {
            return Err("Hẹn giờ phía nền tảng cần cách hiện tại ít nhất 15 phút.".into());
        }
        if platform == "Facebook" && at > now + 29 * 86_400_000 {
            return Err("Facebook chỉ cho hẹn lịch tối đa 29 ngày.".into());
        }
    }
    let changed = tx.execute(
        "UPDATE pub_publications SET status='Scheduled',scheduled_at=?2,dispatch_at=CASE WHEN ?4 THEN ?3 ELSE ?2 END,use_native_schedule=?4,
           last_error=NULL,blocked_reason=NULL,updated_at=?3
         WHERE id=?1 AND job_id IS NULL AND campaign_id IS NULL AND remote_id IS NULL AND final_chunk_sent_at IS NULL
           AND upload_session_uri IS NULL
           AND (origin NOT IN ('auto_reup','auto_workflow') OR status<>'Draft')
           AND status IN ('Draft','Scheduled','RetryScheduled','Failed')
           AND (EXISTS (SELECT 1 FROM pub_media_assets a WHERE a.content_item_id=pub_publications.content_item_id AND a.kind='Video')
                OR EXISTS (SELECT 1 FROM pub_destinations d WHERE d.id=pub_publications.destination_id AND d.platform IN ('Facebook','Instagram')
                           AND EXISTS (SELECT 1 FROM pub_media_assets a WHERE a.content_item_id=pub_publications.content_item_id AND a.kind='Image')))",
        params![id, at, now, native],
    )?;
    if changed != 1 {
        return Err("Bài thiếu video hoặc đã được điều phối, không thể đổi giờ đăng.".into());
    }
    resolve(&tx, "PublishFailed", id, now)?;
    tx.commit()?;
    Ok(())
}

pub fn cancel_schedule(database: &Database, id: &str) -> AppResult<()> {
    cancel_publication(database, id, false)
}

pub fn cancel_workflow(database: &Database, id: &str) -> AppResult<()> {
    cancel_publication(database, id, true)
}

fn cancel_publication(database: &Database, id: &str, workflow: bool) -> AppResult<()> {
    let now = now_ms();
    let mut db = database.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let changed = tx.execute(
        "UPDATE pub_publications SET status='Cancelled',dispatch_at=NULL,next_check_at=NULL,
           blocked_reason=CASE WHEN ?3 THEN NULL ELSE blocked_reason END,updated_at=?2
         WHERE id=?1 AND job_id IS NULL AND (
           (NOT ?3 AND status IN ('Scheduled','RetryScheduled')) OR
           (?3 AND origin='auto_workflow' AND status IN ('Draft','Validating','AwaitingApproval','Scheduled','AwaitingUser','RetryScheduled','NeedsAction','Failed')))
           AND campaign_id IS NULL AND remote_id IS NULL AND final_chunk_sent_at IS NULL",
        params![id, now, workflow],
    )?;
    if changed != 1 {
        return Err("Bài đã được điều phối hoặc đã đổi trạng thái. Hãy làm mới danh sách.".into());
    }
    resolve(&tx, "PublishFailed", id, now)?;
    if workflow {
        for kind in [
            "PublishNeedsAction",
            "PublishUnknown",
            "PublishAwaitingUser",
            "PublishAwaitingApproval",
        ] {
            resolve(&tx, kind, id, now)?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub struct UploadTarget {
    pub platform: String,
    pub account: String,
    pub defer: Option<&'static str>,
    pub min_free_mb: u64,
}

pub fn target(
    database: &Database,
    request: &PublishUpload,
    job_id: &str,
) -> AppResult<UploadTarget> {
    let db = database.open_read_only()?;
    let settings = read_publish_settings(&db)?;
    let (platform, account, status, campaign_active, ready): (String, String, String, bool, bool) = db.query_row(
        "SELECT d.platform,d.connection_id,p.status,(p.campaign_id IS NULL OR c.status='Active'),
           (p.use_native_schedule=1 OR p.scheduled_at IS NULL OR p.scheduled_at<=?3)
         FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id
         LEFT JOIN pub_campaigns c ON c.id=p.campaign_id
         WHERE p.id=?1 AND p.job_id=?2 AND p.remote_id IS NULL AND d.enabled=1 AND d.removed_at IS NULL AND d.remote_id<>'web-session'",
        params![request.publication_id, job_id, now_ms()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).optional()?.ok_or("Tác vụ không còn giữ bài đăng hoặc kênh đích không còn khả dụng.")?;
    if !supported(&platform)
        || !matches!(
            status.as_str(),
            "Scheduled" | "RetryScheduled" | "Uploading"
        )
        || connection_mode(&settings, &account)? != ConnectionMode::OAuth
    {
        return Err("Bài không còn ở trạng thái đăng qua API.".into());
    }
    let defer = if request.automatic && !campaign_active {
        Some("Chiến dịch đang tạm dừng.")
    } else if !ready {
        Some("Bài chưa tới giờ đăng.")
    } else {
        paused(&settings, request.automatic, &account)
    };
    let min_free_mb = field(&settings, "Values")
        .and_then(|values| values.get("disk_min_free_mb"))
        .and_then(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()))
        .unwrap_or(1024);
    Ok(UploadTarget {
        platform,
        account,
        defer,
        min_free_mb,
    })
}

pub fn recover_ended(database: &Database) -> AppResult<usize> {
    let mut db = database.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let rows = {
        let mut query = tx.prepare(
            "SELECT p.id,p.title,p.status,p.job_id,p.remote_id,p.final_chunk_sent_at IS NOT NULL,
                    COALESCE(j.status,''),COALESCE(j.error,p.last_error,'Tác vụ upload đã dừng.'),d.platform,p.upload_session_uri
             FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id LEFT JOIN job j ON j.id=p.job_id
             WHERE p.status IN ('Draft','Scheduled','RetryScheduled','Uploading') AND p.job_id IS NOT NULL
               AND d.platform IN ('YouTube','TikTok','Facebook','Instagram')
               AND (j.id IS NULL OR (j.type IN ('rust.publishing.upload','publish.upload') AND j.status IN ('Failed','Cancelled','Succeeded')))
             ORDER BY p.updated_at,p.id LIMIT 100",
        )?;
        query
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, bool>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, Option<String>>(9)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    let now = now_ms();
    for (id, title, status, job, remote, final_sent, job_status, error, platform, session) in &rows
    {
        let mut remote = remote.as_deref();
        let (state, action, message) = if remote.is_some() {
            ("Processing", None, None)
        } else if *final_sent {
            if platform == "TikTok" {
                remote = session
                    .as_deref()
                    .and_then(|value| value.split_whitespace().next())
                    .filter(|id| crate::tiktok_upload::valid_id(id));
            }
            if platform == "Facebook" {
                remote = session
                    .as_deref()
                    .and_then(|value| crate::facebook_upload::parse_session(value).ok());
            }
            (
                "Unknown",
                Some("PublishUnknown"),
                Some(
                    "Chưa xác nhận được kết quả sau khi gửi phần cuối. Cần đối soát trước khi đăng lại.",
                ),
            )
        } else if job_status == "Cancelled" {
            ("Cancelled", None, Some("Tác vụ upload đã bị huỷ."))
        } else if status == "Draft" {
            ("Draft", None, Some(error.as_str()))
        } else {
            ("Failed", Some("PublishFailed"), Some(error.as_str()))
        };
        tx.execute(
            "UPDATE pub_publications SET status=?3,job_id=NULL,last_error=?4,next_check_at=?5,remote_id=?6,updated_at=?7
             WHERE id=?1 AND job_id=?2",
            params![id, job, state, message,
                (remote.is_some() || (state=="Unknown" && platform=="Instagram" && session.as_deref().and_then(crate::instagram_upload::saved_container).is_some())).then_some(now),
                remote, now],
        )?;
        if let (Some(action), Some(message)) = (action, message) {
            raise(
                &tx,
                action,
                id,
                &format!("Đăng {platform} · {title}"),
                message,
                now,
            )?;
        }
    }
    tx.commit()?;
    Ok(rows.len())
}
