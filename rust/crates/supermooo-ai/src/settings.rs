#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct AiModelsSettings {
    #[serde(alias = "textProvider")]
    pub text_provider: String,
    #[serde(alias = "textModel")]
    pub text_model: String,
    #[serde(alias = "asrBackend")]
    pub asr_backend: String,
    #[serde(alias = "asrModel")]
    pub asr_model: String,
    #[serde(alias = "translator")]
    pub translator: String,
    #[serde(alias = "ttsProvider")]
    pub tts_provider: String,
    #[serde(alias = "ttsVoice")]
    pub tts_voice: String,
    #[serde(alias = "ttsModel")]
    pub tts_model: String,
    #[serde(alias = "openAiCompatUrl")]
    pub open_ai_compat_url: String,
    #[serde(alias = "openAiTtsUrl")]
    pub open_ai_tts_url: String,
    #[serde(alias = "localLlmUrl")]
    pub local_llm_url: String,
}
impl Default for AiModelsSettings {
    fn default() -> Self {
        Self {
            text_provider: "gemini".into(),
            text_model: "gemini-3.8-flash".into(),
            asr_backend: "local.whisper".into(),
            asr_model: "turbo".into(),
            translator: "auto".into(),
            tts_provider: "native.vieneu".into(),
            tts_voice: "cpp_vieneu_minh_quan_pro".into(),
            tts_model: String::new(),
            open_ai_compat_url: "https://api.openai.com/v1".into(),
            open_ai_tts_url: String::new(),
            local_llm_url: "http://127.0.0.1:11434/v1".into(),
        }
    }
}
impl AiModelsSettings {
    pub fn validate_asr(&mut self) -> supermooo_core::AppResult<()> {
        let provider = crate::asr::AsrProvider::parse(&self.asr_backend)?;
        self.asr_backend = provider.id().into();
        self.asr_model = self.asr_model.trim().into();
        if self.asr_model.is_empty() {
            self.asr_model = provider.default_model().into();
        }
        if self.asr_model.len() > 512 || self.asr_model.chars().any(char::is_control) {
            return Err("Nhập model ASR hợp lệ (tối đa 512 byte).".into());
        }
        Ok(())
    }

    pub fn validate_tts(&mut self) -> supermooo_core::AppResult<()> {
        self.tts_provider = self.tts_provider.trim().to_ascii_lowercase();
        self.tts_voice = self.tts_voice.trim().into();
        self.tts_model = self.tts_model.trim().into();
        self.open_ai_tts_url = self.open_ai_tts_url.trim().trim_end_matches('/').into();
        if !crate::tts::routing::NATIVES.contains(&self.tts_provider.as_str())
            && !crate::tts::cloud::is_cloud(&self.tts_provider)
            && self.tts_provider != crate::tts::routing::SUPERTONIC
            && self.tts_provider != "edge"
        {
            return Err("Provider TTS không được hỗ trợ.".into());
        }
        if !self.open_ai_tts_url.is_empty() {
            let url = reqwest::Url::parse(&self.open_ai_tts_url)
                .map_err(|_| "URL OpenAI TTS không hợp lệ.")?;
            if !matches!(url.scheme(), "http" | "https")
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(
                    "URL OpenAI TTS phải là HTTP/HTTPS, không chứa tài khoản, query hoặc fragment."
                        .into(),
                );
            }
        }
        Ok(())
    }
    pub fn validate_text(&mut self) -> supermooo_core::AppResult<()> {
        self.text_provider = self.text_provider.trim().to_ascii_lowercase();
        self.text_model = self.text_model.trim().into();
        self.translator = self.translator.trim().to_ascii_lowercase();
        if !crate::llm::SPECS
            .iter()
            .any(|spec| spec.id == self.text_provider)
        {
            return Err("Provider LLM không được hỗ trợ.".into());
        }
        if self.text_model.is_empty() || self.text_model.len() > 512 {
            return Err("Nhập tên model LLM hợp lệ (tối đa 512 byte).".into());
        }
        if !matches!(
            self.translator.as_str(),
            "auto" | "local-mt" | "llm" | "google-free"
        ) {
            return Err("Bộ dịch không được hỗ trợ.".into());
        }
        for value in [&mut self.open_ai_compat_url, &mut self.local_llm_url] {
            *value = value.trim().trim_end_matches('/').into();
            let url = reqwest::Url::parse(value).map_err(|_| "URL LLM không hợp lệ.")?;
            if !matches!(url.scheme(), "http" | "https")
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(
                    "URL LLM phải là HTTP/HTTPS, không chứa tài khoản, query hoặc fragment.".into(),
                );
            }
        }
        Ok(())
    }
}
