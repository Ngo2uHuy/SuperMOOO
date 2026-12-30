pub const PROVIDERS: &[&str] = &[
    "openai",
    "gemini",
    "groq",
    "openrouter",
    "deepseek",
    "hf",
    "anthropic",
    "elevenlabs",
    "google",
    "openai_compat",
    "pollinations",
    "stability",
    "ace-step",
];
#[derive(Clone, serde::Serialize)]
pub struct ApiKeyCheck {
    pub ok: bool,
    pub message: String,
}
impl ApiKeyCheck {
    pub fn status(&self) -> &'static str {
        if self.ok { "ok" } else { "invalid_format" }
    }
}
pub fn validate(provider: &str, key: &str) -> ApiKeyCheck {
    let invalid = |message: String| ApiKeyCheck { ok: false, message };
    if key.trim().is_empty() {
        return invalid("Key trống.".into());
    }
    if key.chars().any(char::is_whitespace) {
        return invalid("Key chứa khoảng trắng.".into());
    }
    let prefixed = |prefix: &str, name: &str| {
        if key.starts_with(prefix) && key.encode_utf16().count() >= prefix.len() + 8 {
            ApiKeyCheck {
                ok: true,
                message: "Định dạng hợp lệ.".into(),
            }
        } else {
            invalid(format!("Key {name} phải bắt đầu bằng \"{prefix}\"."))
        }
    };
    match provider.to_ascii_lowercase().as_str() {
        "google" | "gemini" => {
            let google = key.strip_prefix("AIza").is_some_and(|tail| {
                tail.len() == 35
                    && tail
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            });
            let gemini = key.strip_prefix("AQ.").is_some_and(|tail| {
                tail.len() >= 20
                    && tail
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
            });
            if google || gemini {
                ApiKeyCheck {
                    ok: true,
                    message: "Định dạng hợp lệ.".into(),
                }
            } else {
                invalid(if provider.eq_ignore_ascii_case("google") {
                    "Key Google Cloud phải có dạng \"AIza\" + 35 ký tự.".into()
                } else {
                    "Key Gemini phải có dạng \"AIza\" + 35 ký tự hoặc \"AQ.\" + chuỗi từ 20 ký tự."
                        .into()
                })
            }
        }
        "openrouter" => prefixed("sk-or-", "OpenRouter"),
        "anthropic" => prefixed("sk-ant-", "Anthropic"),
        "openai" | "deepseek" => prefixed("sk-", provider),
        "groq" => prefixed("gsk_", "Groq"),
        "hf" => prefixed("hf_", "Hugging Face"),
        _ => {
            if key.encode_utf16().count() >= 8 {
                ApiKeyCheck {
                    ok: true,
                    message: "Định dạng hợp lệ.".into(),
                }
            } else {
                invalid("Key quá ngắn (tối thiểu 8 ký tự).".into())
            }
        }
    }
}
