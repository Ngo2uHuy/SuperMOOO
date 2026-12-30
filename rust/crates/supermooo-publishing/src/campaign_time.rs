use chrono::{DateTime, Datelike, NaiveDateTime, Timelike, Utc};
use std::{
    ffi::c_void,
    ptr::{NonNull, null},
};
use supermooo_core::AppResult;

#[allow(unsafe_code)]
#[link(name = "icu", kind = "raw-dylib")]
unsafe extern "C" {
    fn ucal_getCanonicalTimeZoneID(
        id: *const u16,
        length: i32,
        output: *mut u16,
        capacity: i32,
        system: *mut i8,
        error: *mut i32,
    ) -> i32;
    fn ucal_getTimeZoneIDForWindowsID(
        id: *const u16,
        length: i32,
        region: *const i8,
        output: *mut u16,
        capacity: i32,
        error: *mut i32,
    ) -> i32;
    fn ucal_open(
        id: *const u16,
        length: i32,
        locale: *const i8,
        kind: i32,
        error: *mut i32,
    ) -> *mut c_void;
    fn ucal_close(calendar: *mut c_void);
    fn ucal_setAttribute(calendar: *mut c_void, attribute: i32, value: i32);
    fn ucal_clear(calendar: *mut c_void);
    fn ucal_setDateTime(
        calendar: *mut c_void,
        year: i32,
        month: i32,
        day: i32,
        hour: i32,
        minute: i32,
        seconds: i32,
        error: *mut i32,
    );
    fn ucal_setMillis(calendar: *mut c_void, milliseconds: f64, error: *mut i32);
    fn ucal_getMillis(calendar: *const c_void, error: *mut i32) -> f64;
    fn ucal_get(calendar: *const c_void, field: i32, error: *mut i32) -> i32;
}

const GREGORIAN: i32 = 1;
const LENIENT: i32 = 0;
const REPEATED_WALL_TIME: i32 = 3;
const FIRST: i32 = 1;
const ZONE_OFFSET: i32 = 15;
const DST_OFFSET: i32 = 16;

pub(super) struct TimeZone(NonNull<c_void>);

#[allow(unsafe_code)]
impl TimeZone {
    pub(super) fn open(name: &str) -> AppResult<Self> {
        let input: Vec<_> = name.trim().encode_utf16().collect();
        if input.is_empty() || input.len() > 127 {
            return Err("Múi giờ lịch đăng không hợp lệ.".into());
        }
        let mut zone = [0u16; 128];
        let mut status = 0;
        let mut system = 0;
        let mut length = unsafe {
            ucal_getCanonicalTimeZoneID(
                input.as_ptr(),
                input.len() as i32,
                zone.as_mut_ptr(),
                zone.len() as i32,
                &mut system,
                &mut status,
            )
        };
        if status > 0 || system == 0 {
            status = 0;
            length = unsafe {
                ucal_getTimeZoneIDForWindowsID(
                    input.as_ptr(),
                    input.len() as i32,
                    null(),
                    zone.as_mut_ptr(),
                    zone.len() as i32,
                    &mut status,
                )
            };
        }
        if status > 0 || length < 1 || length as usize >= zone.len() {
            return Err(format!("Múi giờ lịch đăng không hợp lệ: {name}.").into());
        }
        status = 0;
        let calendar = unsafe {
            ucal_open(
                zone.as_ptr(),
                length,
                c"en_US".as_ptr(),
                GREGORIAN,
                &mut status,
            )
        };
        let value = NonNull::new(calendar)
            .map(Self)
            .ok_or("Không mở được lịch theo múi giờ.")?;
        if status > 0 {
            return Err("Không mở được lịch theo múi giờ.".into());
        }
        // Chọn lần xuất hiện đầu của giờ lặp khi kết thúc DST, như TimeZoneInfo bên WPF.
        unsafe {
            ucal_setAttribute(calendar, LENIENT, 0);
            ucal_setAttribute(calendar, REPEATED_WALL_TIME, FIRST);
        }
        Ok(value)
    }

    pub(super) fn local(&mut self, milliseconds: i64) -> AppResult<NaiveDateTime> {
        let mut status = 0;
        let calendar = self.0.as_ptr();
        let offset = unsafe {
            ucal_setMillis(calendar, milliseconds as f64, &mut status);
            i64::from(ucal_get(calendar, ZONE_OFFSET, &mut status))
                + i64::from(ucal_get(calendar, DST_OFFSET, &mut status))
        };
        if status > 0 {
            return Err("Không đổi được giờ lịch đăng sang giờ địa phương.".into());
        }
        Ok(DateTime::<Utc>::from_timestamp_millis(
            milliseconds
                .checked_add(offset)
                .ok_or("Giờ lịch đăng vượt giới hạn.")?,
        )
        .ok_or("Giờ lịch đăng vượt giới hạn.")?
        .naive_utc())
    }

    pub(super) fn utc(&mut self, local: NaiveDateTime) -> AppResult<Option<i64>> {
        let mut status = 0;
        let calendar = self.0.as_ptr();
        let millis = unsafe {
            ucal_clear(calendar);
            ucal_setDateTime(
                calendar,
                local.year(),
                local.month0() as i32,
                local.day() as i32,
                local.hour() as i32,
                local.minute() as i32,
                local.second() as i32,
                &mut status,
            );
            ucal_getMillis(calendar, &mut status)
        };
        // ICU báo U_ILLEGAL_ARGUMENT_ERROR cho giờ nhảy qua lúc vào DST.
        if status == 1 {
            return Ok(None);
        }
        if status > 0 || !millis.is_finite() {
            return Err("Không đổi được giờ địa phương sang UTC.".into());
        }
        let utc = millis as i64;
        Ok((self.local(utc)? == local).then_some(utc))
    }
}

#[allow(unsafe_code)]
impl Drop for TimeZone {
    fn drop(&mut self) {
        unsafe { ucal_close(self.0.as_ptr()) };
    }
}
