use crate::{Database, jobs::JobRepository};
use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};
use serde::Serialize;
use serde_json::Value;
use supermooo_core::{AppResult, jobs::JobRequest, now_ms, platform};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub config: Value,
    #[serde(skip)]
    raw_config: String,
    pub initialized: bool,
    pub last_check_at: Option<i64>,
    pub next_check_at: Option<i64>,
    pub message: Option<String>,
    pub created_at: i64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub rule_id: String,
    pub video: Value,
    pub status: String,
    pub attempts: i32,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct Store(pub Database);

const RULE: &str =
    "id,name,enabled,config_json,initialized,last_check_at,next_check_at,message,created_at";
const ITEM: &str = "i.id,i.rule_id,i.video_json,i.status,i.attempts,i.error";

fn read_json(row: &Row<'_>, index: usize) -> rusqlite::Result<Value> {
    serde_json::from_str(&row.get::<_, String>(index)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn read_rule(row: &Row<'_>) -> rusqlite::Result<Rule> {
    Ok(Rule {
        id: row.get(0)?,
        name: row.get(1)?,
        enabled: row.get(2)?,
        config: read_json(row, 3)?,
        raw_config: row.get(3)?,
        initialized: row.get(4)?,
        last_check_at: row.get(5)?,
        next_check_at: row.get(6)?,
        message: row.get(7)?,
        created_at: row.get(8)?,
    })
}

fn read_item(row: &Row<'_>) -> rusqlite::Result<Item> {
    Ok(Item {
        id: row.get(0)?,
        rule_id: row.get(1)?,
        video: read_json(row, 2)?,
        status: row.get(3)?,
        attempts: row.get(4)?,
        error: row.get(5)?,
    })
}

impl Store {
    pub fn rule_unchanged(db: &rusqlite::Connection, rule: &Rule) -> AppResult<bool> {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM reup_rule WHERE id=?1 AND config_json=?2)",
            params![rule.id, rule.raw_config],
            |r| r.get(0),
        )?)
    }

    pub fn rules(&self) -> AppResult<Vec<Rule>> {
        let db = self.0.open()?;
        let mut query = db.prepare(&format!(
            "SELECT {RULE} FROM reup_rule ORDER BY created_at DESC,id"
        ))?;
        Ok(query.query_map([], read_rule)?.collect::<Result<_, _>>()?)
    }

    pub fn rule(&self, id: &str) -> AppResult<Rule> {
        self.0
            .open()?
            .query_row(
                &format!("SELECT {RULE} FROM reup_rule WHERE id=?1"),
                [id],
                read_rule,
            )
            .optional()?
            .ok_or_else(|| "Không tìm thấy luồng Auto Reup.".into())
    }

    pub fn due(&self) -> AppResult<Option<Rule>> {
        Ok(self.0.open()?.query_row(
            &format!("SELECT {RULE} FROM reup_rule WHERE enabled=1 AND COALESCE(next_check_at,0)<=?1 ORDER BY COALESCE(next_check_at,0),created_at,id LIMIT 1"),
            [now_ms()], read_rule,
        ).optional()?)
    }

    pub fn save(&self, old: Option<&Rule>, name: &str, config: &Value) -> AppResult<String> {
        let db = self.0.open()?;
        let now = now_ms();
        let raw = config.to_string();
        if let Some(old) = old {
            let changed = db.execute(
                "UPDATE reup_rule SET name=?2,config_json=?3 WHERE id=?1 AND config_json=?4",
                params![old.id, name, raw, old.raw_config],
            )?;
            if changed != 1 {
                return Err("Luồng vừa thay đổi. Hãy tải lại rồi lưu.".into());
            }
            return Ok(old.id.clone());
        }
        let id = platform::new_id()?;
        db.execute("INSERT INTO reup_rule(id,name,enabled,config_json,next_check_at,created_at) VALUES(?1,?2,0,?3,?4,?4)", params![id,name,raw,now])?;
        Ok(id)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> AppResult<()> {
        let affected = self.0.open()?.execute(
            "UPDATE reup_rule SET enabled=?2,config_json=json_set(config_json,'$.enabled',json(?3)),next_check_at=CASE WHEN ?2 THEN ?4 ELSE next_check_at END WHERE id=?1",
            params![id,enabled,if enabled {"true"}else{"false"},now_ms()],
        )?;
        if affected == 0 {
            return Err("Không tìm thấy luồng Auto Reup.".into());
        }
        Ok(())
    }

    pub fn check_now(&self, id: &str) -> AppResult<()> {
        if self.0.open()?.execute(
            "UPDATE reup_rule SET next_check_at=?2 WHERE id=?1 AND enabled=1",
            params![id, now_ms()],
        )? == 0
        {
            return Err("Bật luồng trước khi quét ngay.".into());
        }
        Ok(())
    }

    pub fn finish_scan(
        &self,
        rule: &Rule,
        platform: &str,
        next: i64,
        result: Result<Vec<(String, Value, bool)>, String>,
    ) -> AppResult<bool> {
        let mut db = self.0.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let active: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM reup_rule WHERE id=?1 AND enabled=1 AND next_check_at IS ?2 AND config_json=?3)",
            params![rule.id,rule.next_check_at,rule.raw_config], |r| r.get(0),
        )?;
        if !active {
            return Ok(false);
        }
        let now = now_ms();
        let (initialized, message) = match result {
            Ok(videos) => {
                let count = videos.len();
                let mut added = 0;
                let mut insert = tx.prepare_cached(
                    "INSERT INTO reup_item(id,rule_id,platform,source_key,video_json,status,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(rule_id,source_key) DO NOTHING",
                )?;
                for (key, video, skip) in videos {
                    let changed = insert.execute(params![
                        platform::new_id()?,
                        rule.id,
                        platform,
                        key,
                        video.to_string(),
                        if skip { "ignored" } else { "pending" },
                        now
                    ])?;
                    if !skip {
                        added += changed;
                    }
                }
                (
                    true,
                    format!("Quét xong {count} video ({added} video mới cần xử lý)."),
                )
            }
            Err(error) => (rule.initialized, format!("Quét chưa hoàn tất: {error}")),
        };
        tx.execute("UPDATE reup_rule SET initialized=?2,last_check_at=?3,next_check_at=?4,message=?5 WHERE id=?1", params![rule.id,initialized,now,next,message])?;
        tx.commit()?;
        Ok(true)
    }

    pub fn items(
        &self,
        rule: &str,
        status: Option<&str>,
        query: &str,
        limit: usize,
        offset: usize,
    ) -> AppResult<Vec<Item>> {
        let db = self.0.open()?;
        let mut stmt = db.prepare(&format!(
            "SELECT {ITEM} FROM reup_item i WHERE i.rule_id=?1 AND (?2 IS NULL OR i.status=?2)
             AND (?3='' OR instr(lower(json_extract(i.video_json,'$.title')),lower(?3))>0 OR instr(lower(i.error),lower(?3))>0)
             ORDER BY i.created_at DESC,i.id LIMIT ?4 OFFSET ?5"
        ))?;
        Ok(stmt
            .query_map(
                params![
                    rule,
                    status,
                    query,
                    i64::try_from(limit)?,
                    i64::try_from(offset)?
                ],
                read_item,
            )?
            .collect::<Result<_, _>>()?)
    }

    pub fn processing(&self) -> AppResult<Vec<Item>> {
        let db = self.0.open()?;
        let mut stmt = db.prepare(&format!(
            "SELECT {ITEM} FROM reup_item i WHERE i.status='processing'"
        ))?;
        Ok(stmt.query_map([], read_item)?.collect::<Result<_, _>>()?)
    }

    pub fn pending(&self, excluded: &[String]) -> AppResult<Option<Item>> {
        Ok(self.0.open()?.query_row(
            &format!("SELECT {ITEM} FROM reup_item i JOIN reup_rule r ON r.id=i.rule_id WHERE i.status='pending' AND r.enabled=1
              AND COALESCE(i.next_attempt_at,0)<=?1 AND r.id NOT IN (SELECT value FROM json_each(?2))
              ORDER BY CASE WHEN json_extract(r.config_json,'$.newestFirst')=1 THEN -1 ELSE 1 END
                   * COALESCE(json_extract(i.video_json,'$.publishedAtMs'),i.created_at),i.id LIMIT 1"),
            params![now_ms(),serde_json::to_string(excluded)?], read_item,
        ).optional()?)
    }

    pub fn enqueue(
        &self,
        rule: &Rule,
        item: &Item,
        id: &str,
        request: &JobRequest,
    ) -> AppResult<bool> {
        let mut db = self.0.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE reup_item SET status='processing',error=NULL,next_attempt_at=NULL,video_json=json_set(video_json,'$.jobId',?2)
             WHERE id=?1 AND status='pending' AND COALESCE(next_attempt_at,0)<=?3
             AND (SELECT COUNT(*) FROM reup_item running JOIN job j
                  ON j.id=json_extract(running.video_json,'$.jobId')
                  WHERE running.status='processing' AND j.status IN ('Queued','Running')
                  AND j.owner='screen:S08' AND j.type LIKE 'rust.%')<2
             AND EXISTS(SELECT 1 FROM reup_rule r WHERE r.id=rule_id AND r.enabled=1 AND r.config_json=?4)",
            params![item.id,id,now_ms(),rule.raw_config],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        JobRepository::insert_on(&tx, id, request)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn update(
        &self,
        item: &Item,
        status: &str,
        attempts: i32,
        next: Option<i64>,
        error: Option<&str>,
        video: &Value,
    ) -> AppResult<bool> {
        Self::update_on(&self.0.open()?, item, status, attempts, next, error, video)
    }

    pub fn update_on(
        connection: &rusqlite::Connection,
        item: &Item,
        status: &str,
        attempts: i32,
        next: Option<i64>,
        error: Option<&str>,
        video: &Value,
    ) -> AppResult<bool> {
        Ok(connection.execute(
            "UPDATE reup_item SET status=?3,attempts=?4,next_attempt_at=?5,error=?6,video_json=?7 WHERE id=?1 AND status=?2 AND json_extract(video_json,'$.jobId') IS ?8",
            params![item.id,item.status,status,attempts,next,error,video.to_string(),item.video["jobId"].as_str()],
        )? == 1)
    }

    pub fn item(&self, id: &str) -> AppResult<Item> {
        self.0
            .open_read_only()?
            .query_row(
                &format!("SELECT {ITEM} FROM reup_item i WHERE i.id=?1"),
                [id],
                read_item,
            )
            .optional()?
            .ok_or_else(|| "Không tìm thấy video của luồng.".into())
    }

    pub fn retry(&self, id: &str) -> AppResult<()> {
        if self.0.open()?.execute(
            "UPDATE reup_item SET status='pending',attempts=0,next_attempt_at=NULL,error=NULL,video_json=json_remove(video_json,'$.jobId') WHERE id=?1 AND status='failed'",
            [id],
        )? == 0 {
            return Err("Chỉ thử lại được video đang lỗi.".into());
        }
        Ok(())
    }
}
