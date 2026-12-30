use std::{collections::HashSet, mem::size_of, ptr};
use supermooo_core::AppResult;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
        SW_RESTORE, SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow, SetWindowPos, ShowWindow,
        ShowWindowAsync,
    },
};

pub struct BrowserWindow {
    hwnd: HWND,
    pid: u32,
}

impl BrowserWindow {
    pub fn process_id(&self) -> u32 {
        self.pid
    }

    pub fn focus(&self) -> AppResult<()> {
        if !self.is_current() {
            return Err("Cửa sổ trình duyệt đã đóng.".into());
        }
        unsafe {
            ShowWindowAsync(self.hwnd, SW_RESTORE);
            if SetForegroundWindow(self.hwnd) == 0 {
                return Err(
                    "Windows chưa cho phép chuyển cửa sổ. Hãy chọn cửa sổ trên thanh tác vụ."
                        .into(),
                );
            }
        }
        Ok(())
    }

    fn is_current(&self) -> bool {
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(self.hwnd, &mut owner) };
        owner == self.pid
    }
}

pub fn collect(process_ids: &HashSet<u32>) -> Vec<BrowserWindow> {
    struct Search<'a> {
        process_ids: &'a HashSet<u32>,
        windows: Vec<BrowserWindow>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> i32 {
        let search = unsafe { &mut *(param as *mut Search<'_>) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if !search.process_ids.contains(&pid) || unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }
        let mut class = [0u16; 32];
        let count = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
        if count > 0
            && class[..count as usize]
                .iter()
                .copied()
                .eq("Chrome_WidgetWin_1".encode_utf16())
        {
            search.windows.push(BrowserWindow { hwnd, pid });
        }
        1
    }
    let mut search = Search {
        process_ids,
        windows: Vec::new(),
    };
    if !process_ids.is_empty() {
        unsafe { EnumWindows(Some(visit), (&mut search as *mut Search<'_>) as LPARAM) };
    }
    search.windows
}

pub fn arrange(windows: &[BrowserWindow], mut columns: usize) -> AppResult<String> {
    if windows.is_empty() {
        return Err("Chưa có cửa sổ đang mở trong các tài khoản đã chọn.".into());
    }
    let monitor = unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return Err("Không lấy được vùng làm việc của màn hình.".into());
    }
    let work = info.rcWork;
    let width = work.right - work.left;
    let height = work.bottom - work.top;
    if width <= 0 || height <= 0 {
        return Err("Vùng làm việc của màn hình không hợp lệ.".into());
    }
    let max_columns = (width / 320).max(1) as usize;
    let max_rows = (height / 240).max(1) as usize;
    if columns == 0 {
        columns = ((windows.len() as f64 * f64::from(width) / f64::from(height))
            .sqrt()
            .ceil() as usize)
            .max(windows.len().div_ceil(max_rows))
            .clamp(1, max_columns);
    }
    let rows = windows.len().div_ceil(columns);
    if columns > max_columns || rows > max_rows {
        return Err("Không đủ chỗ cho lưới này. Hãy chọn ít tài khoản hơn hoặc đổi số cột.".into());
    }
    let mut moved = 0;
    for (index, window) in windows.iter().enumerate() {
        if !window.is_current() {
            continue;
        }
        let column = (index % columns) as i32;
        let row = (index / columns) as i32;
        let columns = columns as i32;
        let rows = rows as i32;
        let x = column * width / columns;
        let y = row * height / rows;
        unsafe {
            ShowWindow(window.hwnd, SW_RESTORE);
            if SetWindowPos(
                window.hwnd,
                ptr::null_mut(),
                work.left + x,
                work.top + y,
                (column + 1) * width / columns - x,
                (row + 1) * height / rows - y,
                SWP_NOACTIVATE | SWP_NOZORDER,
            ) != 0
            {
                moved += 1;
            }
        }
    }
    let message = format!(
        "Đã xếp {moved}/{} cửa sổ theo lưới {columns} cột.",
        windows.len()
    );
    if moved != windows.len() {
        return Err(message.into());
    }
    Ok(message)
}
