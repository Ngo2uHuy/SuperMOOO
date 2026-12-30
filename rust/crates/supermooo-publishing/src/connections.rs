use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use supermooo_core::{
    AppResult, now_ms, platform,
    publishing::{ConnectionMode, SocialPlatform},
};
use supermooo_data::{Database, settings::field};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionRow {
    pub id: String,
    pub platform: String,
    pub display_name: String,
    pub home_url: String,
    pub api_status: String,
    pub external_account_id: Option<String>,
    pub mode: String,
    pub status_detail: Option<String>,
    pub token_expires_at: Option<i64>,
    #[serde(default)]
    pub web_session_present: bool,
}

#[derive(Clone)]
pub struct ConnectionStore {
    database: Database,
}
impl ConnectionStore {
    pub fn new(database: Database) -> Self {
        Self { database }
    }
    pub fn list(&self) -> AppResult<Vec<ConnectionRow>> {
        let connection = self.database.open_read_only()?;
        let settings = read_publish_settings(&connection)?;
        let mut statement = connection.prepare(
            "SELECT c.id,c.platform,c.display_name,c.home_url,c.api_status,c.external_account_id,
                    c.status_detail,c.token_expires_at,
                    EXISTS(SELECT 1 FROM secret WHERE scope='web-session:' || c.id AND name='cookies')
             FROM pub_connections c ORDER BY c.display_name",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get::<_, bool>(8)?,
            ))
        })?;
        let mut result = Vec::new();
        for row in rows {
            let (
                id,
                platform,
                display_name,
                home_url,
                api_status,
                external_account_id,
                status_detail,
                token_expires_at,
                web_session_present,
            ) = row?;
            let key = format!("publishing.connection_mode:{id}");
            let saved = field(&settings, "Values").and_then(|values| values.get(&key));
            let saved = saved
                .map(|value| {
                    value
                        .as_str()
                        .ok_or("Phương án kết nối đã lưu không đúng định dạng.")
                })
                .transpose()?;
            let mode = ConnectionMode::from_setting(saved)?.as_str().to_owned();
            result.push(ConnectionRow {
                id,
                platform,
                display_name,
                home_url,
                api_status,
                external_account_id,
                mode,
                status_detail,
                token_expires_at,
                web_session_present,
            });
        }
        Ok(result)
    }
    pub fn create(
        &self,
        platform: SocialPlatform,
        display_name: &str,
        home_url: &str,
        mode: ConnectionMode,
    ) -> AppResult<String> {
        if display_name.trim().is_empty() {
            return Err("Nhập tên tài khoản.".into());
        }
        validate_mode(platform, mode)?;
        if !home_url.trim().is_empty() {
            let url = reqwest::Url::parse(home_url.trim())
                .map_err(|_| "Địa chỉ tài khoản không hợp lệ.")?;
            if !matches!(url.scheme(), "https" | "http")
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err("Địa chỉ tài khoản phải là URL HTTP/HTTPS hợp lệ.".into());
            }
        }
        let id = platform::new_id()?;
        let now = now_ms();
        let mut connection = self.database.open()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        transaction.execute("INSERT INTO pub_connections(id,platform,display_name,home_url,api_status,created_at,updated_at) VALUES (?1,?2,?3,?4,'NotConnected',?5,?5)",params![id,format_platform(platform),display_name.trim(),home_url.trim(),now])?;
        save_mode(&transaction, &id, mode)?;
        transaction.commit()?;
        Ok(id)
    }
    pub fn set_mode(&self, id: &str, mode: ConnectionMode) -> AppResult<()> {
        let mut connection = self.database.open()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let platform: String = transaction.query_row(
            "SELECT platform FROM pub_connections WHERE id=?1",
            [id],
            |row| row.get(0),
        )?;
        let platform = match platform.as_str() {
            "YouTube" => SocialPlatform::YouTube,
            "Facebook" => SocialPlatform::Facebook,
            "Instagram" => SocialPlatform::Instagram,
            "TikTok" => SocialPlatform::TikTok,
            "Other" => SocialPlatform::Other,
            _ => return Err("Nền tảng tài khoản đã lưu không hợp lệ.".into()),
        };
        validate_mode(platform, mode)?;
        save_mode(&transaction, id, mode)?;
        transaction.commit()?;
        Ok(())
    }
}

fn validate_mode(platform: SocialPlatform, mode: ConnectionMode) -> AppResult<()> {
    if mode == ConnectionMode::WebSession && !platform.supports_web_session() {
        return Err("Phiên web chỉ hỗ trợ YouTube, Facebook và TikTok.".into());
    }
    Ok(())
}

pub(crate) fn read_publish_settings(
    connection: &rusqlite::Connection,
) -> AppResult<serde_json::Value> {
    let json: Option<String> = connection
        .query_row(
            "SELECT value_json FROM app_setting WHERE key='publishing'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let settings = match json {
        Some(json) => serde_json::from_str(&json)?,
        None => serde_json::json!({"Values": {}}),
    };
    if !settings.is_object() || field(&settings, "Values").is_some_and(|values| !values.is_object())
    {
        return Err("Cài đặt publishing đã lưu không đúng định dạng.".into());
    }
    Ok(settings)
}

fn save_mode(connection: &rusqlite::Connection, id: &str, mode: ConnectionMode) -> AppResult<()> {
    let mut settings = read_publish_settings(connection)?;
    let object = settings
        .as_object_mut()
        .ok_or("Cài đặt publishing phải là object.")?;
    let values_key = object
        .keys()
        .find(|key| key.eq_ignore_ascii_case("Values"))
        .cloned()
        .unwrap_or_else(|| "Values".into());
    let values = object
        .entry(values_key)
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or("Cài đặt publishing.Values phải là object.")?;
    values.insert(
        format!("publishing.connection_mode:{id}"),
        mode.as_str().into(),
    );
    connection.execute("INSERT INTO app_setting(key,value_json,updated_at) VALUES ('publishing',?1,?2) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,updated_at=excluded.updated_at", params![serde_json::to_string(&settings)?, now_ms()])?;
    let (platform, name): (String, String) = connection.query_row(
        "SELECT platform,display_name FROM pub_connections WHERE id=?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let now = now_ms();
    if mode == ConnectionMode::WebSession {
        connection.execute("INSERT INTO pub_destinations(id,connection_id,platform,remote_id,title,url,uploads_playlist_id,attributes_json,capabilities_json,enabled,synced_at,removed_at,created_at,updated_at) VALUES (?1,?2,?3,'web-session',?4,NULL,NULL,'{}','[]',1,?5,NULL,?5,?5) ON CONFLICT(connection_id,remote_id) DO UPDATE SET platform=excluded.platform,title=excluded.title,removed_at=NULL,updated_at=excluded.updated_at",params![platform::new_id()?,id,platform,supermooo_core::publishing::web_destination_title(&name),now])?;
    } else {
        connection.execute("UPDATE pub_destinations SET removed_at=?2,updated_at=?2 WHERE connection_id=?1 AND remote_id='web-session' AND removed_at IS NULL",params![id,now])?;
    }
    Ok(())
}
fn format_platform(platform: SocialPlatform) -> &'static str {
    match platform {
        SocialPlatform::YouTube => "YouTube",
        SocialPlatform::Facebook => "Facebook",
        SocialPlatform::Instagram => "Instagram",
        SocialPlatform::TikTok => "TikTok",
        SocialPlatform::Other => "Other",
    }
}
