use crate::Database;
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value};
use supermooo_core::{AppResult, now_ms, platform};

#[derive(Clone, Debug)]
pub struct ProjectRecord {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub folder: String,
    pub state: Map<String, Value>,
    pub updated_at: i64,
}
#[derive(Clone)]
pub struct ProjectStore {
    database: Database,
}
impl ProjectStore {
    pub fn new(database: Database) -> Self {
        Self { database }
    }
    pub fn by_folder(&self, folder: &str) -> AppResult<Option<ProjectRecord>> {
        let connection = self.database.open_read_only()?;
        read_by_folder(&connection, folder)
    }
    pub fn list(&self, kind: &str) -> AppResult<Vec<ProjectRecord>> {
        let connection = self.database.open_read_only()?;
        let mut statement=connection.prepare("SELECT id,kind,name,folder,state_json,updated_at FROM project WHERE kind=?1 ORDER BY updated_at DESC")?;
        let rows = statement.query_map([kind], row_tuple)?;
        rows.map(|row| decode(row?)).collect()
    }
    pub fn update(
        &self,
        kind: &str,
        name: &str,
        folder: &str,
        change: impl FnOnce(&mut Map<String, Value>) -> AppResult<()>,
    ) -> AppResult<()> {
        self.update_inner(kind, name, folder, change, false)
            .map(|_| ())
    }
    pub fn update_matching_kind(
        &self,
        kind: &str,
        name: &str,
        folder: &str,
        change: impl FnOnce(&mut Map<String, Value>) -> AppResult<()>,
    ) -> AppResult<bool> {
        self.update_inner(kind, name, folder, change, true)
    }
    fn update_inner(
        &self,
        kind: &str,
        name: &str,
        folder: &str,
        change: impl FnOnce(&mut Map<String, Value>) -> AppResult<()>,
        matching_kind: bool,
    ) -> AppResult<bool> {
        let mut connection = self.database.open()?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let existing = read_by_folder(&tx, folder)?;
        if matching_kind && existing.as_ref().is_some_and(|p| p.kind != kind) {
            return Ok(false);
        }
        let id = match &existing {
            Some(existing) => existing.id.clone(),
            None => platform::new_id()?,
        };
        let mut state = existing.map_or_else(Map::new, |existing| existing.state);
        change(&mut state)?;
        tx.execute("INSERT INTO project(id,kind,name,folder,state_json,updated_at) VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(folder) DO UPDATE SET kind=excluded.kind,name=excluded.name,state_json=excluded.state_json,updated_at=excluded.updated_at",params![id,kind,name,folder,serde_json::to_string(&state)?,now_ms()])?;
        tx.commit()?;
        Ok(true)
    }
}
type Row = (String, String, String, String, Option<String>, i64);
fn row_tuple(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}
fn decode(row: Row) -> AppResult<ProjectRecord> {
    let (id, kind, name, folder, json, updated_at) = row;
    Ok(ProjectRecord {
        id,
        kind,
        name,
        folder,
        state: match json {
            Some(json) => serde_json::from_str::<Value>(&json)?
                .as_object()
                .cloned()
                .unwrap_or_default(),
            None => Map::new(),
        },
        updated_at,
    })
}
fn read_by_folder(
    connection: &rusqlite::Connection,
    folder: &str,
) -> AppResult<Option<ProjectRecord>> {
    connection
        .query_row(
            "SELECT id,kind,name,folder,state_json,updated_at FROM project WHERE folder=?1",
            [folder],
            row_tuple,
        )
        .optional()?
        .map(decode)
        .transpose()
}
