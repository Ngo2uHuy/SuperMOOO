#[cfg(windows)]
#[allow(unsafe_code)]
mod windows {
    use std::ffi::c_void;
    use supermooo_core::AppResult;
    type Hwnd = *mut c_void;
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct Message {
        window: Hwnd,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        point: Point,
        private: u32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn CreateWindowExW(
            ex: u32,
            class: *const u16,
            title: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Hwnd,
            menu: Hwnd,
            instance: Hwnd,
            param: Hwnd,
        ) -> Hwnd;
        fn DestroyWindow(window: Hwnd) -> i32;
        fn IsWindow(window: Hwnd) -> i32;
        fn ShowWindow(window: Hwnd, command: i32) -> i32;
        fn EnableWindow(window: Hwnd, enabled: i32) -> i32;
        fn SetWindowPos(
            window: Hwnd,
            after: Hwnd,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            flags: u32,
        ) -> i32;
        fn SetWindowRgn(window: Hwnd, region: Hwnd, redraw: i32) -> i32;
        fn PostMessageW(window: Hwnd, message: u32, wparam: usize, lparam: isize) -> i32;
        fn GetWindowThreadProcessId(window: Hwnd, pid: *mut u32) -> u32;
        fn GetWindowTextW(window: Hwnd, text: *mut u16, max: i32) -> i32;
        fn EnumWindows(
            callback: Option<unsafe extern "system" fn(Hwnd, isize) -> i32>,
            data: isize,
        ) -> i32;
        fn PeekMessageW(
            message: *mut Message,
            window: Hwnd,
            min: u32,
            max: u32,
            remove: u32,
        ) -> i32;
        fn TranslateMessage(message: *const Message) -> i32;
        fn DispatchMessageW(message: *const Message) -> isize;
    }
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateRectRgn(left: i32, top: i32, right: i32, bottom: i32) -> Hwnd;
        fn DeleteObject(object: Hwnd) -> i32;
    }
    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }
    pub struct Surface {
        window: usize,
        rect: Option<[i32; 4]>,
        clip: Option<[i32; 4]>,
        visible: bool,
    }
    impl Surface {
        pub fn for_app() -> AppResult<Self> {
            struct Search {
                title: Vec<u16>,
                found: usize,
            }
            unsafe extern "system" fn find(window: Hwnd, param: isize) -> i32 {
                let mut pid = 0;
                unsafe {
                    GetWindowThreadProcessId(window, &mut pid);
                }
                if pid != std::process::id() {
                    return 1;
                }
                let search = unsafe { &mut *(param as *mut Search) };
                let mut title = [0u16; 256];
                let n = unsafe { GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32) };
                if n > 0 && title[..n as usize] == search.title[..] {
                    search.found = window as usize;
                    return 0;
                }
                1
            }
            let mut search = Search {
                title: crate::APP_TITLE.encode_utf16().collect(),
                found: 0,
            };
            unsafe {
                EnumWindows(Some(find), &mut search as *mut Search as isize);
            }
            if search.found == 0 {
                return Err("Không tìm thấy cửa sổ để xem trước.".into());
            }
            Self::new(search.found)
        }
        pub fn new(parent: usize) -> AppResult<Self> {
            if parent == 0 || unsafe { IsWindow(parent as Hwnd) } == 0 {
                return Err("Cửa sổ xem trước không còn tồn tại.".into());
            }
            let class = wide("STATIC");
            let title = wide("");
            let window = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    title.as_ptr(),
                    0x40000000 | 0x04000000 | 0x02000000 | 4,
                    0,
                    0,
                    640,
                    360,
                    parent as Hwnd,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if window.is_null() {
                return Err(format!(
                    "Không tạo được khung phát video: {}",
                    std::io::Error::last_os_error()
                )
                .into());
            }
            // Input đi tới egui ở cửa sổ cha; LibVLC chỉ dùng cửa sổ con để vẽ.
            unsafe {
                EnableWindow(window, 0);
            }
            Ok(Self {
                window: window as usize,
                rect: None,
                clip: None,
                visible: false,
            })
        }
        pub fn handle(&self) -> usize {
            self.window
        }
        pub fn hide(&mut self) {
            if self.visible {
                unsafe {
                    ShowWindow(self.window as Hwnd, 0);
                };
                self.visible = false;
            }
        }
        pub fn place(&mut self, rect: [i32; 4], clip: [i32; 4], show: bool) -> AppResult<()> {
            if !show || rect[2] < 2 || rect[3] < 2 {
                self.hide();
                return Ok(());
            }
            if unsafe { IsWindow(self.window as Hwnd) } == 0 {
                return Err("Khung phát video đã đóng.".into());
            }
            let visible = [
                (clip[0] - rect[0]).clamp(0, rect[2]),
                (clip[1] - rect[1]).clamp(0, rect[3]),
                (clip[2] - rect[0]).clamp(0, rect[2]),
                (clip[3] - rect[1]).clamp(0, rect[3]),
            ];
            if visible[2] <= visible[0] || visible[3] <= visible[1] {
                self.hide();
                return Ok(());
            }
            if self.rect != Some(rect) {
                if unsafe {
                    SetWindowPos(
                        self.window as Hwnd,
                        std::ptr::null_mut(),
                        rect[0],
                        rect[1],
                        rect[2],
                        rect[3],
                        0x4 | 0x10 | 0x100,
                    )
                } == 0
                {
                    return Err(std::io::Error::last_os_error().into());
                }
                self.rect = Some(rect);
            }
            if self.clip != Some(visible) {
                let region =
                    unsafe { CreateRectRgn(visible[0], visible[1], visible[2], visible[3]) };
                if region.is_null() {
                    return Err(std::io::Error::last_os_error().into());
                }
                if unsafe { SetWindowRgn(self.window as Hwnd, region, 1) } == 0 {
                    unsafe {
                        DeleteObject(region);
                    };
                    return Err(std::io::Error::last_os_error().into());
                }
                self.clip = Some(visible);
            }
            if !self.visible {
                unsafe {
                    ShowWindow(self.window as Hwnd, 4);
                };
                self.visible = true;
            }
            Ok(())
        }
    }
    impl Drop for Surface {
        fn drop(&mut self) {
            self.hide();
            let mut pid = 0;
            unsafe {
                GetWindowThreadProcessId(self.window as Hwnd, &mut pid);
                if pid == std::process::id() {
                    PostMessageW(self.window as Hwnd, 0x10, 0, 0);
                }
            }
        }
    }
    pub struct HiddenWindow {
        window: usize,
    }
    impl HiddenWindow {
        pub fn new() -> AppResult<Self> {
            let class = wide("STATIC");
            let title = wide("SuperMOOO preview");
            let window = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    title.as_ptr(),
                    0x80000000 | 0x02000000,
                    0,
                    0,
                    1280,
                    720,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if window.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(Self {
                window: window as usize,
            })
        }
        pub fn handle(&self) -> usize {
            self.window
        }
    }
    impl Drop for HiddenWindow {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.window as Hwnd);
            }
        }
    }
    pub fn pump_messages() {
        let mut message = unsafe { std::mem::zeroed::<Message>() };
        while unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, 1) } != 0 {
            if message.message != 0x12 {
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }
}
#[cfg(windows)]
pub use windows::{HiddenWindow, Surface, pump_messages};
