use crate::Database;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use supermooo_core::{AppResult, now_ms};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct VoiceProfile {
    pub id: String,
    pub provider: String,
    pub name: String,
    pub language: Option<String>,
    pub gender: Option<String>,
    pub ref_path: Option<String>,
    pub ref_text: Option<String>,
    pub status: String,
    pub extra_json: Option<String>,
    pub created_at: Option<i64>,
}
#[derive(Clone)]
pub struct VoiceProfileStore {
    database: Database,
}
const COLUMNS: &str =
    "id,provider,name,language,gender,ref_path,ref_text,status,extra_json,created_at";
impl VoiceProfileStore {
    pub fn new(database: Database) -> Self {
        Self { database }
    }
    pub fn list(&self, provider: &str) -> AppResult<Vec<VoiceProfile>> {
        let connection = self.database.open_read_only()?;
        let mut statement = connection.prepare(&format!(
            "SELECT {COLUMNS} FROM voice_profile WHERE provider=?1 ORDER BY created_at"
        ))?;
        Ok(statement
            .query_map([provider], row)?
            .collect::<Result<_, _>>()?)
    }
    pub fn get(&self, id: &str) -> AppResult<Option<VoiceProfile>> {
        Ok(self
            .database
            .open_read_only()?
            .query_row(
                &format!("SELECT {COLUMNS} FROM voice_profile WHERE id=?1"),
                [id],
                row,
            )
            .optional()?)
    }
    pub fn upsert(&self, profile: &VoiceProfile) -> AppResult<()> {
        self.database.open()?.execute("INSERT INTO voice_profile(id,provider,name,language,gender,ref_path,ref_text,status,extra_json,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT(id) DO UPDATE SET provider=excluded.provider,name=excluded.name,language=excluded.language,gender=excluded.gender,ref_path=excluded.ref_path,ref_text=excluded.ref_text,status=excluded.status,extra_json=excluded.extra_json",
            params![profile.id,profile.provider,profile.name,profile.language,profile.gender,profile.ref_path,profile.ref_text,profile.status,profile.extra_json,profile.created_at.unwrap_or_else(now_ms)])?;
        Ok(())
    }
    pub fn delete(&self, id: &str) -> AppResult<bool> {
        Ok(self
            .database
            .open()?
            .execute("DELETE FROM voice_profile WHERE id=?1", [id])?
            > 0)
    }
}
fn row(row: &rusqlite::Row<'_>) -> rusqlite::Result<VoiceProfile> {
    Ok(VoiceProfile {
        id: row.get(0)?,
        provider: row.get(1)?,
        name: row.get(2)?,
        language: row.get(3)?,
        gender: row.get(4)?,
        ref_path: row.get(5)?,
        ref_text: row.get(6)?,
        status: row.get(7)?,
        extra_json: row.get(8)?,
        created_at: Some(row.get(9)?),
    })
}
