use super::{Backend, Events};
use crate::backend::Event;
#[path = "music_generation.rs"]
mod music_generation;
#[path = "music_render.rs"]
mod music_render;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_ai::llm::{ChatMessage, ChatRole, LlmRequest};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
    platform,
};
use supermooo_infrastructure::cancellation::Cancellation;

pub(super) const JOB: &str = "rust.music";

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MusicProject {
    pub version: i32,
    pub id: String,
    pub title: String,
    pub theme: String,
    pub description: String,
    pub tracks: Vec<MusicTrack>,
    pub render: MusicRender,
    pub output_audio_path: Option<PathBuf>,
    pub output_video_path: Option<PathBuf>,
    pub thumbnail_path: Option<PathBuf>,
    pub metadata_path: Option<PathBuf>,
    pub render_fingerprint: Option<String>,
    pub chapters: Vec<MusicChapter>,
    pub updated_at: Option<String>,
}
impl Default for MusicProject {
    fn default() -> Self {
        Self {
            version: 1,
            id: platform::new_id().unwrap_or_default(),
            title: "Playlist mới".into(),
            theme: String::new(),
            description: String::new(),
            tracks: Vec::new(),
            render: MusicRender::default(),
            output_audio_path: None,
            output_video_path: None,
            thumbnail_path: None,
            metadata_path: None,
            render_fingerprint: None,
            chapters: Vec::new(),
            updated_at: None,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MusicTrack {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub lyrics: String,
    pub instrumental: bool,
    pub strength: f64,
    pub image_prompt: String,
    pub image_path: Option<PathBuf>,
    pub image_provider_id: Option<String>,
    pub image_model: Option<String>,
    pub audio_path: Option<PathBuf>,
    pub source_audio_path: Option<PathBuf>,
    pub provider_id: String,
    pub model: Option<String>,
    pub seed: Option<i64>,
    pub requested_duration_seconds: f64,
    pub duration_seconds: f64,
    pub normalized_audio_path: Option<PathBuf>,
    pub output_video_path: Option<PathBuf>,
    pub manifest_path: Option<PathBuf>,
    pub generation_key: Option<String>,
    pub image_generation_key: Option<String>,
    pub license_note: Option<String>,
    pub provider_task_id: Option<String>,
}
impl Default for MusicTrack {
    fn default() -> Self {
        Self {
            id: platform::new_id().unwrap_or_default(),
            title: "Bài nhạc mới".into(),
            prompt: String::new(),
            lyrics: String::new(),
            instrumental: true,
            strength: 0.7,
            image_prompt: String::new(),
            image_path: None,
            image_provider_id: None,
            image_model: None,
            audio_path: None,
            source_audio_path: None,
            provider_id: "import".into(),
            model: None,
            seed: None,
            requested_duration_seconds: 120.0,
            duration_seconds: 0.0,
            normalized_audio_path: None,
            output_video_path: None,
            manifest_path: None,
            generation_key: None,
            image_generation_key: None,
            license_note: None,
            provider_task_id: None,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MusicRender {
    pub audio_only: bool,
    pub height: i32,
    pub crossfade_seconds: f64,
    pub target_lufs: f64,
    pub slow_pan: bool,
    pub waveform: bool,
    pub show_title: bool,
    pub export_individual_videos: bool,
    pub export: Option<supermooo_media::export::ExportSettings>,
}
impl Default for MusicRender {
    fn default() -> Self {
        Self {
            audio_only: false,
            height: 1080,
            crossfade_seconds: 3.0,
            target_lufs: -16.0,
            slow_pan: false,
            waveform: false,
            show_title: true,
            export_individual_videos: false,
            export: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicChapter {
    pub track_id: String,
    pub title: String,
    pub start_seconds: f64,
    pub duration_seconds: f64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum MusicCommand {
    Save {
        path: PathBuf,
        project: Box<MusicProject>,
    },
    Load {
        path: PathBuf,
        #[serde(default)]
        expected_id: Option<String>,
    },
    New {
        path: PathBuf,
        #[serde(default)]
        title: String,
    },
    Import {
        path: PathBuf,
        files: Vec<PathBuf>,
        #[serde(default)]
        draft: Option<Box<MusicProject>>,
    },
    Render {
        path: PathBuf,
        #[serde(default)]
        audio_only: bool,
        #[serde(default)]
        draft: Option<Box<MusicProject>>,
    },
    Plan {
        path: PathBuf,
        count: usize,
        #[serde(default)]
        provider: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        draft: Option<Box<MusicProject>>,
    },
    GenerateImages {
        path: PathBuf,
        #[serde(default)]
        provider: Option<String>,
        #[serde(default)]
        draft: Option<Box<MusicProject>>,
    },
    Schedule {
        path: PathBuf,
        #[serde(default)]
        destination: String,
        #[serde(default)]
        destinations: Vec<String>,
        #[serde(default)]
        title: String,
        #[serde(default)]
        description: String,
        #[serde(default = "default_privacy")]
        privacy: String,
        #[serde(default = "default_schedule_mode")]
        mode: String,
        scheduled_at: Option<i64>,
        #[serde(default)]
        delay_minutes: i64,
        #[serde(default = "default_spacing")]
        spacing_minutes: i64,
        #[serde(default = "default_daily_limit")]
        daily_limit: usize,
        #[serde(default)]
        draft: Option<Box<MusicProject>>,
    },
    Generate {
        path: PathBuf,
        #[serde(default)]
        track_index: Option<usize>,
        #[serde(default)]
        draft: Option<Box<MusicProject>>,
    },
    CheckProvider {
        provider: String,
    },
    SaveAceUrl {
        url: String,
    },
    ImportUrl {
        path: PathBuf,
        url: String,
        #[serde(default)]
        draft: Option<Box<MusicProject>>,
    },
}

fn default_privacy() -> String {
    "Private".into()
}
fn default_schedule_mode() -> String {
    "review".into()
}
fn default_spacing() -> i64 {
    10
}
fn default_daily_limit() -> usize {
    20
}

impl Backend {
    pub fn submit_suno(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        action: supermooo_publishing::suno::Action,
        events: Events,
    ) -> AppResult<String> {
        let id = platform::new_id()?;
        let cancel = Cancellation::default();
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), cancel.clone());
        let backend = self.clone();
        let operation = id.clone();
        runtime.spawn(async move {
            let worker = backend.clone();
            let result = tokio::spawn(async move {
                worker
                    .suno
                    .execute(action, &cancel)
                    .await
                    .map_err(|error| error.to_string())
            })
            .await
            .unwrap_or_else(|_| Err("Tác vụ Suno kết thúc bất thường.".into()));
            backend
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&operation);
            events.send(Event::Suno(operation, result));
        });
        Ok(id)
    }

    pub fn submit_music(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: MusicCommand,
        events: Events,
    ) -> AppResult<String> {
        let title = match command {
            MusicCommand::Save { .. } => "Lưu dự án playlist",
            MusicCommand::Load { .. } => "Mở dự án playlist",
            MusicCommand::New { .. } => "Tạo dự án playlist",
            MusicCommand::Import { .. } => "Nhập nhạc vào playlist",
            MusicCommand::Render { .. } => "Dựng playlist",
            MusicCommand::Plan { .. } => "Lập kế hoạch playlist",
            MusicCommand::GenerateImages { .. } => "Tạo ảnh nền playlist",
            MusicCommand::Schedule { .. } => "Xếp lịch đăng playlist",
            MusicCommand::Generate { .. } => "Tạo nhạc playlist",
            MusicCommand::CheckProvider { .. } => "Kiểm tra nhà cung cấp nhạc",
            MusicCommand::SaveAceUrl { .. } => "Lưu URL ACE-Step",
            MusicCommand::ImportUrl { .. } => "Nhập audio Suno",
        };
        let priority = if matches!(
            command,
            MusicCommand::Render { .. }
                | MusicCommand::Generate { .. }
                | MusicCommand::Plan { .. }
                | MusicCommand::GenerateImages { .. }
        ) {
            priority::NORMAL
        } else {
            priority::INTERACTIVE
        };
        let lane = if matches!(
            command,
            MusicCommand::Plan { .. }
                | MusicCommand::GenerateImages { .. }
                | MusicCommand::Generate { .. }
                | MusicCommand::CheckProvider { .. }
                | MusicCommand::ImportUrl { .. }
        ) {
            JobLane::Network
        } else {
            JobLane::Media
        };
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: title.into(),
                payload: serde_json::to_value(command)?,
                lane,
                priority,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S25".into()),
            },
            false,
            events,
        )
    }

    pub async fn execute_music(
        &self,
        command: MusicCommand,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        cancel.check()?;
        match command {
            MusicCommand::Save { path, project } => {
                validate_project(&project)?;
                write_project(&path, &project)?;
                Ok(json!({"musicProject":path,"saved":true}))
            }
            MusicCommand::Load { path, expected_id } => {
                let project = read_project(&path)?;
                if expected_id.is_some_and(|id| id != project.id) {
                    return Err("Tệp đã chọn thuộc dự án khác.".into());
                }
                Ok(json!({"musicProject":project,"path":path}))
            }
            MusicCommand::New { path, title } => {
                let mut project = MusicProject::default();
                if !title.trim().is_empty() {
                    project.title = title.trim().chars().take(200).collect();
                }
                write_project(&path, &project)?;
                Ok(json!({"musicProject":project,"path":path}))
            }
            MusicCommand::Import { path, files, draft } => {
                let mut project = save_draft(&path, draft)?;
                if files.is_empty() || files.len() + project.tracks.len() > 100 {
                    return Err("Playlist tối đa 100 bài.".into());
                }
                let assets = path
                    .with_extension("assets")
                    .join(&project.id)
                    .join("audio");
                std::fs::create_dir_all(&assets)?;
                for source in files {
                    cancel.check()?;
                    let source = std::path::absolute(source)?;
                    if !source.is_file() {
                        return Err(
                            format!("Không tìm thấy file nhạc: {}", source.display()).into()
                        );
                    }
                    let info = self.probe.probe(&source, cancel).await?;
                    if info.audio.is_none()
                        || !(0.0..=14_400.0).contains(&info.duration_seconds)
                        || info.duration_seconds == 0.0
                    {
                        return Err(format!(
                            "Tệp cần có audio dài tối đa 4 giờ: {}",
                            source.display()
                        )
                        .into());
                    }
                    let name = safe_name(source.file_name().unwrap_or_default());
                    let destination = unique_path(&assets, &name);
                    std::fs::copy(&source, &destination)?;
                    let title = source
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .chars()
                        .take(200)
                        .collect();
                    let track = MusicTrack {
                        title,
                        audio_path: Some(destination),
                        provider_id: "import".into(),
                        duration_seconds: info.duration_seconds,
                        license_note: Some(
                            "Người dùng tự xác nhận quyền sử dụng file đã nhập.".into(),
                        ),
                        ..Default::default()
                    };
                    project.tracks.push(track);
                }
                write_project(&path, &project)?;
                Ok(json!({"musicProject":project,"imported":project.tracks.len()}))
            }
            MusicCommand::Render {
                path,
                audio_only,
                draft,
            } => {
                let project = save_draft(&path, draft)?;
                music_render::render(self, &path, project, audio_only, cancel).await
            }
            MusicCommand::Plan {
                path,
                count,
                provider,
                model,
                draft,
            } => {
                let mut project = save_draft(&path, draft)?;
                if project.theme.trim().is_empty() {
                    return Err("Nhập chủ đề playlist trước khi lập kế hoạch.".into());
                }
                if !(1..=100).contains(&count) || project.tracks.len() + count > 100 {
                    return Err("Playlist tối đa 100 bài.".into());
                }
                let mut remaining = count;
                while remaining > 0 {
                    let batch = remaining.min(10);
                    plan_music(
                        self,
                        &mut project,
                        batch,
                        provider.as_deref(),
                        model.as_deref(),
                        cancel,
                    )
                    .await?;
                    cancel.check()?;
                    write_project(&path, &project)?;
                    remaining -= batch;
                }
                Ok(json!({"musicProject": project, "planned": count}))
            }
            MusicCommand::GenerateImages {
                path,
                provider,
                draft,
            } => {
                let mut project = save_draft(&path, draft)?;
                let images =
                    generate_music_images(self, &path, &mut project, provider.as_deref(), cancel)
                        .await?;
                Ok(json!({"musicProject": project, "generatedImages": images}))
            }
            MusicCommand::Schedule {
                path,
                destination,
                mut destinations,
                title,
                description,
                privacy,
                mode,
                scheduled_at,
                delay_minutes,
                spacing_minutes,
                daily_limit,
                draft,
            } => {
                let automatic = match mode.as_str() {
                    "review" => false,
                    "automatic" => true,
                    _ => return Err("Chế độ đăng phải là review hoặc automatic.".into()),
                };
                let project = save_draft(&path, draft)?;
                let video = project
                    .output_video_path
                    .as_ref()
                    .filter(|path| path.is_file())
                    .ok_or("Dựng playlist trước khi xếp lịch đăng.")?;
                if project.render_fingerprint.as_deref()
                    != Some(music_render::fingerprint(&project)?.as_str())
                {
                    return Err("Playlist đã thay đổi hoặc chưa được kiểm chứng. Hãy dựng lại video trước khi xếp lịch đăng.".into());
                }
                if !destination.is_empty() {
                    destinations.push(destination);
                }
                let title = if title.trim().is_empty() {
                    project.title.clone()
                } else {
                    title
                };
                let caption = if description.trim().is_empty() {
                    music_render::description(&project)
                } else {
                    description
                };
                let media = self.probe.probe(video, cancel).await?;
                let (width, height) = media.display_size();
                if width <= 0 || height <= 0 || media.duration_seconds <= 0.0 {
                    return Err("Video playlist thiếu hình hoặc thời lượng.".into());
                }
                let mut result = supermooo_publishing::reup_delivery::schedule_playlist(
                    &self.database,
                    supermooo_publishing::reup_delivery::VideoDelivery {
                        path: video,
                        project_id: &project.id,
                        destinations: &destinations,
                        metadata: supermooo_publishing::drafts::LibraryMetadata {
                            title,
                            caption: Some(caption),
                            duration_ms: Some((media.duration_seconds * 1_000.0).round() as i64),
                            width: Some(width),
                            height: Some(height),
                            pipeline: true,
                            ..Default::default()
                        },
                        privacy: privacy.trim(),
                        automatic,
                        earliest: scheduled_at,
                        delay_minutes,
                        spacing_minutes,
                        daily_limit,
                    },
                    self.oauth.breaker(),
                    cancel,
                )?;
                result["video"] = json!(video);
                Ok(result)
            }
            MusicCommand::Generate {
                path,
                track_index,
                draft,
            } => {
                let mut project = save_draft(&path, draft)?;
                let generated =
                    music_generation::generate(self, &path, &mut project, track_index, cancel)
                        .await?;
                Ok(json!({"musicProject": project, "generated": generated}))
            }
            MusicCommand::CheckProvider { provider } => {
                let status = music_generation::check(self, &provider, cancel).await?;
                Ok(json!({"musicStatus": status}))
            }
            MusicCommand::SaveAceUrl { url } => {
                let url = supermooo_ai::music::ace_base(&url)?;
                self.settings
                    .set_field("ai.music", "AceStepUrl", json!(url.as_str()))?;
                Ok(json!({"musicStatus": "Đã lưu URL ACE-Step.", "aceStepUrl": url.as_str()}))
            }
            MusicCommand::ImportUrl { path, url, draft } => {
                let mut project = save_draft(&path, draft)?;
                if project.tracks.len() >= 100 {
                    return Err("Playlist tối đa 100 bài.".into());
                }
                let (cached, duration_seconds) = self.suno_audio(&url, cancel).await?;
                let assets = path
                    .with_extension("assets")
                    .join(&project.id)
                    .join("audio");
                std::fs::create_dir_all(&assets)?;
                let output = unique_path(&assets, "suno-import.mp3");
                let staging =
                    supermooo_media::overlay::TemporaryDirectory::new_in(&assets, "suno-import")?;
                let candidate = staging.path().join("audio.mp3");
                tokio::fs::copy(cached, &candidate).await?;
                cancel.check()?;
                std::fs::rename(candidate, &output)?;
                let title = output
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let track = MusicTrack {
                    title,
                    provider_id: "import".into(),
                    audio_path: Some(output),
                    duration_seconds,
                    license_note: Some(
                        "Quyền sử dụng audio Suno phụ thuộc gói tài khoản và điều khoản Suno; kiểm tra trước khi đăng."
                            .into(),
                    ),
                    ..Default::default()
                };
                project.tracks.push(track);
                write_project(&path, &project)?;
                Ok(json!({"musicProject":project,"imported":true}))
            }
        }
    }

    async fn suno_audio(&self, input: &str, cancel: &Cancellation) -> AppResult<(PathBuf, f64)> {
        const MAX_AUDIO: usize = 100 * 1024 * 1024;
        let url = supermooo_publishing::suno::audio_url(input)?;
        let hash = platform::sha256(input.trim().as_bytes())?.to_ascii_lowercase();
        let directory = self.paths.cache("music-suno");
        let cached = directory.join(format!("{hash}.mp3"));
        let stage = if cached.try_exists()? {
            None
        } else {
            std::fs::create_dir_all(&directory)?;
            let mut used = 0u64;
            for file in std::fs::read_dir(&directory)? {
                let info = file?.metadata()?;
                if info.is_file() {
                    used = used.saturating_add(info.len());
                }
            }
            if used > 2 * 1024 * 1024 * 1024 {
                return Err("Cache Suno đã đầy (2 GB). Dọn cache trước khi tải thêm.".into());
            }
            let bytes = supermooo_ai::http::AiHttp::new(self.network.clone())
                .send(
                    "suno",
                    supermooo_ai::http::AiRequest::json(
                        supermooo_ai::reqwest::Method::GET,
                        url.as_str(),
                        None,
                    ),
                    std::time::Duration::from_secs(300),
                    MAX_AUDIO,
                    cancel,
                )
                .await?;
            let work =
                supermooo_media::overlay::TemporaryDirectory::new_in(&directory, "suno-audio")?;
            tokio::fs::write(work.path().join("audio.mp3"), bytes).await?;
            Some(work)
        };
        let audio = stage
            .as_ref()
            .map_or_else(|| cached.clone(), |work| work.path().join("audio.mp3"));
        if !(129..=MAX_AUDIO as u64).contains(&tokio::fs::metadata(&audio).await?.len()) {
            return Err("File Suno vượt giới hạn hoặc rỗng.".into());
        }
        let info = self.probe.probe(&audio, cancel).await?;
        if info.audio.is_none()
            || !info.duration_seconds.is_finite()
            || info.duration_seconds <= 0.0
        {
            return Err("Suno không trả file âm thanh có thể phát.".into());
        }
        cancel.check()?;
        if stage.is_some() {
            tokio::fs::rename(audio, &cached).await?;
        }
        Ok((cached, info.duration_seconds))
    }
}

fn validate_project(project: &MusicProject) -> AppResult<()> {
    if project.version != 1
        || project.id.len() != 32
        || !project.id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Dự án playlist không hợp lệ.".into());
    }
    if project.tracks.len() > 100 {
        return Err("Playlist tối đa 100 bài.".into());
    }
    Ok(())
}
fn read_project(path: &Path) -> AppResult<MusicProject> {
    if std::fs::metadata(path)?.len() > 16 * 1024 * 1024 {
        return Err("File dự án nhạc vượt giới hạn 16 MB.".into());
    }
    let project: MusicProject = serde_json::from_slice(&std::fs::read(path)?)?;
    validate_project(&project)?;
    Ok(project)
}
fn write_project(path: &Path, project: &MusicProject) -> AppResult<()> {
    validate_project(project)?;
    if path.exists() && read_project(path)?.id != project.id {
        return Err("File đích thuộc dự án khác. Hãy chọn tên file mới.".into());
    }
    let mut saved = project.clone();
    saved.updated_at = Some(chrono::Utc::now().to_rfc3339());
    supermooo_workflows::subtitles::atomic_write(path, &serde_json::to_vec_pretty(&saved)?)
}

fn save_draft(path: &Path, draft: Option<Box<MusicProject>>) -> AppResult<MusicProject> {
    let saved = read_project(path)?;
    let Some(draft) = draft else { return Ok(saved) };
    if saved.id != draft.id {
        return Err("Tệp đã chọn thuộc dự án khác. Mở tệp trước khi thao tác.".into());
    }
    write_project(path, &draft)?;
    Ok(*draft)
}

fn safe_name(value: &std::ffi::OsStr) -> String {
    let text = value.to_string_lossy();
    let mut result: String = text
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .take(160)
        .collect();
    if result.is_empty() {
        result = "track.audio".into();
    }
    result
}
fn unique_path(folder: &Path, name: &str) -> PathBuf {
    let path = folder.join(name);
    if !path.exists() {
        return path;
    }
    for index in 2..=1000 {
        let candidate = folder.join(format!("{index}-{name}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    folder.join(format!(
        "{}-{}",
        platform::new_id().unwrap_or_default(),
        name
    ))
}

async fn plan_music(
    backend: &Backend,
    project: &mut MusicProject,
    count: usize,
    provider: Option<&str>,
    model: Option<&str>,
    cancel: &Cancellation,
) -> AppResult<()> {
    let theme = project.theme.trim();
    let names = project
        .tracks
        .iter()
        .map(|track| track.title.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let request = LlmRequest {
        messages: vec![
            ChatMessage {
                role: ChatRole::System,
                content: "Bạn lập kế hoạch nhạc nguyên bản. Không mô phỏng nghệ sĩ cụ thể và không chép lời có bản quyền. Chỉ trả JSON {\"tracks\":[{\"title\":\"...\",\"prompt\":\"...\",\"lyrics\":\"\",\"imagePrompt\":\"...\",\"durationSeconds\":120,\"instrumental\":true}]}. Tên bài tiếng Việt, prompt nhạc và ảnh mô tả rõ cảm xúc, nhạc cụ, bố cục ảnh 16:9 không chữ. Nhạc không lời để lyrics rỗng. Thời lượng từ 30 đến 300 giây.".into(),
            },
            ChatMessage {
                role: ChatRole::User,
                content: format!("Chủ đề: {theme}\nTạo đúng {count} bài mới. Tránh tên đã có: {names}"),
            },
        ],
        model: model.map(str::to_owned),
        max_tokens: 14_000,
        temperature: 0.8,
        json_output: true,
    };
    let response = backend.llm.complete(provider, &request, cancel).await?;
    let raw = response.text.trim();
    let raw = if raw.starts_with("```") && raw.ends_with("```") {
        raw.split_once('\n')
            .and_then(|(_, body)| body.strip_suffix("```"))
            .unwrap_or(raw)
    } else {
        raw
    };
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PlannedTrack {
        title: String,
        prompt: String,
        image_prompt: String,
        duration_seconds: f64,
        instrumental: bool,
        #[serde(default)]
        lyrics: String,
    }
    #[derive(Deserialize)]
    struct Plan {
        tracks: Vec<PlannedTrack>,
    }
    let plan: Plan =
        serde_json::from_str(raw).map_err(|_| "LLM trả kế hoạch không đúng cấu trúc JSON.")?;
    if plan.tracks.len() != count {
        return Err(format!(
            "LLM trả {} bài trong khi yêu cầu {count}.",
            plan.tracks.len()
        )
        .into());
    }
    for item in plan.tracks {
        cancel.check()?;
        let title = item.title.trim();
        let prompt = item.prompt.trim();
        let image_prompt = item.image_prompt.trim();
        let lyrics = item.lyrics.trim();
        if !(1..=200).contains(&title.chars().count())
            || !(1..=10_000).contains(&prompt.chars().count())
            || !(1..=4_000).contains(&image_prompt.chars().count())
            || !(30.0..=300.0).contains(&item.duration_seconds)
            || (!item.instrumental && lyrics.is_empty())
        {
            return Err("LLM trả bài thiếu tên, prompt, ảnh hoặc thời lượng hợp lệ.".into());
        }
        project.tracks.push(MusicTrack {
            title: title.into(),
            prompt: prompt.into(),
            image_prompt: image_prompt.into(),
            lyrics: if item.instrumental {
                String::new()
            } else {
                lyrics.into()
            },
            instrumental: item.instrumental,
            requested_duration_seconds: item.duration_seconds,
            provider_id: "elevenlabs".into(),
            ..Default::default()
        });
    }
    Ok(())
}

async fn generate_music_images(
    backend: &Backend,
    path: &Path,
    project: &mut MusicProject,
    provider: Option<&str>,
    cancel: &Cancellation,
) -> AppResult<usize> {
    if project.tracks.is_empty() {
        return Err("Thêm bài nhạc trước khi tạo ảnh.".into());
    }
    let assets = std::path::absolute(path)?
        .with_extension("assets")
        .join(&project.id)
        .join("images");
    let work = supermooo_media::overlay::TemporaryDirectory::new_in(&assets, "generated")?;
    let settings = backend.settings.get("ai.images")?;
    let mut generated = 0;
    for index in 0..project.tracks.len() {
        cancel.check()?;
        let track = &mut project.tracks[index];
        let prompt = track.image_prompt.trim();
        let has_image = track
            .image_path
            .as_ref()
            .is_some_and(|image| image.is_file());
        if prompt.is_empty() {
            if has_image {
                continue;
            }
            return Err(format!("Bài {} chưa có prompt ảnh hoặc ảnh nền.", track.title).into());
        }
        let provider = provider
            .or(track.image_provider_id.as_deref())
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                supermooo_data::settings::field(&settings, "Provider").and_then(Value::as_str)
            })
            .unwrap_or("pollinations")
            .trim()
            .to_ascii_lowercase();
        let seed = track.seed.and_then(|value| u32::try_from(value).ok());
        let key = platform::sha256(&serde_json::to_vec(&json!({
            "version": 1, "provider": provider, "model": track.image_model,
            "seed": seed, "prompt": prompt, "settings": settings,
        }))?)?;
        if has_image && track.image_generation_key.as_deref() == Some(key.as_str()) {
            continue;
        }
        let temporary = backend
            .generate_image(
                prompt,
                (1536, 864),
                (Some(&provider), track.image_model.as_deref(), seed),
                work.path(),
                cancel,
            )
            .await?;
        let codec = super::whiteboard_backend::image_decoder(&temporary)?;
        let extension = if codec == "mjpeg" { "jpg" } else { codec };
        let output = assets.join(format!("{}.{extension}", platform::new_id()?));
        cancel.check()?;
        tokio::fs::rename(&temporary, &output).await?;
        track.image_path = Some(output);
        track.image_provider_id = Some(provider);
        track.image_generation_key = Some(key);
        write_project(path, project)?;
        generated += 1;
    }
    Ok(generated)
}
