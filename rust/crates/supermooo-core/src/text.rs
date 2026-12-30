pub fn unspaced_language(text: &str) -> Option<&'static str> {
    let mut counts = [0usize; 7];
    for ch in text.chars().filter(|c| c.is_alphabetic() && !combining(*c)) {
        let index = match ch {
            '\u{0e00}'..='\u{0e7f}' => 0,
            '\u{0e80}'..='\u{0eff}' => 1,
            '\u{1780}'..='\u{17ff}' => 2,
            '\u{1000}'..='\u{109f}' => 3,
            '\u{3040}'..='\u{30ff}' => 4,
            '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' => 5,
            _ => 6,
        };
        counts[index] += 1;
    }
    let scores = [
        counts[0],
        counts[1],
        counts[2],
        counts[3],
        counts[4] + if counts[4] > 0 { counts[5] } else { 0 },
        counts[5],
    ];
    let (index, count) = scores.into_iter().enumerate().max_by_key(|(_, n)| *n)?;
    (count > counts[6]).then_some(["th", "lo", "km", "my", "ja", "zh"][index])
}
pub fn width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}
fn char_width(ch: char) -> usize {
    if combining(ch) || matches!(ch, '\u{200c}' | '\u{200d}') {
        0
    } else if matches!(ch,'\u{1100}'..='\u{11ff}'|'\u{2e80}'..='\u{a4cf}'|'\u{ac00}'..='\u{d7a3}'|'\u{f900}'..='\u{faff}'|'\u{fe30}'..='\u{fe4f}'|'\u{ff00}'..='\u{ff60}'|'\u{ffe0}'..='\u{ffe6}'|'\u{1f300}'..='\u{1faff}')
    {
        2
    } else {
        1
    }
}
pub fn no_break(previous: char, next: char) -> bool {
    combining(next)
        || matches!(next, '\u{200c}' | '\u{200d}')
        || matches!(previous,'\u{17d2}'|'\u{1039}'|'\u{1a60}'|'\u{200d}'|'\u{0e40}'..='\u{0e44}'|'\u{0ec0}'..='\u{0ec4}')
}
pub fn closing(ch: char) -> bool {
    "、。，．！？；：」』）,.!?ーっッゃゅょャュョ។៕ฯ".contains(ch)
}
fn clause(text: &str) -> bool {
    let trimmed = text.trim_end();
    trimmed.len() < text.len()
        || trimmed
            .chars()
            .next_back()
            .is_some_and(|c| "、。，．！？；：」』）,!?។៕ฯ".contains(c))
}
pub fn wrap(text: &str, max_width: usize, language: &str) -> Vec<String> {
    let mut current = Vec::<String>::new();
    let mut current_width = 0;
    let mut lines = Vec::new();
    for piece in words(text, language) {
        let w = width(&piece);
        if !current.is_empty()
            && current_width + w > max_width
            && !piece.trim_start().chars().next().is_some_and(closing)
        {
            let mut cut = current.len();
            let mut acc = 0;
            for (i, word) in current.iter().enumerate() {
                acc += width(word);
                if acc >= max_width / 2 && clause(word) {
                    cut = i + 1;
                }
            }
            let line = current.drain(..cut).collect::<String>();
            if !line.trim().is_empty() {
                lines.push(line.trim().into());
            }
            current_width = current.iter().map(|s| width(s)).sum();
        }
        current.push(piece);
        current_width += w;
    }
    let line = current.concat();
    if !line.trim().is_empty() {
        lines.push(line.trim().into());
    }
    lines
}
pub fn words(text: &str, language: &str) -> Vec<String> {
    #[cfg(windows)]
    if let Some(pieces) = native::words(text, language) {
        return join_clusters(pieces);
    }
    #[cfg(not(windows))]
    let _ = language;
    join_clusters(text.chars().map(|c| c.to_string()).collect())
}
fn join_clusters(pieces: Vec<String>) -> Vec<String> {
    let mut joined = Vec::<String>::new();
    for piece in pieces {
        if let (Some(last), Some(first)) = (joined.last_mut(), piece.chars().next())
            && last
                .chars()
                .next_back()
                .is_some_and(|last| no_break(last, first))
        {
            last.push_str(&piece);
            continue;
        }
        joined.push(piece);
    }
    joined
}
#[cfg(windows)]
fn combining(ch: char) -> bool {
    native::combining(ch)
}
#[cfg(not(windows))]
fn combining(ch: char) -> bool {
    matches!(ch,'\u{0300}'..='\u{036f}'|'\u{0e31}'|'\u{0e34}'..='\u{0e3a}'|'\u{0e47}'..='\u{0e4e}'|'\u{0eb1}'|'\u{0eb4}'..='\u{0ebc}'|'\u{0ec8}'..='\u{0ecd}'|'\u{17b4}'..='\u{17d3}'|'\u{102b}'..='\u{103e}'|'\u{1ab0}'..='\u{1aff}'|'\u{1dc0}'..='\u{1dff}'|'\u{20d0}'..='\u{20ff}'|'\u{fe00}'..='\u{fe0f}'|'\u{fe20}'..='\u{fe2f}')
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod native {
    use std::{
        ffi::{CString, c_char, c_void},
        sync::OnceLock,
    };
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
        fn GetStringTypeW(kind: u32, text: *const u16, len: i32, types: *mut u16) -> i32;
    }
    type Open = unsafe extern "C" fn(i32, *const c_char, *const u16, i32, *mut i32) -> *mut c_void;
    type Position = unsafe extern "C" fn(*mut c_void) -> i32;
    type Close = unsafe extern "C" fn(*mut c_void);
    struct Icu {
        open: Open,
        first: Position,
        next: Position,
        status: Position,
        close: Close,
    }
    fn api() -> Option<&'static Icu> {
        static API: OnceLock<Option<Icu>> = OnceLock::new();
        API.get_or_init(|| {
            let name = "icu.dll".encode_utf16().chain(Some(0)).collect::<Vec<_>>();
            let module = unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), 0x800) };
            if module.is_null() {
                return None;
            }
            let functions = [
                c"ubrk_open",
                c"ubrk_first",
                c"ubrk_next",
                c"ubrk_getRuleStatus",
                c"ubrk_close",
            ]
            .map(|name| unsafe { GetProcAddress(module, name.as_ptr().cast()) });
            if functions.iter().any(|f| f.is_null()) {
                unsafe { FreeLibrary(module) };
                return None;
            }
            // Giữ thư viện hệ thống cùng các function pointer đến khi tiến trình kết thúc.
            Some(unsafe {
                Icu {
                    open: std::mem::transmute::<*mut c_void, Open>(functions[0]),
                    first: std::mem::transmute::<*mut c_void, Position>(functions[1]),
                    next: std::mem::transmute::<*mut c_void, Position>(functions[2]),
                    status: std::mem::transmute::<*mut c_void, Position>(functions[3]),
                    close: std::mem::transmute::<*mut c_void, Close>(functions[4]),
                }
            })
        })
        .as_ref()
    }
    struct IteratorHandle<'a> {
        raw: *mut c_void,
        api: &'a Icu,
    }
    impl Drop for IteratorHandle<'_> {
        fn drop(&mut self) {
            unsafe { (self.api.close)(self.raw) }
        }
    }
    pub fn words(text: &str, language: &str) -> Option<Vec<String>> {
        if text.is_empty() {
            return Some(Vec::new());
        }
        let api = api()?;
        let locale = CString::new(language).ok()?;
        let text = text.encode_utf16().collect::<Vec<_>>();
        let length = i32::try_from(text.len()).ok()?;
        let mut error = 0;
        let raw = unsafe { (api.open)(1, locale.as_ptr(), text.as_ptr(), length, &mut error) };
        if raw.is_null() {
            return None;
        }
        let _handle = IteratorHandle { raw, api };
        if error > 0 {
            return None;
        }
        let mut prior = unsafe { (api.first)(raw) };
        let mut cursor = 0usize;
        let mut pieces = Vec::<String>::new();
        loop {
            let end = unsafe { (api.next)(raw) };
            if end < 0 {
                break;
            }
            let start = usize::try_from(prior).ok()?;
            let end_index = usize::try_from(end).ok()?;
            if end_index > text.len() || start > end_index {
                return None;
            }
            if unsafe { (api.status)(raw) } > 0 {
                let gap = String::from_utf16(&text[cursor..start]).ok()?;
                if let Some(last) = pieces.last_mut() {
                    last.push_str(&gap);
                    pieces.push(String::from_utf16(&text[start..end_index]).ok()?);
                } else {
                    pieces.push(String::from_utf16(&text[..end_index]).ok()?);
                }
                cursor = end_index;
            }
            prior = end;
        }
        if pieces.is_empty() {
            return None;
        }
        if cursor < text.len() {
            pieces
                .last_mut()?
                .push_str(&String::from_utf16(&text[cursor..]).ok()?);
        }
        Some(pieces)
    }
    pub fn combining(ch: char) -> bool {
        let mut text = [0u16; 2];
        let len = ch.encode_utf16(&mut text).len();
        let mut types = [0u16; 2];
        unsafe {
            GetStringTypeW(4, text.as_ptr(), len as i32, types.as_mut_ptr()) != 0
                && types[0] & 5 != 0
        }
    }
}
