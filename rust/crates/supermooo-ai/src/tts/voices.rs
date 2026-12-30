use super::{routing, runtime::NativeTtsRuntime};
use serde::Serialize;
use std::{path::PathBuf, sync::Arc};
use supermooo_core::{AppResult, languages};
use supermooo_data::voices::VoiceProfileStore;

#[derive(Clone, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct NativeVoice {
    pub id: String,
    pub name: String,
    pub gender: String,
    pub locale: String,
    pub language: String,
    pub designed: bool,
    pub cloned: bool,
    pub instruct: Option<String>,
    pub seed: Option<i32>,
    pub voice_ref: Option<PathBuf>,
    pub reference_text: Option<String>,
}
impl NativeVoice {
    fn plain(id: String, name: String, gender: &str, locale: &str, language: &str) -> Self {
        Self {
            id,
            name,
            gender: gender.into(),
            locale: locale.into(),
            language: language.into(),
            designed: false,
            cloned: false,
            instruct: None,
            seed: None,
            voice_ref: None,
            reference_text: None,
        }
    }
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceInfo {
    pub id: String,
    pub provider_id: String,
    pub name: String,
    pub locale: String,
    pub gender: String,
    pub is_cloned: bool,
}
impl NativeVoice {
    pub fn info(&self, family: &str) -> VoiceInfo {
        VoiceInfo {
            id: self.id.clone(),
            provider_id: format!("native.{family}"),
            name: self.name.clone(),
            locale: self.locale.clone(),
            gender: self.gender.clone(),
            is_cloned: self.cloned,
        }
    }
}
#[derive(Clone)]
pub struct NativeVoices {
    pub runtime: Arc<NativeTtsRuntime>,
    pub profiles: VoiceProfileStore,
}
impl NativeVoices {
    pub async fn list(&self, family: &str, language: Option<&str>) -> AppResult<Vec<VoiceInfo>> {
        let (voices, family, language) =
            (self.clone(), family.to_owned(), language.map(str::to_owned));
        tokio::task::spawn_blocking(move || {
            let settings = voices.runtime.effective_settings()?;
            if !["vieneu", "omnivoice"].contains(&family.as_str())
                && !voices.runtime.installed(&family, &settings)
            {
                return Ok(Vec::new());
            }
            Ok(voices
                .load(&family, language.as_deref())?
                .iter()
                .filter(|voice| family != "vieneu" || !voice.designed)
                .map(|voice| voice.info(&family))
                .collect())
        })
        .await?
    }
    pub fn load(&self, family: &str, language: Option<&str>) -> AppResult<Vec<NativeVoice>> {
        super::settings::model_spec(family)?;
        let provider = format!("native.{family}");
        let mut voices = match family {
            "vieneu" => self.vieneu()?,
            "qwen3" => routing::QWEN_SPEAKERS
                .iter()
                .map(|(id, gender, _, name)| {
                    let mut voice = NativeVoice::plain(
                        format!("cpp_qwen3_{id}"),
                        format!("Qwen3 · {name}"),
                        gender,
                        "auto",
                        "auto",
                    );
                    voice.seed = Some(42);
                    voice
                })
                .collect(),
            "omnivoice" | "cosyvoice3" | "irodori" | "chatterbox" | "breeze" => {
                self.reference(family)?
            }
            _ => return Err("Model TTS native không được hỗ trợ.".into()),
        };
        if let Some(language) = language
            && languages::locale_code(language)? != "auto"
        {
            let requested = languages::locale_code(language)?;
            let exact = voices.iter().any(|voice| voice.locale == requested);
            let speech = languages::speech_code(&requested)?;
            if !routing::supports(&provider, &speech) {
                return Ok(Vec::new());
            }
            voices.retain(|voice| {
                voice.cloned
                    || voice.language == "auto"
                    || voice.locale == requested
                    || (!exact && voice.language == speech)
            });
        }
        Ok(voices)
    }
    fn vieneu(&self) -> AppResult<Vec<NativeVoice>> {
        let mut voices = super::vina::PRESETS
            .iter()
            .map(|(id, name, gender)| {
                NativeVoice::plain(
                    format!("cpp_vieneu_{id}"),
                    format!("Vina · {name}"),
                    gender,
                    "vi-VN",
                    "vi",
                )
            })
            .collect::<Vec<_>>();
        for gender in ["male", "female"] {
            let mut voice = international("auto", "Quốc tế", gender)?;
            voice.id = format!("cpp_vieneu_international_{gender}");
            voice.locale = "vi-VN".into();
            voice.language = "vi".into();
            voices.push(voice);
        }
        for profile in self.profiles.list(routing::OMNIVOICE)? {
            if let Some(id) = profile.id.strip_prefix("cpp_omni_clone_")
                && let Some(reference) = profile.ref_path.map(PathBuf::from)
                && reference.is_file()
            {
                let mut voice = NativeVoice::plain(
                    format!("cpp_vieneu_clone_{id}"),
                    format!("Vina · {}", profile.name),
                    profile.gender.as_deref().unwrap_or(""),
                    "vi-VN",
                    "vi",
                );
                voice.cloned = true;
                voice.voice_ref = Some(reference);
                voices.push(voice);
            }
        }
        Ok(voices)
    }
    fn reference(&self, family: &str) -> AppResult<Vec<NativeVoice>> {
        let prefix = match family {
            "cosyvoice3" => "cpp_cosy_",
            "irodori" => "cpp_irodori_",
            "chatterbox" => "cpp_chatterbox_",
            "breeze" => "cpp_breeze_",
            _ => "cpp_omni_",
        };
        let title = match family {
            "cosyvoice3" => "CosyVoice3",
            "irodori" => "Irodori",
            "chatterbox" => "Chatterbox",
            "breeze" => "Breeze TTS 2",
            _ => "",
        };
        let mut voices = Vec::new();
        for (locale, name) in languages::ALL.iter().filter(|(locale, _)| *locale != "vi") {
            let speech = languages::speech_code(locale)?;
            if family != "omnivoice" && !routing::supports(&format!("native.{family}"), &speech) {
                continue;
            }
            for gender in ["male", "female"] {
                let mut voice = international(locale, name, gender)?;
                voice.id = format!(
                    "{prefix}{}",
                    voice
                        .id
                        .strip_prefix("cpp_omni_")
                        .ok_or("ID giọng quốc tế không hợp lệ.")?
                );
                if !title.is_empty() {
                    voice.name = format!("{title} · {}", voice.name);
                }
                voices.push(voice);
            }
        }
        if ["omnivoice", "cosyvoice3"].contains(&family) {
            for gender in ["male", "female"] {
                let mut voice = international("auto", "Quốc tế", gender)?;
                voice.id = format!("{prefix}international_{gender}");
                if !title.is_empty() {
                    voice.name = format!("{title} · {}", voice.name);
                }
                voices.push(voice);
            }
        }
        for profile in self.profiles.list(routing::OMNIVOICE)? {
            let Some(reference) = profile
                .ref_path
                .filter(|path| std::path::Path::new(path).is_file())
            else {
                continue;
            };
            if family == "breeze" && profile.ref_text.as_ref().is_none_or(|text| text.is_empty()) {
                continue;
            }
            let locale = profile.language.as_deref().unwrap_or("auto");
            let id = if family == "omnivoice" {
                profile.id.clone()
            } else {
                format!(
                    "{prefix}{}",
                    profile
                        .id
                        .strip_prefix("cpp_omni_")
                        .filter(|_| profile.id.starts_with("cpp_omni_clone_"))
                        .map_or_else(|| format!("clone_{}", profile.id), str::to_owned)
                )
            };
            let speech = if family == "omnivoice" {
                "auto".into()
            } else {
                languages::speech_code(locale)?
            };
            let mut voice = NativeVoice::plain(
                id,
                if title.is_empty() {
                    profile.name
                } else {
                    format!("{title} · {}", profile.name)
                },
                profile.gender.as_deref().unwrap_or(""),
                locale,
                &speech,
            );
            voice.cloned = true;
            voice.voice_ref = Some(reference.into());
            voice.reference_text = profile.ref_text;
            voices.push(voice);
        }
        Ok(voices)
    }
}
fn international(locale: &str, name: &str, gender: &str) -> AppResult<NativeVoice> {
    let mut voice = NativeVoice::plain(
        routing::international_id(locale, gender),
        format!("{name} · {}", if gender == "female" { "Nữ" } else { "Nam" }),
        gender,
        locale,
        &languages::speech_code(locale)?,
    );
    voice.designed = true;
    voice.seed = Some(if gender == "male" { 42 } else { 43 });
    let accent = accent(locale);
    voice.instruct = Some(format!(
        "{gender}, young adult, moderate pitch{}",
        if accent.is_empty() {
            String::new()
        } else {
            format!(", {accent}")
        }
    ));
    Ok(voice)
}
pub fn accent(locale: &str) -> &'static str {
    match locale {
        "en-US" => "american accent",
        "en-GB" => "british accent",
        "en-AU" => "australian accent",
        "en-CA" => "canadian accent",
        "en-IN" => "indian accent",
        _ => "",
    }
}
