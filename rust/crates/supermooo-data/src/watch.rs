use crate::Database;
use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use supermooo_core::{AppResult, now_ms};

pub const METRICS: &[(&str, &str)] = &[
    ("views", "Lượt xem"),
    ("likes", "Lượt thích"),
    ("comments", "Bình luận"),
    ("followers", "Người theo dõi"),
    ("shares", "Lượt chia sẻ"),
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TargetInput {
    pub name: String,
    pub url: String,
    pub platform: String,
    pub target_type: String,
    pub frequency_hours: i32,
}
impl Default for TargetInput {
    fn default() -> Self {
        Self {
            name: String::new(),
            url: String::new(),
            platform: "youtube".into(),
            target_type: "channel".into(),
            frequency_hours: 24,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub id: i64,
    #[serde(flatten)]
    pub input: TargetInput,
    pub status: String,
    pub last_checked_at: Option<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entity {
    pub platform: String,
    pub key: String,
    pub title: String,
}
#[derive(Serialize, Deserialize)]
pub struct Sample {
    pub at: i64,
    pub value: f64,
}
#[derive(Serialize, Deserialize)]
pub struct Audit {
    pub at: i64,
    pub source: String,
    pub action: String,
    pub target: Option<String>,
    pub status: String,
    pub records: Option<i64>,
}
#[derive(Serialize, Deserialize)]
pub struct Quota {
    pub platform: String,
    pub units: i64,
}

pub struct Item {
    pub key: String,
    pub kind: &'static str,
    pub title: Option<String>,
    pub author: Option<String>,
    pub url: Option<String>,
    pub metrics: [Option<i64>; 5],
}

const TARGETS: &str = "SELECT id,name,url,platform,target_type,frequency_hours,status,last_checked_at FROM watch_target";

#[derive(Clone)]
pub struct Store(pub Database);

impl Store {
    pub fn targets(&self) -> AppResult<Vec<Target>> {
        let db = self.0.open_read_only()?;
        let mut stmt = db.prepare(&format!("{TARGETS} ORDER BY id"))?;
        let rows = stmt.query_map([], target)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn get(&self, id: i64) -> AppResult<Target> {
        Ok(self
            .0
            .open_read_only()?
            .query_row(&format!("{TARGETS} WHERE id=?1"), [id], target)
            .optional()?
            .ok_or("Không tìm thấy mục theo dõi.")?)
    }

    pub fn due(&self, now: i64) -> AppResult<Vec<Target>> {
        let db = self.0.open_read_only()?;
        let mut stmt = db.prepare(&format!(
            "{TARGETS} WHERE status='active' AND
             (last_checked_at IS NULL OR last_checked_at<=?1-MAX(frequency_hours,1)*3600000)
             ORDER BY last_checked_at,id LIMIT 200"
        ))?;
        let rows = stmt.query_map([now], target)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn add(&self, input: &TargetInput) -> AppResult<i64> {
        let url = input.url.trim();
        let (platform, kind) = (
            input.platform.trim().to_ascii_lowercase(),
            input.target_type.trim().to_ascii_lowercase(),
        );
        let name = input.name.trim();
        let name = if name.is_empty() { url } else { name };
        if url.is_empty()
            || url.len() > 4096
            || name.len() > 4096
            || input.frequency_hours < 1
            || !matches!(
                platform.as_str(),
                "youtube"
                    | "tiktok"
                    | "facebook"
                    | "instagram"
                    | "douyin"
                    | "xiaohongshu"
                    | "weibo"
                    | "bilibili"
                    | "kuaishou"
            )
            || !matches!(
                kind.as_str(),
                "channel" | "profile" | "hashtag" | "search" | "keyword"
            )
        {
            return Err("Nhập nguồn, nền tảng, loại theo dõi và tần suất từ 1 giờ.".into());
        }
        Ok(self.0.open()?.query_row("INSERT INTO watch_target(name,url,platform,target_type,frequency_hours,status,created_at)
            VALUES(?1,?2,?3,?4,?5,'active',?6) RETURNING id",
            params![name,url,platform,kind,input.frequency_hours,now_ms()], |r|r.get(0))?)
    }

    pub fn remove(&self, id: i64) -> AppResult<bool> {
        Ok(self
            .0
            .open()?
            .execute("DELETE FROM watch_target WHERE id=?1", [id])?
            > 0)
    }

    pub fn record(
        &self,
        target: &Target,
        job_id: &str,
        started: i64,
        result: Result<&[Item], &str>,
    ) -> AppResult<()> {
        let now = now_ms();
        let mut db = self.0.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (status, count, error): (&str, i64, Option<&str>) = match result {
            Ok(items) => (
                "finished",
                items
                    .iter()
                    .filter(|item| item.kind == "video")
                    .count()
                    .try_into()?,
                None,
            ),
            Err(err) => ("failed", 0, Some(err)),
        };
        tx.execute("INSERT INTO crawl_run(id,platform,run_type,query,status,item_count,error,job_id,started_at,finished_at)
            VALUES(?1,?2,'watch',?3,?4,?5,?6,?1,?7,?8)
            ON CONFLICT(id) DO UPDATE SET status=excluded.status,item_count=excluded.item_count,error=excluded.error,
            started_at=excluded.started_at,finished_at=excluded.finished_at",
            params![job_id,target.input.platform,target.input.url,status,count,error,started,now])?;
        tx.execute("DELETE FROM crawl_run_item WHERE run_id=?1", [job_id])?;
        let mut owner = None;
        if let Ok(items) = result {
            let mut seen = HashSet::new();
            let mut rank = 0_i64;
            let mut upsert=tx.prepare("INSERT INTO content_item(platform,kind,external_id,title,author_name,url,view_count,
                like_count,comment_count,first_seen_at,last_seen_at,last_crawled_at)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?10,?10)
                ON CONFLICT(platform,kind,external_id) DO UPDATE SET title=COALESCE(excluded.title,title),
                author_name=COALESCE(excluded.author_name,author_name),url=COALESCE(excluded.url,url),
                view_count=COALESCE(excluded.view_count,view_count),like_count=COALESCE(excluded.like_count,like_count),
                comment_count=COALESCE(excluded.comment_count,comment_count),last_seen_at=excluded.last_seen_at,
                last_crawled_at=excluded.last_crawled_at RETURNING id")?;
            let mut record=tx.prepare("INSERT INTO metric_sample(content_item_id,platform,entity_key,entity_title,url,metric,value,recorded_at)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8)")?;
            let mut add_run = tx.prepare(
                "INSERT INTO crawl_run_item(run_id,content_item_id,rank) VALUES(?1,?2,?3)",
            )?;
            for item in items {
                if !seen.insert((item.kind, item.key.as_str())) {
                    continue;
                }
                let views = item.metrics[if item.kind == "video" { 0 } else { 3 }];
                let id: i64 = upsert.query_row(
                    params![
                        target.input.platform,
                        item.kind,
                        item.key,
                        item.title,
                        item.author,
                        item.url,
                        views,
                        item.metrics[1],
                        item.metrics[2],
                        now
                    ],
                    |r| r.get(0),
                )?;
                if item.kind == "video" {
                    rank += 1;
                    add_run.execute(params![job_id, id, rank])?;
                    if rank > 3 {
                        continue;
                    }
                } else {
                    owner = Some(id);
                }
                for ((metric, _), value) in METRICS.iter().zip(item.metrics) {
                    if let Some(value) = value.filter(|v| *v > 0) {
                        record.execute(params![
                            id,
                            target.input.platform,
                            item.key,
                            item.title,
                            item.url,
                            metric,
                            value,
                            now
                        ])?;
                    }
                }
            }
        }
        tx.execute("UPDATE watch_target SET last_checked_at=?2,content_item_id=COALESCE(?3,content_item_id) WHERE id=?1",
            params![target.id,now,owner])?;
        tx.execute("INSERT INTO audit_log(source,action,target,status,records_count,created_at) VALUES(?1,'watch.check',?2,?3,?4,?5)",
            params![target.input.platform,target.input.url,if error.is_some() {"failed"} else {"success"},count,now])?;
        tx.commit()?;
        Ok(())
    }

    pub fn pending(&self, id: i64) -> AppResult<Option<String>> {
        Ok(self
            .0
            .open_read_only()?
            .query_row(
                "SELECT id FROM job WHERE owner=?1 AND type IN ('rust.watch','watch.check')
            AND status IN ('Queued','Running') ORDER BY created_at DESC LIMIT 1",
                [format!("watch:{id}")],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn entities(&self) -> AppResult<Vec<Entity>> {
        let db = self.0.open_read_only()?;
        let mut stmt=db.prepare("SELECT platform,entity_key,COALESCE(MAX(entity_title),entity_key)
            FROM metric_sample GROUP BY platform,entity_key ORDER BY MAX(recorded_at) DESC LIMIT 200")?;
        let rows = stmt.query_map([], |r| {
            Ok(Entity {
                platform: r.get(0)?,
                key: r.get(1)?,
                title: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn samples(&self, platform: &str, key: &str, metric: &str) -> AppResult<Vec<Sample>> {
        let db = self.0.open_read_only()?;
        let mut stmt=db.prepare("SELECT recorded_at,value FROM metric_sample WHERE platform=?1 AND entity_key=?2 AND metric=?3
            ORDER BY recorded_at DESC,id DESC LIMIT 50")?;
        let rows = stmt.query_map(params![platform, key, metric], |r| {
            Ok(Sample {
                at: r.get(0)?,
                value: r.get(1)?,
            })
        })?;
        let mut rows = rows.collect::<Result<Vec<_>, _>>()?;
        rows.reverse();
        Ok(rows)
    }

    pub fn audit(&self) -> AppResult<Vec<Audit>> {
        let db = self.0.open_read_only()?;
        let mut stmt = db.prepare(
            "SELECT created_at,source,action,target,status,records_count
            FROM audit_log ORDER BY created_at DESC,id DESC LIMIT 50",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Audit {
                at: r.get(0)?,
                source: r.get(1)?,
                action: r.get(2)?,
                target: r.get(3)?,
                status: r.get(4)?,
                records: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn quota(&self, start: i64, end: i64) -> AppResult<Vec<Quota>> {
        let db = self.0.open_read_only()?;
        let mut stmt = db.prepare(
            "SELECT platform,SUM(units) FROM quota_usage WHERE created_at>=?1 AND created_at<?2
            GROUP BY platform ORDER BY platform",
        )?;
        let rows = stmt.query_map(params![start, end], |r| {
            Ok(Quota {
                platform: r.get(0)?,
                units: r.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

fn target(row: &Row<'_>) -> rusqlite::Result<Target> {
    Ok(Target {
        id: row.get(0)?,
        input: TargetInput {
            name: row.get(1)?,
            url: row.get(2)?,
            platform: row.get(3)?,
            target_type: row.get(4)?,
            frequency_hours: row.get(5)?,
        },
        status: row.get(6)?,
        last_checked_at: row.get(7)?,
    })
}
