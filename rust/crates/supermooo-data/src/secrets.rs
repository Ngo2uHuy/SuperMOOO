use crate::Database;
use rusqlite::{OptionalExtension, params};
use supermooo_core::{AppResult, now_ms};

pub struct Secret(Vec<u8>);
#[derive(Clone, serde::Serialize)]
pub struct SecretInfo {
    pub scope: String,
    pub name: String,
    pub hint: String,
    pub status: String,
    pub updated_at: i64,
}

impl Secret {
    pub fn as_str(&self) -> AppResult<&str> {
        Ok(std::str::from_utf8(&self.0)?)
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret([ẩn])")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        erase(&mut self.0);
    }
}

#[allow(unsafe_code)]
fn erase(bytes: &mut [u8]) {
    for byte in bytes {
        // Ghi volatile để trình tối ưu không bỏ việc xoá vùng nhớ chứa secret.
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

#[derive(Clone)]
pub struct SecretStore {
    database: Database,
}

impl SecretStore {
    pub fn list(&self, scope: &str) -> AppResult<Vec<SecretInfo>> {
        let connection = self.database.open_read_only()?;
        let mut statement = connection.prepare(
            "SELECT scope,name,COALESCE(hint,''),status,updated_at FROM secret WHERE scope=?1 ORDER BY name",
        )?;
        let rows = statement.query_map([scope], |row| {
            Ok(SecretInfo {
                scope: row.get(0)?,
                name: row.get(1)?,
                hint: row.get(2)?,
                status: row.get(3)?,
                updated_at: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
    pub fn delete(&self, scope: &str, name: &str) -> AppResult<()> {
        self.database.open()?.execute(
            "DELETE FROM secret WHERE scope=?1 AND name=?2",
            params![scope, name],
        )?;
        Ok(())
    }
    pub fn add_api_key(&self, provider: &str, value: &str, status: &str) -> AppResult<String> {
        if !supermooo_core::api_keys::PROVIDERS.contains(&provider) {
            return Err("Provider API key không được hỗ trợ.".into());
        }
        let mut connection = self.database.open()?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let prefix = format!("{provider}#");
        let names = {
            let mut statement = tx.prepare("SELECT name FROM secret WHERE scope='ai'")?;
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        let next = names
            .iter()
            .filter_map(|name| name.strip_prefix(&prefix))
            .filter_map(|number| number.parse::<i32>().ok())
            .max()
            .unwrap_or(-1)
            .checked_add(1)
            .ok_or("Đã đạt giới hạn số key.")?;
        let name = format!("{provider}#{next}");
        Self::set_in_transaction(&tx, "ai", &name, value, status)?;
        tx.commit()?;
        Ok(name)
    }
    pub fn set_status_if_unchanged(
        &self,
        scope: &str,
        name: &str,
        expected: &Secret,
        status: &str,
    ) -> AppResult<bool> {
        let mut connection = self.database.open()?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let cipher: Option<Vec<u8>> = tx
            .query_row(
                "SELECT cipher FROM secret WHERE scope=?1 AND name=?2",
                params![scope, name],
                |row| row.get(0),
            )
            .optional()?;
        let Some(cipher) = cipher else {
            return Ok(false);
        };
        let current = Secret(dpapi::transform(&cipher, false)?);
        if current.0 != expected.0 {
            return Ok(false);
        }
        tx.execute(
            "UPDATE secret SET status=?3,updated_at=?4 WHERE scope=?1 AND name=?2",
            params![scope, name, status, now_ms()],
        )?;
        tx.commit()?;
        Ok(true)
    }
    pub fn new(database: Database) -> Self {
        Self { database }
    }

    pub fn get(&self, scope: &str, name: &str) -> AppResult<Option<Secret>> {
        let cipher: Option<Vec<u8>> = self
            .database
            .open_read_only()?
            .query_row(
                "SELECT cipher FROM secret WHERE scope=?1 AND name=?2",
                params![scope, name],
                |row| row.get(0),
            )
            .optional()?;
        cipher
            .map(|cipher| dpapi::transform(&cipher, false).map(Secret))
            .transpose()
    }

    pub fn set(&self, scope: &str, name: &str, value: &str, status: &str) -> AppResult<()> {
        Self::write(&self.database.open()?, scope, name, value, status)
    }

    pub fn set_in_transaction(
        transaction: &rusqlite::Transaction<'_>,
        scope: &str,
        name: &str,
        value: &str,
        status: &str,
    ) -> AppResult<()> {
        Self::write(transaction, scope, name, value, status)
    }

    fn write(
        connection: &rusqlite::Connection,
        scope: &str,
        name: &str,
        value: &str,
        status: &str,
    ) -> AppResult<()> {
        let cipher = dpapi::transform(value.as_bytes(), true)?;
        let count = value.encode_utf16().count();
        let hint = if count > 4 {
            let suffix: Vec<_> = value.encode_utf16().skip(count - 4).collect();
            format!("••••{}", String::from_utf16_lossy(&suffix))
        } else {
            "••••".into()
        };
        connection.execute(
            "INSERT INTO secret(scope,name,cipher,hint,status,updated_at) VALUES (?1,?2,?3,?4,?5,?6) \
             ON CONFLICT(scope,name) DO UPDATE SET cipher=excluded.cipher,hint=excluded.hint,\
             status=excluded.status,updated_at=excluded.updated_at",
            params![scope, name, cipher, hint, status, now_ms()],
        )?;
        Ok(())
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod dpapi {
    use super::*;
    use std::ptr;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };

    pub fn transform(bytes: &[u8], protect: bool) -> AppResult<Vec<u8>> {
        // Entropy là định dạng lưu trữ của bản C#; đổi chuỗi này làm mất khả năng đọc key cũ.
        let entropy = b"AIVideoStudio.secret.v1";
        let input = CRYPT_INTEGER_BLOB {
            cbData: bytes.len().try_into()?,
            pbData: bytes.as_ptr().cast_mut(),
        };
        let entropy_blob = CRYPT_INTEGER_BLOB {
            cbData: entropy.len() as u32,
            pbData: entropy.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        // DPAPI chỉ đọc input; output do Win32 cấp phát và được xoá/giải phóng trong cùng phạm vi.
        unsafe {
            let ok = if protect {
                CryptProtectData(
                    &input,
                    ptr::null(),
                    &entropy_blob,
                    ptr::null(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    ptr::null_mut(),
                    &entropy_blob,
                    ptr::null(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            };
            if ok == 0 {
                let error = std::io::Error::last_os_error();
                return Err(format!(
                    "Không {} được secret bằng DPAPI của tài khoản Windows hiện tại: {error}",
                    if protect { "mã hoá" } else { "giải mã" }
                )
                .into());
            }
            let result = if output.cbData == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec()
            };
            if !protect && output.cbData > 0 {
                erase(std::slice::from_raw_parts_mut(
                    output.pbData,
                    output.cbData as usize,
                ));
            }
            LocalFree(output.pbData.cast());
            Ok(result)
        }
    }
}

#[cfg(not(windows))]
mod dpapi {
    use super::*;
    pub fn transform(_: &[u8], _: bool) -> AppResult<Vec<u8>> {
        Err("DPAPI yêu cầu Windows và đúng tài khoản đã lưu secret.".into())
    }
}
