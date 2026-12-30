use crate::Database;
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use supermooo_core::AppResult;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Avatar {
    pub id: String,
    pub name: String,
    pub source_path: PathBuf,
    pub normalized_path: PathBuf,
    pub face_status: String,
    pub face_seconds: i32,
    pub duration_sec: f64,
    pub created_at: i64,
}

const SELECT: &str = "SELECT id,name,source_path,normalized_path,face_status,face_seconds,duration_sec,created_at FROM avatar";

fn row(record: &Row<'_>) -> rusqlite::Result<Avatar> {
    Ok(Avatar {
        id: record.get(0)?,
        name: record.get(1)?,
        source_path: PathBuf::from(record.get::<_, String>(2)?),
        normalized_path: PathBuf::from(record.get::<_, String>(3)?),
        face_status: record.get(4)?,
        face_seconds: record.get(5)?,
        duration_sec: record.get(6)?,
        created_at: record.get(7)?,
    })
}

pub struct Store(pub Database);

impl Store {
    pub fn list(&self) -> AppResult<Vec<Avatar>> {
        let connection = self.0.open()?;
        let mut query = connection.prepare(&format!("{SELECT} ORDER BY created_at DESC, id"))?;
        Ok(query.query_map([], row)?.collect::<Result<_, _>>()?)
    }

    pub fn get(&self, id: &str) -> AppResult<Avatar> {
        self.0
            .open()?
            .query_row(&format!("{SELECT} WHERE id=?"), [id], row)
            .optional()?
            .ok_or_else(|| "Không tìm thấy avatar.".into())
    }

    pub fn insert(&self, avatar: &Avatar) -> AppResult<()> {
        self.0.open()?.execute(
            "INSERT INTO avatar(id,name,source_path,normalized_path,face_status,face_seconds,duration_sec,created_at) VALUES(?,?,?,?,?,?,?,?)",
            params![avatar.id, avatar.name, avatar.source_path.to_str().ok_or("Đường dẫn avatar không hợp lệ.")?,
                avatar.normalized_path.to_str().ok_or("Đường dẫn avatar không hợp lệ.")?, avatar.face_status,
                avatar.face_seconds, avatar.duration_sec, avatar.created_at],
        )?;
        Ok(())
    }

    pub fn set_face(&self, id: &str, status: &str, seconds: i32) -> AppResult<()> {
        if self.0.open()?.execute(
            "UPDATE avatar SET face_status=?,face_seconds=? WHERE id=?",
            params![status, seconds, id],
        )? == 0
        {
            return Err("Không tìm thấy avatar.".into());
        }
        Ok(())
    }

    pub fn delete(&self, id: &str) -> AppResult<bool> {
        Ok(self
            .0
            .open()?
            .execute("DELETE FROM avatar WHERE id=?", [id])?
            == 1)
    }

    pub fn attach_clip(
        &self,
        kind: &str,
        id: &str,
        product_id: Option<&str>,
        path: &std::path::Path,
    ) -> AppResult<()> {
        let path = path.to_str().ok_or("Đường dẫn clip không hợp lệ.")?;
        let connection = self.0.open()?;
        match (kind, product_id) {
            ("product", _) => connection.execute(
                "UPDATE live_product SET clip_path=? WHERE id=?",
                params![path, id],
            )?,
            ("faq", Some(product)) => connection.execute(
                "UPDATE live_faq SET clip_path=? WHERE id=? AND product_id=?",
                params![path, id, product],
            )?,
            _ => return Err("Loại clip livestream không hợp lệ.".into()),
        };
        Ok(())
    }
}
