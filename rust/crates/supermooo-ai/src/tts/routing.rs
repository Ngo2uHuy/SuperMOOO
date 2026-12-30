use supermooo_core::{AppResult, languages};

pub const VIENEU: &str = "native.vieneu";
pub const OMNIVOICE: &str = "native.omnivoice";
pub const SUPERTONIC: &str = "native.supertonic";
pub const QWEN3: &str = "native.qwen3";
pub const COSY: &str = "native.cosyvoice3";
pub const IRODORI: &str = "native.irodori";
pub const CHATTERBOX: &str = "native.chatterbox";
pub const BREEZE: &str = "native.breeze";
pub const NATIVES: &[&str] = &[VIENEU, IRODORI, QWEN3, COSY, CHATTERBOX, BREEZE, OMNIVOICE];
pub const DEFAULTS: &[(&str, &str)] = &[
    ("vi", VIENEU),
    ("ja", IRODORI),
    ("ko", QWEN3),
    ("zh", COSY),
    ("zh-TW", BREEZE),
    ("yue", COSY),
    ("en", CHATTERBOX),
    ("*", OMNIVOICE),
];
pub const QWEN_SPEAKERS: &[(&str, &str, &str, &str)] = &[
    ("vivian", "female", "zh", "Vivian · Nữ trẻ, trong (Trung)"),
    ("serena", "female", "zh", "Serena · Nữ ấm, dịu (Trung)"),
    ("uncle_fu", "male", "zh", "Uncle Fu · Nam trầm (Trung)"),
    (
        "dylan",
        "male",
        "zh",
        "Dylan · Nam trẻ (Trung, giọng Bắc Kinh)",
    ),
    ("eric", "male", "zh", "Eric · Nam (Trung, giọng Thành Đô)"),
    ("ryan", "male", "en", "Ryan · Nam (Anh)"),
    ("aiden", "male", "en", "Aiden · Nam (Anh–Mỹ)"),
    ("ono_anna", "female", "ja", "Ono Anna · Nữ (Nhật)"),
    ("sohee", "female", "ko", "Sohee · Nữ (Hàn)"),
];
pub fn supports(provider: &str, speech: &str) -> bool {
    if speech == "auto" {
        return true;
    }
    match provider {
        VIENEU => speech == "vi",
        QWEN3 => ["zh", "en", "ja", "ko", "de", "fr", "ru", "pt", "es", "it"].contains(&speech),
        COSY => ["zh", "en", "ja", "ko", "de", "es", "fr", "it", "ru", "yue"].contains(&speech),
        IRODORI => speech == "ja",
        CHATTERBOX => speech == "en",
        BREEZE => matches!(speech, "zh" | "en"),
        _ => true,
    }
}
pub fn pick(language: &str) -> AppResult<&'static str> {
    let locale = languages::locale_code(language)?;
    let speech = languages::speech_code(&locale)?;
    Ok(DEFAULTS
        .iter()
        .find_map(|(key, provider)| (*key == locale).then_some(*provider))
        .or_else(|| {
            DEFAULTS
                .iter()
                .find_map(|(key, provider)| (*key == speech).then_some(*provider))
        })
        .unwrap_or(OMNIVOICE))
}
pub fn provider_for(voice: &str) -> Option<&'static str> {
    [
        ("cpp_vieneu_", VIENEU),
        ("cpp_omni_", OMNIVOICE),
        ("cpp_supertonic_", SUPERTONIC),
        ("cpp_qwen3_", QWEN3),
        ("cpp_cosy_", COSY),
        ("cpp_irodori_", IRODORI),
        ("cpp_chatterbox_", CHATTERBOX),
        ("cpp_breeze_", BREEZE),
        ("edge:", "edge"),
        ("openai_", "openai"),
        ("gemini_", "gemini"),
        ("elevenlabs_", "elevenlabs"),
        ("google_", "google"),
    ]
    .into_iter()
    .find(|(prefix, _)| voice.starts_with(prefix))
    .map(|(_, provider)| provider)
}
pub fn vieneu_voice(female: bool) -> &'static str {
    if female {
        "cpp_vieneu_ngoc_huyen"
    } else {
        "cpp_vieneu_minh_quan_pro"
    }
}
pub fn migrate(engine: Option<&str>, voice: &str, role: &str) -> AppResult<(String, String)> {
    let voice = voice.trim();
    if let Some(provider) = provider_for(voice) {
        return Ok((provider.into(), voice.into()));
    }
    let parts: Vec<_> = voice.split('-').collect();
    if parts.len() == 3
        && (2..=3).contains(&parts[0].len())
        && parts[0].bytes().all(|b| b.is_ascii_lowercase())
        && parts[1].len() == 2
        && parts[1].bytes().all(|b| b.is_ascii_uppercase())
        && parts[2].ends_with("Neural")
        && parts[2].chars().all(|ch| ch.is_alphanumeric() || ch == '_')
    {
        return Ok(("edge".into(), format!("edge:{voice}")));
    }
    let engine = engine.unwrap_or("").trim().to_ascii_lowercase();
    let provider = match engine.as_str() {
        "omnivoice_cpp" | OMNIVOICE => OMNIVOICE,
        "openai_tts" | "openai" => "openai",
        "gemini_tts" | "gemini" => "gemini",
        "elevenlabs_tts" | "elevenlabs" => "elevenlabs",
        "google_tts" | "google" => "google",
        _ => VIENEU,
    };
    if provider == OMNIVOICE && !voice.is_empty() {
        return Err(
            "Chọn giọng quốc tế hoặc clone OmniVoice đã lưu; mẫu clone cần WAV và transcript."
                .into(),
        );
    }
    if ["openai", "gemini", "elevenlabs", "google"].contains(&provider) && !voice.is_empty() {
        return Ok((provider.into(), format!("{provider}_{voice}")));
    }
    let lower = voice.to_lowercase();
    let female = role == "guest"
        || [
            "phuong", "huyen", "ngan", "hoaimy", "jenny", "maichi", "trang", "hamy", "mai", "thao",
            "aria",
        ]
        .iter()
        .any(|hint| lower.contains(hint));
    Ok((VIENEU.into(), vieneu_voice(female).into()))
}
pub fn international_id(locale: &str, gender: &str) -> String {
    format!(
        "cpp_omni_{}_{}",
        locale.to_lowercase().replace('-', "_"),
        gender
    )
}
pub fn voice_for(provider: &str, locale: &str, female: bool) -> AppResult<Option<String>> {
    let gender = if female { "female" } else { "male" };
    let speech = languages::speech_code(locale)?;
    Ok(Some(match provider {
        VIENEU => vieneu_voice(female).into(),
        QWEN3 => {
            let speaker = QWEN_SPEAKERS
                .iter()
                .find(|(_, sex, language, _)| *language == speech && *sex == gender)
                .map(|(id, _, _, _)| *id)
                .unwrap_or(match (speech.as_str(), gender) {
                    ("ko" | "ja", "male") => "aiden",
                    ("en", "female") => "serena",
                    (_, "female") => "serena",
                    _ => "ryan",
                });
            format!("cpp_qwen3_{speaker}")
        }
        IRODORI => format!("cpp_irodori_ja_{gender}"),
        COSY | CHATTERBOX | BREEZE | OMNIVOICE => {
            let selected = languages::ALL
                .iter()
                .find(|(code, _)| *code != "vi" && *code == locale)
                .or_else(|| {
                    languages::ALL.iter().find(|(code, _)| {
                        *code != "vi"
                            && languages::speech_code(code).is_ok_and(|code| code == speech)
                    })
                });
            let suffix = selected.map_or_else(
                || format!("international_{gender}"),
                |(code, _)| format!("{}_{gender}", code.to_lowercase().replace('-', "_")),
            );
            let prefix = match provider {
                COSY => "cpp_cosy_",
                CHATTERBOX => "cpp_chatterbox_",
                BREEZE => "cpp_breeze_",
                _ => "cpp_omni_",
            };
            format!("{prefix}{suffix}")
        }
        _ => return Ok(None),
    }))
}
