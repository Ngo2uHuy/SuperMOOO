use chrono::Utc;
use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant, SystemTime},
};
use supermooo_ai::asr::{AsrOptions, AsrService, LocalWhisperAsr};
use supermooo_ai::llm::{LlmRegistry, LlmRequest};
use supermooo_ai::translation::{
    LocalMtTranslator, TranslateOptions, TranslationBackend, TranslatorRouter,
};
use supermooo_ai::worker::{AiWorkerClient, AiWorkerHost, WorkerOptions};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobSnapshot, JobStatus},
    paths::AppPaths,
    performance, platform,
};
use supermooo_data::{
    Database,
    jobs::JobRepository,
    secrets::SecretStore,
    settings::{SettingsStore, field},
};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    resources::RuntimeResources,
    tools::{ToolKind, ToolLocator},
};
use supermooo_media::{
    audio::WavPreparer,
    download::{DownloadFormat, DownloadRequest, YtDlpDownloader},
    encoder::EncoderDetector,
    export::ExportSettings,
    ffmpeg::{FfmpegRunner, Progress},
    probe::MediaProbe,
    tools::{
        BackgroundMusicOptions, BurnSubtitleOptions, ConvertFormat, ConvertOptions, EnhanceLevel,
        MaskOptions, MediaTools, MergeAudioOptions, SpeedOptions, SplitMode, SplitOptions,
        SubtitlePresetChoice, WatermarkOptions,
    },
};
use supermooo_publishing::{
    analytics_store::{AnalyticsReport, AnalyticsSettings, AnalyticsStore},
    connections::{ConnectionRow, ConnectionStore},
    oauth_connect::ChannelInfo,
};
#[path = "audiobook_backend.rs"]
mod audiobook_backend;
#[path = "avatar_backend.rs"]
mod avatar_backend;
pub use audiobook_backend::{AudiobookAction, AudiobookCommand};
pub use avatar_backend::{AvatarCommand, AvatarVideo};
#[path = "live_backend.rs"]
mod live_backend;
pub use live_backend::LiveCommand;
#[path = "livegame_backend.rs"]
mod livegame_backend;
#[path = "livegame_background.rs"]
mod livegame_background;
pub use livegame_backend::LiveGameCommand;
pub(crate) use livegame_backend::{
    LiveGameMonitor, Runtime as LiveGameRuntime, weekly_since as livegame_weekly_since,
};
pub use livegame_background::BackgroundRequest as LiveGameBackgroundRequest;
#[path = "music_backend.rs"]
mod music_backend;
pub use music_backend::{MusicCommand, MusicProject, MusicTrack};
#[path = "account_browser_backend.rs"]
pub(crate) mod account_browser_backend;
#[path = "backup_backend.rs"]
mod backup_backend;
#[path = "download_profiles.rs"]
pub(crate) mod download_profiles;
#[path = "download_scan.rs"]
pub(crate) mod download_scan;
#[path = "keyword_backend.rs"]
pub mod keyword_backend;
#[path = "music_charts_backend.rs"]
pub mod music_charts_backend;
#[path = "platform_trends.rs"]
pub mod platform_trends;
#[path = "telegram_backend.rs"]
pub(crate) mod telegram_backend;
#[path = "trending_backend.rs"]
pub mod trending_backend;
#[path = "viral_backend.rs"]
pub mod viral_backend;
#[path = "whiteboard_backend.rs"]
mod whiteboard_backend;
pub use backup_backend::{CreateBackup, StageRestore, StorageCommand};
pub use whiteboard_backend::{WhiteboardCommand, WhiteboardScene};
#[path = "analytics_backend.rs"]
mod analytics_backend;
#[path = "campaign_backend.rs"]
mod campaign_backend;
#[path = "publish_backend.rs"]
mod publish_backend;
pub use campaign_backend::CampaignCommand;
pub use publish_backend::PublishUpload;
#[path = "ai_controls.rs"]
mod ai_controls;
pub use ai_controls::{AiControlAction, AiControlOutcome};
#[path = "tts_backend.rs"]
mod tts_backend;
pub use tts_backend::{TtsAction, TtsBatchRequest, TtsCommand, VoiceListOwner};
#[path = "talkshow_backend.rs"]
mod talkshow_backend;
pub use talkshow_backend::TalkshowBatchRequest;
#[path = "karaoke_backend.rs"]
mod karaoke_backend;
#[path = "motion_backend.rs"]
mod motion_backend;
pub use karaoke_backend::{KaraokeAction, KaraokeCommand};
#[path = "library_backend.rs"]
mod library_backend;
pub(crate) use library_backend::sentiment;
pub use library_backend::{LibraryCommand, MAX_COMMENTS_PER_VIDEO};
#[path = "watch_backend.rs"]
mod watch_backend;
pub use watch_backend::WatchCommand;
#[path = "account_routes_backend.rs"]
pub(crate) mod account_routes_backend;
#[path = "auto_extra_backend.rs"]
mod auto_extra_backend;
#[path = "auto_localize_backend.rs"]
pub(crate) mod auto_localize_backend;
#[path = "auto_reup_backend.rs"]
pub(crate) mod auto_reup_backend;
#[path = "delivery_backend.rs"]
pub(crate) mod delivery_backend;
#[path = "reup_backend.rs"]
mod reup_backend;
#[path = "timeline_backend.rs"]
mod timeline_backend;
pub use motion_backend::{MotionAction, MotionCommand};
pub use timeline_backend::{TimelineAction, TimelineCommand};
#[path = "review_backend.rs"]
mod review_backend;
pub use reup_backend::{ReupAction, ReupCommand};
#[path = "youtube_backend.rs"]
mod youtube_backend;
pub use review_backend::{ReviewAction, ReviewCommand};
pub use youtube_backend::{YouTubeAction, YouTubeBatchRequest, YouTubeCommand, YouTubeScript};
#[path = "jobs_backend.rs"]
mod jobs_backend;
pub use jobs_backend::QueueBatchRequest;
#[path = "dubbing_batch.rs"]
pub(crate) mod dubbing_batch;
#[path = "dubbing_text.rs"]
pub(crate) mod dubbing_text;
#[path = "ui_preferences.rs"]
mod ui_preferences;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Info,
    Enhance,
    Convert,
    Compress,
    ExtractAudio,
    Trim,
    ChangeSpeed,
    MergeAudio,
    BackgroundMusic,
    Watermark,
    MaskRegion,
    Download,
    DownloadCatalog,
    BurnSubtitles,
    Split,
    Concat,
    Transcribe,
}
impl Action {
    pub const ALL: [Self; 17] = [
        Self::Info,
        Self::Enhance,
        Self::Convert,
        Self::Compress,
        Self::ExtractAudio,
        Self::Trim,
        Self::ChangeSpeed,
        Self::MergeAudio,
        Self::BackgroundMusic,
        Self::Watermark,
        Self::MaskRegion,
        Self::Download,
        Self::DownloadCatalog,
        Self::BurnSubtitles,
        Self::Split,
        Self::Concat,
        Self::Transcribe,
    ];
    pub const fn label(self) -> &'static str {
        match self {
            Self::Info => "Thông tin media",
            Self::Enhance => "Nâng chất lượng media",
            Self::Convert => "Đổi định dạng media",
            Self::Compress => "Nén media",
            Self::ExtractAudio => "Tách âm thanh",
            Self::Trim => "Cắt media",
            Self::ChangeSpeed => "Điều chỉnh tốc độ",
            Self::MergeAudio => "Ghép âm thanh",
            Self::BackgroundMusic => "Nền nhạc",
            Self::Watermark => "Logo / chữ",
            Self::MaskRegion => "Che phụ đề",
            Self::Download => "Tải video",
            Self::DownloadCatalog => "Quét nguồn video",
            Self::BurnSubtitles => "Gắn phụ đề",
            Self::Split => "Tách video",
            Self::Concat => "Nối clip",
            Self::Transcribe => "Bóc phụ đề từ lời thoại",
        }
    }
    pub const fn key(self) -> &'static str {
        match self {
            Self::Info => "download.video_info_endpoint",
            Self::Enhance => "download.enhance_media_endpoint",
            Self::Convert => "download.convert_media_endpoint",
            Self::Compress => "download.compress_media_endpoint",
            Self::ExtractAudio => "download.extract_audio_endpoint",
            Self::Trim => "download.trim_media_endpoint",
            Self::ChangeSpeed => "download.adjust_speed_endpoint",
            Self::MergeAudio => "download.merge_audio_endpoint",
            Self::BackgroundMusic => "download.background_music_endpoint",
            Self::Watermark => "download.watermark_endpoint",
            Self::MaskRegion => "download.mask_subtitles_endpoint",
            Self::Download => "download.video_endpoint",
            Self::DownloadCatalog => "download.catalog_endpoint",
            Self::BurnSubtitles => "download.burn_subtitles_endpoint",
            Self::Split => "download.split_media_endpoint",
            Self::Concat => "download.concat_media_endpoint",
            Self::Transcribe => "asr.local.whisper",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MediaRequest {
    pub action: Action,
    pub input_path: PathBuf,
    pub output_folder: Option<PathBuf>,
    pub target_format: ConvertFormat,
    pub quality: String,
    pub bitrate: String,
    pub start_time: String,
    pub end_time: String,
    pub reencode: bool,
    pub enhance_level: EnhanceLevel,
    pub audio_boost: bool,
    pub crf: i32,
    pub speed: SpeedOptions,
    pub auxiliary_path: PathBuf,
    pub merge_audio: MergeAudioOptions,
    pub background_music: BackgroundMusicOptions,
    pub watermark: WatermarkOptions,
    pub mask: MaskOptions,
    pub url: String,
    pub download_format: DownloadFormat,
    pub download_no_watermark: bool,
    pub download_scan: CatalogOptions,
    pub subtitle_path: PathBuf,
    pub split_mode: SplitMode,
    pub split_parts: i32,
    pub split_segment_seconds: f64,
    pub split_scene_threshold: f64,
    pub split_min_seconds: f64,
    pub input_paths_text: String,
    pub asr: AsrOptions,
    pub export: Option<ExportSettings>,
    pub subtitle_style: SubtitlePresetChoice,
    pub subtitle_font_size: i32,
}

impl Default for MediaRequest {
    fn default() -> Self {
        Self {
            action: Action::Info,
            input_path: PathBuf::new(),
            output_folder: None,
            target_format: ConvertFormat::Mp4,
            quality: "High".into(),
            bitrate: "320k".into(),
            start_time: "0".into(),
            end_time: String::new(),
            reencode: false,
            enhance_level: EnhanceLevel::Super,
            audio_boost: true,
            crf: 24,
            speed: SpeedOptions::default(),
            auxiliary_path: PathBuf::new(),
            merge_audio: MergeAudioOptions::default(),
            background_music: BackgroundMusicOptions::default(),
            watermark: WatermarkOptions::default(),
            mask: MaskOptions::default(),
            url: String::new(),
            download_format: DownloadFormat::Best,
            download_no_watermark: true,
            download_scan: CatalogOptions::default(),
            subtitle_path: PathBuf::new(),
            split_mode: SplitMode::EqualParts,
            split_parts: 3,
            split_segment_seconds: 60.0,
            split_scene_threshold: 0.3,
            split_min_seconds: 3.0,
            input_paths_text: String::new(),
            asr: AsrOptions::default(),
            export: None,
            subtitle_style: SubtitlePresetChoice::default(),
            subtitle_font_size: 50,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CatalogOptions {
    pub platform: String,
    pub kind: String,
    pub category: String,
    pub content_type: String,
    pub sort: String,
    pub date_from: String,
    pub date_to: String,
    pub limit: usize,
}

impl Default for CatalogOptions {
    fn default() -> Self {
        Self {
            platform: String::new(),
            kind: "auto".into(),
            category: String::new(),
            content_type: "videos".into(),
            sort: "default".into(),
            date_from: String::new(),
            date_to: String::new(),
            limit: 200,
        }
    }
}

pub struct DownloadScanResult {
    pub rows: Vec<Value>,
    pub errors: Vec<String>,
    pub cancelled: bool,
}

#[derive(Default)]
pub struct Snapshot {
    pub jobs: Vec<JobSnapshot>,
    pub running_jobs: i64,
    pub queued_jobs: i64,
    pub succeeded_today: i64,
    pub failed_today: i64,
    pub open_actions: i64,
    pub tools: Vec<(String, Result<PathBuf, String>)>,
    pub table_counts: Vec<(String, i64)>,
    pub theme: String,
    pub tool_paths: Vec<(ToolKind, String)>,
}

pub struct PublishingSnapshot {
    pub destinations: Vec<supermooo_publishing::drafts::DraftDestination>,
    pub publications: Vec<supermooo_publishing::drafts::DraftPublication>,
    pub actions: Vec<supermooo_publishing::drafts::PublishingAction>,
}

pub enum AccountAction {
    RefreshToken,
    SyncDestinations,
    OpenBrowser,
    CaptureWebSession,
    CheckWebSession,
    Disconnect { revoke: bool },
    ReadChannel(String),
    UpdateChannel(String, ChannelInfo),
}
impl AccountAction {
    pub fn label(&self) -> &'static str {
        match self {
            Self::RefreshToken => "Gia hạn token",
            Self::SyncDestinations => "Đồng bộ kênh",
            Self::OpenBrowser => "Mở hồ sơ trình duyệt",
            Self::CaptureWebSession => "Lưu phiên từ trình duyệt",
            Self::CheckWebSession => "Kiểm tra phiên HTTP",
            Self::Disconnect { revoke: false } => "Ngắt kết nối trên máy",
            Self::Disconnect { revoke: true } => "Thu hồi quyền tại nền tảng",
            Self::ReadChannel(_) => "Đọc thông tin kênh",
            Self::UpdateChannel(_, _) => "Lưu thông tin kênh",
        }
    }
}

pub enum AccountOutcome {
    Complete(String),
    ChannelInfo(ChannelInfo),
}

pub enum SubtitleSource {
    File(PathBuf),
    Project(PathBuf),
}
pub enum SubtitleDestination {
    File {
        path: PathBuf,
        json: bool,
        use_translation: bool,
    },
    Project(PathBuf),
}
pub enum SubtitleTranslation {
    Line { index: usize, original: String },
    All(Vec<supermooo_workflows::subtitles::SubtitleEntry>),
}
pub enum SubtitleTranslationResult {
    Cancelled,
    Line {
        index: usize,
        original: String,
        translated: String,
    },
    All(Vec<supermooo_workflows::subtitles::SubtitleEntry>),
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateCommand {
    #[serde(default)]
    pub texts: Vec<String>,
    pub input_path: Option<PathBuf>,
    pub output_path: Option<PathBuf>,
    #[serde(flatten)]
    pub options: TranslateOptions,
    pub model_path: Option<PathBuf>,
    pub backend: Option<String>,
    pub proxy_profile_id: Option<String>,
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmCommand {
    pub provider: Option<String>,
    #[serde(default)]
    pub action: LlmAction,
    #[serde(default)]
    pub request: LlmRequest,
    pub proxy_profile_id: Option<String>,
}
pub use supermooo_workflows::audio_process::AudioProcessRequest;
pub use supermooo_workflows::dubbing::DubbingRequest;
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LlmAction {
    #[default]
    Complete,
    Models,
    Check,
}
pub struct DubbingFrame {
    pub image: egui::ColorImage,
    pub at: f64,
    pub last: f64,
}
pub enum Event {
    Suno(String, Result<supermooo_publishing::suno::Outcome, String>),
    AutoReup(u64, Result<Value, String>),
    AutoReupChanged,
    DiskWarning(String),
    CampaignsChanged,
    PublishingChanged,
    TikTokCreatorInfo(
        String,
        Result<supermooo_publishing::tiktok_upload::CreatorInfo, String>,
    ),
    ReviewBatchQueued(String, Result<Vec<String>, String>),
    DubbingBatchPrepared(Result<dubbing_batch::PreparedDubbing, String>),
    DubbingFrame(u64, Result<DubbingFrame, String>),
    DubbingCover(Result<PathBuf, String>),
    JobSteps(
        u64,
        String,
        Result<Vec<supermooo_core::pipelines::JobStepRecord>, String>,
    ),
    YouTubeLibrary(String, Result<Value, String>),
    YouTubeBatchQueued(String, Result<Vec<String>, String>),
    TalkshowBatchQueued(String, Result<Vec<String>, String>),
    TtsBatchQueued(String, Result<Vec<String>, String>),
    TtsHistory(
        u64,
        Result<Vec<supermooo_data::media_files::MediaFileRecord>, String>,
    ),
    OutputFiles(
        u64,
        Result<Vec<supermooo_data::media_files::MediaFileRecord>, String>,
    ),
    PublishingSnapshot(u64, Result<PublishingSnapshot, String>),
    WorkflowPublications(
        u64,
        Result<Vec<supermooo_publishing::drafts::DraftPublication>, String>,
    ),
    PublishingActionResolved(String, Result<(), String>),
    TtsVoices(
        VoiceListOwner,
        u64,
        Result<Vec<supermooo_ai::tts::voices::VoiceInfo>, String>,
    ),
    AiControl(String, Result<AiControlOutcome, String>),
    Snapshot(Snapshot),
    Started(String, String),
    Progress(String, f64, String),
    Finished(String, Result<Value, String>),
    Saved,
    Error(String),
    AiCapabilities(String),
    Analytics(Result<Box<AnalyticsReport>, String>),
    AnalyticsSettings(bool, Result<AnalyticsSettings, String>),
    AnalyticsQueued(Result<(usize, usize), String>),
    AnalyticsHealth(supermooo_publishing::analytics_health::HealthScan),
    AnalyticsCountry(Result<supermooo_publishing::analytics_country::CountryReport, String>),
    Connections(Vec<ConnectionRow>),
    YouTubeQuota(supermooo_publishing::quota::QuotaUsage),
    DownloadScan(Result<DownloadScanResult, String>),
    DownloadThumbnail(String, Option<eframe::egui::ColorImage>),
    DownloadImport(Result<String, String>),
    DownloadBatch(Result<usize, String>),
    DownloadHistory(Result<Vec<supermooo_data::media_files::MediaFileRecord>, String>),
    DownloadCommentSaved(String, i64, usize),
    PlexServer(bool, Result<String, String>),
    SubtitlesLoaded(
        u64,
        Result<Vec<supermooo_workflows::subtitles::SubtitleEntry>, String>,
    ),
    SubtitlesSaved(u64, Result<PathBuf, String>),
    SubtitlesTranslated(String, u64, Result<SubtitleTranslationResult, String>),
    ConnectionUpdate(bool, Result<Vec<ConnectionRow>, String>),
    OAuthClient(
        String,
        bool,
        Result<
            (
                Option<String>,
                supermooo_publishing::oauth_provider::OAuthOptions,
            ),
            String,
        >,
    ),
    OAuthOptionsSaved(Result<(), String>),
    PlatformSecret(bool, Result<bool, String>),
    PlatformSecretCleared(Result<(), String>),
    TelegramSaved(Option<viral_backend::Period>, Result<bool, String>),
    TelegramLoaded(Result<(telegram_backend::Settings, String, bool), String>),
    MediaHostLoaded(Result<supermooo_publishing::media_host::MediaHostSettings, String>),
    MediaHostSaved(Result<supermooo_publishing::media_host::MediaHostSettings, String>),
    MediaHostCleared(Result<(), String>),
    MediaHostTested(Result<(), String>),
    OAuthStarted(Result<supermooo_publishing::oauth_connect::OAuthStart, String>),
    Destinations(Vec<supermooo_publishing::oauth_connect::DestinationRow>),
    AccountOperation(String, String, Result<AccountOutcome, String>),
    BrowserBatchProgress(String, usize, usize, String),
    BrowserBatchFinished(String, String, Vec<String>),
    BrowserVerification(Result<std::collections::HashSet<String>, String>),
    AccountNetwork(Result<account_routes_backend::Outcome, String>),
}

#[derive(Clone)]
pub struct Events {
    pub sender: mpsc::Sender<Event>,
    pub context: egui::Context,
}
impl Events {
    pub fn send(&self, event: Event) {
        if self.sender.send(event).is_ok() {
            self.context.request_repaint();
        }
    }
}

pub struct Backend {
    pub paths: AppPaths,
    pub database: Database,
    pub settings: SettingsStore,
    pub tools: ToolLocator,
    pub resources: Arc<RuntimeResources>,
    pub probe: Arc<MediaProbe>,
    pub media: Arc<MediaTools>,
    pub ffmpeg: Arc<FfmpegRunner>,
    pub encoders: Arc<EncoderDetector>,
    pub downloader: Arc<YtDlpDownloader>,
    pub jobs: JobRepository,
    pub disk: supermooo_infrastructure::disk_monitor::DiskMonitor,
    pub queue: Arc<supermooo_infrastructure::job_queue::JobQueue>,
    queue_runtime: Mutex<Option<tokio::runtime::Handle>>,
    watch_checks: Mutex<HashMap<i64, String>>,
    avatar_engine: supermooo_workflows::avatar::MuseTalk,
    avatar_jobs: tokio::sync::Mutex<()>,
    live_inference: live_backend::Inference,
    live_broadcast: tokio::sync::Mutex<supermooo_workflows::broadcast::Broadcast>,
    livegame: Arc<livegame_backend::Runtime>,
    whiteboard_repair: tokio::sync::Mutex<()>,
    preference_saves: Mutex<HashMap<&'static str, ui_preferences::PendingSave>>,
    music_chart_gate: tokio::sync::Mutex<()>,
    suno: supermooo_publishing::suno::Client,
    keyword_cache: tokio::sync::Mutex<HashMap<keyword_backend::Filter, keyword_backend::Result>>,
    trending_cache: tokio::sync::Mutex<HashMap<String, trending_backend::Report>>,
    viral_cache: tokio::sync::Mutex<HashMap<viral_backend::CacheKey, viral_backend::Cached>>,
    platform_trend_cache:
        tokio::sync::Mutex<HashMap<platform_trends::Query, platform_trends::Report>>,
    pub files: supermooo_data::media_files::MediaFileStore,
    pub drafts: supermooo_publishing::drafts::DraftStore,
    pub ai: AiWorkerClient,
    wav: WavPreparer,
    asr: AsrService,
    pub cleanup: Arc<supermooo_ai::audio::AudioCleanup>,
    pub local_mt: Arc<LocalMtTranslator>,
    pub network: Arc<supermooo_infrastructure::network::router::NetworkRouter>,
    routes: Arc<supermooo_infrastructure::network::account_route::AccountRoutes>,
    auto_reup_stop: Cancellation,
    auto_reup_scan: tokio::sync::Mutex<()>,
    pub llm: Arc<LlmRegistry>,
    pub translator: Arc<TranslatorRouter>,
    pub tts: Arc<supermooo_ai::tts::service::TtsService>,
    pub analytics: AnalyticsStore,
    pub connections: ConnectionStore,
    account_browsers: Mutex<HashMap<String, AccountBrowser>>,
    pub oauth: Arc<supermooo_publishing::oauth_connect::OAuthConnectService>,
    active: Mutex<HashMap<String, Cancellation>>,
}

struct AccountBrowser {
    process: Option<std::process::Child>,
    seen_window: bool,
    route_id: String,
    proxy: Option<String>,
    session_profile: Option<(PathBuf, SystemTime)>,
}

impl Backend {
    pub fn load_outputs(&self, runtime: &tokio::runtime::Handle, revision: u64, events: Events) {
        let files = self.files.clone();
        runtime.spawn_blocking(move || {
            events.send(Event::OutputFiles(
                revision,
                files
                    .query(Some(&["output"]), None, 500, 0)
                    .map_err(|error| error.to_string()),
            ))
        });
    }

    fn download_folder(&self, configured_output: Option<&str>) -> AppResult<PathBuf> {
        let download = self.settings.get("download")?;
        match field(&download, "DownloadDir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|folder| !folder.is_empty())
        {
            Some(folder) => Ok(std::path::absolute(folder)?),
            None => self.paths.download_root(configured_output),
        }
    }
    pub fn load_publishing(&self, runtime: &tokio::runtime::Handle, revision: u64, events: Events) {
        let drafts = self.drafts.clone();
        runtime.spawn_blocking(move || {
            let snapshot = (|| -> AppResult<_> {
                Ok(PublishingSnapshot {
                    destinations: drafts.destinations()?,
                    publications: drafts.publications(300)?,
                    actions: drafts.open_actions()?,
                })
            })();
            events.send(Event::PublishingSnapshot(
                revision,
                snapshot.map_err(|error| error.to_string()),
            ));
        });
    }
    pub fn load_workflow_publications(
        &self,
        runtime: &tokio::runtime::Handle,
        revision: u64,
        job_id: String,
        events: Events,
    ) {
        let drafts = self.drafts.clone();
        runtime.spawn_blocking(move || {
            let result = drafts
                .workflow_publications(&job_id)
                .map_err(|error| error.to_string());
            events.send(Event::WorkflowPublications(revision, result));
        });
    }
    pub fn resolve_publishing_action(
        &self,
        runtime: &tokio::runtime::Handle,
        id: String,
        events: Events,
    ) {
        let drafts = self.drafts.clone();
        runtime.spawn_blocking(move || {
            let result = drafts
                .resolve_action(&id)
                .map_err(|error| error.to_string());
            events.send(Event::PublishingActionResolved(id, result));
        });
    }
    pub fn create_publication_draft(
        &self,
        request: supermooo_publishing::drafts::DraftRequest<'_>,
    ) -> AppResult<String> {
        self.drafts.create_draft(request)
    }
    async fn register_outputs(
        &self,
        paths: Vec<PathBuf>,
        operation: &'static str,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let files = self.files.clone();
        let output = paths.clone();
        tokio::task::spawn_blocking(move || -> AppResult<()> {
            for path in &output {
                files.register_output(path, operation)?;
            }
            Ok(())
        })
        .await??;
        if !matches!(operation, "audio" | "tts" | "voice" | "download") {
            for path in paths
                .iter()
                .filter(|path| supermooo_publishing::drafts::video_path(path))
            {
                let metadata = supermooo_publishing::drafts::LibraryMetadata {
                    pipeline: true,
                    ai: matches!(operation, "talkshow" | "youtube" | "lipsync" | "whiteboard"),
                    reupload: operation == "reup",
                    ..Default::default()
                };
                if let Err(error) = self
                    .ingest_library_video(path.clone(), metadata, cancel)
                    .await
                    && !cancel.is_cancelled()
                {
                    eprintln!(
                        "Không đưa được thành phẩm {} vào kho đăng bài: {error}",
                        path.display()
                    );
                }
            }
        }
        Ok(())
    }

    async fn ingest_library_video(
        &self,
        path: PathBuf,
        mut meta: supermooo_publishing::drafts::LibraryMetadata,
        cancel: &Cancellation,
    ) -> AppResult<String> {
        let media = self.probe.probe(&path, cancel).await?;
        let (width, height) = media.display_size();
        if width <= 0
            || height <= 0
            || !media.duration_seconds.is_finite()
            || media.duration_seconds <= 0.0
        {
            return Err("File không có luồng video hợp lệ.".into());
        }
        meta.width = Some(width);
        meta.height = Some(height);
        meta.duration_ms = Some((media.duration_seconds * 1000.0) as i64);
        let drafts = self.drafts.clone();
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || drafts.ingest_video(&path, &meta, &cancel)).await?
    }
    pub async fn execute_dubbing(
        &self,
        mut request: DubbingRequest,
        progress: Option<supermooo_media::ffmpeg::Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        supermooo_workflows::dubbing::validate(&request)?;
        if let Some(url) = request.source_url() {
            let paths = self.settings.get("paths")?;
            let root = field(&paths, "OutputRoot").and_then(Value::as_str);
            let folder = self.download_folder(root)?;
            let downloaded = self
                .downloader
                .download(
                    DownloadRequest {
                        url: url.into(),
                        output_folder: folder,
                        ..Default::default()
                    },
                    progress.clone(),
                    cancel,
                )
                .await?;
            request.source_path = downloaded.file_path;
            self.register_outputs(vec![request.source_path.clone()], "download", cancel)
                .await?;
            if request.output_path.as_os_str().is_empty() {
                let folder = self.paths.output_root(root)?.join("Localize");
                let source = request
                    .source_path
                    .file_name()
                    .ok_or("Thiếu tên video đã tải.")?;
                request.output_path = supermooo_workflows::youtube_pipeline::available_output(
                    &request.output_for(&folder.join(source)),
                )?;
            }
            supermooo_workflows::dubbing::validate(&request)?;
        }
        let info = self.probe.probe(&request.source_path, cancel).await?;
        if (!request.subtitles_only && info.video.is_none())
            || !info.duration_seconds.is_finite()
            || info.duration_seconds <= 0.0
        {
            return Err("Nguồn phải có thời lượng hợp lệ. Chế độ lồng tiếng cần video.".into());
        }
        let work =
            supermooo_media::overlay::TemporaryDirectory::new(&self.paths, "aivs-dubbing-prep")?;
        let projects = supermooo_workflows::projects::ProjectIndex::new(
            self.paths.clone(),
            self.database.clone(),
        );
        if request.use_edited_subtitles
            && request.subtitle_path.as_os_str().is_empty()
            && let Some(entries) = projects.saved_subtitles(&request.source_path)?
        {
            let path = work.path().join("edited.json");
            supermooo_workflows::subtitles::write_json(&path, &entries)?;
            request.subtitle_path = path;
        }
        if request.use_asr && request.subtitle_path.as_os_str().is_empty() {
            if let Some(progress) = &progress {
                progress(0.0, "Bóc phụ đề từ lời thoại…");
            }
            let prepared = self
                .wav
                .prepare(&request.source_path, 16000, cancel)
                .await?;
            let transcript = self
                .asr
                .transcribe(
                    &prepared.path,
                    &request.asr_options(),
                    progress.clone(),
                    cancel,
                )
                .await?;
            let path = if request.subtitles_only
                || request
                    .subtitle_style
                    .as_ref()
                    .is_some_and(|style| style.karaoke_color.is_some())
            {
                let path = work.path().join("asr.json");
                supermooo_workflows::subtitles::write_json(
                    &path,
                    &supermooo_workflows::subtitles::from_transcript(&transcript),
                )?;
                path
            } else {
                let path = work.path().join("asr.srt");
                tokio::fs::write(&path, transcript.srt()).await?;
                path
            };
            request.subtitle_path = path;
        }
        if request.subtitle_path.as_os_str().is_empty() {
            return Err("Chọn file phụ đề, dùng phụ đề đã lưu ở S02 hoặc bật ASR.".into());
        }
        if request.translate {
            if let Some(progress) = &progress {
                progress(0.0, "Dịch phụ đề…");
            }
            let entries = supermooo_workflows::subtitles::read(&request.subtitle_path)?;
            supermooo_workflows::subtitles::validate(&entries, Some(info.duration_seconds))?;
            let backend = self
                .translator
                .resolve(request.translation_backend.as_deref(), cancel)
                .await?;
            let translated = supermooo_workflows::subtitles::translate_pending_routed(
                &self.translator,
                backend,
                &entries,
                &TranslateOptions {
                    source_language: if request.source_language.trim().is_empty() {
                        "auto".into()
                    } else {
                        request.source_language.clone()
                    },
                    target_language: request.language.clone().ok_or("Thiếu ngôn ngữ đích.")?,
                    context: request.translation_context.clone(),
                },
                progress.clone(),
                cancel,
            )
            .await?;
            let path = work.path().join("translated.json");
            supermooo_workflows::subtitles::write_json(&path, &translated)?;
            request.subtitle_path = path;
        }
        let burned_text = if request.blur_on_text || request.inpaint_subtitles {
            Some(
                self.prepare_burned_text(&request, &info, work.path(), progress.as_ref(), cancel)
                    .await?,
            )
        } else {
            None
        };
        if request.subtitles_only {
            return self
                .export_dubbing_subtitles(&request, &info, progress, cancel)
                .await;
        }
        let result = supermooo_workflows::dubbing::execute(
            &self.paths,
            &self.tts,
            &self.media,
            &self.probe,
            &self.ffmpeg,
            &self.cleanup,
            &request,
            burned_text.as_ref(),
            progress,
            cancel,
        )
        .await?;
        let source = request.source_path;
        let result = tokio::task::spawn_blocking(move || {
            let mut result = result;
            projects.record_localize(&source, &mut result)?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(result)
        })
        .await??;
        self.register_outputs(vec![result.path.clone()], "localize", cancel)
            .await?;
        Ok(serde_json::to_value(result)?)
    }

    async fn export_dubbing_subtitles(
        &self,
        request: &DubbingRequest,
        info: &supermooo_media::probe::MediaInfo,
        progress: Option<supermooo_media::ffmpeg::Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        use supermooo_workflows::{subtitles, youtube_pipeline::available_output};

        let output = std::path::absolute(&request.output_path)?;
        let srt = if request.renders_video() {
            available_output(&output.with_extension("srt"))?
        } else {
            output.clone()
        };
        let vtt = available_output(&srt.with_extension("vtt"))?;
        let segments = available_output(&srt.with_extension("segments.json"))?;
        let entries = subtitles::read(&request.subtitle_path)?;
        subtitles::validate(&entries, Some(info.duration_seconds))?;
        if entries.is_empty() {
            return Err("Không tìm thấy lời thoại để xuất phụ đề.".into());
        }
        cancel.check()?;
        let folder = output.parent().ok_or("Thiếu thư mục xuất phụ đề.")?;
        tokio::fs::create_dir_all(folder).await?;
        let stage = supermooo_media::overlay::TemporaryDirectory::new_in(folder, "aivs-subs")?;
        let staged_srt = stage.path().join("subs.srt");
        let staged_vtt = stage.path().join("subs.vtt");
        let staged_segments = stage.path().join("segments.json");
        subtitles::write_srt(&staged_srt, &entries, true)?;
        subtitles::write_vtt(&staged_vtt, &entries, true)?;
        subtitles::write_json(&staged_segments, &entries)?;
        cancel.check()?;
        if request.overwrite && !request.renders_video() {
            std::fs::rename(staged_srt, &srt)?;
        } else {
            platform::publish_new(&staged_srt, &srt)?;
        }
        platform::publish_new(&staged_vtt, &vtt)?;
        platform::publish_new(&staged_segments, &segments)?;
        let mut files = vec![srt.clone(), vtt.clone(), segments.clone()];
        self.register_outputs(files.clone(), "subtitles", cancel)
            .await?;
        let mut warnings = Vec::new();
        let video = if request.renders_video() && info.video.is_some() {
            if request.composes_video() {
                warnings.extend(
                    supermooo_workflows::dubbing::render_layout(
                        &self.ffmpeg,
                        request,
                        info,
                        stage.path(),
                        &entries,
                        supermooo_workflows::dubbing::VideoParts::default(),
                        progress,
                        cancel,
                    )
                    .await?
                    .1,
                );
            } else {
                self.media
                    .burn_subtitles_to_with_overwrite(
                        &request.source_path,
                        &srt,
                        &output,
                        request.overwrite,
                        progress,
                        cancel,
                    )
                    .await?;
            }
            self.register_outputs(vec![output.clone()], "subtitles", cancel)
                .await?;
            files.push(output.clone());
            Some(output)
        } else {
            if request.renders_video() {
                warnings.push("Nguồn chỉ có audio; đã xuất phụ đề rời.".into());
            }
            None
        };
        Ok(
            serde_json::json!({"path": video.as_ref().unwrap_or(&srt), "videoPath": video,
            "subtitlePath": srt, "vttPath": vtt, "segmentsFile": segments,
            "subtitleCount": entries.len(), "files": files, "warnings": warnings}),
        )
    }
    pub async fn execute_audio_process(
        &self,
        request: AudioProcessRequest,
        progress: Option<supermooo_media::ffmpeg::Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let result = supermooo_workflows::audio_process::execute(
            &self.paths,
            &self.cleanup,
            &self.ffmpeg,
            &self.probe,
            &request,
            progress,
            cancel,
        )
        .await?;
        let mut outputs = vec![result.path.clone()];
        if let Some(sidecar) = &result.speech_regions_path
            && *sidecar != result.path
        {
            outputs.push(sidecar.clone());
        }
        self.register_outputs(outputs, "audio", cancel).await?;
        Ok(serde_json::to_value(result)?)
    }
    pub fn submit_dubbing(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        request: DubbingRequest,
        events: Events,
    ) -> AppResult<String> {
        let (job, manual) = self.prepare_dubbing(request)?;
        self.enqueue_native(runtime, job, manual, events)
    }
    pub(super) fn prepare_dubbing(
        &self,
        mut request: DubbingRequest,
    ) -> AppResult<(supermooo_core::jobs::JobRequest, bool)> {
        let mut billed_asr = false;
        if request.use_asr && request.subtitle_path.as_os_str().is_empty() {
            let mut options = request.asr_options();
            billed_asr = self.asr.configure(&mut options)?.is_cloud();
            request.asr_provider = options.provider;
            request.asr_model = options.model;
        }
        let voice = supermooo_ai::tts::routing::provider_for(&request.voice_id).unwrap_or("");
        let manual = billed_asr
            || (!request.subtitles_only && supermooo_ai::tts::cloud::is_cloud(voice))
            || (request.translate && request.translation_backend.as_deref() != Some("local-mt"));
        let label = if request.subtitles_only {
            "Tạo phụ đề"
        } else {
            "Lồng tiếng video"
        };
        let name = if let Some(url) = request.source_url() {
            supermooo_infrastructure::network::router::parse_web_url(url)?
                .host_str()
                .unwrap_or_default()
                .to_owned()
        } else {
            request
                .source_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        Ok((
            supermooo_core::jobs::JobRequest {
                job_type: Self::dubbing_job_type().into(),
                title: format!("{label}: {name}"),
                payload: serde_json::to_value(request)?,
                lane: JobLane::Media,
                priority: supermooo_core::jobs::priority::NORMAL,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S01".into()),
            },
            manual,
        ))
    }
    pub async fn shutdown_ai(&self) -> AppResult<()> {
        let worker = self.ai.stop(&Cancellation::default()).await;
        let mt = self.local_mt.shutdown().await;
        let llm = self.llm.shutdown().await;
        let tts = self.tts.native.runtime.shutdown().await;
        let errors = [worker, mt, llm, tts]
            .into_iter()
            .filter_map(Result::err)
            .map(|error| error.to_string())
            .collect::<Vec<_>>();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(" | ").into())
        }
    }
    pub async fn execute_llm(
        &self,
        command: LlmCommand,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        if let Some(profile) = command.proxy_profile_id {
            self.network.connect_proxy(&profile, cancel).await?;
        }
        match command.action {
            LlmAction::Complete => Ok(serde_json::to_value(
                self.llm
                    .complete(command.provider.as_deref(), &command.request, cancel)
                    .await?,
            )?),
            LlmAction::Models | LlmAction::Check => {
                let provider = match command.provider {
                    Some(provider) => provider,
                    None => self.llm.models_settings().await?.text_provider,
                };
                if matches!(command.action, LlmAction::Models) {
                    Ok(serde_json::to_value(
                        self.llm.list_models(&provider, cancel).await?,
                    )?)
                } else {
                    Ok(serde_json::to_value(
                        self.llm.check(&provider, cancel).await?,
                    )?)
                }
            }
        }
    }
    pub async fn execute_translation(
        &self,
        request: TranslateCommand,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        if request.input_path.is_some() && !request.texts.is_empty() {
            return Err("Chọn inputPath hoặc texts để dịch, không dùng cùng lúc.".into());
        }
        if request.model_path.is_some() {
            return Err("Model riêng chỉ áp cho lệnh --translate-local.".into());
        }
        if request.output_path.is_some() && request.input_path.is_none() {
            return Err("Xuất file phụ đề cần inputPath.".into());
        }
        if let Some(profile) = request.proxy_profile_id {
            self.network.connect_proxy(&profile, cancel).await?;
        }
        let selected = self
            .translator
            .resolve(request.backend.as_deref(), cancel)
            .await?;
        if let Some(input) = request.input_path {
            let entries =
                tokio::task::spawn_blocking(move || supermooo_workflows::subtitles::read(&input))
                    .await??;
            let entries = supermooo_workflows::subtitles::translate_all_routed(
                &self.translator,
                selected,
                &entries,
                &request.options,
                None,
                cancel,
            )
            .await?;
            cancel.check()?;
            let entries = if let Some(path) = request.output_path.clone() {
                tokio::task::spawn_blocking(move || -> AppResult<_> {
                    if path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("srt"))
                    {
                        supermooo_workflows::subtitles::write_srt(&path, &entries, true)?;
                    } else {
                        supermooo_workflows::subtitles::write_json(&path, &entries)?;
                    }
                    Ok(entries)
                })
                .await??
            } else {
                entries
            };
            Ok(
                serde_json::json!({"backend":selected.as_str(),"entries":entries,"outputPath":request.output_path}),
            )
        } else {
            let translated = self
                .translator
                .translate(selected, &request.texts, &request.options, None, cancel)
                .await?;
            Ok(serde_json::json!({"backend":selected.as_str(),"translations":translated}))
        }
    }
    pub async fn execute_local_translation(
        &self,
        request: TranslateCommand,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        if request.input_path.is_some() && !request.texts.is_empty() {
            return Err("Chọn inputPath hoặc texts để dịch, không dùng cùng lúc.".into());
        }
        if request.output_path.is_some() && request.input_path.is_none() {
            return Err("Xuất file phụ đề cần inputPath.".into());
        }
        let custom = request.model_path.is_some();
        let translator = if custom {
            LocalMtTranslator::new(
                self.paths.clone(),
                self.resources.clone(),
                request.model_path,
            )?
        } else {
            self.local_mt.clone()
        };
        let result = async {
            if let Some(input)=request.input_path {
                let entries=tokio::task::spawn_blocking(move||supermooo_workflows::subtitles::read(&input)).await??;
                let entries=supermooo_workflows::subtitles::translate_all(&translator,&entries,&request.options,None,cancel).await?;
                cancel.check()?;
                let entries=if let Some(path)=request.output_path.clone() {
                    tokio::task::spawn_blocking(move||->AppResult<_> {
                        if path.extension().is_some_and(|ext|ext.eq_ignore_ascii_case("srt")) {supermooo_workflows::subtitles::write_srt(&path,&entries,true)?;}else{supermooo_workflows::subtitles::write_json(&path,&entries)?;}
                        Ok(entries)
                    }).await??
                }else{entries};
                Ok::<_,Box<dyn std::error::Error+Send+Sync>>(serde_json::json!({"backend":"local-mt","entries":entries,"outputPath":request.output_path}))
            }else{
                let translated=translator.translate(&request.texts,&request.options,None,cancel).await?;
                Ok(serde_json::json!({"backend":"local-mt","translations":translated}))
            }
        }.await;
        if custom {
            let cleanup = translator.shutdown().await;
            if let Err(error) = cleanup {
                return Err(match result {
                    Ok(_) => error,
                    Err(original) => {
                        format!("{original}; không tắt được model dịch: {error}").into()
                    }
                });
            }
        }
        result
    }
    pub fn translate_subtitles(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        operation: SubtitleTranslation,
        requested_backend: Option<String>,
        target: String,
        revision: u64,
        events: Events,
    ) -> AppResult<String> {
        let id = platform::new_id()?;
        let cancel = Cancellation::default();
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), cancel.clone());
        let (backend, worker_id, runtime) = (self.clone(), id.clone(), runtime.clone());
        runtime.clone().spawn(async move {
            let result = backend
                .run_subtitle_translation(
                    &worker_id,
                    operation,
                    requested_backend,
                    target,
                    &events,
                    &cancel,
                )
                .await;
            let result = match result {
                Err(error)
                    if error
                        .downcast_ref::<supermooo_infrastructure::cancellation::Cancelled>()
                        .is_some() =>
                {
                    Ok(SubtitleTranslationResult::Cancelled)
                }
                other => other,
            };
            backend
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&worker_id);
            events.send(Event::SubtitlesTranslated(
                worker_id,
                revision,
                result.map_err(|error| error.to_string()),
            ));
            backend.refresh(&runtime, events);
        });
        Ok(id)
    }
    async fn run_subtitle_translation(
        self: &Arc<Self>,
        id: &str,
        operation: SubtitleTranslation,
        backend: Option<String>,
        target: String,
        events: &Events,
        cancel: &Cancellation,
    ) -> AppResult<SubtitleTranslationResult> {
        let selected = self.translator.resolve(backend.as_deref(), cancel).await?;
        let title = match &operation {
            SubtitleTranslation::Line { .. } => "Dịch câu phụ đề",
            SubtitleTranslation::All(_) => "Dịch cả file phụ đề",
        };
        let count = match &operation {
            SubtitleTranslation::Line { .. } => 1,
            SubtitleTranslation::All(entries) => entries.len(),
        };
        let (repository, inserted_id, payload) = (
            self.jobs.clone(),
            id.to_owned(),
            serde_json::json!({"backend":selected.as_str(),"targetLanguage":target,"sentences":count}),
        );
        tokio::task::spawn_blocking(move || {
            repository.insert(
                &inserted_id,
                &supermooo_core::jobs::JobRequest {
                    job_type: "subtitles.translate".into(),
                    title: title.into(),
                    payload,
                    lane: if selected == TranslationBackend::LocalMt {
                        JobLane::AiWorker
                    } else {
                        JobLane::Cloud
                    },
                    priority: 5,
                    max_attempts: 1,
                    not_before: None,
                    parent_id: None,
                    owner: Some("screen:S02".into()),
                },
            )?;
            repository.set_status(&inserted_id, JobStatus::Running, None, None)
        })
        .await??;
        events.send(Event::Started(id.into(), title.into()));
        let (worker, task_cancel, progress) = (
            self.clone(),
            cancel.clone(),
            self.job_progress(id, events, &tokio::runtime::Handle::current()),
        );
        let result = match tokio::spawn(async move {
            let options = TranslateOptions {
                target_language: target,
                ..Default::default()
            };
            match operation {
                SubtitleTranslation::Line { index, original } => {
                    if original.trim().is_empty() {
                        return Err("Nhập lời thoại gốc cần dịch.".into());
                    }
                    let translated = worker
                        .translator
                        .translate(
                            selected,
                            std::slice::from_ref(&original),
                            &options,
                            Some(progress),
                            &task_cancel,
                        )
                        .await?
                        .pop()
                        .filter(|text| !text.trim().is_empty())
                        .ok_or("Bộ dịch không trả câu dịch hợp lệ.")?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(
                        SubtitleTranslationResult::Line {
                            index,
                            original,
                            translated,
                        },
                    )
                }
                SubtitleTranslation::All(entries) => Ok(SubtitleTranslationResult::All(
                    supermooo_workflows::subtitles::translate_all_routed(
                        &worker.translator,
                        selected,
                        &entries,
                        &options,
                        Some(progress),
                        &task_cancel,
                    )
                    .await?,
                )),
            }
        })
        .await
        {
            Ok(result) => result,
            Err(error) => Err(format!("Tác vụ dịch kết thúc bất thường: {error}").into()),
        };
        let status = if result.is_ok() {
            JobStatus::Succeeded
        } else if cancel.is_cancelled() {
            JobStatus::Cancelled
        } else {
            JobStatus::Failed
        };
        let (repository, id, error) = (
            self.jobs.clone(),
            id.to_owned(),
            result.as_ref().err().map(ToString::to_string),
        );
        let value = result
            .as_ref()
            .ok()
            .map(|_| serde_json::json!({"translated":count}));
        tokio::task::spawn_blocking(move || {
            repository.set_status(&id, status, error.as_deref(), value.as_ref())
        })
        .await??;
        result
    }
    pub fn execute_subtitles(
        &self,
        request: supermooo_workflows::subtitles::SubtitleRequest,
    ) -> AppResult<Value> {
        use supermooo_workflows::subtitles;
        let entries = request.edited_entries()?;
        if request.apply_to_project
            && request
                .source_path
                .as_deref()
                .is_none_or(|source| !source.is_file())
        {
            return Err("Áp dụng phụ đề cần sourcePath có thật.".into());
        }
        if let Some(path) = &request.output_path {
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("srt"))
            {
                subtitles::write_srt(path, &entries, request.use_translation)?;
            } else {
                subtitles::write_json(path, &entries)?;
            }
        }
        let applied = if request.apply_to_project {
            let source = request
                .source_path
                .as_deref()
                .ok_or("Áp dụng phụ đề cần sourcePath.")?;
            Some(
                supermooo_workflows::projects::ProjectIndex::new(
                    self.paths.clone(),
                    self.database.clone(),
                )
                .apply_subtitles(source, &entries, &Cancellation::default())?,
            )
        } else {
            None
        };
        Ok(
            serde_json::json!({"entries":entries,"outputPath":request.output_path,"segmentsFile":applied}),
        )
    }
    pub fn load_subtitles(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        request: u64,
        source: SubtitleSource,
        events: Events,
    ) {
        let backend = self.clone();
        runtime.spawn_blocking(move || {
            let result = (|| -> AppResult<_> {
                match source {
                    SubtitleSource::File(path) => {
                        let entries = supermooo_workflows::subtitles::read(&path)?;
                        if entries.is_empty()
                            && path
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("srt"))
                        {
                            return Err("Không tìm thấy câu phụ đề SRT hợp lệ.".into());
                        }
                        Ok(entries)
                    }
                    SubtitleSource::Project(source) => {
                        supermooo_workflows::projects::ProjectIndex::new(
                            backend.paths.clone(),
                            backend.database.clone(),
                        )
                        .saved_subtitles(&source)?
                        .ok_or_else(|| "Chưa có phụ đề đã lưu cho video nguồn này.".into())
                    }
                }
            })();
            events.send(Event::SubtitlesLoaded(
                request,
                result.map_err(|error| error.to_string()),
            ));
        });
    }
    pub fn save_subtitles(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        revision: u64,
        entries: Vec<supermooo_workflows::subtitles::SubtitleEntry>,
        destination: SubtitleDestination,
        events: Events,
    ) {
        let backend = self.clone();
        runtime.spawn_blocking(move || {
            let result = (|| -> AppResult<_> {
                match destination {
                    SubtitleDestination::File {
                        path,
                        json,
                        use_translation,
                    } => {
                        if json {
                            supermooo_workflows::subtitles::write_json(&path, &entries)?;
                        } else {
                            supermooo_workflows::subtitles::write_srt(
                                &path,
                                &entries,
                                use_translation,
                            )?;
                        }
                        Ok(path)
                    }
                    SubtitleDestination::Project(source) => {
                        supermooo_workflows::projects::ProjectIndex::new(
                            backend.paths.clone(),
                            backend.database.clone(),
                        )
                        .apply_subtitles(
                            &source,
                            &entries,
                            &Cancellation::default(),
                        )
                    }
                }
            })();
            events.send(Event::SubtitlesSaved(
                revision,
                result.map_err(|error| error.to_string()),
            ));
        });
    }
    pub fn new(paths: AppPaths) -> AppResult<Arc<Self>> {
        paths.ensure_created()?;
        let database = Database::new(&paths);
        database.initialize()?;
        let settings = SettingsStore::new(database.clone());
        let performance_settings = serde_json::from_value::<performance::PerformanceSettings>(
            settings.get("performance")?,
        )?;
        let plan = performance::calculate(&platform::machine_resources()?, &performance_settings);
        let resources = Arc::new(RuntimeResources::new(plan));
        let tools = ToolLocator::new(paths.clone(), settings.clone());
        let probe = MediaProbe::new(paths.clone(), tools.clone());
        let ffmpeg = FfmpegRunner::new(paths.clone(), tools.clone(), resources.clone());
        let encoders = EncoderDetector::new(paths.clone(), tools.clone(), resources.clone());
        let wav = WavPreparer::new(paths.clone(), probe.clone(), ffmpeg.clone());
        let media = MediaTools::new(
            paths.clone(),
            probe.clone(),
            ffmpeg.clone(),
            encoders.clone(),
        );
        let network =
            supermooo_infrastructure::network::router::NetworkRouter::new(database.clone())?;
        let downloader = YtDlpDownloader::new(
            paths.clone(),
            tools.clone(),
            network.clone(),
            SecretStore::new(database.clone()),
            settings.clone(),
            ffmpeg.clone(),
        );
        let jobs = JobRepository::new(database.clone());
        let disk = supermooo_infrastructure::disk_monitor::DiskMonitor::new(
            paths.clone(),
            database.clone(),
            settings.clone(),
        );
        let queue = jobs_backend::create_queue(jobs.clone(), &settings, disk.clone())?;
        let files = supermooo_data::media_files::MediaFileStore::new(database.clone());
        let drafts = supermooo_publishing::drafts::DraftStore::new(database.clone());
        let ai_host = AiWorkerHost::new(
            paths.clone(),
            tools.clone(),
            resources.clone(),
            WorkerOptions::default(),
        );
        let ai = AiWorkerClient::new(ai_host);
        let cleanup = supermooo_ai::audio::AudioCleanup::new(
            ai.clone(),
            paths.clone(),
            probe.clone(),
            ffmpeg.clone(),
            tools.clone(),
            resources.plan.ai_threads,
        );
        let native_runtime = supermooo_ai::tts::runtime::NativeTtsRuntime::new(
            paths.clone(),
            settings.clone(),
            tools.clone(),
            resources.clone(),
        )?;
        let native_voices = supermooo_ai::tts::voices::NativeVoices {
            runtime: native_runtime.clone(),
            profiles: supermooo_data::voices::VoiceProfileStore::new(database.clone()),
        };
        let native_tts =
            supermooo_ai::tts::native::NativeTtsProvider::new(native_runtime, native_voices);
        let local_mt = LocalMtTranslator::new(paths.clone(), resources.clone(), None)?;
        let analytics = AnalyticsStore::new(database.clone());
        let connections = ConnectionStore::new(database.clone());
        let llm = LlmRegistry::new(
            database.clone(),
            paths.clone(),
            resources.clone(),
            network.clone(),
        );
        let asr = AsrService::new(
            LocalWhisperAsr::new(ai.clone(), paths.clone()),
            settings.clone(),
            llm.keys.clone(),
            supermooo_ai::http::AiHttp::new(network.clone()),
        );
        let translator = TranslatorRouter::new(llm.clone(), local_mt.clone(), network.clone());
        let cloud_tts = supermooo_ai::tts::cloud::CloudTts::new(
            network.clone(),
            llm.keys.clone(),
            settings.clone(),
        );
        let tts = supermooo_ai::tts::service::TtsService::new(
            native_tts,
            cloud_tts,
            settings.clone(),
            ffmpeg.clone(),
        );
        let routes = supermooo_infrastructure::network::account_route::AccountRoutes::new(
            database.clone(),
            network.clone(),
        );
        let oauth = supermooo_publishing::oauth_connect::OAuthConnectService::new(
            database.clone(),
            routes.clone(),
        );
        let suno = supermooo_publishing::suno::Client::new(database.clone(), network.clone());
        Ok(Arc::new(Self {
            avatar_engine: supermooo_workflows::avatar::MuseTalk::new(
                paths.clone(),
                tools.clone(),
                probe.clone(),
                ffmpeg.clone(),
                resources.clone(),
            ),
            avatar_jobs: tokio::sync::Mutex::new(()),
            live_inference: live_backend::Inference::default(),
            live_broadcast: Default::default(),
            livegame: Arc::new(livegame_backend::Runtime::default()),
            whiteboard_repair: tokio::sync::Mutex::new(()),
            paths,
            database,
            settings,
            tools,
            resources,
            probe,
            media,
            ffmpeg,
            encoders,
            downloader,
            jobs,
            queue,
            disk,
            queue_runtime: Mutex::new(None),
            watch_checks: Mutex::new(HashMap::new()),
            preference_saves: Mutex::new(HashMap::new()),
            music_chart_gate: tokio::sync::Mutex::new(()),
            suno,
            keyword_cache: tokio::sync::Mutex::new(HashMap::new()),
            trending_cache: tokio::sync::Mutex::new(HashMap::new()),
            viral_cache: tokio::sync::Mutex::new(HashMap::new()),
            platform_trend_cache: tokio::sync::Mutex::new(HashMap::new()),
            files,
            drafts,
            ai,
            wav,
            asr,
            cleanup,
            local_mt,
            network,
            routes,
            auto_reup_stop: Cancellation::default(),
            auto_reup_scan: tokio::sync::Mutex::new(()),
            llm,
            translator,
            tts,
            analytics,
            connections,
            account_browsers: Mutex::new(HashMap::new()),
            oauth,
            active: Mutex::new(HashMap::new()),
        }))
    }

    pub fn active_count(&self) -> usize {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
            + self.queue.pending_count()
    }
    pub fn cancel(&self, id: &str) {
        if let Some(runtime) = self
            .queue_runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            self.queue.cancel(&runtime, id);
        }
        if let Some(cancel) = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
        {
            cancel.cancel();
        }
    }
    pub fn cancel_active_operations(&self) {
        self.oauth.cancel_all();
        for cancel in self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
        {
            cancel.cancel();
        }
    }

    pub async fn execute(
        &self,
        mut request: MediaRequest,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        if request.action == Action::DownloadCatalog {
            let target = if request.input_path.as_os_str().is_empty() {
                request.url
            } else {
                let cancel = cancel.clone();
                tokio::task::spawn_blocking(move || {
                    supermooo_workflows::tabular::read_url_list(&request.input_path, &cancel)
                })
                .await??
                .join("\n")
            };
            let result = self
                .download_scan(&target, &request.download_scan, cancel)
                .await?;
            cancel.check()?;
            if result.rows.is_empty() && !result.errors.is_empty() {
                return Err(result.errors.join("\n").into());
            }
            return Ok(if result.errors.is_empty() {
                Value::Array(result.rows)
            } else {
                serde_json::json!({"rows": result.rows, "errors":result.errors})
            });
        }
        if request.action != Action::Download
            && request.action != Action::Concat
            && !request.input_path.is_file()
        {
            return Err("Chọn tệp nguồn có thật trên máy.".into());
        }
        if request.action == Action::Download && request.url.trim().is_empty() {
            return Err("Dán liên kết video trước khi tải.".into());
        }
        if request.action == Action::Concat
            && request
                .input_paths_text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .count()
                < 2
        {
            return Err("Nối clip cần ít nhất 2 đường dẫn, mỗi dòng một tệp.".into());
        }
        if request.action != Action::Info && request.output_folder.is_none() {
            let settings = self.settings.clone();
            let paths_settings =
                tokio::task::spawn_blocking(move || settings.get("paths")).await??;
            let configured = field(&paths_settings, "OutputRoot").and_then(Value::as_str);
            request.output_folder = Some(if request.action == Action::Download {
                self.download_folder(configured)?
            } else {
                self.paths.output_root(configured)?.join("MediaTools")
            });
        }
        let folder = request.output_folder.as_deref();
        match request.action {
            Action::DownloadCatalog => unreachable!(),
            Action::Transcribe => {
                if let Some(progress) = &progress {
                    progress(0.0, "Đang chuẩn bị âm thanh 16 kHz mono…");
                }
                let prepared = self
                    .wav
                    .prepare(&request.input_path, 16_000, cancel)
                    .await?;
                let mut transcript = self
                    .asr
                    .transcribe(&prepared.path, &request.asr, progress.clone(), cancel)
                    .await?;
                cancel.check()?;
                transcript.segments.retain(|segment| {
                    segment.end > segment.start && !segment.text.trim().is_empty()
                });
                if transcript.segments.is_empty() {
                    return Err("Không nhận diện được lời thoại nào trong file này.".into());
                }
                let directory = folder.ok_or("Thiếu thư mục xuất phụ đề.")?;
                tokio::fs::create_dir_all(directory).await?;
                let stem = request
                    .input_path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy();
                let stem: String = stem.chars().take(80).collect();
                let name = format!("{stem}_asr_{}", platform::new_id()?);
                let srt_path = directory.join(format!("{name}.srt"));
                let transcript_path = directory.join(format!("{name}.json"));
                let entries = supermooo_workflows::subtitles::from_transcript(&transcript);
                let entries_path = directory.join(format!("{name}.segments.json"));
                let (srt, json, segments) = (
                    supermooo_workflows::subtitles::format_srt(&entries, false)?,
                    serde_json::to_vec_pretty(&transcript)?,
                    serde_json::to_vec_pretty(&entries)?,
                );
                let (save_srt, save_json, save_entries) = (
                    srt_path.clone(),
                    transcript_path.clone(),
                    entries_path.clone(),
                );
                tokio::task::spawn_blocking(move || -> AppResult<()> {
                    use std::io::Write;
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(save_srt)?
                        .write_all(srt.as_bytes())?;
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(save_json)?
                        .write_all(&json)?;
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(save_entries)?
                        .write_all(&segments)?;
                    Ok(())
                })
                .await??;
                if let Some(progress) = progress {
                    progress(1.0, "Đã bóc và xuất phụ đề.");
                }
                Ok(
                    serde_json::json!({"srtPath":srt_path,"transcriptPath":transcript_path,"segmentsFile":entries_path,"language":transcript.language,"durationSeconds":transcript.duration_seconds,"segmentCount":transcript.segments.len()}),
                )
            }
            Action::Info => Ok(serde_json::to_value(
                self.probe.probe(&request.input_path, cancel).await?,
            )?),
            Action::Download => {
                let result = self
                    .downloader
                    .download(
                        DownloadRequest {
                            url: request.url.clone(),
                            output_folder: request
                                .output_folder
                                .clone()
                                .ok_or("Chọn thư mục lưu video.")?,
                            format: request.download_format,
                            no_watermark: request.download_no_watermark,
                            section_start: (!request.start_time.trim().is_empty()
                                && request.start_time.trim() != "0")
                                .then(|| supermooo_media::tools::parse_time(&request.start_time))
                                .transpose()?,
                            section_end: (!request.end_time.trim().is_empty())
                                .then(|| supermooo_media::tools::parse_time(&request.end_time))
                                .transpose()?,
                            ..Default::default()
                        },
                        progress,
                        cancel,
                    )
                    .await?;
                let files = self.files.clone();
                let library = supermooo_data::library::Store(self.database.clone());
                let url = request.url.trim().to_owned();
                let file = supermooo_data::media_files::MediaFileRecord {
                    path: std::path::absolute(&result.file_path)?
                        .to_string_lossy()
                        .into_owned(),
                    kind: "download".into(),
                    operation: Some(format!("{:?}", request.download_format)),
                    source_url: Some(url.clone()),
                    size_bytes: Some(i64::try_from(result.size_bytes)?),
                    duration_ms: result
                        .info
                        .duration_seconds
                        .filter(|t| t.is_finite() && *t >= 0.0)
                        .map(|t| (t * 1000.0).round() as i64),
                    ..Default::default()
                };
                tokio::task::spawn_blocking(move || -> AppResult<()> {
                    let id = files.upsert(&file)?;
                    library.link_download(&url, id)
                })
                .await??;
                Ok(serde_json::to_value(result)?)
            }
            Action::Enhance => Ok(serde_json::to_value(
                self.media
                    .enhance(
                        &request.input_path,
                        (request.enhance_level, request.audio_boost),
                        folder,
                        progress,
                        cancel,
                    )
                    .await?,
            )?),
            Action::Compress => Ok(serde_json::to_value(
                self.media
                    .compress(
                        &request.input_path,
                        request.crf,
                        folder,
                        request.export.as_ref(),
                        progress,
                        cancel,
                    )
                    .await?,
            )?),
            Action::ChangeSpeed => Ok(serde_json::to_value(
                self.media
                    .change_speed(&request.input_path, request.speed, folder, progress, cancel)
                    .await?,
            )?),
            Action::Watermark => Ok(serde_json::to_value(
                self.media
                    .watermark(
                        &request.input_path,
                        if request.auxiliary_path.as_os_str().is_empty() {
                            None
                        } else {
                            Some(&request.auxiliary_path)
                        },
                        &request.watermark,
                        folder,
                        progress,
                        cancel,
                    )
                    .await?,
            )?),
            Action::MaskRegion => Ok(serde_json::to_value(
                self.media
                    .mask_region(&request.input_path, &request.mask, folder, progress, cancel)
                    .await?,
            )?),
            Action::BurnSubtitles => {
                use supermooo_media::subtitles::{Cue, Document};
                let document = if request
                    .subtitle_path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("srt"))
                {
                    let path = request.subtitle_path.clone();
                    let entries = tokio::task::spawn_blocking(move || {
                        supermooo_workflows::subtitles::read(&path)
                    })
                    .await??;
                    Some(Document {
                        cues: entries
                            .into_iter()
                            .enumerate()
                            .map(|(index, entry)| Cue {
                                index: index + 1,
                                start: entry.start,
                                end: entry.end,
                                text: entry.text,
                                ..Default::default()
                            })
                            .collect(),
                    })
                } else {
                    None
                };
                Ok(serde_json::to_value(
                    self.media
                        .burn_subtitles(
                            &request.input_path,
                            &request.subtitle_path,
                            folder,
                            BurnSubtitleOptions {
                                style: request.subtitle_style,
                                font_size: request.subtitle_font_size,
                                export: request.export.as_ref(),
                                document,
                            },
                            progress,
                            cancel,
                        )
                        .await?,
                )?)
            }
            Action::Split => Ok(serde_json::to_value(
                self.media
                    .split(
                        &request.input_path,
                        SplitOptions {
                            mode: request.split_mode,
                            parts: request.split_parts,
                            segment_seconds: request.split_segment_seconds,
                            scene_threshold: request.split_scene_threshold,
                            min_seconds: request.split_min_seconds,
                            reencode: request.reencode,
                        },
                        folder,
                        progress,
                        cancel,
                    )
                    .await?,
            )?),
            Action::Concat => {
                let paths: Vec<PathBuf> = request
                    .input_paths_text
                    .lines()
                    .map(|line| PathBuf::from(line.trim().trim_matches('"')))
                    .filter(|path| !path.as_os_str().is_empty())
                    .collect();
                Ok(serde_json::to_value(
                    self.media
                        .concat(&paths, folder, request.export.as_ref(), progress, cancel)
                        .await?,
                )?)
            }
            Action::MergeAudio => Ok(serde_json::to_value(
                self.media
                    .merge_audio(
                        &request.input_path,
                        &request.auxiliary_path,
                        request.merge_audio,
                        folder,
                        progress,
                        cancel,
                    )
                    .await?,
            )?),
            Action::BackgroundMusic => Ok(serde_json::to_value(
                self.media
                    .background_music(
                        &request.input_path,
                        &request.auxiliary_path,
                        request.background_music,
                        folder,
                        progress,
                        cancel,
                    )
                    .await?,
            )?),
            Action::Convert => Ok(serde_json::to_value(
                self.media
                    .convert(
                        &request.input_path,
                        ConvertOptions {
                            format: request.target_format,
                            quality: &request.quality,
                            export: request.export.as_ref(),
                        },
                        folder,
                        progress,
                        cancel,
                    )
                    .await?,
            )?),
            Action::ExtractAudio => Ok(serde_json::to_value(
                self.media
                    .extract_audio(
                        &request.input_path,
                        request.target_format,
                        &request.bitrate,
                        folder,
                        progress,
                        cancel,
                    )
                    .await?,
            )?),
            Action::Trim => Ok(serde_json::to_value(
                self.media
                    .trim(
                        &request.input_path,
                        (&request.start_time, &request.end_time),
                        request.reencode,
                        folder,
                        progress,
                        cancel,
                    )
                    .await?,
            )?),
        }
    }

    pub fn snapshot(&self) -> AppResult<Snapshot> {
        let jobs = self.jobs.list(None, 200)?;
        let tools = ToolKind::ALL
            .into_iter()
            .map(|kind| {
                (
                    kind.name().into(),
                    self.tools.resolve(kind).map_err(|error| error.to_string()),
                )
            })
            .collect();
        let ui = self.settings.get("ui")?;
        let theme = field(&ui, "Theme")
            .and_then(Value::as_str)
            .unwrap_or("System")
            .to_owned();
        let configured = self.settings.get("tools")?;
        let tool_paths = ToolKind::ALL
            .into_iter()
            .map(|kind| {
                (
                    kind,
                    field(&configured, kind.setting())
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                )
            })
            .collect();
        let connection = self.database.open_read_only()?;
        let running_jobs = connection.query_row(
            "SELECT count(*) FROM job WHERE status='Running'",
            [],
            |row| row.get(0),
        )?;
        let queued_jobs = connection.query_row(
            "SELECT count(*) FROM job WHERE status='Queued'",
            [],
            |row| row.get(0),
        )?;
        let today = chrono::Local::now()
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .and_then(|time| time.and_local_timezone(chrono::Local).single())
            .map(|time| time.with_timezone(&Utc).timestamp_millis())
            .unwrap_or(0);
        let succeeded_today = connection.query_row(
            "SELECT count(*) FROM job WHERE status='Succeeded' AND finished_at>=?1",
            [today],
            |row| row.get(0),
        )?;
        let failed_today = connection.query_row(
            "SELECT count(*) FROM job WHERE status='Failed' AND finished_at>=?1",
            [today],
            |row| row.get(0),
        )?;
        let open_actions = connection.query_row(
            "SELECT count(*) FROM action_item WHERE resolved_at IS NULL",
            [],
            |row| row.get(0),
        )?;
        let mut table_counts = Vec::new();
        for (table, label) in [
            ("content_item", "Nội dung đã quét"),
            ("pub_content_items", "Thành phẩm"),
            ("pub_connections", "Tài khoản"),
            ("pub_publications", "Bài đăng"),
            ("voice_profile", "Giọng tuỳ biến"),
        ] {
            table_counts.push((
                label.into(),
                connection.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get(0)
                })?,
            ));
        }
        Ok(Snapshot {
            jobs,
            running_jobs,
            queued_jobs,
            succeeded_today,
            failed_today,
            open_actions,
            tools,
            table_counts,
            theme,
            tool_paths,
        })
    }

    pub fn refresh(self: &Arc<Self>, runtime: &tokio::runtime::Handle, events: Events) {
        let backend = self.clone();
        runtime.spawn_blocking(move || match backend.snapshot() {
            Ok(snapshot) => events.send(Event::Snapshot(snapshot)),
            Err(error) => events.send(Event::Error(error.to_string())),
        });
    }

    pub fn check_ai_worker(self: &Arc<Self>, runtime: &tokio::runtime::Handle, events: Events) {
        let backend = self.clone();
        runtime.spawn(async move {
            match backend.ai.capabilities(&Cancellation::default()).await {
                Ok(capabilities) => {
                    events.send(Event::AiCapabilities(format!("{capabilities:#?}")))
                }
                Err(error) => events.send(Event::Error(format!("AI worker: {error}"))),
            }
        });
    }

    pub fn load_analytics(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
        request: supermooo_publishing::analytics_report::ReportRequest,
    ) {
        let backend = self.clone();
        runtime.spawn_blocking(move || {
            let result = (|| -> AppResult<AnalyticsReport> {
                let breakdown = backend.analytics.breakdown(request.clone())?;
                Ok(AnalyticsReport {
                    breakdown,
                    top_posts: backend.analytics.top_posts(&request, 50)?,
                    health: backend.analytics.health_events(50)?,
                    budget: backend.analytics.budget_usage(Utc::now())?,
                    best_times: backend
                        .analytics
                        .best_times(request.platform.as_deref(), Utc::now())?,
                })
            })();
            events.send(Event::Analytics(
                result.map(Box::new).map_err(|error| error.to_string()),
            ));
        });
    }

    pub fn load_connections(self: &Arc<Self>, runtime: &tokio::runtime::Handle, events: Events) {
        let backend = self.clone();
        runtime.spawn_blocking(move || {
            match backend.connections.list() {
                Ok(rows) => events.send(Event::Connections(rows)),
                Err(error) => events.send(Event::Error(error.to_string())),
            }
            match backend.oauth.list_destinations() {
                Ok(rows) => events.send(Event::Destinations(rows)),
                Err(error) => events.send(Event::Error(error.to_string())),
            }
            match supermooo_publishing::quota::QuotaGuard::new(backend.database.clone()).usage() {
                Ok(usage) => events.send(Event::YouTubeQuota(usage)),
                Err(error) => events.send(Event::Error(error.to_string())),
            }
        });
    }

    pub fn scan_download_source(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        target: String,
        options: CatalogOptions,
        cancel: Cancellation,
        events: Events,
    ) {
        let backend = self.clone();
        runtime.spawn(async move {
            let result = backend
                .download_scan(&target, &options, &cancel)
                .await
                .map_err(|error| error.to_string());
            events.send(Event::DownloadScan(result));
        });
    }

    pub fn import_download_urls(
        &self,
        runtime: &tokio::runtime::Handle,
        path: PathBuf,
        events: Events,
    ) {
        runtime.spawn_blocking(move || {
            let result =
                supermooo_workflows::tabular::read_url_list(&path, &Cancellation::default())
                    .map(|urls| urls.join("\n"))
                    .map_err(|error| error.to_string());
            events.send(Event::DownloadImport(result));
        });
    }

    pub fn export_download_template(
        &self,
        runtime: &tokio::runtime::Handle,
        path: PathBuf,
        events: Events,
    ) {
        runtime.spawn_blocking(move || {
            let rows = [
                ["STT", "URL Video / Reel / Shorts", "Ghi chú"],
                [
                    "1",
                    "https://www.youtube.com/watch?v=ID_VIDEO",
                    "Thay bằng URL video của bạn",
                ],
            ]
            .map(|row| row.map(str::to_owned));
            match supermooo_workflows::tabular::write_named(
                &path,
                &rows,
                "Danh sách link",
                &Cancellation::default(),
            ) {
                Ok(()) => events.send(Event::Saved),
                Err(error) => events.send(Event::Error(error.to_string())),
            }
        });
    }

    pub fn queue_downloads(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        urls: Vec<String>,
        options: MediaRequest,
        events: Events,
    ) {
        self.ensure_queue(runtime, events.clone());
        let backend = self.clone();
        runtime.spawn_blocking(move || {
            let result = backend
                .enqueue_downloads(urls, options)
                .map(|ids| ids.len())
                .map_err(|error| error.to_string());
            events.send(Event::DownloadBatch(result));
        });
    }

    pub fn configure_plex(
        &self,
        runtime: &tokio::runtime::Handle,
        input: Option<String>,
        events: Events,
    ) {
        let downloader = self.downloader.clone();
        runtime.spawn_blocking(move || {
            let saved = input.is_some();
            let result = match input {
                Some(input) => downloader.save_plex_server(&input),
                None => downloader.plex_server(),
            };
            events.send(Event::PlexServer(
                saved,
                result.map_err(|error| error.to_string()),
            ));
        });
    }

    pub fn connect_account(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        id: String,
        events: Events,
    ) {
        let backend = self.clone();
        runtime.spawn(async move {
            let result = backend.oauth.start(&id, &Cancellation::default()).await;
            events.send(Event::OAuthStarted(
                result.map_err(|error| error.to_string()),
            ));
        });
    }

    pub fn account_operation(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        connection_id: String,
        action: AccountAction,
        events: Events,
    ) -> AppResult<String> {
        let id = platform::new_id()?;
        let cancel = Cancellation::default();
        let label = action.label();
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), cancel.clone());
        let (backend, operation_id) = (self.clone(), id.clone());
        runtime.spawn(async move {
            let (worker, account) = (backend.clone(), connection_id.clone());
            let result = tokio::spawn(async move {
                let complete = || AccountOutcome::Complete(format!("{label}: đã hoàn tất."));
                match action {
                    AccountAction::RefreshToken => worker
                        .oauth
                        .refresh_connection(&account, &cancel)
                        .await
                        .map(|_| complete()),
                    AccountAction::SyncDestinations => worker
                        .oauth
                        .sync_destinations(&account, &cancel)
                        .await
                        .map(|()| complete()),
                    AccountAction::OpenBrowser => worker
                        .open_account_browser(&account, &cancel)
                        .await
                        .map(|()| complete()),
                    AccountAction::CaptureWebSession => worker
                        .capture_web_session(&account, &cancel)
                        .await
                        .map(AccountOutcome::Complete),
                    AccountAction::CheckWebSession => {
                        supermooo_publishing::web_session::check_http(
                            &worker.database,
                            &worker.routes,
                            &account,
                            &cancel,
                        )
                        .await
                        .map(AccountOutcome::Complete)
                    }
                    AccountAction::Disconnect { revoke } => worker
                        .oauth
                        .disconnect(&account, revoke, &cancel)
                        .await
                        .map(|()| complete()),
                    AccountAction::ReadChannel(destination) => worker
                        .oauth
                        .channel_info(&destination, None, &cancel)
                        .await
                        .and_then(|info| {
                            info.map(AccountOutcome::ChannelInfo)
                                .ok_or_else(|| "Nền tảng không trả thông tin kênh.".into())
                        }),
                    AccountAction::UpdateChannel(destination, info) => worker
                        .oauth
                        .channel_info(&destination, Some(info), &cancel)
                        .await
                        .map(|_| complete()),
                }
            })
            .await;
            backend
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&operation_id);
            let result = match result {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(_) => Err(format!("{label} kết thúc bất thường.")),
            };
            events.send(Event::AccountOperation(operation_id, connection_id, result));
        });
        Ok(id)
    }

    async fn open_account_browser(
        &self,
        connection_id: &str,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let connection = self
            .connections
            .list()?
            .into_iter()
            .find(|row| row.id == connection_id)
            .ok_or("Không tìm thấy tài khoản.")?;
        self.open_browser_profile(&connection, cancel).await
    }

    async fn capture_web_session(
        &self,
        connection_id: &str,
        cancel: &Cancellation,
    ) -> AppResult<String> {
        let connection = self
            .connections
            .list()?
            .into_iter()
            .find(|row| row.id == connection_id)
            .ok_or("Không tìm thấy tài khoản.")?;
        if connection.mode != "web_session" {
            return Err("Hãy chọn phương án Phiên web trước khi lưu phiên.".into());
        }
        let route = self.routes.browser_route(connection_id, cancel).await?;
        let (profile, started) = {
            let mut browsers = self
                .account_browsers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let browser = browsers
                .get_mut(connection_id)
                .ok_or("Hãy mở hồ sơ từ SuperMOOO trước khi lưu phiên.")?;
            let process = browser.process.as_mut().ok_or("Cửa sổ hồ sơ đã đóng.")?;
            if process.try_wait()?.is_some()
                || browser.route_id != route.id
                || browser.proxy != route.proxy
            {
                return Err("Hãy đóng và mở lại hồ sơ trình duyệt của tài khoản.".into());
            }
            browser
                .session_profile
                .clone()
                .ok_or("Hãy mở lại hồ sơ ở chế độ Phiên web.")?
        };
        supermooo_publishing::web_session::capture(
            &self.database,
            &profile,
            &connection.id,
            &connection.platform,
            started,
            cancel,
        )
        .await
    }

    async fn open_browser_profile(
        &self,
        connection: &ConnectionRow,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let connection_id = connection.id.as_str();
        if connection_id.is_empty()
            || !connection_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err("Mã tài khoản không hợp lệ.".into());
        }
        let legacy = self.paths.data_root.join("browser").join(connection_id);
        let is_legacy = legacy.is_dir();
        let profile = if is_legacy {
            legacy
        } else {
            self.paths
                .data_root
                .join("browser-profiles")
                .join(connection_id)
        };
        let browser = if is_legacy {
            supermooo_infrastructure::motion_browser::playwright_browser(&self.paths)
                .ok_or("Cần Chromium của Playwright để mở hồ sơ trình duyệt đã có.")?
        } else {
            supermooo_infrastructure::motion_browser::find_browser(&self.paths)?
        };
        std::fs::create_dir_all(&profile)?;
        let web_session = connection.mode == "web_session";
        let url = if web_session {
            supermooo_publishing::web_session::home_url(&connection.platform)?
        } else if connection.home_url.trim().is_empty() {
            match connection.platform.as_str() {
                "YouTube" => "https://www.youtube.com/",
                "Facebook" => "https://www.facebook.com/",
                "Instagram" => "https://www.instagram.com/",
                "TikTok" => "https://www.tiktok.com/",
                _ => "https://www.google.com/",
            }
        } else {
            connection.home_url.trim()
        };
        let url = supermooo_infrastructure::network::router::parse_web_url(url)?;
        let route = self.routes.browser_route(connection_id, cancel).await?;
        let mut browsers = self
            .account_browsers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(browser) = browsers.get_mut(connection_id)
            && let Some(process) = browser.process.as_mut()
            && process.try_wait()?.is_none()
        {
            if browser.route_id != route.id
                || browser.proxy != route.proxy
                || browser.session_profile.is_some() != web_session
            {
                return Err("Đóng cửa sổ của tài khoản rồi mở lại để áp dụng cài đặt mới.".into());
            }
            return Ok(());
        }
        let mut command = std::process::Command::new(browser);
        command
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-background-mode")
            .arg(route.proxy.as_ref().map_or_else(
                || "--no-proxy-server".into(),
                |uri| format!("--proxy-server={uri}"),
            ))
            .arg("--new-window")
            .arg(url.as_str());
        if web_session {
            command
                .arg("--remote-debugging-address=127.0.0.1")
                .arg("--remote-debugging-port=0");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        cancel.check()?;
        let started = SystemTime::now();
        let process = command.spawn()?;
        browsers.insert(
            connection_id.into(),
            AccountBrowser {
                process: Some(process),
                seen_window: false,
                route_id: route.id,
                proxy: route.proxy,
                session_profile: web_session.then_some((profile, started)),
            },
        );
        Ok(())
    }

    pub fn create_connection(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
        platform: supermooo_core::publishing::SocialPlatform,
        name: String,
        home_url: String,
        mode: supermooo_core::publishing::ConnectionMode,
    ) {
        let backend = self.clone();
        runtime.spawn_blocking(move || {
            let result = backend
                .connections
                .create(platform, &name, &home_url, mode)
                .and_then(|_| backend.connections.list());
            events.send(Event::ConnectionUpdate(
                true,
                result.map_err(|error| error.to_string()),
            ));
        });
    }

    pub fn change_connection_mode(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
        id: String,
        mode: supermooo_core::publishing::ConnectionMode,
    ) {
        let backend = self.clone();
        runtime.spawn_blocking(move || {
            let result = backend
                .connections
                .set_mode(&id, mode)
                .and_then(|_| backend.connections.list());
            events.send(Event::ConnectionUpdate(
                false,
                result.map_err(|error| error.to_string()),
            ));
        });
    }

    pub fn oauth_client(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
        platform: String,
        credentials: Option<(String, String)>,
    ) {
        let database = self.database.clone();
        runtime.spawn_blocking(move || {
            let vault = supermooo_publishing::oauth::OAuthVault::new(database.clone());
            let saved = credentials.is_some();
            let result = (|| -> AppResult<_> {
                if let Some((id, secret)) = credentials {
                    vault.save_client(&platform, &id, &secret)?;
                }
                Ok((
                    vault.client_status(&platform)?,
                    supermooo_publishing::oauth_provider::OAuthOptions::load(&database)?,
                ))
            })();
            events.send(Event::OAuthClient(
                platform,
                saved,
                result.map_err(|error| error.to_string()),
            ));
        });
    }

    pub fn save_oauth_options(
        &self,
        runtime: &tokio::runtime::Handle,
        options: supermooo_publishing::oauth_provider::OAuthOptions,
        events: Events,
    ) {
        let settings = self.settings.clone();
        runtime.spawn_blocking(move || {
            let result = settings.update_object("publishing", |root| {
                let key = root
                    .keys()
                    .find(|key| key.eq_ignore_ascii_case("Values"))
                    .cloned()
                    .unwrap_or_else(|| "Values".into());
                let values = root
                    .entry(key)
                    .or_insert_with(|| serde_json::json!({}))
                    .as_object_mut()
                    .ok_or("Cài đặt publishing.Values không hợp lệ.")?;
                for (key, value) in [
                    ("youtube_analytics_enabled", options.youtube_analytics),
                    ("youtube_force_ssl_enabled", options.youtube_force_ssl),
                    ("youtube_monetary_enabled", options.youtube_monetary),
                    ("tiktok_request_publish_scope", options.tiktok_publish),
                    ("tiktok_direct_post_audited", options.tiktok_audited),
                    ("tiktok_request_stats_scopes", options.tiktok_stats),
                    ("meta_request_insights_scopes", options.meta_insights),
                    ("meta_request_page_info_scope", options.meta_page_info),
                ] {
                    values.insert(key.into(), value.to_string().into());
                }
                values.insert(
                    "meta_login_flow".into(),
                    if options.meta_webview {
                        "WebView"
                    } else {
                        "Loopback"
                    }
                    .into(),
                );
                values.insert(
                    "meta_loopback_host".into(),
                    if options.meta_loopback_ip {
                        "127.0.0.1"
                    } else {
                        "localhost"
                    }
                    .into(),
                );
                Ok(())
            });
            events.send(Event::OAuthOptionsSaved(
                result.map_err(|error| error.to_string()),
            ));
        });
    }

    pub fn load_media_host(&self, runtime: &tokio::runtime::Handle, events: Events) {
        let database = self.database.clone();
        runtime.spawn_blocking(move || {
            events.send(Event::MediaHostLoaded(
                supermooo_publishing::media_host::MediaHostSettings::load(&database)
                    .map_err(|error| error.to_string()),
            ));
        });
    }

    pub fn save_media_host(
        &self,
        runtime: &tokio::runtime::Handle,
        events: Events,
        settings: supermooo_publishing::media_host::MediaHostSettings,
        access_key: String,
        secret_key: String,
    ) {
        let database = self.database.clone();
        runtime.spawn_blocking(move || {
            let result = settings
                .save(&database, access_key, secret_key)
                .and_then(|_| supermooo_publishing::media_host::MediaHostSettings::load(&database));
            events.send(Event::MediaHostSaved(
                result.map_err(|error| error.to_string()),
            ));
        });
    }

    pub fn clear_media_host(&self, runtime: &tokio::runtime::Handle, events: Events) {
        let database = self.database.clone();
        runtime.spawn_blocking(move || {
            events.send(Event::MediaHostCleared(
                supermooo_publishing::media_host::MediaHostSettings::clear(&database)
                    .map_err(|error| error.to_string()),
            ));
        });
    }

    pub fn test_media_host(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
        settings: supermooo_publishing::media_host::MediaHostSettings,
        credentials: (String, String),
    ) {
        let backend = self.clone();
        runtime.spawn(async move {
            let cancel = Cancellation::default();
            let result = async {
                let database = backend.database.clone();
                let host = tokio::task::spawn_blocking(move || {
                    settings.prepare(&database, &credentials.0, &credentials.1)
                })
                .await??;
                let http = backend.network.acquire(&cancel).await?;
                http.run(host.test(&http.client, &cancel), &cancel).await
            }
            .await;
            events.send(Event::MediaHostTested(result.map_err(
                |error: Box<dyn std::error::Error + Send + Sync>| error.to_string(),
            )));
        });
    }

    pub fn save_field(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        section: &'static str,
        field: String,
        value: Value,
        events: Events,
    ) {
        let backend = self.clone();
        runtime.spawn_blocking(
            move || match backend.settings.set_field(section, &field, value) {
                Ok(()) => events.send(Event::Saved),
                Err(error) => events.send(Event::Error(error.to_string())),
            },
        );
    }

    pub fn remember_media(
        &self,
        runtime: &tokio::runtime::Handle,
        request: MediaRequest,
        events: Events,
    ) {
        let settings = self.settings.clone();
        runtime.spawn_blocking(move || {
            if let Err(error) = crate::media_preferences::remember(&settings, &request) {
                events.send(Event::Error(error.to_string()));
            }
        });
    }

    pub fn submit(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        mut request: MediaRequest,
        screen: &'static str,
        events: Events,
    ) -> AppResult<String> {
        let action = request.action;
        let cloud_asr =
            action == Action::Transcribe && self.asr.configure(&mut request.asr)?.is_cloud();
        self.enqueue_native(
            runtime,
            supermooo_core::jobs::JobRequest {
                job_type: Self::media_job_type().into(),
                title: action.label().into(),
                payload: serde_json::to_value(request)?,
                lane: if matches!(action, Action::Download | Action::DownloadCatalog) {
                    JobLane::Network
                } else if cloud_asr {
                    JobLane::Cloud
                } else if action == Action::Transcribe {
                    JobLane::AiWorker
                } else {
                    JobLane::Media
                },
                priority: if action == Action::Info {
                    supermooo_core::jobs::priority::INTERACTIVE
                } else {
                    supermooo_core::jobs::priority::NORMAL
                },
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some(format!("screen:{screen}")),
            },
            Self::media_needs_manual_retry(action),
            events,
        )
    }

    pub async fn preview_dubbing_frame(
        &self,
        source: &std::path::Path,
        at: f64,
        cancel: &Cancellation,
    ) -> AppResult<DubbingFrame> {
        use supermooo_media::{overlay::TemporaryDirectory, tools::FRAME_PREVIEW_SIZE};
        cancel.check()?;
        let work = TemporaryDirectory::new(&self.paths, "aivs-s01-preview")?;
        let output = work.path().join("frame.rgb");
        let (at, last) = self
            .media
            .capture_frame(source, &output, at, false, cancel)
            .await?;
        let pixels = tokio::fs::read(output).await?;
        let [width, height] = FRAME_PREVIEW_SIZE;
        if pixels.len() != width * height * 3 {
            return Err("Dữ liệu khung xem trước không hợp lệ.".into());
        }
        Ok(DubbingFrame {
            image: egui::ColorImage::from_rgb(FRAME_PREVIEW_SIZE, &pixels),
            at,
            last,
        })
    }

    fn job_progress(
        &self,
        id: &str,
        events: &Events,
        runtime: &tokio::runtime::Handle,
    ) -> Progress {
        let callback_events = events.clone();
        let callback_id = id.to_owned();
        let throttled = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(1)));
        let repository = self.jobs.clone();
        let progress_runtime = runtime.clone();
        Arc::new(move |fraction, message| {
            callback_events.send(Event::Progress(
                callback_id.clone(),
                fraction,
                message.into(),
            ));
            let mut last = throttled
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if last.elapsed() >= Duration::from_secs(1) || fraction >= 1.0 {
                *last = Instant::now();
                let (repository, id, message, events) = (
                    repository.clone(),
                    callback_id.clone(),
                    message.to_owned(),
                    callback_events.clone(),
                );
                progress_runtime.spawn_blocking(move || {
                    if let Err(error) = repository.progress(&id, fraction, &message) {
                        events.send(Event::Error(error.to_string()));
                    }
                });
            }
        })
    }
}
