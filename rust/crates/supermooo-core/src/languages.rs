use crate::AppResult;

pub const ALL: &[(&str, &str)] = &[
    ("vi", "Tiếng Việt · Việt Nam"),
    ("en-US", "Tiếng Anh · Mỹ"),
    ("en-GB", "Tiếng Anh · Anh"),
    ("en-AU", "Tiếng Anh · Úc"),
    ("en-CA", "Tiếng Anh · Canada"),
    ("en-IN", "Tiếng Anh · Ấn Độ"),
    ("zh-CN", "Tiếng Trung · giản thể"),
    ("zh-TW", "Tiếng Trung · phồn thể"),
    ("yue", "Tiếng Quảng Đông"),
    ("ja", "Tiếng Nhật · Nhật Bản"),
    ("ko", "Tiếng Hàn · Hàn Quốc"),
    ("fr-FR", "Tiếng Pháp · Pháp"),
    ("de-DE", "Tiếng Đức · Đức"),
    ("es-ES", "Tiếng Tây Ban Nha · Tây Ban Nha"),
    ("es-MX", "Tiếng Tây Ban Nha · Mexico"),
    ("pt-BR", "Tiếng Bồ Đào Nha · Brazil"),
    ("pt-PT", "Tiếng Bồ Đào Nha · Bồ Đào Nha"),
    ("it", "Tiếng Ý · Ý"),
    ("ru", "Tiếng Nga · Nga"),
    ("ar", "Tiếng Ả Rập"),
    ("hi", "Tiếng Hindi · Ấn Độ"),
    ("th", "Tiếng Thái · Thái Lan"),
    ("id", "Tiếng Indonesia"),
    ("ms", "Tiếng Mã Lai · Malaysia"),
    ("tl", "Tiếng Filipino · Philippines"),
    ("tr", "Tiếng Thổ Nhĩ Kỳ"),
    ("nl", "Tiếng Hà Lan"),
    ("pl", "Tiếng Ba Lan"),
    ("uk", "Tiếng Ukraina"),
    ("sv", "Tiếng Thụy Điển"),
    ("da", "Tiếng Đan Mạch"),
    ("fi", "Tiếng Phần Lan"),
    ("el", "Tiếng Hy Lạp"),
    ("cs", "Tiếng Séc"),
    ("ro", "Tiếng Romania"),
    ("hu", "Tiếng Hungary"),
    ("he", "Tiếng Hebrew · Israel"),
    ("fa", "Tiếng Ba Tư · Iran"),
    ("bn", "Tiếng Bengali"),
    ("ta", "Tiếng Tamil"),
    ("te", "Tiếng Telugu"),
    ("ur", "Tiếng Urdu · Pakistan"),
    ("sw", "Tiếng Swahili"),
];

pub fn locale_code(value: &str) -> AppResult<String> {
    let mut value = value.trim();
    if value.ends_with(')')
        && let Some((_, code)) = value.rsplit_once('(')
    {
        value = &code[..code.len() - 1];
    }
    let value = value.replace('_', "-");
    if value.is_empty() || value.eq_ignore_ascii_case("auto") || value.eq_ignore_ascii_case("none")
    {
        return Ok("auto".into());
    }
    let parts: Vec<_> = value.split('-').collect();
    if !(2..=3).contains(&parts[0].len())
        || !parts[0].bytes().all(|byte| byte.is_ascii_alphabetic())
        || parts[1..].iter().any(|part| {
            !(2..=8).contains(&part.len()) || !part.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
    {
        return Err("Chọn ngôn ngữ hoặc nhập mã như en-US, ja, ko.".into());
    }
    Ok(parts
        .iter()
        .enumerate()
        .map(|(at, part)| {
            if at == 0 {
                part.to_ascii_lowercase()
            } else if part.len() == 2 {
                part.to_ascii_uppercase()
            } else {
                let mut part = part.to_ascii_lowercase();
                part[..1].make_ascii_uppercase();
                part
            }
        })
        .collect::<Vec<_>>()
        .join("-"))
}
pub fn text_language(value: &str) -> AppResult<String> {
    let code = locale_code(value)?;
    if code == "auto" {
        return Ok("ngôn ngữ nguồn tự nhận diện".into());
    }
    let primary = code.split('-').next().unwrap_or(&code);
    let name = ALL
        .iter()
        .find(|(locale, _)| *locale == code)
        .or_else(|| {
            ALL.iter()
                .find(|(locale, _)| locale.split('-').next() == Some(primary))
        })
        .map_or(code.as_str(), |(_, name)| *name);
    Ok(format!("{name} [{code}]"))
}
pub fn speech_code(value: &str) -> AppResult<String> {
    let locale = locale_code(value)?;
    let speech = match locale.split('-').next().unwrap_or("auto") {
        "tl" => "fil",
        "ar" => "arb",
        "cmn" => "zh",
        "nb" => "no",
        "iw" => "he",
        primary => primary,
    };
    if speech == "auto"
        || ALL.iter().any(|(code, _)| {
            let primary = code.split('-').next().unwrap_or(code);
            (match primary {
                "tl" => "fil",
                "ar" => "arb",
                primary => primary,
            }) == speech
        })
    {
        Ok(speech.into())
    } else {
        Err(format!("Giọng native chưa hỗ trợ mã ngôn ngữ: {speech}.").into())
    }
}
pub fn sample_text(value: &str) -> AppResult<&'static str> {
    Ok(match speech_code(value)?.as_str() {
        "vi" => "Xin chào. Chào mừng bạn đến với Video Studio.",
        "ja" => "こんにちは。ビデオスタジオへようこそ。",
        "ko" => "안녕하세요. 비디오 스튜디오에 오신 것을 환영합니다.",
        "zh" => "你好，欢迎来到视频工作室。",
        "yue" => "你好，歡迎來到視頻工作室。",
        "fr" => "Bonjour. Bienvenue dans notre studio vidéo.",
        "de" => "Hallo. Willkommen in unserem Videostudio.",
        "es" => "Hola. Bienvenido a nuestro estudio de vídeo.",
        "pt" => "Olá. Bem-vindo ao nosso estúdio de vídeo.",
        "ru" => "Здравствуйте. Добро пожаловать в нашу видеостудию.",
        "it" => "Ciao. Benvenuti nel nostro studio video.",
        "id" => "Halo. Selamat datang di studio video kami.",
        "th" => "สวัสดี ยินดีต้อนรับสู่สตูดิโอวิดีโอของเรา",
        "tr" => "Merhaba. Video stüdyomuza hoş geldiniz.",
        _ => "Hello. Welcome to Video Studio.",
    })
}
pub fn anchor_tail(value: &str) -> AppResult<&'static str> {
    if locale_code(value)? == "zh-TW" {
        return Ok("今天我們要用新的功能，為大家簡單又清楚地介紹，怎麼讓影片製作變得更加輕鬆。");
    }
    Ok(match speech_code(value)?.as_str() {
        "vi" => {
            " Hôm nay chúng tôi sẽ giới thiệu cách dùng các tính năng mới để làm video dễ dàng và nhanh chóng hơn."
        }
        "ja" => {
            "今日は新しい機能を使って、皆さんの動画作りをもっと簡単にする方法を、分かりやすくご紹介します。"
        }
        "ko" => {
            " 오늘은 새로운 기능으로 영상을 더 쉽고 빠르게 만드는 방법을 알기 쉽게 소개해 드리겠습니다."
        }
        "zh" => "今天我们要用新的功能，为大家简单又清楚地介绍，怎么让视频制作变得更加轻松。",
        "fr" => {
            " Aujourd'hui, nous allons vous montrer comment créer vos vidéos plus facilement grâce à nos nouvelles fonctionnalités."
        }
        "de" => {
            " Heute zeigen wir Ihnen, wie Sie mit unseren neuen Funktionen ganz einfach bessere Videos erstellen."
        }
        "es" => {
            " Hoy te mostraremos cómo crear tus vídeos de forma más sencilla con nuestras nuevas funciones."
        }
        "pt" => {
            " Hoje vamos mostrar como criar seus vídeos com mais facilidade usando os nossos novos recursos."
        }
        "ru" => " Сегодня мы покажем, как с помощью новых функций создавать видео быстрее и проще.",
        "it" => {
            " Oggi vi mostreremo come creare i vostri video più facilmente con le nostre nuove funzioni."
        }
        "id" => {
            " Hari ini kami akan menunjukkan cara membuat video dengan lebih mudah menggunakan fitur-fitur baru kami."
        }
        "th" => " วันนี้เราจะแนะนำวิธีใช้ฟีเจอร์ใหม่เพื่อสร้างวิดีโอได้ง่ายขึ้นกว่าเดิม",
        "tr" => {
            " Bugün yeni özelliklerimizle videolarınızı nasıl daha kolay hazırlayabileceğinizi göstereceğiz."
        }
        _ => " Today we will show you how to create your videos more easily with our new features.",
    })
}
pub fn anchor_text(value: &str) -> AppResult<String> {
    Ok(format!(
        "{}{}",
        if locale_code(value)? == "zh-TW" {
            "你好，歡迎來到視頻工作室。"
        } else {
            sample_text(value)?
        },
        anchor_tail(value)?
    ))
}
pub fn script_matches(text: &str, language: &str) -> AppResult<bool> {
    let locale = locale_code(language)?;
    let code = locale.split('-').next().unwrap_or("auto");
    if code == "auto" || text.trim().is_empty() {
        return Ok(true);
    }
    let mut hangul = false;
    let mut kana = false;
    let mut han = false;
    for ch in text.chars() {
        match ch {
            '\u{ac00}'..='\u{d7a3}' | '\u{1100}'..='\u{11ff}' | '\u{3130}'..='\u{318f}' => {
                hangul = true
            }
            '\u{3040}'..='\u{30ff}' => kana = true,
            '\u{4e00}'..='\u{9fff}' | '\u{3400}'..='\u{4dbf}' => han = true,
            _ => {}
        }
    }
    Ok(match code {
        "ko" => hangul,
        "ja" => (kana || han) && !hangul,
        "zh" | "yue" => han && !kana && !hangul,
        _ => !hangul && !kana && !han,
    })
}
