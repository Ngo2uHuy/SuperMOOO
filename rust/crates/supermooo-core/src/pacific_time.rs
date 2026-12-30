use crate::AppResult;

#[cfg(windows)]
#[allow(unsafe_code)]
mod native {
    use super::*;
    use std::sync::OnceLock;
    use windows_sys::Win32::{
        Foundation::{ERROR_NO_MORE_ITEMS, FILETIME, SYSTEMTIME},
        System::Time::{
            DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation, FileTimeToSystemTime,
            SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx,
            TzSpecificLocalTimeToSystemTimeEx,
        },
    };

    const UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
    const DAY_TICKS: u64 = 864_000_000_000;

    fn zone() -> AppResult<DYNAMIC_TIME_ZONE_INFORMATION> {
        static ZONE: OnceLock<DYNAMIC_TIME_ZONE_INFORMATION> = OnceLock::new();
        if let Some(zone) = ZONE.get() {
            return Ok(*zone);
        }
        for index in 0..4096 {
            let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
            let result = unsafe { EnumDynamicTimeZoneInformation(index, &mut zone) };
            if result == ERROR_NO_MORE_ITEMS {
                break;
            }
            if result != 0 {
                return Err(std::io::Error::from_raw_os_error(result as i32).into());
            }
            let end = zone
                .TimeZoneKeyName
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(zone.TimeZoneKeyName.len());
            if String::from_utf16_lossy(&zone.TimeZoneKeyName[..end]) == "Pacific Standard Time" {
                let _ = ZONE.set(zone);
                return Ok(zone);
            }
        }
        Err("Windows chưa có múi giờ Pacific Standard Time; chưa tính quota YouTube.".into())
    }

    fn ticks(time: &SYSTEMTIME) -> AppResult<u64> {
        let mut file = FILETIME::default();
        if unsafe { SystemTimeToFileTime(time, &mut file) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok((u64::from(file.dwHighDateTime) << 32) | u64::from(file.dwLowDateTime))
    }
    fn from_ticks(ticks: u64) -> AppResult<SYSTEMTIME> {
        let file = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut time = SYSTEMTIME::default();
        if unsafe { FileTimeToSystemTime(&file, &mut time) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(time)
    }

    pub fn day_window_utc(now_ms: i64) -> AppResult<(i64, i64)> {
        let zone = zone()?;
        let now_ticks = i128::from(now_ms) * 10_000 + i128::from(UNIX_EPOCH_TICKS);
        let now = from_ticks(u64::try_from(now_ticks)?)?;
        let mut local = SYSTEMTIME::default();
        if unsafe { SystemTimeToTzSpecificLocalTimeEx(&zone, &now, &mut local) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        local.wHour = 0;
        local.wMinute = 0;
        local.wSecond = 0;
        local.wMilliseconds = 0;
        // Cộng một ngày trên lịch địa phương trước khi đổi UTC: ngày chuyển DST dài 23/25 giờ.
        let next = from_ticks(
            ticks(&local)?
                .checked_add(DAY_TICKS)
                .ok_or("Ngày quota vượt giới hạn.")?,
        )?;
        let to_utc = |local: &SYSTEMTIME| -> AppResult<i64> {
            let mut utc = SYSTEMTIME::default();
            if unsafe { TzSpecificLocalTimeToSystemTimeEx(&zone, local, &mut utc) } == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(i64::try_from(
                (i128::from(ticks(&utc)?) - i128::from(UNIX_EPOCH_TICKS)) / 10_000,
            )?)
        };
        Ok((to_utc(&local)?, to_utc(&next)?))
    }
}

#[cfg(windows)]
pub use native::day_window_utc;

#[cfg(not(windows))]
pub fn day_window_utc(_now_ms: i64) -> AppResult<(i64, i64)> {
    Err("SuperMOOO hiện yêu cầu Windows để tính múi giờ Pacific.".into())
}
