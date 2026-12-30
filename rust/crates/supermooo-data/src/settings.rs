use crate::Database;
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value};
use supermooo_core::{AppResult, now_ms};

#[derive(Clone)]
pub struct SettingsStore {
    database: Database,
}

impl SettingsStore {
    pub fn new(database: Database) -> Self {
        Self { database }
    }

    pub fn get(&self, section: &str) -> AppResult<Value> {
        let connection = self.database.open_read_only()?;
        let json: Option<String> = connection
            .query_row(
                "SELECT value_json FROM app_setting WHERE key = ?1",
                [section],
                |row| row.get(0),
            )
            .optional()?;
        Ok(match json {
            Some(json) => serde_json::from_str(&json)?,
            None => Value::Object(Map::new()),
        })
    }

    pub fn set(&self, section: &str, value: &Value) -> AppResult<()> {
        Self::write(&self.database.open()?, section, value)
    }

    pub fn set_in_transaction(
        transaction: &rusqlite::Transaction<'_>,
        section: &str,
        value: &Value,
    ) -> AppResult<()> {
        Self::write(transaction, section, value)
    }

    fn write(connection: &rusqlite::Connection, section: &str, value: &Value) -> AppResult<()> {
        connection.execute(
            "INSERT INTO app_setting(key,value_json,updated_at) VALUES (?1,?2,?3) \
             ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,updated_at=excluded.updated_at",
            params![section, serde_json::to_string(value)?, now_ms()],
        )?;
        Ok(())
    }

    pub fn set_field(&self, section: &str, name: &str, value: Value) -> AppResult<()> {
        self.update_object(section, |settings| {
            let key = settings
                .keys()
                .find(|key| key.eq_ignore_ascii_case(name))
                .cloned()
                .unwrap_or_else(|| name.into());
            settings.insert(key, value);
            Ok(())
        })
    }

    pub fn update_object(
        &self,
        section: &str,
        update: impl FnOnce(&mut Map<String, Value>) -> AppResult<()>,
    ) -> AppResult<()> {
        let mut connection = self.database.open()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        Self::update_object_in_transaction(&transaction, section, update)?;
        transaction.commit()?;
        Ok(())
    }

    pub fn update_objects(
        &self,
        sections: &[&str],
        mut update: impl FnMut(&str, &mut Map<String, Value>) -> AppResult<()>,
    ) -> AppResult<()> {
        let mut connection = self.database.open()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for &section in sections {
            Self::update_object_in_transaction(&transaction, section, |settings| {
                update(section, settings)
            })?;
        }
        transaction.commit()?;
        Ok(())
    }
    pub fn update_object_in_transaction(
        transaction: &rusqlite::Transaction<'_>,
        section: &str,
        update: impl FnOnce(&mut Map<String, Value>) -> AppResult<()>,
    ) -> AppResult<()> {
        let json: Option<String> = transaction
            .query_row(
                "SELECT value_json FROM app_setting WHERE key=?1",
                [section],
                |row| row.get(0),
            )
            .optional()?;
        let mut settings = match json {
            Some(json) => serde_json::from_str::<Map<String, Value>>(&json)?,
            None => Map::new(),
        };
        update(&mut settings)?;
        Self::set_in_transaction(transaction, section, &Value::Object(settings))
    }
}

pub fn field<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    value
        .as_object()?
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value)
}
