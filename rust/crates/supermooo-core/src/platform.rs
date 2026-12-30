use crate::{AppResult, performance::MachineResources};
use std::path::PathBuf;

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn installed_font_families() -> AppResult<Vec<String>> {
    use windows_sys::Win32::Graphics::Gdi::{
        DEFAULT_CHARSET, EnumFontFamiliesExW, GetDC, LOGFONTW, ReleaseDC, TEXTMETRICW,
    };
    unsafe extern "system" fn collect_font(
        font: *const LOGFONTW,
        _metrics: *const TEXTMETRICW,
        _kind: u32,
        data: isize,
    ) -> i32 {
        if font.is_null() || data == 0 {
            return 0;
        }
        let face = unsafe { &(*font).lfFaceName };
        let end = face.iter().position(|c| *c == 0).unwrap_or(face.len());
        let name = String::from_utf16_lossy(&face[..end]);
        if !name.is_empty() && !name.starts_with('@') {
            unsafe {
                (&mut *(data as *mut Vec<String>)).push(name);
            }
        }
        1
    }
    let dc = unsafe { GetDC(std::ptr::null_mut()) };
    if dc.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut query = unsafe { std::mem::zeroed::<LOGFONTW>() };
    query.lfCharSet = DEFAULT_CHARSET;
    let mut names = Vec::<String>::new();
    unsafe {
        EnumFontFamiliesExW(
            dc,
            &query,
            Some(collect_font),
            &mut names as *mut Vec<String> as isize,
            0,
        );
        ReleaseDC(std::ptr::null_mut(), dc);
    }
    names.sort_by_cached_key(|s| s.to_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    if names.is_empty() {
        return Err("Không đọc được danh sách font đã cài trên máy.".into());
    }
    Ok(names)
}
#[cfg(not(windows))]
pub fn installed_font_families() -> AppResult<Vec<String>> {
    Err("Danh sách font hiện yêu cầu Windows.".into())
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn running_executables() -> AppResult<Vec<(u32, PathBuf)>> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
    };
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn K32EnumProcesses(ids: *mut u32, capacity_bytes: u32, written_bytes: *mut u32) -> i32;
    }
    let mut pids = vec![0_u32; 1024];
    loop {
        let capacity = u32::try_from(pids.len() * size_of::<u32>())?;
        let mut written = 0;
        if unsafe { K32EnumProcesses(pids.as_mut_ptr(), capacity, &mut written) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if written < capacity {
            pids.truncate(written as usize / size_of::<u32>());
            break;
        }
        pids.resize(pids.len() * 2, 0);
    }
    let mut buffer = vec![0_u16; 32768];
    let mut executables = Vec::new();
    for pid in pids
        .into_iter()
        .filter(|&pid| pid != 0 && pid != std::process::id())
    {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            continue;
        }
        let mut len = u32::try_from(buffer.len())?;
        let result = unsafe {
            let result = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut len);
            CloseHandle(handle);
            result
        };
        if result != 0 {
            let name = std::ffi::OsString::from_wide(&buffer[..len as usize]);
            executables.push((pid, PathBuf::from(name)));
        }
    }
    Ok(executables)
}

#[cfg(not(windows))]
pub fn running_executables() -> AppResult<Vec<(u32, PathBuf)>> {
    Err("Kiểm tra tiến trình trước khi chuyển dữ liệu yêu cầu Windows.".into())
}

pub fn disk_free_bytes(path: &std::path::Path) -> AppResult<u64> {
    disk_space_bytes(path).map(|(free, _)| free)
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn disk_space_bytes(path: &std::path::Path) -> AppResult<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::SHGetDiskFreeSpaceExW;
    let existing = path
        .ancestors()
        .find(|entry| entry.is_dir())
        .ok_or("Không tìm thấy ổ đích.")?;
    let name: Vec<_> = existing.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0;
    let mut total = 0;
    if unsafe { SHGetDiskFreeSpaceExW(name.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) }
        == 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok((free, total))
}

#[cfg(not(windows))]
pub fn disk_space_bytes(_: &std::path::Path) -> AppResult<(u64, u64)> {
    Err("Kiểm tra dung lượng ổ đích yêu cầu Windows.".into())
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn publish_new(source: &std::path::Path, target: &std::path::Path) -> AppResult<()> {
    use std::os::windows::ffi::OsStrExt;
    let target_display = target.display().to_string();
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(source: *const u16, target: *const u16, flags: u32) -> i32;
    }
    let source = source
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let target = target
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    if source[..source.len() - 1].contains(&0) || target[..target.len() - 1].contains(&0) {
        return Err("Đường dẫn chứa ký tự NUL.".into());
    }
    if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), 0) } == 0 {
        let error = std::io::Error::last_os_error();
        return Err(if error.kind() == std::io::ErrorKind::AlreadyExists {
            format!("File đích đã tồn tại; giữ nguyên file cũ: {target_display}.").into()
        } else {
            format!("Không xuất được file {target_display}: {error}").into()
        });
    }
    Ok(())
}
#[cfg(not(windows))]
pub fn publish_new(source: &std::path::Path, target: &std::path::Path) -> AppResult<()> {
    std::fs::hard_link(source, target)?;
    std::fs::remove_file(source)?;
    Ok(())
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn sha256(bytes: &[u8]) -> AppResult<String> {
    use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
    let mut digest = [0u8; 32];
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            bytes.as_ptr(),
            bytes.len().try_into()?,
            digest.as_mut_ptr(),
            digest.len() as u32,
        )
    };
    if status < 0 {
        return Err(format!("Không tính được SHA-256 ({status:#x}).").into());
    }
    Ok(digest.iter().map(|byte| format!("{byte:02X}")).collect())
}
#[cfg(not(windows))]
pub fn sha256(_: &[u8]) -> AppResult<String> {
    Err("SHA-256 CNG yêu cầu Windows.".into())
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> AppResult<[u8; 32]> {
    use windows_sys::Win32::Security::Cryptography::{BCRYPT_HMAC_SHA256_ALG_HANDLE, BCryptHash};
    let mut digest = [0u8; 32];
    let status = unsafe {
        BCryptHash(
            BCRYPT_HMAC_SHA256_ALG_HANDLE,
            key.as_ptr(),
            key.len().try_into()?,
            data.as_ptr(),
            data.len().try_into()?,
            digest.as_mut_ptr(),
            digest.len() as u32,
        )
    };
    if status < 0 {
        return Err(format!("Không ký được HMAC-SHA256 ({status:#x}).").into());
    }
    Ok(digest)
}

#[cfg(not(windows))]
pub fn hmac_sha256(_: &[u8], _: &[u8]) -> AppResult<[u8; 32]> {
    Err("HMAC-SHA256 CNG yêu cầu Windows.".into())
}

#[cfg(windows)]
pub fn normalize_text(value: &str) -> AppResult<String> {
    unicode_normalization(1, value)
}

#[cfg(windows)]
pub fn decompose_text(value: &str) -> AppResult<String> {
    unicode_normalization(2, value)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn unicode_normalization(form: i32, value: &str) -> AppResult<String> {
    #[link(name = "Normaliz")]
    unsafe extern "system" {
        fn NormalizeString(
            form: i32,
            source: *const u16,
            length: i32,
            destination: *mut u16,
            capacity: i32,
        ) -> i32;
    }
    if value.is_empty() {
        return Ok(String::new());
    }
    let source: Vec<_> = value.encode_utf16().collect();
    let length = i32::try_from(source.len())?;
    let capacity =
        unsafe { NormalizeString(form, source.as_ptr(), length, std::ptr::null_mut(), 0) };
    if capacity <= 0 {
        return Err("Không chuẩn hoá được văn bản Unicode.".into());
    }
    let mut target = vec![0u16; capacity as usize];
    let written =
        unsafe { NormalizeString(form, source.as_ptr(), length, target.as_mut_ptr(), capacity) };
    if written <= 0 {
        return Err("Không chuẩn hoá được văn bản Unicode.".into());
    }
    Ok(String::from_utf16(&target[..written as usize])?)
}
#[cfg(not(windows))]
pub fn normalize_text(value: &str) -> AppResult<String> {
    Ok(value.into())
}
#[cfg(not(windows))]
pub fn decompose_text(value: &str) -> AppResult<String> {
    Ok(value.into())
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod native {
    use super::*;
    use std::{
        mem::{MaybeUninit, size_of},
        ptr,
    };
    use windows_sys::{
        Win32::{
            Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError},
            System::{
                Com::{CoCreateGuid, CoTaskMemFree},
                SystemInformation::{
                    GetLogicalProcessorInformation, GlobalMemoryStatusEx, MEMORYSTATUSEX,
                    RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION,
                },
                Threading::CreateMutexW,
            },
            UI::{
                Controls::Dialogs::{
                    CommDlgExtendedError, GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER,
                    OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
                    OPENFILENAMEW,
                },
                Input::KeyboardAndMouse::GetActiveWindow,
                Shell::{
                    FOLDERID_Fonts, FOLDERID_LocalAppData, FOLDERID_Videos, SHGetKnownFolderPath,
                },
                WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
            },
        },
        core::GUID,
    };

    fn known_folder(id: &GUID) -> AppResult<PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        let mut buffer = ptr::null_mut();
        // SHGetKnownFolderPath cấp phát chuỗi UTF-16 kết thúc NUL bằng bộ cấp phát COM.
        unsafe {
            let status = SHGetKnownFolderPath(id, 0, ptr::null_mut(), &mut buffer);
            if status < 0 {
                return Err(format!("Không đọc được thư mục Windows ({status:#x}).").into());
            }
            let mut len = 0;
            while *buffer.add(len) != 0 {
                len += 1;
            }
            let path = PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(
                buffer, len,
            )));
            CoTaskMemFree(buffer.cast());
            Ok(path)
        }
    }

    pub fn local_app_data() -> AppResult<PathBuf> {
        known_folder(&FOLDERID_LocalAppData)
    }
    pub fn videos() -> AppResult<PathBuf> {
        known_folder(&FOLDERID_Videos)
    }
    pub fn fonts() -> AppResult<PathBuf> {
        known_folder(&FOLDERID_Fonts)
    }

    pub fn pick_media_file() -> AppResult<Option<PathBuf>> {
        use std::os::windows::ffi::OsStringExt;
        let mut file = vec![0_u16; 32768];
        let filter: Vec<u16> = "Tệp media\0*.mp4;*.mkv;*.webm;*.mov;*.avi;*.mp3;*.wav;*.flac;*.m4a;*.ogg\0Tất cả tệp\0*.*\0\0".encode_utf16().collect();
        // Bộ đệm UTF-16 được giữ sống trong suốt hộp thoại Win32.
        unsafe {
            let mut dialog = OPENFILENAMEW {
                lStructSize: size_of::<OPENFILENAMEW>() as u32,
                hwndOwner: GetActiveWindow(),
                lpstrFilter: filter.as_ptr(),
                lpstrFile: file.as_mut_ptr(),
                nMaxFile: file.len() as u32,
                Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
                ..Default::default()
            };
            if GetOpenFileNameW(&mut dialog) == 0 {
                let error = CommDlgExtendedError();
                if error == 0 {
                    return Ok(None);
                }
                return Err(format!("Không mở được hộp chọn tệp ({error:#x}).").into());
            }
        }
        let len = file
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(file.len());
        Ok(Some(PathBuf::from(std::ffi::OsString::from_wide(
            &file[..len],
        ))))
    }

    pub fn save_wav_file() -> AppResult<Option<PathBuf>> {
        save_audio_file("wav")
    }
    pub fn pick_script_files() -> AppResult<Vec<PathBuf>> {
        pick_files("Kịch bản TXT\0*.txt\0\0", "Chọn kịch bản TXT")
    }
    pub fn pick_creator_scripts() -> AppResult<Vec<PathBuf>> {
        pick_files(
            "Kịch bản TXT/DOCX\0*.txt;*.docx\0\0",
            "Chọn kịch bản TXT/DOCX",
        )
    }
    pub fn pick_movie_files() -> AppResult<Vec<PathBuf>> {
        pick_files(
            "Video\0*.mp4;*.mkv;*.mov;*.avi;*.ts;*.webm;*.m4v;*.flv;*.wmv\0Tất cả\0*.*\0\0",
            "Chọn nhiều phim",
        )
    }
    pub fn pick_localize_sources() -> AppResult<Vec<PathBuf>> {
        pick_files(
            "Video và audio\0*.mp4;*.mkv;*.mov;*.avi;*.ts;*.flv;*.webm;*.m4v;*.wmv;*.mp3;*.wav;*.m4a;*.flac;*.ogg\0Tất cả\0*.*\0\0",
            "Thêm nhiều tệp nguồn",
        )
    }
    pub fn pick_audiobook_sources() -> AppResult<Vec<PathBuf>> {
        pick_files(
            "Nguồn chương sách nói\0*.wav;*.mp3;*.flac;*.m4a;*.m4b;*.ogg;*.opus;*.aac;*.wma;*.mp4;*.mkv;*.mov;*.webm;*.avi;*.txt;*.epub;*.docx\0\0",
            "Thêm chương sách nói",
        )
    }
    pub fn pick_avatar_audio() -> AppResult<Vec<PathBuf>> {
        pick_files(
            "Âm thanh\0*.wav;*.mp3;*.m4a;*.aac;*.flac;*.ogg\0\0",
            "Chọn lời thoại",
        )
    }
    pub fn pick_creator_slides() -> AppResult<Vec<PathBuf>> {
        pick_files(
            "Ảnh hoặc clip nền\0*.jpg;*.jpeg;*.png;*.webp;*.mp4;*.mov\0\0",
            "Chọn ảnh hoặc clip nền",
        )
    }
    pub fn pick_image_files() -> AppResult<Vec<PathBuf>> {
        pick_files("Ảnh\0*.png;*.jpg;*.jpeg;*.webp;*.gif;*.svg\0\0", "Chọn ảnh")
    }
    pub fn pick_karaoke_lyrics() -> AppResult<Option<PathBuf>> {
        Ok(
            pick_files("Lời TXT/LRC\0*.txt;*.lrc\0\0", "Chọn file lời karaoke")?
                .into_iter()
                .next(),
        )
    }
    pub fn pick_wireguard_config() -> AppResult<Option<PathBuf>> {
        Ok(pick_files("WireGuard\0*.conf\0\0", "Chọn file WireGuard")?
            .into_iter()
            .next())
    }
    fn pick_files(filter: &str, title: &str) -> AppResult<Vec<PathBuf>> {
        use std::os::windows::ffi::OsStringExt;
        let mut file = vec![0_u16; 65536];
        let filter: Vec<_> = filter.encode_utf16().collect();
        let title: Vec<_> = title.encode_utf16().chain(Some(0)).collect();
        let mut dialog = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: filter.as_ptr(),
            lpstrTitle: title.as_ptr(),
            lpstrFile: file.as_mut_ptr(),
            nMaxFile: file.len() as u32,
            Flags: OFN_EXPLORER
                | OFN_FILEMUSTEXIST
                | OFN_PATHMUSTEXIST
                | OFN_NOCHANGEDIR
                | windows_sys::Win32::UI::Controls::Dialogs::OFN_ALLOWMULTISELECT,
            ..Default::default()
        };
        unsafe {
            dialog.hwndOwner = GetActiveWindow();
            if GetOpenFileNameW(&mut dialog) == 0 {
                let error = CommDlgExtendedError();
                return if error == 0 {
                    Ok(Vec::new())
                } else {
                    Err(format!("Không chọn được tệp ({error:#x}).").into())
                };
            }
        }
        let parts = file
            .split(|unit| *unit == 0)
            .take_while(|part| !part.is_empty())
            .map(std::ffi::OsString::from_wide)
            .collect::<Vec<_>>();
        let Some(first) = parts.first() else {
            return Ok(Vec::new());
        };
        if parts.len() == 1 {
            return Ok(vec![PathBuf::from(first)]);
        }
        let folder = PathBuf::from(first);
        Ok(parts[1..].iter().map(|name| folder.join(name)).collect())
    }
    pub fn save_audio_file(format: &str) -> AppResult<Option<PathBuf>> {
        use std::os::windows::ffi::OsStringExt;
        let (filter, filename) = match format {
            "wav" => ("Âm thanh WAV\0*.wav\0\0", "voice.wav"),
            "mp3" => ("Âm thanh MP3\0*.mp3\0\0", "voice.mp3"),
            "flac" => ("Âm thanh FLAC\0*.flac\0\0", "voice.flac"),
            "json" => ("Mốc lời nói JSON\0*.json\0\0", "speech.json"),
            _ => return Err("Định dạng phải là wav, mp3, flac hoặc json.".into()),
        };
        let filter: Vec<_> = filter.encode_utf16().collect();
        let title: Vec<_> = "Lưu kết quả audio".encode_utf16().chain(Some(0)).collect();
        let extension: Vec<_> = format.encode_utf16().chain(Some(0)).collect();
        let mut file = vec![0u16; 32768];
        for (at, ch) in filename.encode_utf16().enumerate() {
            file[at] = ch;
        }
        let mut dialog = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: filter.as_ptr(),
            lpstrTitle: title.as_ptr(),
            lpstrDefExt: extension.as_ptr(),
            lpstrFile: file.as_mut_ptr(),
            nMaxFile: file.len() as u32,
            Flags: OFN_EXPLORER | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_OVERWRITEPROMPT,
            ..Default::default()
        };
        unsafe {
            dialog.hwndOwner = GetActiveWindow();
            if GetSaveFileNameW(&mut dialog) == 0 {
                let error = CommDlgExtendedError();
                return if error == 0 {
                    Ok(None)
                } else {
                    Err(format!("Không mở được hộp lưu audio ({error:#x}).").into())
                };
            }
        }
        let length = file.iter().position(|ch| *ch == 0).unwrap_or(file.len());
        Ok(Some(PathBuf::from(std::ffi::OsString::from_wide(
            &file[..length],
        ))))
    }
    pub fn save_jpeg_file(default_name: &str) -> AppResult<Option<PathBuf>> {
        pick_single_path(
            true,
            "Ảnh JPEG\0*.jpg;*.jpeg\0\0",
            "Lưu ảnh bìa",
            "jpg",
            if default_name.trim().is_empty() {
                "cover.jpg"
            } else {
                default_name
            },
        )
    }
    pub fn play_wav(path: Option<&std::path::Path>) -> AppResult<()> {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "winmm")]
        unsafe extern "system" {
            fn PlaySoundW(sound: *const u16, module: *mut core::ffi::c_void, flags: u32) -> i32;
        }
        let name = path.map(|path| {
            path.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        });
        if let Some(name) = &name
            && name[..name.len() - 1].contains(&0)
        {
            return Err("Đường dẫn audio không hợp lệ.".into());
        }
        if let Some(path) = path
            && (!path.is_file()
                || !path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("wav")))
        {
            return Err("Không tìm thấy file WAV để nghe thử.".into());
        }
        let result = unsafe {
            PlaySoundW(
                name.as_ref().map_or(ptr::null(), |name| name.as_ptr()),
                ptr::null_mut(),
                if name.is_some() { 0x0002_0003 } else { 0 },
            )
        };
        if result == 0 && name.is_some() {
            return Err("Không phát được audio; kiểm tra thiết bị âm thanh.".into());
        }
        Ok(())
    }
    pub fn pick_subtitle_file(save: bool, json: bool) -> AppResult<Option<PathBuf>> {
        let filter = if save {
            if json {
                "Phụ đề dự án JSON\0*.json\0\0"
            } else {
                "Phụ đề SRT\0*.srt\0\0"
            }
        } else {
            "Phụ đề SRT / JSON\0*.srt;*.json\0Tất cả tệp\0*.*\0\0"
        };
        let title = if save {
            "Lưu phụ đề"
        } else {
            "Mở phụ đề"
        };
        let extension = if json { "json" } else { "srt" };
        pick_single_path(
            save,
            filter,
            title,
            extension,
            if json {
                "subtitles.json"
            } else {
                "subtitles.srt"
            },
        )
    }
    pub fn pick_backup_file(save: bool) -> AppResult<Option<PathBuf>> {
        pick_single_path(
            save,
            "Sao lưu SuperMOOO\0*.zip\0\0",
            if save {
                "Lưu bản sao lưu"
            } else {
                "Mở bản sao lưu"
            },
            "zip",
            if save { "supermooo-backup.zip" } else { "" },
        )
    }
    pub fn pick_timeline_file(save: bool) -> AppResult<Option<PathBuf>> {
        pick_single_path(
            save,
            "Dự án Timeline\0*.aivtimeline\0\0",
            if save {
                "Lưu dự án Timeline"
            } else {
                "Mở dự án Timeline"
            },
            "aivtimeline",
            "project.aivtimeline",
        )
    }
    pub fn pick_audiobook_file(save: bool) -> AppResult<Option<PathBuf>> {
        pick_single_path(
            save,
            "Dự án sách nói\0*.audiobook.json;*.json\0\0",
            if save {
                "Lưu dự án sách nói"
            } else {
                "Mở dự án sách nói"
            },
            "json",
            "SachNoi.audiobook.json",
        )
    }
    pub fn pick_playlist_file(save: bool) -> AppResult<Option<PathBuf>> {
        pick_single_path(
            save,
            "Dự án playlist\0*.music.json;*.json\0\0",
            if save {
                "Tạo dự án playlist"
            } else {
                "Mở dự án playlist"
            },
            "json",
            "Playlist.music.json",
        )
    }
    pub fn pick_playlist_audio() -> AppResult<Vec<PathBuf>> {
        pick_files(
            "Âm thanh\0*.wav;*.mp3;*.flac;*.m4a;*.aac;*.ogg;*.opus;*.wma\0\0",
            "Thêm audio vào playlist",
        )
    }
    pub fn pick_music_chart_csv() -> AppResult<Option<PathBuf>> {
        pick_single_path(
            false,
            "Bảng xếp hạng CSV\0*.csv\0\0",
            "Nhập bảng xếp hạng",
            "csv",
            "",
        )
    }
    pub fn pick_url_list(save: bool) -> AppResult<Option<PathBuf>> {
        let filter = if save {
            "Excel\0*.xlsx\0\0"
        } else {
            "Danh sách URL\0*.xlsx;*.xlsm;*.csv;*.txt;*.xls\0\0"
        };
        let title = if save {
            "Lưu Excel mẫu danh sách URL"
        } else {
            "Nhập danh sách URL"
        };
        pick_single_path(
            save,
            filter,
            title,
            "xlsx",
            if save {
                "Link_Download_Template.xlsx"
            } else {
                ""
            },
        )
    }
    pub fn save_music_chart(excel: bool) -> AppResult<Option<PathBuf>> {
        let (filter, extension, name) = if excel {
            ("Excel\0*.xlsx\0\0", "xlsx", "bang-xep-hang-nhac.xlsx")
        } else {
            ("CSV\0*.csv\0\0", "csv", "bang-xep-hang-nhac.csv")
        };
        pick_single_path(true, filter, "Xuất bảng xếp hạng nhạc", extension, name)
    }
    pub fn save_keyword_report(excel: bool) -> AppResult<Option<PathBuf>> {
        let (filter, extension, name) = if excel {
            ("Excel\0*.xlsx\0\0", "xlsx", "phan-tich-tu-khoa.xlsx")
        } else {
            ("CSV\0*.csv\0\0", "csv", "phan-tich-tu-khoa.csv")
        };
        pick_single_path(true, filter, "Xuất phân tích từ khóa", extension, name)
    }
    pub fn save_trends_report(excel: bool) -> AppResult<Option<PathBuf>> {
        let (filter, extension, name) = if excel {
            ("Excel\0*.xlsx\0\0", "xlsx", "xu-huong.xlsx")
        } else {
            ("CSV\0*.csv\0\0", "csv", "xu-huong.csv")
        };
        pick_single_path(true, filter, "Xuất bảng xu hướng", extension, name)
    }
    pub fn save_video_catalog() -> AppResult<Option<PathBuf>> {
        pick_single_path(
            true,
            "Excel\0*.xlsx\0\0",
            "Xuất danh sách video",
            "xlsx",
            "danh-sach-video.xlsx",
        )
    }
    pub fn save_video_comments() -> AppResult<Option<PathBuf>> {
        pick_single_path(
            true,
            "Excel\0*.xlsx\0\0",
            "Xuất bình luận",
            "xlsx",
            "binh-luan.xlsx",
        )
    }
    pub fn save_analytics_csv() -> AppResult<Option<PathBuf>> {
        pick_single_path(
            true,
            "Báo cáo CSV\0*.csv\0\0",
            "Xuất báo cáo",
            "csv",
            "hieu-qua.csv",
        )
    }
    pub fn save_timeline_video() -> AppResult<Option<PathBuf>> {
        pick_single_path(
            true,
            "Video MP4\0*.mp4\0\0",
            "Xuất Timeline",
            "mp4",
            "timeline.mp4",
        )
    }
    fn pick_single_path(
        save: bool,
        filter: &str,
        title: &str,
        extension: &str,
        default_name: &str,
    ) -> AppResult<Option<PathBuf>> {
        use std::os::windows::ffi::OsStringExt;
        let filter = filter.encode_utf16().collect::<Vec<_>>();
        let title = title.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        let extension = extension.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        let mut file = vec![0_u16; 32768];
        if save {
            for (at, unit) in default_name.encode_utf16().enumerate() {
                file[at] = unit;
            }
        }
        let mut dialog = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: unsafe { GetActiveWindow() },
            lpstrFilter: filter.as_ptr(),
            lpstrTitle: title.as_ptr(),
            lpstrFile: file.as_mut_ptr(),
            nMaxFile: file.len() as u32,
            lpstrDefExt: extension.as_ptr(),
            Flags: OFN_EXPLORER
                | OFN_NOCHANGEDIR
                | OFN_PATHMUSTEXIST
                | if save {
                    OFN_OVERWRITEPROMPT
                } else {
                    OFN_FILEMUSTEXIST
                },
            ..Default::default()
        };
        // Bộ đệm và chuỗi UTF-16 còn sống đến khi hộp thoại đóng.
        let result = unsafe {
            if save {
                GetSaveFileNameW(&mut dialog)
            } else {
                GetOpenFileNameW(&mut dialog)
            }
        };
        if result == 0 {
            let error = unsafe { CommDlgExtendedError() };
            return if error == 0 {
                Ok(None)
            } else {
                Err(format!("Không mở được hộp thoại chọn file ({error:#x}).").into())
            };
        }
        let end = file
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(file.len());
        Ok(Some(PathBuf::from(std::ffi::OsString::from_wide(
            &file[..end],
        ))))
    }

    pub fn show_error(message: &str) {
        let text: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
        let title: Vec<u16> = "SuperMOOO".encode_utf16().chain(Some(0)).collect();
        // Các chuỗi kết thúc NUL và tồn tại đến khi hộp thoại đóng.
        unsafe {
            MessageBoxW(
                ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    pub fn open_url(url: &str) -> AppResult<()> {
        if !(url.starts_with("https://") || url.starts_with("http://")) || url.contains('\0') {
            return Err("Chỉ mở được địa chỉ HTTP/HTTPS hợp lệ.".into());
        }
        let operation: Vec<_> = "open".encode_utf16().chain(Some(0)).collect();
        let target: Vec<_> = url.encode_utf16().chain(Some(0)).collect();
        let result = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                ptr::null_mut(),
                operation.as_ptr(),
                target.as_ptr(),
                ptr::null(),
                ptr::null(),
                5,
            )
        };
        if result as isize <= 32 {
            return Err("Không mở được trình duyệt hệ thống.".into());
        }
        Ok(())
    }
    pub fn open_media_file(path: &std::path::Path) -> AppResult<()> {
        use std::os::windows::ffi::OsStrExt;
        let path = std::fs::canonicalize(path)?;
        if !path.is_file()
            || path.extension().is_none_or(|extension| {
                ![
                    "png", "jpg", "jpeg", "webp", "bmp", "mp4", "mkv", "mov", "webm", "wav", "mp3",
                    "flac", "m4a", "aac", "ogg", "opus",
                ]
                .iter()
                .any(|allowed| extension.eq_ignore_ascii_case(allowed))
            })
        {
            return Err("Chỉ mở được file hình ảnh, audio hoặc video có thật.".into());
        }
        let target: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        if target[..target.len() - 1].contains(&0) {
            return Err("Đường dẫn không hợp lệ.".into());
        }
        let operation: Vec<_> = "open".encode_utf16().chain(Some(0)).collect();
        let result = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                ptr::null_mut(),
                operation.as_ptr(),
                target.as_ptr(),
                ptr::null(),
                ptr::null(),
                5,
            )
        };
        if result as isize <= 32 {
            return Err("Không mở được file media.".into());
        }
        Ok(())
    }
    pub fn reveal_file(path: &std::path::Path) -> AppResult<()> {
        use std::os::windows::ffi::OsStrExt;
        let path = std::path::absolute(path)?;
        let folder = if path.is_dir() {
            path.as_path()
        } else {
            path.parent().ok_or("Thiếu thư mục chứa file.")?
        };
        if !folder.is_dir() {
            return Err("Thư mục chứa file không còn tồn tại.".into());
        }
        let target: Vec<_> = folder.as_os_str().encode_wide().chain(Some(0)).collect();
        if target[..target.len() - 1].contains(&0) {
            return Err("Đường dẫn không hợp lệ.".into());
        }
        let operation: Vec<_> = "open".encode_utf16().chain(Some(0)).collect();
        let result = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                ptr::null_mut(),
                operation.as_ptr(),
                target.as_ptr(),
                ptr::null(),
                ptr::null(),
                5,
            )
        };
        if result as isize <= 32 {
            return Err("Không mở được thư mục kết quả.".into());
        }
        Ok(())
    }

    pub fn utc_now_iso() -> String {
        let mut time = windows_sys::Win32::Foundation::SYSTEMTIME::default();
        unsafe {
            windows_sys::Win32::System::SystemInformation::GetSystemTime(&mut time);
        }
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            time.wYear,
            time.wMonth,
            time.wDay,
            time.wHour,
            time.wMinute,
            time.wSecond,
            time.wMilliseconds
        )
    }
    pub fn pick_folder(title: &str) -> AppResult<Option<PathBuf>> {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::{
            System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            UI::Shell::{
                BIF_EDITBOX, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, GPFIDL_DEFAULT,
                SHBrowseForFolderW, SHGetPathFromIDListEx,
            },
        };
        struct Apartment(bool);
        impl Drop for Apartment {
            fn drop(&mut self) {
                if self.0 {
                    unsafe {
                        CoUninitialize();
                    }
                }
            }
        }
        let initialized =
            unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) } >= 0;
        let _apartment = Apartment(initialized);
        let title = title.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        let mut display = vec![0_u16; 32768];
        let options = BROWSEINFOW {
            hwndOwner: unsafe { GetActiveWindow() },
            pszDisplayName: display.as_mut_ptr(),
            lpszTitle: title.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS
                | if initialized {
                    BIF_NEWDIALOGSTYLE | BIF_EDITBOX
                } else {
                    0
                },
            ..Default::default()
        };
        let item = unsafe { SHBrowseForFolderW(&options) };
        if item.is_null() {
            return Ok(None);
        }
        let mut output = vec![0_u16; 32768];
        let read = unsafe {
            SHGetPathFromIDListEx(
                item,
                output.as_mut_ptr(),
                output.len() as u32,
                GPFIDL_DEFAULT,
            )
        };
        unsafe {
            CoTaskMemFree(item.cast());
        }
        if read == 0 {
            return Err("Không đọc được đường dẫn thư mục đã chọn.".into());
        }
        let len = output.iter().position(|v| *v == 0).unwrap_or(output.len());
        let path = PathBuf::from(std::ffi::OsString::from_wide(&output[..len]));
        if !path.is_dir() {
            return Err("Thư mục đã chọn không còn tồn tại.".into());
        }
        Ok(Some(path))
    }
    pub fn new_id() -> AppResult<String> {
        let mut id = GUID::from_u128(0);
        // CoCreateGuid ghi trọn GUID vào biến có alignment phù hợp.
        let status = unsafe { CoCreateGuid(&mut id) };
        if status < 0 {
            return Err(format!("Không tạo được mã tác vụ ({status:#x}).").into());
        }
        let mut result = format!("{:08x}{:04x}{:04x}", id.data1, id.data2, id.data3);
        for byte in id.data4 {
            use std::fmt::Write;
            write!(&mut result, "{byte:02x}")?;
        }
        Ok(result)
    }

    pub struct InstanceLock(usize);
    impl InstanceLock {
        pub fn acquire(name: &str) -> AppResult<Self> {
            let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            // Giữ cùng tên với bản WPF để hai bản không chạy worker trên cùng DB.
            unsafe {
                let handle = CreateMutexW(ptr::null(), 0, name.as_ptr());
                if handle.is_null() {
                    return Err(std::io::Error::last_os_error().into());
                }
                let exists = GetLastError() == ERROR_ALREADY_EXISTS;
                let guard = Self(handle as usize);
                if exists {
                    return Err(
                        "SuperMOOO đang chạy. Đóng ứng dụng hiện tại trước khi mở bản Rust.".into(),
                    );
                }
                Ok(guard)
            }
        }
    }
    impl Drop for InstanceLock {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0 as _);
            }
        }
    }

    pub fn machine_resources() -> AppResult<MachineResources> {
        let mut memory = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // Bộ đệm có kích thước và alignment đúng theo kiểu Win32; chỉ đọc sau khi API báo thành công.
        let physical_cores = unsafe {
            if GlobalMemoryStatusEx(&mut memory) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let mut bytes = 0;
            GetLogicalProcessorInformation(ptr::null_mut(), &mut bytes);
            let count = bytes as usize / size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
            let mut processors: Vec<MaybeUninit<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>> =
                Vec::with_capacity(count);
            if count > 0
                && GetLogicalProcessorInformation(processors.as_mut_ptr().cast(), &mut bytes) != 0
            {
                processors.set_len(
                    (bytes as usize / size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>()).min(count),
                );
                processors
                    .iter()
                    .filter(|entry| entry.assume_init_ref().Relationship == RelationProcessorCore)
                    .count() as i32
            } else {
                0
            }
        };
        Ok(MachineResources {
            cpu_name: std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_default(),
            logical_processors: std::thread::available_parallelism()?.get() as i32,
            total_memory_bytes: memory.ullTotalPhys.min(i64::MAX as u64) as i64,
            available_memory_bytes: memory.ullAvailPhys.min(i64::MAX as u64) as i64,
            physical_cores,
        })
    }
}

#[cfg(windows)]
pub use native::{
    InstanceLock, fonts, local_app_data, machine_resources, new_id, open_media_file, open_url,
    pick_audiobook_file, pick_audiobook_sources, pick_avatar_audio, pick_backup_file,
    pick_creator_scripts, pick_creator_slides, pick_folder, pick_image_files, pick_karaoke_lyrics,
    pick_localize_sources, pick_media_file, pick_movie_files, pick_music_chart_csv,
    pick_playlist_audio, pick_playlist_file, pick_script_files, pick_subtitle_file,
    pick_timeline_file, pick_url_list, pick_wireguard_config, play_wav, reveal_file,
    save_analytics_csv, save_audio_file, save_jpeg_file, save_keyword_report, save_music_chart,
    save_timeline_video, save_trends_report, save_video_catalog, save_video_comments,
    save_wav_file, show_error, utc_now_iso, videos,
};

#[cfg(not(windows))]
pub fn local_app_data() -> AppResult<PathBuf> {
    Err("SuperMOOO hiện yêu cầu Windows.".into())
}
#[cfg(not(windows))]
pub fn videos() -> AppResult<PathBuf> {
    Err("SuperMOOO hiện yêu cầu Windows.".into())
}
#[cfg(not(windows))]
pub fn machine_resources() -> AppResult<MachineResources> {
    Err("SuperMOOO hiện yêu cầu Windows.".into())
}
