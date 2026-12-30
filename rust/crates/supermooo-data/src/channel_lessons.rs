use crate::Database;
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use supermooo_core::{AppResult, now_ms, platform};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LessonChannel {
    pub id: String,
    pub title: String,
    pub platform: String,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LessonPrompt {
    pub instruction: String,
    pub count: usize,
    pub channels: String,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lesson {
    pub id: String,
    pub text: String,
    pub evidence: String,
    pub status: String,
    pub sample_count: i64,
}
pub struct LearningPost {
    pub title: String,
    pub duration: Option<f64>,
    pub tags: Vec<String>,
    pub views: f64,
    pub retained: Option<f64>,
    pub watch_seconds: Option<f64>,
    pub likes: Option<f64>,
    pub comments: Option<f64>,
    pub subscribers: Option<f64>,
    pub publication_at: i64,
}
#[derive(Clone)]
pub struct ChannelLessons {
    database: Database,
}
impl ChannelLessons {
    pub fn new(database: Database) -> Self {
        Self { database }
    }
    pub fn channels(&self) -> AppResult<Vec<LessonChannel>> {
        let connection = self.database.open_read_only()?;
        let mut query=connection.prepare("SELECT id,title,platform FROM pub_destinations WHERE removed_at IS NULL ORDER BY platform,title,id")?;
        let rows = query.query_map([], |row| {
            Ok(LessonChannel {
                id: row.get(0)?,
                title: row.get(1)?,
                platform: row.get(2)?,
            })
        })?;
        rows.map(|row| Ok(row?)).collect()
    }
    pub fn channel(&self, id: &str) -> AppResult<LessonChannel> {
        Ok(self
            .database
            .open_read_only()?
            .query_row(
                "SELECT id,title,platform FROM pub_destinations WHERE id=?1 AND removed_at IS NULL",
                [id],
                |r| {
                    Ok(LessonChannel {
                        id: r.get(0)?,
                        title: r.get(1)?,
                        platform: r.get(2)?,
                    })
                },
            )
            .optional()?
            .ok_or("Không tìm thấy kênh.")?)
    }

    pub fn list(&self, id: &str) -> AppResult<Vec<Lesson>> {
        let connection = self.database.open_read_only()?;
        let mut q = connection.prepare(
            "SELECT id,text,evidence,status,sample_count FROM pub_channel_lessons
            WHERE destination_id=?1 ORDER BY created_at,rowid",
        )?;
        let rows = q.query_map([id], |r| {
            Ok(Lesson {
                id: r.get(0)?,
                text: r.get(1)?,
                evidence: r.get(2)?,
                status: r.get(3)?,
                sample_count: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn status(&self, id: &str, destination: &str, status: &str) -> AppResult<()> {
        if !matches!(status, "Approved" | "Rejected" | "Proposed") {
            return Err("Trạng thái bài học không hợp lệ.".into());
        }
        if self.database.open()?.execute("UPDATE pub_channel_lessons SET status=?1,updated_at=?2 WHERE id=?3 AND destination_id=?4",
            params![status,now_ms(),id,destination])?!=1
        {
            return Err("Không còn bài học trên kênh này.".into());
        }
        Ok(())
    }

    pub fn replace_proposed(
        &self,
        id: &str,
        items: &[(String, String)],
        samples: usize,
    ) -> AppResult<()> {
        let mut db = self.database.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM pub_channel_lessons WHERE destination_id=?1 AND status='Proposed'",
            [id],
        )?;
        let now = now_ms();
        {
            let mut insert=tx.prepare("INSERT INTO pub_channel_lessons(id,destination_id,text,evidence,status,sample_count,created_at,updated_at)
                VALUES(?1,?2,?3,?4,'Proposed',?5,?6,?6)")?;
            for (text, evidence) in items {
                insert.execute(params![
                    platform::new_id()?,
                    id,
                    text,
                    evidence,
                    i64::try_from(samples)?,
                    now
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn learning_posts(
        &self,
        id: &str,
        before: i64,
        view_key: &str,
    ) -> AppResult<(usize, Vec<LearningPost>)> {
        let db = self.database.open_read_only()?;
        let count:i64=db.query_row("SELECT count(*) FROM pub_publications p JOIN pub_content_items i ON i.id=p.content_item_id
             WHERE p.destination_id=?1 AND p.status='Published' AND p.remote_id IS NOT NULL
             AND COALESCE(p.published_at,p.updated_at)<=?2",params![id,before],|r|r.get(0))?;
        let mut stmt=db.prepare("WITH posts AS (
            SELECT p.id,p.title,p.tags_json,i.tags_json AS item_tags,i.duration_ms,COALESCE(p.published_at,p.updated_at) AS published_at
            FROM pub_publications p JOIN pub_content_items i ON i.id=p.content_item_id
            WHERE p.destination_id=?1 AND p.status='Published' AND p.remote_id IS NOT NULL
              AND COALESCE(p.published_at,p.updated_at)<=?2
        ), ranked AS (
            SELECT m.publication_id,m.metric_key,m.value,ROW_NUMBER() OVER (
                PARTITION BY m.publication_id,m.metric_key ORDER BY m.captured_at DESC,m.id DESC
            ) AS seq FROM pub_metric_snapshots m JOIN posts p ON p.id=m.publication_id
            WHERE m.destination_id=?1 AND m.status='Ok' AND m.metric_key IN
                (?3,'avg_view_percentage','avg_view_duration_sec','likes','reactions','comments','subscribers_gained')
        )
        SELECT p.title,p.tags_json,p.item_tags,p.duration_ms,p.published_at,
            MAX(CASE WHEN m.metric_key=?3 THEN m.value END) AS views,
            MAX(CASE WHEN m.metric_key='avg_view_percentage' THEN m.value END),
            MAX(CASE WHEN m.metric_key='avg_view_duration_sec' THEN m.value END),
            COALESCE(MAX(CASE WHEN m.metric_key='likes' THEN m.value END),MAX(CASE WHEN m.metric_key='reactions' THEN m.value END)),
            MAX(CASE WHEN m.metric_key='comments' THEN m.value END),
            MAX(CASE WHEN m.metric_key='subscribers_gained' THEN m.value END)
        FROM posts p JOIN ranked m ON p.id=m.publication_id AND m.seq=1
        GROUP BY p.id HAVING views>=100 ORDER BY p.published_at,p.id")?;
        let rows = stmt.query_map(params![id, before, view_key], |r| {
            let decode = |json: Option<String>| {
                json.and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
                    .unwrap_or_default()
            };
            let mut tags = decode(r.get(1)?);
            if tags.is_empty() {
                tags = decode(r.get(2)?);
            }
            Ok(LearningPost {
                title: r.get(0)?,
                duration: r
                    .get::<_, Option<i64>>(3)?
                    .filter(|v| *v > 0)
                    .map(|v| v as f64 / 1000.0),
                publication_at: r.get(4)?,
                views: r.get(5)?,
                retained: r.get(6)?,
                watch_seconds: r.get(7)?,
                likes: r.get(8)?,
                comments: r.get(9)?,
                subscribers: r.get(10)?,
                tags,
            })
        })?;
        Ok((count.try_into()?, rows.collect::<Result<_, _>>()?))
    }

    pub fn followers(&self, id: &str, from: i64) -> AppResult<Vec<(i64, f64)>> {
        let db = self.database.open_read_only()?;
        let mut stmt=db.prepare("SELECT captured_at,value FROM pub_metric_snapshots
            WHERE destination_id=?1 AND publication_id IS NULL AND metric_key='followers' AND status='Ok'
            AND captured_at>=?2 AND captured_at<=?3 ORDER BY captured_at,id")?;
        let rows = stmt.query_map(params![id, from, now_ms()], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn prompt(&self, destination: Option<&str>) -> AppResult<LessonPrompt> {
        let connection = self.database.open_read_only()?;
        let mut query=connection.prepare("SELECT l.text,COALESCE(d.title,'kênh đã xoá') FROM pub_channel_lessons l LEFT JOIN pub_destinations d ON d.id=l.destination_id AND d.removed_at IS NULL WHERE l.status='Approved' AND (?1 IS NULL OR l.destination_id=?1) ORDER BY l.updated_at DESC,l.destination_id,l.created_at,l.rowid LIMIT 12")?;
        let rows = query.query_map([destination.filter(|id| !id.is_empty())], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut lessons = Vec::new();
        let mut names = Vec::new();
        for row in rows {
            let (lesson, name) = row?;
            lessons.push(lesson);
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let count = lessons.len();
        let channels = names.join(", ");
        let instruction = if count == 0 {
            String::new()
        } else {
            format!(
                "Bài học rút từ số liệu kênh {channels} (người dùng đã duyệt). Áp dụng khi viết kịch bản, tiêu đề và câu mở đầu, nhưng không được trái yêu cầu nội dung và định dạng kết quả ở tin nhắn người dùng:\n{}",
                lessons
                    .iter()
                    .map(|text| format!("- {text}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        };
        Ok(LessonPrompt {
            instruction,
            count,
            channels,
        })
    }
}
