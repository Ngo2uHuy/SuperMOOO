use super::MusicTrack;
use serde::Deserialize;
use std::{
    fmt::Write,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
use supermooo_core::{AppResult, platform};

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Receipt {
    submitted: bool,
    remote_id: Option<String>,
}

pub(super) struct CachedMusic {
    pub audio_path: Option<PathBuf>,
    pub remote_id: Option<String>,
}

pub(super) struct Request<'a> {
    pub track: &'a MusicTrack,
    pub model: Option<&'a str>,
    pub source_hash: Option<&'a str>,
}

impl Request<'_> {
    pub fn project_key(&self) -> AppResult<String> {
        let track = self.track;
        let path = track
            .source_audio_path
            .as_deref()
            .map(Path::to_string_lossy);
        let source_hash = self.source_hash.map(str::to_ascii_lowercase);
        let request = self
            .fields(path.as_deref(), self.model)
            .map(|(name, value)| {
                let camel = name[..1].to_ascii_lowercase() + &name[1..];
                format!("    \"{camel}\": {value}")
            });
        let json = format!(
            "{{\r\n  \"request\": {{\r\n{}\r\n  }},\r\n  \"sourceHash\": {}\r\n}}",
            request.join(",\r\n"),
            quoted(source_hash.as_deref()),
        );
        digest(&json)
    }

    pub fn cache(
        &self,
        directory: &Path,
        model: &str,
        endpoint: Option<&str>,
        thinking: bool,
    ) -> AppResult<Option<CachedMusic>> {
        let primary = self.read_receipt(directory, model, endpoint, thinking)?;
        if primary.is_some() || endpoint.is_some() {
            return Ok(primary);
        }
        // WPF có đọc sổ tác vụ cloud được tạo với tuỳ chọn ACE-Step cũ.
        self.read_receipt(directory, model, None, true)
    }

    fn read_receipt(
        &self,
        directory: &Path,
        model: &str,
        endpoint: Option<&str>,
        thinking: bool,
    ) -> AppResult<Option<CachedMusic>> {
        let request = self
            .fields(None, Some(model))
            .map(|(name, value)| format!("\"{name}\":{value}"));
        let json = format!(
            "{{\"Request\":{{{}}},\"sourceHash\":{},\"Endpoint\":{},\"AceStepThinking\":{thinking},\"Version\":1}}",
            request.join(","),
            quoted(self.source_hash),
            quoted(Some(endpoint.unwrap_or("official"))),
        );
        let stem = directory.join(digest(&json)?);
        let file = match File::open(stem.with_extension("json")) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        file.take(8193).read_to_end(&mut bytes)?;
        if bytes.len() > 8192 {
            return Err("Sổ tác vụ nhạc WPF vượt giới hạn dung lượng.".into());
        }
        let receipt: Receipt = serde_json::from_slice(&bytes).map_err(
            |_| "Sổ tác vụ nhạc WPF không hợp lệ. Kiểm tra tác vụ cũ trước khi tạo lại.",
        )?;
        if !receipt.submitted {
            return Ok(None);
        }
        let audio_path = stem.with_extension("mp3");
        Ok(Some(CachedMusic {
            audio_path: audio_path.is_file().then_some(audio_path),
            remote_id: receipt
                .remote_id
                .filter(|id| !id.trim().is_empty() && id.len() <= 512),
        }))
    }

    fn fields(&self, path: Option<&str>, model: Option<&str>) -> [(&'static str, String); 9] {
        let track = self.track;
        [
            ("Provider", quoted(Some(&track.provider_id))),
            ("Prompt", quoted(Some(&track.prompt))),
            ("Lyrics", quoted(Some(&track.lyrics))),
            (
                "DurationSeconds",
                (track.requested_duration_seconds.round_ties_even() as i64).to_string(),
            ),
            ("Instrumental", track.instrumental.to_string()),
            ("ReferenceAudioPath", quoted(path)),
            ("Strength", strength(track.strength)),
            (
                "Seed",
                track
                    .seed
                    .map_or_else(|| "null".into(), |seed| seed.to_string()),
            ),
            ("Model", quoted(model)),
        ]
    }
}

fn digest(json: &str) -> AppResult<String> {
    Ok(platform::sha256(json.as_bytes())?.to_ascii_lowercase())
}

// Dữ liệu WPF băm JSON System.Text.Json với bộ mã hóa mặc định.
fn quoted(value: Option<&str>) -> String {
    let Some(value) = value else {
        return "null".into();
    };
    let mut result = String::with_capacity(value.len() + 2);
    result.push('"');
    for unit in value.encode_utf16() {
        if unit <= 0x7f {
            match unit as u8 {
                b'\\' => result.push_str("\\\\"),
                b'\t' => result.push_str("\\t"),
                b'\n' => result.push_str("\\n"),
                b'\r' => result.push_str("\\r"),
                8 => result.push_str("\\b"),
                12 => result.push_str("\\f"),
                byte @ b' '..=b'~'
                    if !matches!(byte, b'"' | b'&' | b'\'' | b'+' | b'<' | b'>' | b'`') =>
                {
                    result.push(char::from(byte))
                }
                _ => write!(result, "\\u{unit:04X}").expect("String write"),
            }
        } else {
            write!(result, "\\u{unit:04X}").expect("String write");
        }
    }
    result.push('"');
    result
}

fn strength(value: f64) -> String {
    if value > 0.0 && value < 0.0001 {
        let scientific = format!("{value:e}");
        let (mantissa, exponent) = scientific.split_once("e-").expect("negative exponent");
        return format!("{mantissa}E-{exponent:0>2}");
    }
    value.to_string()
}
