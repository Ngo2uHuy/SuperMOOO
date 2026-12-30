use super::{Backend, Events};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_ai::{
    llm::{ChatMessage, ChatRole, LlmRequest},
    tts::native::TtsRequest,
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
    platform,
};
use supermooo_data::settings::field;
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    ffmpeg::{FfmpegJob, concat_list},
    overlay::TemporaryDirectory,
    whiteboard::{self, Drawing, DrawingOptions, Hand, HandSprite},
};

#[path = "whiteboard_legacy.rs"]
mod legacy;

pub(super) const JOB: &str = "rust.whiteboard";

#[derive(Clone, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WhiteboardCommand {
    Start {
        topics: Vec<String>,
        #[serde(default = "default_voice")]
        voice_id: String,
        #[serde(default = "default_aspect")]
        aspect: String,
        #[serde(default = "default_fps")]
        fps: i32,
        #[serde(default)]
        output_folder: Option<PathBuf>,
        #[serde(default = "default_scene_count")]
        scene_count: usize,
        #[serde(default)]
        script_provider: Option<String>,
        #[serde(default)]
        script_model: Option<String>,
        #[serde(default)]
        image_provider: Option<String>,
        #[serde(default)]
        watermark_text: String,
        #[serde(default = "default_watermark_position")]
        watermark_position: String,
        #[serde(default)]
        logo_path: Option<PathBuf>,
        #[serde(default = "default_logo_position")]
        logo_position: String,
        #[serde(default)]
        drawing: DrawingOptions,
    },
    RepairImage {
        manifest: PathBuf,
        #[serde(default = "first_scene")]
        scene: usize,
        prompt: String,
    },
    RewriteVoice {
        manifest: PathBuf,
        #[serde(default = "first_scene")]
        scene: usize,
        narration: String,
    },
    Load {
        manifest: PathBuf,
    },
    ImportLegacy {
        state: PathBuf,
    },
    SetLocked {
        manifest: PathBuf,
        scene: usize,
        locked: bool,
    },
    Rebuild {
        manifest: PathBuf,
    },
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WhiteboardManifest {
    title: String,
    aspect: String,
    fps: i32,
    video_path: PathBuf,
    #[serde(default = "default_voice")]
    voice_id: String,
    #[serde(default = "default_language")]
    voice_language: Option<String>,
    #[serde(default = "default_voice_speed")]
    voice_speed: f64,
    #[serde(default)]
    image_provider: Option<String>,
    #[serde(default)]
    watermark_text: String,
    #[serde(default = "default_watermark_position")]
    watermark_position: String,
    #[serde(default)]
    logo_path: Option<PathBuf>,
    #[serde(default = "default_logo_position")]
    logo_position: String,
    #[serde(default)]
    drawing: Option<DrawingOptions>,
    #[serde(default)]
    legacy: Option<legacy::Presentation>,
    #[serde(default)]
    needs_rebuild: bool,
    #[serde(default)]
    scenes: Vec<WhiteboardScene>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhiteboardScene {
    pub narration: String,
    #[serde(default)]
    pub image_prompt: String,
    pub image_path: PathBuf,
    pub audio_path: PathBuf,
    #[serde(default)]
    pub clip_path: Option<PathBuf>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SceneScript {
    narration: String,
    image_prompt: String,
}
struct WhiteboardRenderOptions {
    voice_id: String,
    aspect: String,
    fps: i32,
    output_folder: Option<PathBuf>,
    scene_count: usize,
    script_provider: Option<String>,
    script_model: Option<String>,
    image_provider: Option<String>,
    watermark_text: String,
    watermark_position: String,
    logo_path: Option<PathBuf>,
    logo_position: String,
    drawing: DrawingOptions,
}
fn default_voice() -> String {
    "cpp_vieneu_ngoc_huyen".into()
}
fn default_language() -> Option<String> {
    Some("vi".into())
}
fn default_voice_speed() -> f64 {
    1.0
}
fn default_aspect() -> String {
    "16:9".into()
}
fn default_fps() -> i32 {
    30
}
fn default_scene_count() -> usize {
    6
}
fn first_scene() -> usize {
    1
}
fn default_watermark_position() -> String {
    "TL".into()
}
fn default_logo_position() -> String {
    "TR".into()
}

impl Backend {
    pub fn submit_whiteboard(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: WhiteboardCommand,
        events: Events,
    ) -> AppResult<String> {
        let (title, lane, priority, manual_retry) = match &command {
            WhiteboardCommand::Start { topics, .. } => (
                format!("Dựng {} video vẽ tay", topics.len()),
                JobLane::Cloud,
                priority::NORMAL,
                true,
            ),
            WhiteboardCommand::RepairImage { .. } => (
                "Tạo lại ảnh cảnh".into(),
                JobLane::Cloud,
                priority::INTERACTIVE,
                true,
            ),
            WhiteboardCommand::RewriteVoice { .. } => (
                "Đọc lại lời cảnh".into(),
                JobLane::AiWorker,
                priority::INTERACTIVE,
                true,
            ),
            WhiteboardCommand::Rebuild { .. } => (
                "Dựng lại video vẽ tay".into(),
                JobLane::Media,
                priority::NORMAL,
                false,
            ),
            WhiteboardCommand::Load { .. } => (
                "Mở danh sách cảnh".into(),
                JobLane::Media,
                priority::INTERACTIVE,
                false,
            ),
            WhiteboardCommand::ImportLegacy { .. } => (
                "Nhập dự án vẽ tay WPF".into(),
                JobLane::Media,
                priority::NORMAL,
                false,
            ),
            WhiteboardCommand::SetLocked { locked, .. } => (
                if *locked {
                    "Khóa cảnh"
                } else {
                    "Mở khóa cảnh"
                }
                .into(),
                JobLane::Media,
                priority::INTERACTIVE,
                false,
            ),
        };
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title,
                payload: serde_json::to_value(command)?,
                lane,
                priority,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S18".into()),
            },
            manual_retry,
            events,
        )
    }

    pub async fn execute_whiteboard(
        &self,
        command: WhiteboardCommand,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        cancel.check()?;
        match command {
            WhiteboardCommand::Start {
                topics,
                voice_id,
                aspect,
                fps,
                output_folder,
                scene_count,
                script_provider,
                script_model,
                image_provider,
                watermark_text,
                watermark_position,
                logo_path,
                logo_position,
                drawing,
            } => {
                self.render_topics(
                    topics,
                    WhiteboardRenderOptions {
                        voice_id,
                        aspect,
                        fps,
                        output_folder,
                        scene_count,
                        script_provider,
                        script_model,
                        image_provider,
                        watermark_text,
                        watermark_position,
                        logo_path,
                        logo_position,
                        drawing,
                    },
                    cancel,
                )
                .await
            }
            WhiteboardCommand::Load { manifest } => {
                let data = read_manifest(&manifest)?;
                Ok(manifest_outcome("load", &manifest, &data))
            }
            WhiteboardCommand::ImportLegacy { state } => {
                let _guard = self.whiteboard_repair.lock().await;
                cancel.check()?;
                let (path, data) = legacy::import(&state, cancel).await?;
                Ok(manifest_outcome("import", &path, &data))
            }
            WhiteboardCommand::SetLocked {
                manifest,
                scene,
                locked,
            } => {
                let _guard = self.whiteboard_repair.lock().await;
                cancel.check()?;
                let mut data = read_manifest(&manifest)?;
                data.scene_mut(scene)?.locked = locked;
                write_manifest(&manifest, &data)?;
                Ok(manifest_outcome("lock", &manifest, &data))
            }
            WhiteboardCommand::RepairImage {
                manifest,
                scene,
                prompt,
            } => {
                let _guard = self.whiteboard_repair.lock().await;
                cancel.check()?;
                let mut data = read_manifest(&manifest)?;
                data.editable_scene(scene)?;
                validate_scene_text(&prompt, "Prompt ảnh")?;
                let (size, effective_prompt, model) = match &data.legacy {
                    Some(presentation) => (
                        if data.aspect == "9:16" {
                            (864, 1536)
                        } else {
                            (1536, 864)
                        },
                        format!(
                            "{}, {}",
                            prompt.trim(),
                            legacy::art_prompt(&presentation.art_style)
                        ),
                        presentation.image_model.as_deref(),
                    ),
                    None => (dimensions(&data.aspect), prompt.trim().to_owned(), None),
                };
                let assets = project_assets(&manifest)?;
                let image_path = self
                    .generate_image(
                        &effective_prompt,
                        size,
                        (data.image_provider.as_deref(), model, None),
                        &assets,
                        cancel,
                    )
                    .await?;
                cancel.check()?;
                let scene = data.scene_mut(scene)?;
                scene.image_path = image_path;
                scene.image_prompt = prompt;
                scene.clip_path = None;
                data.needs_rebuild = true;
                write_manifest(&manifest, &data)?;
                Ok(manifest_outcome("image", &manifest, &data))
            }
            WhiteboardCommand::RewriteVoice {
                manifest,
                scene,
                narration,
            } => {
                let _guard = self.whiteboard_repair.lock().await;
                cancel.check()?;
                let mut data = read_manifest(&manifest)?;
                data.editable_scene(scene)?;
                validate_scene_text(&narration, "Lời đọc")?;
                let audio = project_assets(&manifest)?.join(format!("{}.wav", platform::new_id()?));
                let request = TtsRequest {
                    text: narration.clone(),
                    voice_id: data.voice_id.clone(),
                    language: data.voice_language.clone(),
                    output_path: audio,
                    ..Default::default()
                };
                let result = self.tts.synthesize(&request, None, cancel).await?;
                let result = supermooo_workflows::tts_studio::apply_speed(
                    &self.ffmpeg,
                    result,
                    data.voice_speed,
                    cancel,
                )
                .await?;
                cancel.check()?;
                let scene = data.scene_mut(scene)?;
                scene.audio_path = result.path;
                scene.narration = narration;
                scene.clip_path = None;
                data.needs_rebuild = true;
                write_manifest(&manifest, &data)?;
                Ok(manifest_outcome("voice", &manifest, &data))
            }
            WhiteboardCommand::Rebuild { manifest } => {
                let _guard = self.whiteboard_repair.lock().await;
                cancel.check()?;
                let mut data = read_manifest(&manifest)?;
                self.rebuild_whiteboard(&manifest, &mut data, cancel)
                    .await?;
                Ok(manifest_outcome("rebuild", &manifest, &data))
            }
        }
    }

    async fn render_topics(
        &self,
        topics: Vec<String>,
        options: WhiteboardRenderOptions,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let topics = topics
            .into_iter()
            .map(|topic| topic.trim().to_owned())
            .filter(|topic| !topic.is_empty())
            .collect::<Vec<_>>();
        if topics.is_empty() || topics.len() > 50 {
            return Err("Nhập từ 1 đến 50 chủ đề.".into());
        }
        if !matches!(options.aspect.as_str(), "16:9" | "9:16") {
            return Err("Tỉ lệ khung phải là 16:9 hoặc 9:16.".into());
        }
        options.drawing.validate()?;
        let fps = options.fps.clamp(1, 60);
        let scene_count = options.scene_count.clamp(1, 30);
        let folder = match options.output_folder {
            Some(path) => path,
            None => self
                .paths
                .output_root(
                    field(&self.settings.get("paths")?, "OutputRoot").and_then(Value::as_str),
                )?
                .join("Whiteboard"),
        };
        let folder = std::path::absolute(folder)?;
        let logo_path = options.logo_path.map(std::path::absolute).transpose()?;
        if let Some(logo) = &logo_path
            && !logo.is_file()
        {
            return Err(format!("Không tìm thấy logo: {}", logo.display()).into());
        }
        std::fs::create_dir_all(&folder)?;
        let (width, height) = dimensions(&options.aspect);
        let mut outputs = Vec::new();
        let mut manifests = Vec::new();
        for topic in &topics {
            cancel.check()?;
            let safe = safe_name(topic);
            let script = self
                .script_for_topic(
                    topic,
                    scene_count,
                    options.script_provider.as_deref(),
                    options.script_model.as_deref(),
                    cancel,
                )
                .await?;
            let stem = format!("{safe}_{}", platform::new_id()?);
            let output = folder.join(format!("{stem}.mp4"));
            let manifest_path = folder.join(format!("{stem}.whiteboard.json"));
            let assets = project_assets(&manifest_path)?;
            let mut scenes = Vec::with_capacity(script.len());
            let route = self
                .tts
                .route(&options.voice_id, Some("vi"), cancel)
                .await?;
            let project_logo = if let Some(source) = &logo_path {
                let ext = source
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or("png");
                let path = assets.join("logo").with_extension(ext);
                tokio::fs::copy(source, &path).await?;
                Some(path)
            } else {
                None
            };
            let mut drawing = options.drawing.clone();
            if drawing.hand == Hand::Custom
                && let Some(source) = &drawing.custom_hand_path
            {
                if image_decoder(source)? != "png" {
                    return Err("Ảnh tay vẽ tùy chỉnh phải là PNG.".into());
                }
                let target = assets.join("hand.png");
                tokio::fs::copy(source, &target).await?;
                let tip = source.with_extension("json");
                if tip.is_file() {
                    tokio::fs::copy(tip, target.with_extension("json")).await?;
                }
                drawing.custom_hand_path = Some(target);
            }
            for (index, scene) in script.into_iter().enumerate() {
                cancel.check()?;
                let image_path = self
                    .generate_image(
                        &scene.image_prompt,
                        (width, height),
                        (options.image_provider.as_deref(), None, None),
                        &assets,
                        cancel,
                    )
                    .await?;
                let request = TtsRequest {
                    text: scene.narration.clone(),
                    voice_id: options.voice_id.clone(),
                    language: Some("vi".into()),
                    output_path: assets.join(format!("scene-{:02}.wav", index + 1)),
                    ..Default::default()
                };
                let audio = self
                    .tts
                    .synthesize_using_route(&request, None, Some(&route), cancel)
                    .await?;
                scenes.push(WhiteboardScene {
                    narration: scene.narration,
                    image_prompt: scene.image_prompt,
                    image_path,
                    audio_path: audio.path,
                    clip_path: None,
                    locked: false,
                });
            }
            let mut manifest = WhiteboardManifest {
                title: topic.clone(),
                aspect: options.aspect.clone(),
                fps,
                video_path: output.clone(),
                voice_id: options.voice_id.clone(),
                voice_language: default_language(),
                voice_speed: default_voice_speed(),
                image_provider: options.image_provider.clone(),
                watermark_text: options.watermark_text.clone(),
                watermark_position: options.watermark_position.clone(),
                logo_path: project_logo,
                logo_position: options.logo_position.clone(),
                drawing: Some(drawing),
                legacy: None,
                needs_rebuild: true,
                scenes,
            };
            write_manifest(&manifest_path, &manifest)?;
            self.rebuild_whiteboard(&manifest_path, &mut manifest, cancel)
                .await?;
            outputs.push(output);
            manifests.push(manifest_path);
        }
        Ok(
            json!({"whiteboardVideos":outputs,"whiteboardManifests":manifests,"count":outputs.len()}),
        )
    }

    pub(crate) async fn generate_image(
        &self,
        prompt: &str,
        size: (i32, i32),
        options: (Option<&str>, Option<&str>, Option<u32>),
        assets: &Path,
        cancel: &Cancellation,
    ) -> AppResult<PathBuf> {
        let (width, height) = size;
        let (requested, requested_model, seed) = options;
        let settings = self.settings.get("ai.images")?;
        let provider = requested
            .filter(|value| !value.trim().is_empty())
            .or_else(|| field(&settings, "Provider").and_then(Value::as_str))
            .unwrap_or("pollinations");
        let model = requested_model
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                field(&settings, "Model")
                    .and_then(Value::as_str)
                    .filter(|value| !value.trim().is_empty())
            });
        let provider = provider.trim().to_ascii_lowercase();
        let (setting, default_url, default_model) = match provider.as_str() {
            "pollinations" => ("", "", "flux"),
            "openai" => ("OpenAiUrl", "https://api.openai.com/v1", "gpt-image-1"),
            "gemini" => (
                "GeminiUrl",
                "https://generativelanguage.googleapis.com/v1beta",
                "gemini-2.5-flash-image",
            ),
            "sdwebui" => ("SdWebUiUrl", "http://127.0.0.1:7860", ""),
            _ => return Err(format!("Dịch vụ ảnh không hợp lệ: {provider}.").into()),
        };
        let base = field(&settings, setting)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(default_url);
        let mut cache_input = format!(
            "{provider}|{}|{prompt}|{width}x{height}",
            model.unwrap_or_default()
        );
        if let Some(seed) = seed {
            cache_input.push_str(&format!("|{seed}"));
        }
        if base != default_url || provider == "sdwebui" {
            cache_input.push('|');
            cache_input.push_str(base);
        }
        let cache_key = supermooo_core::platform::sha256(cache_input.as_bytes())?;
        let cache_dir = self.paths.cache("images");
        std::fs::create_dir_all(&cache_dir)?;
        let cached = cache_dir.join(format!("{cache_key}.img"));
        let path = assets.join(format!("{}.img", platform::new_id()?));
        if image_decoder(&cached).is_ok() {
            tokio::fs::copy(&cached, &path).await?;
            return Ok(path);
        }
        use supermooo_ai::image::{self, ImageRequest};
        let mut request = ImageRequest {
            base_url: base.into(),
            model: model.unwrap_or(default_model).into(),
            prompt: prompt.into(),
            width,
            height,
            seed,
        };
        let bytes = match provider.as_str() {
            "pollinations" => {
                if seed.is_none() {
                    request.width = width.min(1536);
                    request.height = height.min(1536);
                }
                let interval = field(&settings, "PollinationsIntervalSeconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(45);
                image::pollinations(
                    self.llm.keys.clone(),
                    self.network.clone(),
                    request,
                    interval,
                    cancel,
                )
                .await?
            }
            "openai" => {
                image::openai(self.llm.keys.clone(), self.network.clone(), request, cancel).await?
            }
            "gemini" => {
                image::gemini(self.llm.keys.clone(), self.network.clone(), request, cancel).await?
            }
            "sdwebui" => image::sdwebui(self.network.clone(), request, cancel).await?,
            _ => unreachable!(),
        };
        tokio::fs::write(&path, &bytes).await?;
        image_decoder(&path)?;
        cancel.check()?;
        supermooo_workflows::subtitles::atomic_write(&cached, &bytes)?;
        Ok(path)
    }

    async fn script_for_topic(
        &self,
        topic: &str,
        scene_count: usize,
        provider: Option<&str>,
        model: Option<&str>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<SceneScript>> {
        let request = LlmRequest {
            messages: vec![
                ChatMessage {
                    role: ChatRole::System,
                    content: "Bạn là biên kịch video whiteboard. Trả đúng JSON {\"scenes\":[{\"narration\":\"lời đọc\",\"imagePrompt\":\"English prompt for a white-background whiteboard illustration, without text\"}]}. Không markdown.".into(),
                },
                ChatMessage {
                    role: ChatRole::User,
                    content: format!("Tạo {scene_count} cảnh tiếng Việt cho chủ đề sau. Mỗi cảnh 1-2 câu ngắn, chỉ dùng thông tin chung không bịa số liệu. Chủ đề: {topic}"),
                },
            ],
            model: model.map(str::to_owned),
            max_tokens: (scene_count as i32 * 180).clamp(512, 5400),
            temperature: 0.6,
            json_output: true,
        };
        let response = self.llm.complete(provider, &request, cancel).await?;
        let raw = response.text.trim();
        let raw = raw
            .strip_prefix("```json")
            .or_else(|| raw.strip_prefix("```JSON"))
            .or_else(|| raw.strip_prefix("```"))
            .unwrap_or(raw)
            .trim_end_matches('`')
            .trim();
        let value: Value =
            serde_json::from_str(raw).map_err(|_| "LLM whiteboard trả về JSON không hợp lệ.")?;
        let scenes: Vec<SceneScript> = serde_json::from_value(value["scenes"].clone())
            .map_err(|_| "Kịch bản phải có lời đọc và prompt ảnh riêng cho từng cảnh.")?;
        if scenes.len() != scene_count {
            return Err(format!(
                "Kịch bản trả {} cảnh trong khi yêu cầu {scene_count}.",
                scenes.len()
            )
            .into());
        }
        for scene in &scenes {
            validate_scene_text(&scene.narration, "Lời đọc")?;
            validate_scene_text(&scene.image_prompt, "Prompt ảnh")?;
        }
        Ok(scenes)
    }
}

fn safe_name(value: &str) -> String {
    let mut name: String = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    if name.is_empty() {
        name = "whiteboard".into();
    }
    name
}
fn read_manifest(path: &Path) -> AppResult<WhiteboardManifest> {
    let path = std::path::absolute(path)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let stem = name
        .strip_suffix(".whiteboard.json")
        .ok_or("Chọn file .whiteboard.json.")?;
    if std::fs::metadata(&path)?.len() > 4 * 1024 * 1024 {
        return Err("Manifest cảnh vượt 4 MiB.".into());
    }
    let bytes = std::fs::read(&path)?;
    let mut manifest: WhiteboardManifest = serde_json::from_slice(&bytes)?;
    if !matches!(manifest.aspect.as_str(), "16:9" | "9:16") || !(1..=60).contains(&manifest.fps) {
        return Err("Tỉ lệ hoặc FPS trong manifest cảnh không hợp lệ.".into());
    }
    manifest.video_path = path.with_file_name(format!("{stem}.mp4"));
    if manifest.scenes.is_empty() {
        manifest.scenes = vec![
            serde_json::from_slice::<WhiteboardScene>(&bytes)
                .map_err(|_| "Manifest chưa có dữ liệu phân cảnh.")?,
        ];
        manifest.needs_rebuild = true;
    }
    if manifest.scenes.len() > 30 {
        return Err("Video vẽ tay tối đa 30 cảnh.".into());
    }
    let parent = path.parent().ok_or("Thiếu thư mục dự án vẽ tay.")?;
    if let Some(logo) = &mut manifest.logo_path {
        *logo = parent.join(&*logo);
    }
    if let Some(presentation) = &mut manifest.legacy {
        for path in [&mut presentation.intro, &mut presentation.outro]
            .into_iter()
            .flatten()
        {
            *path = parent.join(&*path);
        }
    }
    if let Some(hand) = manifest
        .drawing
        .as_mut()
        .and_then(|options| options.custom_hand_path.as_mut())
    {
        *hand = parent.join(&*hand);
    }
    for scene in &mut manifest.scenes {
        scene.image_path = parent.join(&scene.image_path);
        scene.audio_path = parent.join(&scene.audio_path);
        if let Some(clip) = &mut scene.clip_path {
            *clip = parent.join(&*clip);
        }
    }
    Ok(manifest)
}

fn write_manifest(path: &Path, manifest: &WhiteboardManifest) -> AppResult<()> {
    let absolute = std::path::absolute(path)?;
    let parent = absolute.parent().ok_or("Thiếu thư mục dự án vẽ tay.")?;
    let relative = |path: &mut PathBuf| {
        if let Ok(suffix) = path.strip_prefix(parent) {
            *path = suffix.to_path_buf();
        }
    };
    let mut save = manifest.clone();
    relative(&mut save.video_path);
    if let Some(logo) = &mut save.logo_path {
        relative(logo);
    }
    if let Some(presentation) = &mut save.legacy {
        for path in [&mut presentation.intro, &mut presentation.outro]
            .into_iter()
            .flatten()
        {
            relative(path);
        }
    }
    if let Some(hand) = save
        .drawing
        .as_mut()
        .and_then(|options| options.custom_hand_path.as_mut())
    {
        relative(hand);
    }
    for scene in &mut save.scenes {
        relative(&mut scene.image_path);
        relative(&mut scene.audio_path);
        if let Some(clip) = &mut scene.clip_path {
            relative(clip);
        }
    }
    supermooo_workflows::subtitles::atomic_write(&absolute, &serde_json::to_vec_pretty(&save)?)
}

fn project_assets(manifest: &Path) -> AppResult<PathBuf> {
    let assets = std::path::absolute(manifest)?.with_extension("assets");
    std::fs::create_dir_all(&assets)?;
    Ok(assets)
}

fn validate_scene_text(text: &str, label: &str) -> AppResult<()> {
    if text.trim().is_empty() || text.encode_utf16().count() > 2_000 {
        return Err(format!("{label} phải có từ 1 đến 2.000 ký tự.").into());
    }
    Ok(())
}

fn manifest_outcome(action: &str, path: &Path, manifest: &WhiteboardManifest) -> Value {
    json!({"whiteboardRepair":action,"manifest":path,"video":manifest.video_path,
        "scenes":manifest.scenes,"needsRebuild":manifest.needs_rebuild})
}

impl WhiteboardManifest {
    fn scene_mut(&mut self, index: usize) -> AppResult<&mut WhiteboardScene> {
        index
            .checked_sub(1)
            .and_then(|index| self.scenes.get_mut(index))
            .ok_or_else(|| "Không tìm thấy cảnh đã chọn.".into())
    }

    fn editable_scene(&mut self, index: usize) -> AppResult<()> {
        if self.scene_mut(index)?.locked {
            return Err("Cảnh đang khóa. Mở khóa trước khi chỉnh sửa.".into());
        }
        Ok(())
    }
}

pub(crate) fn image_decoder(path: &Path) -> AppResult<&'static str> {
    let mut header = [0; 12];
    std::fs::File::open(path)?.read_exact(&mut header)?;
    if header.starts_with(b"\x89PNG\r\n\x1a\n") {
        Ok("png")
    } else if header.starts_with(b"\xff\xd8\xff") {
        Ok("mjpeg")
    } else if header.starts_with(b"RIFF") && &header[8..] == b"WEBP" {
        Ok("webp")
    } else {
        Err("Ảnh cảnh phải là PNG, JPEG hoặc WebP.".into())
    }
}

fn dimensions(aspect: &str) -> (i32, i32) {
    if aspect == "9:16" {
        (1080, 1920)
    } else {
        (1920, 1080)
    }
}

impl Backend {
    async fn rebuild_whiteboard(
        &self,
        path: &Path,
        manifest: &mut WhiteboardManifest,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let assets = project_assets(path)?;
        let work = TemporaryDirectory::new(&self.paths, "whiteboard")?;
        let mut clips = Vec::with_capacity(manifest.scenes.len());
        let mut hand = None;
        for index in 0..manifest.scenes.len() {
            cancel.check()?;
            let scene = &manifest.scenes[index];
            if let Some(clip) = &scene.clip_path
                && clip.is_file()
            {
                clips.push(clip.clone());
                continue;
            }
            let clip = assets.join(format!(
                "scene-{:02}-{}.mp4",
                index + 1,
                platform::new_id()?
            ));
            if hand.is_none() {
                hand = Some(match &manifest.drawing {
                    Some(options) => {
                        options.validate()?;
                        whiteboard::read_hand(
                            &self.ffmpeg,
                            &self.probe,
                            options,
                            work.path(),
                            cancel,
                        )
                        .await?
                    }
                    None => None,
                });
            }
            self.render_whiteboard_scene(
                manifest,
                scene,
                &clip,
                work.path(),
                hand.as_ref().and_then(Clone::clone),
                cancel,
            )
            .await?;
            manifest.needs_rebuild = true;
            manifest.scenes[index].clip_path = Some(clip.clone());
            write_manifest(path, manifest)?;
            clips.push(clip);
        }
        if manifest.needs_rebuild || !manifest.video_path.is_file() {
            if let Some(presentation) = &manifest.legacy {
                self.export_legacy_whiteboard(manifest, presentation, &clips, cancel)
                    .await?;
            } else {
                let list = work.path().join("scenes.txt");
                tokio::fs::write(&list, concat_list(&clips)?).await?;
                let args = vec![
                    "-f".into(),
                    "concat".into(),
                    "-safe".into(),
                    "0".into(),
                    "-i".into(),
                    list.into_os_string(),
                    "-map".into(),
                    "0:v:0".into(),
                    "-map".into(),
                    "0:a:0".into(),
                    "-c".into(),
                    "copy".into(),
                    "-movflags".into(),
                    "+faststart".into(),
                ];
                self.ffmpeg
                    .run(
                        FfmpegJob::new(
                            args,
                            Some(manifest.video_path.clone()),
                            None,
                            "Ghép các cảnh vẽ tay",
                        ),
                        None,
                        cancel,
                    )
                    .await?;
            }
            self.register_outputs(vec![manifest.video_path.clone()], "whiteboard", cancel)
                .await?;
            manifest.needs_rebuild = false;
            write_manifest(path, manifest)?;
        }
        Ok(())
    }

    async fn export_legacy_whiteboard(
        &self,
        manifest: &WhiteboardManifest,
        presentation: &legacy::Presentation,
        clips: &[PathBuf],
        cancel: &Cancellation,
    ) -> AppResult<()> {
        use supermooo_media::{
            concat::{ConcatOptions, normalize_and_concat},
            encoder::EncoderProfile,
        };
        let files = presentation
            .intro
            .iter()
            .chain(clips)
            .chain(&presentation.outro)
            .cloned()
            .collect::<Vec<_>>();
        let (width, height) = dimensions(&manifest.aspect);
        let folder = manifest
            .video_path
            .parent()
            .ok_or("Thiếu thư mục xuất video.")?;
        let work = TemporaryDirectory::new_in(folder, "whiteboard-export")?;
        let output = work.path().join("final.mp4");
        normalize_and_concat(
            &self.ffmpeg,
            &self.probe,
            &files,
            &output,
            ConcatOptions {
                width,
                height,
                fps: manifest.fps,
                encoder: EncoderProfile::X264,
                preset: "faster",
                export: presentation.export.as_ref(),
                strip_metadata: false,
            },
            None,
            cancel,
        )
        .await?;
        if presentation.write_srt {
            use supermooo_workflows::subtitles::{SubtitleEntry, write_srt};
            let mut offset = if let Some(intro) = &presentation.intro {
                self.probe.probe(intro, cancel).await?.duration_seconds
            } else {
                0.0
            };
            let mut entries = Vec::new();
            for (scene, clip) in manifest.scenes.iter().zip(clips) {
                let clip_duration = self.probe.probe(clip, cancel).await?.duration_seconds;
                let speech = self
                    .probe
                    .probe(&scene.audio_path, cancel)
                    .await?
                    .duration_seconds
                    .min(clip_duration);
                entries.extend(
                    presentation
                        .captions(&scene.narration, speech)
                        .cues
                        .into_iter()
                        .map(|cue| SubtitleEntry {
                            start: cue.start + offset,
                            end: cue.end + offset,
                            text: cue.text,
                            translation: String::new(),
                            words: None,
                        }),
                );
                offset += clip_duration;
            }
            write_srt(&manifest.video_path.with_extension("srt"), &entries, false)?;
        }
        cancel.check()?;
        std::fs::rename(output, &manifest.video_path)?;
        Ok(())
    }

    async fn render_whiteboard_scene(
        &self,
        manifest: &WhiteboardManifest,
        scene: &WhiteboardScene,
        output: &Path,
        work: &Path,
        hand: Option<Arc<HandSprite>>,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let (width, height) = dimensions(&manifest.aspect);
        let image = std::path::absolute(&scene.image_path)?;
        let decoder = image_decoder(&image)?;
        let audio = std::path::absolute(&scene.audio_path)?;
        let probe = self.probe.probe(&audio, cancel).await?;
        let narration_seconds = probe.duration_seconds;
        if probe.audio.is_none() || !narration_seconds.is_finite() || narration_seconds <= 0.0 {
            return Err("Audio cảnh không hợp lệ.".into());
        }
        let duration = narration_seconds
            + manifest
                .drawing
                .as_ref()
                .map_or(0.0, |drawing| drawing.tail_hold_sec);
        let (mut args, writer, pre_filter) = if let Some(options) = &manifest.drawing {
            let drawing = Drawing {
                image: &image,
                decoder,
                size: (width as usize, height as usize),
                fps: manifest.fps,
                narration_seconds,
                options,
                work,
            };
            let writer = whiteboard::prepare(&self.ffmpeg, drawing, hand, cancel).await?;
            let args = vec![
                "-f".into(),
                "rawvideo".into(),
                "-pixel_format".into(),
                "bgra".into(),
                "-video_size".into(),
                format!("{width}x{height}").into(),
                "-framerate".into(),
                manifest.fps.to_string().into(),
                "-i".into(),
                "pipe:0".into(),
            ];
            (
                args,
                Some(writer),
                format!(
                    "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,tpad=stop_mode=clone:stop_duration={duration:.3},setsar=1"
                ),
            )
        } else {
            let args = vec![
                "-f".into(),
                "image2".into(),
                "-pattern_type".into(),
                "none".into(),
                "-c:v".into(),
                decoder.into(),
                "-loop".into(),
                "1".into(),
                "-framerate".into(),
                manifest.fps.to_string().into(),
                "-i".into(),
                image.into_os_string(),
            ];
            (
                args,
                None,
                format!(
                    "scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:white,setsar=1"
                ),
            )
        };
        args.extend(["-i".into(), audio.into_os_string()]);
        let mut filter = pre_filter;
        if let Some(presentation) = &manifest.legacy {
            if presentation.burn_subtitles {
                use supermooo_media::subtitles::{AssOptions, ass};
                let captions = presentation.captions(&scene.narration, narration_seconds);
                let text = ass(
                    &captions,
                    &presentation.subtitle,
                    &AssOptions {
                        width,
                        height,
                        source_time: false,
                        trim_start: 0.0,
                        speed: 1.0,
                        duration,
                    },
                )?;
                tokio::fs::write(work.join("caption.ass"), text).await?;
                filter.push_str(",ass=filename=caption.ass");
            }
        } else {
            let font_size = width.min(height) / 16;
            let font = drawtext_font("Segoe UI")?;
            std::fs::write(work.join("caption.txt"), &scene.narration)?;
            filter.push_str(&format!(
                ",drawtext=textfile=caption.txt:expansion=none:fontfile='{font}':fontcolor=black:fontsize={font_size}:x=(w-tw)/2:y=(h-th)/2:box=1:boxcolor=white@0.85:boxborderw=24",
            ));
        }
        if !manifest.watermark_text.trim().is_empty() {
            std::fs::write(work.join("watermark.txt"), manifest.watermark_text.trim())?;
            let free = manifest
                .legacy
                .as_ref()
                .map_or((None, None), |p| (p.watermark_x, p.watermark_y));
            let (x, y) = placement(&manifest.watermark_position, ("w", "h"), ("tw", "th"), free);
            if let Some(presentation) = &manifest.legacy {
                let font = drawtext_font(&presentation.watermark_font)?;
                let size = presentation.watermark_size.clamp(8, 300);
                let color = ffmpeg_color(&presentation.watermark_color, "white");
                let outline = ffmpeg_color(&presentation.watermark_outline, "black");
                let opacity = presentation.watermark_opacity.clamp(0.0, 1.0);
                filter.push_str(&format!(
                    ",drawtext=textfile=watermark.txt:expansion=none:fontfile='{font}':fontcolor={color}@{opacity:.3}:fontsize={size}:x={x}:y={y}:borderw=2:bordercolor={outline}@{opacity:.3}",
                ));
            } else {
                let font = drawtext_font("Segoe UI")?;
                let size = width.min(height) / 28;
                filter.push_str(&format!(
                    ",drawtext=textfile=watermark.txt:expansion=none:fontfile='{font}':fontcolor=white:fontsize={size}:x={x}:y={y}:box=1:boxcolor=black@0.45:boxborderw=8",
                ));
            }
        }
        if let Some(logo) = &manifest.logo_path {
            let logo = std::path::absolute(logo)?;
            let free = manifest
                .legacy
                .as_ref()
                .map_or((None, None), |p| (p.logo_x, p.logo_y));
            let (x, y) = placement(
                &manifest.logo_position,
                ("main_w", "main_h"),
                ("overlay_w", "overlay_h"),
                free,
            );
            let (size, opacity) =
                manifest
                    .legacy
                    .as_ref()
                    .map_or((width.min(height) / 8, 1.0), |p| {
                        (
                            (f64::from(width.min(height)) * p.logo_size_percent.clamp(1.0, 100.0)
                                / 100.0)
                                .round() as i32,
                            p.logo_opacity.clamp(0.0, 1.0),
                        )
                    });
            let graph = format!(
                "[0:v]{filter}[base];[2:v]scale={size}:-1,format=rgba,colorchannelmixer=aa={opacity:.3}[logo];[base][logo]overlay=x={x}:y={y}[out]",
            );
            args.extend([
                "-i".into(),
                logo.into_os_string(),
                "-filter_complex".into(),
                graph.into(),
                "-map".into(),
                "[out]".into(),
            ]);
        } else {
            args.extend(["-vf".into(), filter.into(), "-map".into(), "0:v:0".into()]);
        }
        args.extend([
            "-map".into(),
            "1:a:0".into(),
            "-shortest".into(),
            "-c:v".into(),
            "libx264".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            "-c:a".into(),
            "aac".into(),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
            "-b:a".into(),
            "192k".into(),
            "-t".into(),
            format!("{duration:.3}").into(),
        ]);
        if writer.is_some() {
            args.extend([
                "-af".into(),
                "apad".into(),
                "-preset".into(),
                "faster".into(),
                "-crf".into(),
                "20".into(),
                "-colorspace".into(),
                "bt709".into(),
                "-color_primaries".into(),
                "bt709".into(),
                "-color_trc".into(),
                "bt709".into(),
            ]);
        }
        let mut job = FfmpegJob::new(
            args,
            Some(output.to_path_buf()),
            Some(duration),
            "Dựng cảnh vẽ tay",
        );
        job.working_directory = Some(work.to_path_buf());
        self.ffmpeg
            .run_with_stdin(job, None, cancel, writer)
            .await?;
        Ok(())
    }
}

fn placement(
    corner: &str,
    (w, h): (&str, &str),
    (item_w, item_h): (&str, &str),
    free: (Option<f64>, Option<f64>),
) -> (String, String) {
    if let (Some(x), Some(y)) = free {
        return (
            format!("{w}*{:.5}", x.clamp(0.0, 100.0) / 100.0),
            format!("{h}*{:.5}", y.clamp(0.0, 100.0) / 100.0),
        );
    }
    let left = || "24".to_owned();
    let right = || format!("{w}-{item_w}-24");
    let bottom = || format!("{h}-{item_h}-24");
    match corner.to_ascii_uppercase().as_str() {
        "TR" => (right(), left()),
        "BL" => (left(), bottom()),
        "BR" => (right(), bottom()),
        "C" => (format!("({w}-{item_w})/2"), format!("({h}-{item_h})/2")),
        _ => (left(), left()),
    }
}

fn drawtext_font(name: &str) -> AppResult<String> {
    let dir = platform::fonts()?;
    let name = match name.to_ascii_lowercase().as_str() {
        "arial" => "arial.ttf",
        "tahoma" => "tahoma.ttf",
        "times new roman" => "times.ttf",
        "verdana" => "verdana.ttf",
        _ => "segoeui.ttf",
    };
    let font = dir.join(name);
    let font = if font.is_file() {
        font
    } else {
        dir.join("segoeui.ttf")
    };
    if !font.is_file() {
        return Err("Không tìm thấy font Segoe UI trong Windows.".into());
    }
    Ok(supermooo_media::overlay::path_for_filter(&font))
}

fn ffmpeg_color(input: &str, fallback: &'static str) -> String {
    let input = input.trim().trim_start_matches('#');
    if input.len() == 6 && input.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        format!("0x{input}")
    } else {
        fallback.into()
    }
}
