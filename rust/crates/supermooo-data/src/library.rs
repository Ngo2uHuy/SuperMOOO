use crate::Database;
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::path::Path;
use supermooo_core::AppResult;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: i64,
    pub platform: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub url: Option<String>,
    pub project: Option<String>,
    pub campaign: Option<String>,
    pub tags: Vec<String>,
    pub favorite: bool,
    pub local_path: Option<String>,
    pub missing: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Filter {
    pub text: String,
    pub platform: String,
    pub favorite: bool,
    pub missing: bool,
    pub offset: usize,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Labels {
    pub project: Option<String>,
    pub campaign: Option<String>,
    pub tags: Vec<String>,
    pub favorite: bool,
}

pub struct CatalogVideo {
    pub platform: String,
    pub kind: &'static str,
    pub external_id: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub url: String,
    pub thumbnail_url: Option<String>,
    pub published_at: Option<i64>,
    pub duration_ms: Option<i64>,
    pub views: Option<i64>,
    pub likes: Option<i64>,
    pub comments: Option<i64>,
}

pub struct CatalogRun<'a> {
    pub platform: &'a str,
    pub run_type: &'a str,
    pub action: &'a str,
    pub target: &'a str,
    pub filters_json: &'a str,
    pub started_at: i64,
}

pub enum CatalogRunResult<'a> {
    Finished(&'a [CatalogVideo]),
    Failed(&'a str),
    Cancelled,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Campaign {
    pub id: i64,
    pub title: String,
    pub url: String,
    pub platform: String,
    pub comments: i64,
    pub leads: i64,
    pub created_at: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub id: i64,
    pub author: String,
    pub profile: String,
    pub text: String,
    pub likes: i64,
    pub created: String,
    pub sentiment: String,
    pub lead: bool,
    pub lead_type: String,
    #[serde(default)]
    pub has_phone: bool,
    #[serde(default)]
    pub has_email: bool,
}

pub const PAGE: usize = 100;

#[derive(Clone)]
pub struct Store(pub Database);

const SELECT: &str = "SELECT c.id,c.platform,c.title,c.author_name,c.url,c.project,c.campaign,+    c.tags_json,c.favorite,m.path FROM content_item c LEFT JOIN media_file m ON m.id=c.media_file_id";

impl Store {
    pub fn query(&self, filter: &Filter) -> AppResult<Vec<Entry>> {
        let db = self.0.open_read_only()?;
        let text = filter.text.trim();
        let like = (!text.is_empty()).then(|| {
            format!(
                "%{}%",
                text.replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            )
        });
        let platform = filter.platform.trim();
        let platform =
            (!platform.is_empty() && !platform.eq_ignore_ascii_case("all")).then_some(platform);
        let mut stmt = db.prepare(&format!(
            "{SELECT} WHERE c.in_library=1 AND (?1 IS NULL OR c.platform=?1)
            AND (?2=0 OR c.favorite=1) AND (?3 IS NULL OR c.title LIKE ?3 ESCAPE '\\'
            OR c.author_name LIKE ?3 ESCAPE '\\' OR c.url LIKE ?3 ESCAPE '\\')
            AND (?4=0 OR m.path IS NOT NULL)
            ORDER BY c.last_seen_at DESC,c.id DESC LIMIT ?5 OFFSET ?6"
        ))?;
        let mut rows = stmt.query(params![
            platform,
            filter.favorite,
            like,
            filter.missing,
            if filter.missing {
                -1
            } else {
                (PAGE + 1) as i64
            },
            if filter.missing {
                0
            } else {
                i64::try_from(filter.offset)?
            },
        ])?;
        let mut items = Vec::new();
        let mut skipped = 0;
        while let Some(row) = rows.next()? {
            let item = entry(row)?;
            if filter.missing {
                if !item.missing {
                    continue;
                }
                if skipped < filter.offset {
                    skipped += 1;
                    continue;
                }
            }
            items.push(item);
            if items.len() > PAGE {
                break;
            }
        }
        Ok(items)
    }

    pub fn update(&self, id: i64, labels: &Labels) -> AppResult<Entry> {
        if labels.tags.len() > 100
            || [labels.project.as_deref(), labels.campaign.as_deref()]
                .into_iter()
                .flatten()
                .chain(labels.tags.iter().map(String::as_str))
                .any(|text| text.chars().count() > 300)
        {
            return Err("Tối đa 100 nhãn và 300 ký tự mỗi nhãn, dự án hoặc chiến dịch.".into());
        }
        let mut db = self.0.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE content_item SET project=COALESCE(?1,project),campaign=COALESCE(?2,campaign),
            tags_json=?3,favorite=?4 WHERE id=?5 AND in_library=1",
            params![
                labels.project,
                labels.campaign,
                serde_json::to_string(&labels.tags)?,
                labels.favorite,
                id
            ],
        )?;
        let item = tx
            .query_row(
                &format!("{SELECT} WHERE c.in_library=1 AND c.id=?1"),
                [id],
                entry,
            )
            .optional()?
            .ok_or("Mục này không còn trong thư viện.")?;
        tx.commit()?;
        Ok(item)
    }

    pub fn remove(&self, ids: &[i64], missing_only: bool) -> AppResult<usize> {
        if ids.is_empty() || ids.len() > PAGE {
            return Err("Chọn từ 1 đến 100 mục thư viện.".into());
        }
        let mut db = self.0.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let count = {
            let mut read = tx.prepare(&format!("{SELECT} WHERE c.id=?1 AND c.in_library=1"))?;
            let mut delete = tx.prepare("DELETE FROM content_item WHERE id=?1 AND in_library=1")?;
            let mut count = 0;
            for id in ids {
                if !missing_only
                    || read
                        .query_row([id], entry)
                        .optional()?
                        .is_some_and(|row| row.missing)
                {
                    count += delete.execute([id])?;
                }
            }
            count
        };
        tx.commit()?;
        Ok(count)
    }

    pub fn link_download(&self, url: &str, media_id: i64) -> AppResult<()> {
        let mut db = self.0.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut read = tx.prepare(&format!("{SELECT} WHERE c.in_library=1 AND c.url=?1"))?;
            let items = read
                .query_map([url], entry)?
                .collect::<Result<Vec<_>, _>>()?;
            let mut set = tx.prepare("UPDATE content_item SET media_file_id=?1 WHERE id=?2")?;
            for item in items {
                if item.local_path.is_none() || item.missing {
                    set.execute(params![media_id, item.id])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn save_download(&self, id: i64) -> AppResult<i64> {
        let mut db = self.0.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (path, url, duration): (String, Option<String>, Option<i64>) = tx.query_row(
            "SELECT path,source_url,duration_ms FROM media_file WHERE id=?1 AND kind='download'", [id],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
        ).optional()?.ok_or("Không tìm thấy mục tải trong kho file.")?;
        let title = Path::new(&path)
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned());
        let existing = tx
            .query_row(
                "SELECT id FROM content_item WHERE media_file_id=?1 OR (kind='video' AND url=?2)
             ORDER BY in_library DESC,media_file_id=?1 DESC,id LIMIT 1",
                params![id, url],
                |row| row.get(0),
            )
            .optional()?;
        let item = if let Some(item) = existing {
            tx.execute(
                "UPDATE content_item SET in_library=1,media_file_id=?1 WHERE id=?2",
                params![id, item],
            )?;
            item
        } else {
            let now = supermooo_core::now_ms();
            tx.query_row(
                "INSERT INTO content_item(platform,kind,external_id,title,url,duration_ms,in_library,media_file_id,first_seen_at,last_seen_at)
                 VALUES('other','video',?1,?2,?3,?4,1,?5,?6,?6) RETURNING id",
                params![format!("download:{id}"),title,url,duration,id,now], |row| row.get(0),
            )?
        };
        tx.commit()?;
        Ok(item)
    }

    pub fn save_catalog_videos(&self, rows: &[CatalogVideo]) -> AppResult<usize> {
        let mut db = self.0.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        upsert_catalog(&tx, rows, supermooo_core::now_ms(), true)?;
        tx.commit()?;
        Ok(rows.len())
    }

    pub fn record_catalog_run(
        &self,
        run: CatalogRun<'_>,
        outcome: CatalogRunResult<'_>,
    ) -> AppResult<()> {
        let id = supermooo_core::platform::new_id()?;
        let finished_at = supermooo_core::now_ms().max(run.started_at);
        let (status, items, error) = match outcome {
            CatalogRunResult::Finished(items) => ("finished", items, None),
            CatalogRunResult::Failed(error) => ("failed", &[][..], Some(error)),
            CatalogRunResult::Cancelled => ("cancelled", &[][..], None),
        };
        let count = i64::try_from(items.len())?;
        let mut db = self.0.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO crawl_run(id,platform,run_type,query,filters_json,status,item_count,error,started_at,finished_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![id, run.platform, run.run_type, run.target, run.filters_json, status, count, error, run.started_at, finished_at],
        )?;
        {
            let content_ids = upsert_catalog(&tx, items, finished_at, false)?;
            let mut link = tx.prepare(
                "INSERT INTO crawl_run_item(run_id,content_item_id,rank) VALUES(?1,?2,?3)",
            )?;
            for (rank, content_id) in content_ids.into_iter().enumerate() {
                link.execute(params![id, content_id, i64::try_from(rank)? + 1])?;
            }
        }
        if status != "cancelled" {
            let audit_status = if status == "finished" {
                "success"
            } else {
                "failed"
            };
            tx.execute(
                "INSERT INTO audit_log(source,action,target,status,records_count,created_at) VALUES(?1,?2,?3,?4,?5,?6)",
                params![run.platform, run.action, run.target, audit_status, count, finished_at],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn campaigns(&self) -> AppResult<Vec<Campaign>> {
        let db = self.0.open_read_only()?;
        let mut stmt = db.prepare("SELECT id,COALESCE(title,url),url,COALESCE(platform,''),COALESCE(comment_count,0),
            COALESCE(lead_count,0),created_at FROM comment_campaign ORDER BY created_at DESC,id DESC LIMIT 200")?;
        let rows = stmt.query_map([], |r| {
            Ok(Campaign {
                id: r.get(0)?,
                title: r.get(1)?,
                url: r.get(2)?,
                platform: r.get(3)?,
                comments: r.get(4)?,
                leads: r.get(5)?,
                created_at: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn save_campaign(
        &self,
        title: &str,
        url: &str,
        platform: &str,
        content_type: &str,
        comments: &[Comment],
    ) -> AppResult<i64> {
        let mut db = self.0.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let positives = comments
            .iter()
            .filter(|row| row.sentiment == "positive")
            .count();
        let negatives = comments
            .iter()
            .filter(|row| row.sentiment == "negative")
            .count();
        let leads = comments.iter().filter(|row| row.lead).count();
        let summary = format!(
            "{} bình luận, {positives} tích cực, {negatives} tiêu cực, {leads} lead.",
            comments.len()
        );
        let id = tx.query_row(
            "INSERT INTO comment_campaign(title,url,platform,content_type,comment_count,positive_count,negative_count,neutral_count,lead_count,summary,created_at)
               VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) RETURNING id",
            params![title,url,platform,content_type,i64::try_from(comments.len())?,i64::try_from(positives)?,
                i64::try_from(negatives)?,i64::try_from(comments.len()-positives-negatives)?,
                i64::try_from(leads)?,summary,supermooo_core::now_ms()], |r|r.get(0),
        )?;
        {
            let mut stmt = tx.prepare("INSERT INTO comment(campaign_id,author,profile_url,text,likes,created,sentiment,has_phone,has_email,is_lead,lead_type)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)")?;
            for row in comments {
                stmt.execute(params![
                    id,
                    row.author,
                    row.profile,
                    row.text,
                    row.likes,
                    row.created,
                    row.sentiment,
                    row.has_phone,
                    row.has_email,
                    row.lead,
                    (!row.lead_type.is_empty()).then_some(&row.lead_type)
                ])?;
            }
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn comments(&self, campaign: i64, leads_only: bool) -> AppResult<Vec<Comment>> {
        let db = self.0.open_read_only()?;
        let mut stmt = db.prepare("SELECT id,COALESCE(author,''),COALESCE(profile_url,''),COALESCE(text,''),
            COALESCE(likes,0),COALESCE(created,''),COALESCE(sentiment,'neutral'),COALESCE(is_lead,0),COALESCE(lead_type,''),
            COALESCE(has_phone,0),COALESCE(has_email,0)
            FROM comment WHERE campaign_id=?1 AND (?2=0 OR is_lead=1) ORDER BY id")?;
        let rows = stmt.query_map(params![campaign, leads_only], |r| {
            Ok(Comment {
                id: r.get(0)?,
                author: r.get(1)?,
                profile: r.get(2)?,
                text: r.get(3)?,
                likes: r.get(4)?,
                created: r.get(5)?,
                sentiment: r.get(6)?,
                lead: r.get::<_, i64>(7)? != 0,
                lead_type: r.get(8)?,
                has_phone: r.get::<_, i64>(9)? != 0,
                has_email: r.get::<_, i64>(10)? != 0,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn platform_for_campaign(&self, id: i64) -> AppResult<String> {
        Ok(self
            .0
            .open_read_only()?
            .query_row(
                "SELECT COALESCE(platform,'') FROM comment_campaign WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or("Không còn chiến dịch bình luận.")?)
    }

    pub fn delete_campaign(&self, id: i64) -> AppResult<usize> {
        Ok(self
            .0
            .open()?
            .execute("DELETE FROM comment_campaign WHERE id=?1", [id])?)
    }
}

fn entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    let local_path: Option<String> = row.get(9)?;
    let missing = local_path
        .as_deref()
        .is_some_and(|path| !path.is_empty() && !Path::new(path).is_file());
    let tags: Option<String> = row.get(7)?;
    Ok(Entry {
        id: row.get(0)?,
        platform: row.get(1)?,
        title: row.get(2)?,
        author: row.get(3)?,
        url: row.get(4)?,
        project: row.get(5)?,
        campaign: row.get(6)?,
        tags: tags
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default(),
        favorite: row.get::<_, i64>(8)? != 0,
        local_path,
        missing,
    })
}

fn upsert_catalog(
    tx: &rusqlite::Transaction<'_>,
    rows: &[CatalogVideo],
    now: i64,
    in_library: bool,
) -> AppResult<Vec<i64>> {
    let mut upsert = tx.prepare(
        "INSERT INTO content_item(platform,kind,external_id,title,author_name,url,thumbnail_url,published_at,
            duration_ms,view_count,like_count,comment_count,in_library,media_file_id,first_seen_at,last_seen_at,last_crawled_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,
            (SELECT id FROM media_file WHERE ?13=1 AND ?2='video' AND kind='download' AND source_url=?6 ORDER BY created_at DESC,id DESC LIMIT 1),?14,?14,CASE WHEN ?13=0 THEN ?14 END)
         ON CONFLICT(platform,kind,external_id) DO UPDATE SET title=COALESCE(excluded.title,content_item.title),author_name=COALESCE(excluded.author_name,content_item.author_name),
            url=excluded.url,thumbnail_url=COALESCE(excluded.thumbnail_url,content_item.thumbnail_url),published_at=COALESCE(excluded.published_at,content_item.published_at),
            duration_ms=COALESCE(excluded.duration_ms,content_item.duration_ms),view_count=COALESCE(excluded.view_count,content_item.view_count),
            like_count=COALESCE(excluded.like_count,content_item.like_count),comment_count=COALESCE(excluded.comment_count,content_item.comment_count),
            in_library=MAX(content_item.in_library,excluded.in_library),media_file_id=COALESCE(content_item.media_file_id,excluded.media_file_id),
            last_seen_at=excluded.last_seen_at,last_crawled_at=COALESCE(excluded.last_crawled_at,content_item.last_crawled_at)
         RETURNING id",
    )?;
    let mut ids = Vec::with_capacity(rows.len());
    for row in rows {
        ids.push(upsert.query_row(
            params![
                row.platform,
                row.kind,
                row.external_id,
                row.title,
                row.author,
                row.url,
                row.thumbnail_url,
                row.published_at,
                row.duration_ms,
                row.views,
                row.likes,
                row.comments,
                i64::from(in_library),
                now,
            ],
            |record| record.get(0),
        )?);
    }
    Ok(ids)
}
