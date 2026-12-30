use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};
use supermooo_core::{AppResult, paths::AppPaths};

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerState {
    pub source: Option<PathBuf>,
    pub playing: bool,
    pub paused: bool,
    pub ended: bool,
    pub seekable: bool,
    pub time_seconds: f64,
    pub duration_seconds: f64,
    pub width: u32,
    pub height: u32,
    pub volume: i32,
    pub audio_volume: Option<i32>,
    pub error: Option<String>,
    pub snapshot: Option<PathBuf>,
    pub version: String,
}
#[derive(Clone)]
struct Open {
    path: PathBuf,
    surface: usize,
    play: bool,
    at: f64,
    image: bool,
}
enum Command {
    Open(Open),
    Pause(bool),
    Seek(f64),
    Volume(i32),
    Snapshot(PathBuf),
    Stop,
    Shutdown,
}
pub struct Player {
    sender: mpsc::Sender<Command>,
    state: Arc<Mutex<PlayerState>>,
    closed: Arc<AtomicBool>,
    closing: bool,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Player {
    pub fn new(paths: AppPaths) -> AppResult<Self> {
        let (sender, receiver) = mpsc::channel();
        let state = Arc::new(Mutex::new(PlayerState {
            volume: 80,
            ..Default::default()
        }));
        let closed = Arc::new(AtomicBool::new(false));
        let (sink, done) = (state.clone(), closed.clone());
        let worker = std::thread::Builder::new()
            .name("supermooo-preview".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run(paths, receiver, &sink)
                }));
                if result.is_err() {
                    sink.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .error = Some("Trình phát xem trước đã dừng đột ngột.".into());
                }
                done.store(true, Ordering::Release);
            })?;
        Ok(Self {
            sender,
            state,
            closed,
            closing: false,
            worker: Some(worker),
        })
    }
    fn send(&self, command: Command) -> AppResult<()> {
        if self.closing || self.is_closed() {
            return Err("Trình phát đã đóng.".into());
        }
        self.sender
            .send(command)
            .map_err(|_| "Không gửi được lệnh tới trình phát.".into())
    }
    pub fn open(&self, path: &Path, surface: usize, play: bool, at: f64) -> AppResult<()> {
        if !path.is_file() || !at.is_finite() || at < 0.0 || surface == 0 {
            return Err("Nguồn hoặc vị trí phát không hợp lệ.".into());
        }
        let image = path.extension().is_some_and(|s| {
            ["png", "jpg", "jpeg", "bmp", "webp"]
                .iter()
                .any(|e| s.eq_ignore_ascii_case(e))
        });
        self.send(Command::Open(Open {
            path: std::path::absolute(path)?,
            surface,
            play,
            at,
            image,
        }))
    }
    pub fn pause(&self, paused: bool) -> AppResult<()> {
        self.send(Command::Pause(paused))
    }
    pub fn seek(&self, seconds: f64) -> AppResult<()> {
        if !seconds.is_finite() || seconds < 0.0 {
            return Err("Vị trí phát không hợp lệ.".into());
        }
        self.send(Command::Seek(seconds))
    }
    pub fn volume(&self, volume: i32) -> AppResult<()> {
        if !(0..=100).contains(&volume) {
            return Err("Âm lượng phải từ 0 đến 100.".into());
        }
        self.send(Command::Volume(volume))
    }
    pub fn snapshot(&self, path: &Path) -> AppResult<()> {
        if path.exists() {
            return Err("Ảnh chụp đã tồn tại; chọn tên mới.".into());
        }
        self.send(Command::Snapshot(std::path::absolute(path)?))
    }
    pub fn stop(&self) -> AppResult<()> {
        self.send(Command::Stop)
    }
    pub fn state(&self) -> PlayerState {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
    pub fn shutdown(&mut self) {
        if !self.closing {
            self.closing = true;
            let _ = self.sender.send(Command::Shutdown);
        }
    }
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        self.shutdown();
        if self.is_closed()
            && let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("Luồng phát xem trước kết thúc với lỗi.");
        }
    }
}
fn run(paths: AppPaths, receiver: mpsc::Receiver<Command>, state: &Mutex<PlayerState>) {
    let mut engine = None;
    let mut pending_snapshot: Option<PathBuf> = None;
    loop {
        let command = match receiver.recv_timeout(Duration::from_millis(30)) {
            Ok(c) => Some(c),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if let Some(command) = command {
            if matches!(command, Command::Shutdown) {
                break;
            }
            let result = (|| -> AppResult<()> {
                if let Command::Open(ref open) = command {
                    if engine.is_none() {
                        engine = Some(native::Engine::new(&paths)?);
                    }
                    engine.as_mut().unwrap().open(open.clone())?;
                    pending_snapshot = None;
                    let mut s = state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    s.error = None;
                    s.snapshot = None;
                } else if let Some(engine) = &mut engine {
                    match command {
                        Command::Pause(paused) => engine.pause(paused)?,
                        Command::Seek(seconds) => engine.seek(seconds)?,
                        Command::Volume(volume) => engine.volume(volume),
                        Command::Stop => engine.stop(),
                        Command::Snapshot(path) => {
                            engine.snapshot(&path)?;
                            pending_snapshot = Some(path);
                        }
                        _ => {}
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .error = Some(error.to_string());
            }
        }
        if let Some(engine) = &mut engine {
            let next = engine.poll();
            let mut s = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let error = s.error.take();
            let snapshot = s.snapshot.take();
            *s = next;
            s.error = s.error.take().or(error);
            s.snapshot = snapshot;
            if pending_snapshot
                .as_ref()
                .is_some_and(|p| std::fs::metadata(p).is_ok_and(|m| m.len() > 0))
            {
                s.snapshot = pending_snapshot.take();
            }
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod native {
    use super::*;
    use std::ffi::{CStr, CString, c_char, c_void};
    type Ptr = *mut c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(path: *const u16, file: Ptr, flags: u32) -> Ptr;
        fn GetProcAddress(module: Ptr, name: *const c_char) -> Ptr;
        fn FreeLibrary(module: Ptr) -> i32;
    }
    struct Library(Ptr);
    impl Library {
        fn load(path: &Path) -> AppResult<Self> {
            use std::os::windows::ffi::OsStrExt;
            let path = path
                .as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>();
            if path[..path.len() - 1].contains(&0) {
                return Err("Đường dẫn runtime không hợp lệ.".into());
            }
            let module =
                unsafe { LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), 0x100 | 0x1000) };
            if module.is_null() {
                return Err(format!(
                    "Không nạp được bộ phát video: {}",
                    std::io::Error::last_os_error()
                )
                .into());
            }
            Ok(Self(module))
        }
        unsafe fn symbol<T: Copy>(&self, name: &CStr) -> AppResult<T> {
            let pointer = unsafe { GetProcAddress(self.0, name.as_ptr()) };
            if pointer.is_null() || std::mem::size_of::<T>() != std::mem::size_of::<Ptr>() {
                return Err(format!("Runtime media thiếu hàm {}.", name.to_string_lossy()).into());
            }
            Ok(unsafe { std::mem::transmute_copy(&pointer) })
        }
    }
    impl Drop for Library {
        fn drop(&mut self) {
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }
    struct Api {
        _library: Library,
        new: unsafe extern "C" fn(i32, *const *const c_char) -> Ptr,
        release: unsafe extern "C" fn(Ptr),
        media: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr,
        media_release: unsafe extern "C" fn(Ptr),
        option: unsafe extern "C" fn(Ptr, *const c_char),
        player: unsafe extern "C" fn(Ptr) -> Ptr,
        player_release: unsafe extern "C" fn(Ptr),
        set_media: unsafe extern "C" fn(Ptr, Ptr),
        hwnd: unsafe extern "C" fn(Ptr, Ptr),
        play: unsafe extern "C" fn(Ptr) -> i32,
        pause: unsafe extern "C" fn(Ptr, i32),
        stop: unsafe extern "C" fn(Ptr),
        state: unsafe extern "C" fn(Ptr) -> i32,
        seekable: unsafe extern "C" fn(Ptr) -> i32,
        time: unsafe extern "C" fn(Ptr) -> i64,
        length: unsafe extern "C" fn(Ptr) -> i64,
        set_time: unsafe extern "C" fn(Ptr, i64),
        volume: unsafe extern "C" fn(Ptr, i32) -> i32,
        get_volume: unsafe extern "C" fn(Ptr) -> i32,
        size: unsafe extern "C" fn(Ptr, u32, *mut u32, *mut u32) -> i32,
        snapshot: unsafe extern "C" fn(Ptr, u32, *const c_char, u32, u32) -> i32,
        keys: unsafe extern "C" fn(Ptr, u32),
        mouse: unsafe extern "C" fn(Ptr, u32),
        version: unsafe extern "C" fn() -> *const c_char,
        error: unsafe extern "C" fn() -> *const c_char,
    }
    impl Api {
        fn load(path: &Path) -> AppResult<Self> {
            let l = Library::load(path)?;
            Ok(unsafe {
                Self {
                    new: l.symbol(c"libvlc_new")?,
                    release: l.symbol(c"libvlc_release")?,
                    media: l.symbol(c"libvlc_media_new_path")?,
                    media_release: l.symbol(c"libvlc_media_release")?,
                    option: l.symbol(c"libvlc_media_add_option")?,
                    player: l.symbol(c"libvlc_media_player_new")?,
                    player_release: l.symbol(c"libvlc_media_player_release")?,
                    set_media: l.symbol(c"libvlc_media_player_set_media")?,
                    hwnd: l.symbol(c"libvlc_media_player_set_hwnd")?,
                    play: l.symbol(c"libvlc_media_player_play")?,
                    pause: l.symbol(c"libvlc_media_player_set_pause")?,
                    stop: l.symbol(c"libvlc_media_player_stop")?,
                    state: l.symbol(c"libvlc_media_player_get_state")?,
                    seekable: l.symbol(c"libvlc_media_player_is_seekable")?,
                    time: l.symbol(c"libvlc_media_player_get_time")?,
                    length: l.symbol(c"libvlc_media_player_get_length")?,
                    set_time: l.symbol(c"libvlc_media_player_set_time")?,
                    volume: l.symbol(c"libvlc_audio_set_volume")?,
                    get_volume: l.symbol(c"libvlc_audio_get_volume")?,
                    size: l.symbol(c"libvlc_video_get_size")?,
                    snapshot: l.symbol(c"libvlc_video_take_snapshot")?,
                    keys: l.symbol(c"libvlc_video_set_key_input")?,
                    mouse: l.symbol(c"libvlc_video_set_mouse_input")?,
                    version: l.symbol(c"libvlc_get_version")?,
                    error: l.symbol(c"libvlc_errmsg")?,
                    _library: l,
                }
            })
        }
        fn error(&self, fallback: &str) -> String {
            let p = unsafe { (self.error)() };
            if p.is_null() {
                fallback.into()
            } else {
                unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
            }
        }
    }
    fn runtime(paths: &AppPaths) -> AppResult<PathBuf> {
        let arch = if cfg!(target_arch = "aarch64") {
            "win-arm64"
        } else if cfg!(target_arch = "x86") {
            "win-x86"
        } else {
            "win-x64"
        };
        let mut roots = paths
            .tool_roots()
            .into_iter()
            .flat_map(|p| [p.join("libvlc").join(arch), p.join("libvlc")])
            .collect::<Vec<_>>();
        roots.push(paths.app_root.join("libvlc").join(arch));
        let dev = paths.app_root.join("src/SuperMOOO.App/bin");
        for configuration in ["Debug", "Release"] {
            if let Ok(frameworks) = std::fs::read_dir(dev.join(configuration)) {
                let mut frameworks = frameworks
                    .filter_map(Result::ok)
                    .map(|p| p.path())
                    .collect::<Vec<_>>();
                frameworks.sort();
                frameworks.reverse();
                for f in frameworks {
                    roots.push(f.join("libvlc").join(arch));
                    roots.push(f.join(arch).join("libvlc").join(arch));
                }
            }
        }
        roots
            .into_iter()
            .map(|p| p.join("libvlc.dll"))
            .find(|p| {
                p.is_file()
                    && p.parent().is_some_and(|p| {
                        p.join("libvlccore.dll").is_file() && p.join("plugins").is_dir()
                    })
            })
            .ok_or_else(|| "Không tìm thấy bộ phát video trong bản cài đặt.".into())
    }
    pub(super) struct Engine {
        api: Api,
        instance: Ptr,
        player: Ptr,
        current: Option<Open>,
        pending_seek: Option<f64>,
        volume: i32,
        volume_pending: bool,
    }
    impl Engine {
        pub fn new(paths: &AppPaths) -> AppResult<Self> {
            let api = Api::load(&runtime(paths)?)?;
            let options = [
                c"--no-video-title-show".as_ptr(),
                c"--ignore-config".as_ptr(),
                c"--no-metadata-network-access".as_ptr(),
                c"--quiet".as_ptr(),
            ];
            let instance = unsafe { (api.new)(options.len() as i32, options.as_ptr()) };
            if instance.is_null() {
                return Err(api.error("Không khởi động được trình phát.").into());
            }
            let player = unsafe { (api.player)(instance) };
            if player.is_null() {
                unsafe { (api.release)(instance) };
                return Err(api.error("Không tạo được trình phát.").into());
            }
            unsafe {
                (api.keys)(player, 0);
                (api.mouse)(player, 0);
            }
            Ok(Self {
                api,
                instance,
                player,
                current: None,
                pending_seek: None,
                volume: 80,
                volume_pending: true,
            })
        }
        pub fn open(&mut self, open: Open) -> AppResult<()> {
            let path = CString::new(open.path.to_str().ok_or("Đường dẫn video không hợp lệ.")?)?;
            self.stop();
            let media = unsafe { (self.api.media)(self.instance, path.as_ptr()) };
            if media.is_null() {
                return Err(self.api.error("Không mở được media.").into());
            }
            unsafe {
                if !open.play && !open.image {
                    (self.api.option)(media, c":start-paused".as_ptr());
                }
                if open.image {
                    (self.api.option)(media, c":image-duration=-1".as_ptr());
                    (self.api.option)(media, c":image-fps=1".as_ptr());
                }
                (self.api.hwnd)(self.player, open.surface as Ptr);
                (self.api.set_media)(self.player, media);
                (self.api.media_release)(media);
                if (self.api.play)(self.player) != 0 {
                    return Err(self.api.error("Không phát được media.").into());
                }
            }
            self.volume_pending = true;
            self.pending_seek = (open.at > 0.0).then_some(open.at);
            self.current = Some(open);
            Ok(())
        }
        pub fn pause(&mut self, paused: bool) -> AppResult<()> {
            if !paused
                && unsafe { (self.api.state)(self.player) } >= 6
                && let Some(mut open) = self.current.clone()
            {
                open.play = true;
                open.at = 0.0;
                return self.open(open);
            }
            unsafe {
                (self.api.pause)(self.player, i32::from(paused));
            }
            Ok(())
        }
        pub fn seek(&mut self, seconds: f64) -> AppResult<()> {
            if unsafe { (self.api.state)(self.player) } >= 6
                && let Some(mut open) = self.current.clone()
            {
                open.play = false;
                open.at = seconds;
                return self.open(open);
            }
            self.pending_seek = Some(seconds);
            Ok(())
        }
        pub fn volume(&mut self, volume: i32) {
            self.volume = volume;
            self.volume_pending = true;
        }
        pub fn stop(&mut self) {
            unsafe {
                (self.api.stop)(self.player);
                (self.api.set_media)(self.player, std::ptr::null_mut());
            }
            self.current = None;
            self.pending_seek = None;
        }
        pub fn snapshot(&self, path: &Path) -> AppResult<()> {
            if path.exists() {
                return Err("Ảnh chụp đã tồn tại; chọn tên mới.".into());
            }
            std::fs::create_dir_all(path.parent().ok_or("Thiếu thư mục ảnh.")?)?;
            let path = CString::new(path.to_str().ok_or("Đường dẫn ảnh không hợp lệ.")?)?;
            if unsafe { (self.api.snapshot)(self.player, 0, path.as_ptr(), 0, 0) } != 0 {
                return Err(self.api.error("Không chụp được khung hình.").into());
            }
            Ok(())
        }
        pub fn poll(&mut self) -> PlayerState {
            if self.current.is_none() {
                return PlayerState {
                    volume: self.volume,
                    ..Default::default()
                };
            }
            let state = unsafe { (self.api.state)(self.player) };
            let seekable = unsafe { (self.api.seekable)(self.player) } != 0;
            if seekable && let Some(at) = self.pending_seek.take() {
                unsafe {
                    (self.api.set_time)(self.player, (at * 1000.0) as i64);
                }
            }
            let (mut width, mut height) = (0, 0);
            unsafe {
                (self.api.size)(self.player, 0, &mut width, &mut height);
            }
            let version = unsafe { (self.api.version)() };
            let mut audio_volume = unsafe { (self.api.get_volume)(self.player) };
            // LibVLC only exposes volume after it has opened an audio output.
            if self.volume_pending
                && audio_volume >= 0
                && unsafe { (self.api.volume)(self.player, self.volume) } == 0
            {
                self.volume_pending = false;
                audio_volume = unsafe { (self.api.get_volume)(self.player) };
            }
            PlayerState {
                source: self.current.as_ref().map(|s| s.path.clone()),
                playing: state == 3,
                paused: state == 4,
                ended: state == 6,
                seekable,
                time_seconds: (unsafe { (self.api.time)(self.player) }.max(0) as f64) / 1000.0,
                duration_seconds: (unsafe { (self.api.length)(self.player) }.max(0) as f64)
                    / 1000.0,
                width,
                height,
                volume: self.volume,
                audio_volume: (audio_volume >= 0).then_some(audio_volume),
                error: (state == 7).then(|| self.api.error("Lỗi đọc media.")),
                snapshot: None,
                version: if version.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(version) }
                        .to_string_lossy()
                        .into_owned()
                },
            }
        }
    }
    impl Drop for Engine {
        fn drop(&mut self) {
            unsafe {
                (self.api.stop)(self.player);
                (self.api.player_release)(self.player);
                (self.api.release)(self.instance);
            }
        }
    }
}

#[cfg(not(windows))]
mod native {
    use super::*;
    pub struct Engine;
    impl Engine {
        pub fn new(_: &AppPaths) -> AppResult<Self> {
            Err("Trình phát hiện yêu cầu Windows.".into())
        }
        pub fn open(&mut self, _: Open) -> AppResult<()> {
            unreachable!()
        }
        pub fn pause(&mut self, _: bool) -> AppResult<()> {
            unreachable!()
        }
        pub fn seek(&mut self, _: f64) -> AppResult<()> {
            unreachable!()
        }
        pub fn volume(&mut self, _: i32) {
            unreachable!()
        }
        pub fn snapshot(&self, _: &Path) -> AppResult<()> {
            unreachable!()
        }
        pub fn stop(&mut self) {}
        pub fn poll(&mut self) -> PlayerState {
            PlayerState::default()
        }
    }
}
