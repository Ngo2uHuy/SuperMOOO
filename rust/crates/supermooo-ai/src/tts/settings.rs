use serde::{Deserialize, Serialize};
use supermooo_core::{AppResult, languages};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct TtsNativeSettings {
    #[serde(alias = "backend")]
    pub backend: String,
    #[serde(alias = "port")]
    pub port: u16,
    #[serde(alias = "threads")]
    pub threads: i32,
    #[serde(alias = "device")]
    pub device: i32,
    #[serde(alias = "maxLoadedModels")]
    pub max_loaded_models: i32,
    #[serde(alias = "chunkSize")]
    pub chunk_size: i32,
    #[serde(alias = "steps")]
    pub steps: i32,
    #[serde(alias = "language")]
    pub language: String,
    #[serde(alias = "lowMemory")]
    pub low_memory: bool,
}
impl Default for TtsNativeSettings {
    fn default() -> Self {
        Self {
            backend: "cpu".into(),
            port: 18089,
            threads: std::thread::available_parallelism().map_or(1, |count| count.get().min(6))
                as i32,
            device: 0,
            max_loaded_models: 2,
            chunk_size: 600,
            steps: 32,
            language: "vi".into(),
            low_memory: false,
        }
    }
}
impl TtsNativeSettings {
    pub fn validate(&self) -> AppResult<()> {
        if !["cpu", "cuda", "vulkan"].contains(&self.backend.as_str()) {
            return Err("Chọn CPU, CUDA hoặc Vulkan.".into());
        }
        for (name, value, min, max) in [
            ("Port", i32::from(self.port), 1024, 65535),
            ("Threads", self.threads, 1, 64),
            ("Device", self.device, 0, 16),
            ("MaxLoadedModels", self.max_loaded_models, 1, 2),
            ("ChunkSize", self.chunk_size, 80, 1200),
            ("Steps", self.steps, 4, 64),
        ] {
            if !(min..=max).contains(&value) {
                return Err(format!("{name} phải từ {min} đến {max}.").into());
            }
        }
        languages::speech_code(&self.language)?;
        Ok(())
    }
}

pub struct ModelSpec {
    pub id: &'static str,
    pub folder: &'static str,
    pub file: &'static str,
    pub family: &'static str,
}
pub const MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "vieneu",
        folder: "VinaTts",
        file: "speech.vina",
        family: "vina-tts-micro",
    },
    ModelSpec {
        id: "omnivoice",
        folder: "OmniVoice",
        file: "omnivoice-q8_0.gguf",
        family: "omnivoice",
    },
    ModelSpec {
        id: "qwen3",
        folder: "Qwen3TTS",
        file: "qwen3-tts-12hz-1.7b-customvoice-q8_0.gguf",
        family: "qwen3_tts",
    },
    ModelSpec {
        id: "cosyvoice3",
        folder: "CosyVoice3",
        file: "cosyvoice3-q8_0.gguf",
        family: "cosyvoice3",
    },
    ModelSpec {
        id: "irodori",
        folder: "Irodori",
        file: "irodori-tts-v4-small-q8_0.gguf",
        family: "irodori_tts",
    },
    ModelSpec {
        id: "chatterbox",
        folder: "Chatterbox",
        file: "chatterbox-q8_0.gguf",
        family: "chatterbox",
    },
    ModelSpec {
        id: "breeze",
        folder: "Breeze",
        file: "breeze-tts-2-q8_0.gguf",
        family: "breeze_tts",
    },
];
pub const CPU_FAMILIES: &[&str] = &["qwen3", "cosyvoice3", "irodori", "chatterbox", "breeze"];
pub const RUNTIME_VERSIONS: &[&str] = &["v0.9.8", "v0.9.7", "v0.9.4", "v0.9.2"];
pub fn model_spec(family: &str) -> AppResult<&'static ModelSpec> {
    MODELS
        .iter()
        .find(|model| model.id == family)
        .ok_or_else(|| "Model TTS native không được hỗ trợ.".into())
}
