use crate::{
    backend::{
        AccountAction, AccountOutcome, Action, Backend, Event, Events, MediaRequest, Snapshot,
    },
    media_preferences,
    screens::{self, CATEGORIES, SCREENS},
};
#[path = "account_browser_ui.rs"]
mod account_browser_ui;
#[path = "account_routes_ui.rs"]
mod account_routes_ui;
#[path = "ai_settings.rs"]
mod ai_settings;
#[path = "analytics_ui.rs"]
mod analytics_ui;
#[path = "audiobook_ui.rs"]
mod audiobook_ui;
#[path = "auto_reup_ui.rs"]
mod auto_reup_ui;
#[path = "avatar_ui.rs"]
mod avatar_ui;
#[path = "campaign_ui.rs"]
mod campaign_ui;
#[path = "download_comments_ui.rs"]
mod download_comments_ui;
#[path = "download_history_ui.rs"]
mod download_history_ui;
#[path = "download_thumbnails.rs"]
mod download_thumbnails;
#[path = "dubbing_ui.rs"]
mod dubbing_ui;
#[path = "karaoke_ui.rs"]
mod karaoke_ui;
#[path = "keyword_ui.rs"]
mod keyword_ui;
#[path = "library_ui.rs"]
mod library_ui;
#[path = "live_ui.rs"]
mod live_ui;
#[path = "livegame_ui.rs"]
mod livegame_ui;
#[path = "music_charts_ui.rs"]
mod music_charts_ui;
#[path = "music_ui.rs"]
mod music_ui;
#[path = "output_library_ui.rs"]
mod output_library_ui;
#[path = "platform_secrets_ui.rs"]
mod platform_secrets_ui;
#[path = "platform_trends_ui.rs"]
mod platform_trends_ui;
#[path = "reup_ui.rs"]
mod reup_ui;
#[path = "review_ui.rs"]
mod review_ui;
#[path = "storage_ui.rs"]
mod storage_ui;
#[path = "subtitle_editor.rs"]
mod subtitle_editor;
#[path = "talkshow_ui.rs"]
mod talkshow_ui;
#[path = "telegram_ui.rs"]
mod telegram_ui;
#[path = "timeline_ui.rs"]
mod timeline_ui;
#[path = "tts_studio.rs"]
mod tts_studio;
#[path = "ui_style.rs"]
mod ui_style;
#[path = "watch_ui.rs"]
mod watch_ui;
#[path = "whiteboard_ui.rs"]
mod whiteboard_ui;
#[path = "workspace_ui.rs"]
mod workspace_ui;
#[path = "youtube_ui.rs"]
mod youtube_ui;
use ai_settings::select;
use eframe::egui::{self, Color32, RichText};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use supermooo_core::publishing::{ConnectionMode, SocialPlatform};
use supermooo_core::{jobs::JobStatus, paths::AppPaths, platform};
use supermooo_infrastructure::{cancellation::Cancellation, tools::ToolKind};
use supermooo_media::overlay::{LogoPosition, MaskRegion, MaskStyle};
use supermooo_media::tools::{ConvertFormat, EnhanceLevel, SubtitlePresetChoice};
use supermooo_publishing::connections::ConnectionRow;
use supermooo_publishing::{
    oauth::{OAuthSession, OAuthSessionState},
    oauth_connect::{ChannelInfo, DestinationRow},
};

struct AccountForm {
    platform: SocialPlatform,
    name: String,
    home_url: String,
    mode: ConnectionMode,
    saving: bool,
    loaded: bool,
}

struct ChannelEdit {
    connection_id: String,
    destination_id: String,
    title: String,
    operation: Option<String>,
    fields: Option<ChannelFields>,
    error: Option<String>,
}

struct ChannelFields {
    description: String,
    keywords: Option<String>,
    original_keywords: Option<String>,
}
impl Default for AccountForm {
    fn default() -> Self {
        Self {
            platform: SocialPlatform::YouTube,
            name: String::new(),
            home_url: String::new(),
            mode: ConnectionMode::OAuth,
            saving: false,
            loaded: false,
        }
    }
}

struct OAuthClientForm {
    platform: &'static str,
    client_id: String,
    secret: String,
    status: String,
    pending: bool,
    loaded: bool,
    options: supermooo_publishing::oauth_provider::OAuthOptions,
}
impl Default for OAuthClientForm {
    fn default() -> Self {
        Self {
            platform: "YouTube",
            client_id: String::new(),
            secret: String::new(),
            status: String::new(),
            pending: false,
            loaded: false,
            options: supermooo_publishing::oauth_provider::OAuthOptions::default(),
        }
    }
}

#[derive(Default)]
struct MediaHostForm {
    settings: supermooo_publishing::media_host::MediaHostSettings,
    access_key: String,
    secret_key: String,
    status: String,
    pending: bool,
    testing: bool,
    loaded: bool,
}

#[derive(Clone, Copy)]
enum WorkflowPostAction {
    Approve,
    Cancel,
}

#[derive(Default)]
struct WorkflowPosts {
    job: String,
    rows: Vec<supermooo_publishing::drafts::DraftPublication>,
    revision: u64,
    requested_at: Option<Instant>,
    loading: bool,
    prompt: Option<(String, WorkflowPostAction)>,
}

pub struct NativeApp {
    backend: Arc<Backend>,
    runtime: tokio::runtime::Handle,
    receiver: mpsc::Receiver<Event>,
    events: Events,
    snapshot: Snapshot,
    selected: &'static str,
    search: String,
    request: MediaRequest,
    input: String,
    auxiliary_input: String,
    output: String,
    download_scan_target: String,
    download_scan_options: crate::backend::CatalogOptions,
    download_scan_cancel: Option<Cancellation>,
    download_keep_old: bool,
    download_import_pending: bool,
    download_batch_pending: bool,
    download_scan_rows: Vec<Value>,
    download_scan_busy: bool,
    download_scan_selected: HashSet<String>,
    download_filter: String,
    download_catalog_pending: Option<String>,
    download_comments: download_comments_ui::State,
    download_history: download_history_ui::State,
    download_preview: crate::media_preview::MediaPreview,
    download_thumbnails: download_thumbnails::State,
    plex_server: Option<String>,
    plex_pending: bool,
    filters: HashMap<&'static str, String>,
    active_job: Option<String>,
    progress: f64,
    status: String,
    result: String,
    errors: VecDeque<String>,
    show_help: bool,
    confirm_exit: bool,
    confirm_retry: Option<String>,
    confirm_restart: Option<String>,
    review: review_ui::ReviewState,
    reup: reup_ui::ReupState,
    job_steps_id: Option<String>,
    job_steps: Vec<supermooo_core::pipelines::JobStepRecord>,
    job_steps_loading: bool,
    job_steps_revision: u64,
    job_steps_updated: Option<Instant>,
    exiting: bool,
    first_snapshot: bool,
    settings_dirty: bool,
    workspace_settings: workspace_ui::State,
    storage: storage_ui::State,
    tool_paths: Vec<(ToolKind, String)>,
    request_cache: HashMap<String, MediaRequest>,
    toast: Option<(String, Instant)>,
    ai_capabilities: Option<String>,
    analytics: Option<Box<supermooo_publishing::analytics_store::AnalyticsReport>>,
    analytics_form: analytics_ui::AnalyticsForm,
    music_charts: music_charts_ui::State,
    keyword_analysis: keyword_ui::State,
    viral_tab: keyword_ui::ViralTab,
    trending_search: keyword_ui::TrendingState,
    viral_overview: keyword_ui::OverviewState,
    platform_trends: platform_trends_ui::State,
    country_form: analytics_ui::CountryForm,
    analytics_queueing: bool,
    analytics_settings: Option<supermooo_publishing::analytics_store::AnalyticsSettings>,
    analytics_settings_pending: bool,
    connections: Vec<ConnectionRow>,
    youtube_quota: Option<supermooo_publishing::quota::QuotaUsage>,
    account_form: AccountForm,
    route_form: account_routes_ui::State,
    account_tab: account_routes_ui::Tab,
    account_browser: account_browser_ui::State,
    oauth_form: OAuthClientForm,
    platform_secrets: platform_secrets_ui::State,
    telegram: telegram_ui::State,
    media_host_form: MediaHostForm,
    oauth_sessions: HashMap<String, OAuthSession>,
    oauth_starting: bool,
    destinations: Vec<DestinationRow>,
    account_operations: HashMap<String, (String, &'static str)>,
    disconnect_prompt: Option<(String, String)>,
    channel_edit: Option<ChannelEdit>,
    editor: subtitle_editor::SubtitleEditorState,
    ai_settings: ai_settings::AiSettingsState,
    tts_studio: tts_studio::TtsStudioState,
    dubbing: dubbing_ui::DubbingState,
    outputs: Vec<supermooo_data::media_files::MediaFileRecord>,
    outputs_revision: u64,
    outputs_loading: bool,
    outputs_attempted: bool,
    output_library: output_library_ui::State,
    publish_destinations: Vec<supermooo_publishing::drafts::DraftDestination>,
    publications: Vec<supermooo_publishing::drafts::DraftPublication>,
    publishing_actions: Vec<supermooo_publishing::drafts::PublishingAction>,
    publishing_actions_resolving: HashSet<String>,
    publishing_revision: u64,
    publishing_loading: bool,
    publishing_loaded: bool,
    publish_video: String,
    publish_images: String,
    publish_title: String,
    publish_description: String,
    publish_destination: String,
    publish_privacy: String,
    publish_native_schedule: bool,
    publish_tiktok_mode: String,
    publish_tiktok_privacy: String,
    publish_tiktok_consent: bool,
    publish_tiktok_commercial: bool,
    publish_tiktok_your_brand: bool,
    publish_tiktok_branded: bool,
    publish_tiktok_comment: bool,
    publish_tiktok_duet: bool,
    publish_tiktok_stitch: bool,
    publish_tiktok_loading: Option<String>,
    publish_tiktok_creator: Option<(String, supermooo_publishing::tiktok_upload::CreatorInfo)>,
    publishing_web_job: Option<String>,
    publishing_web_values: HashMap<String, String>,
    publish_confirmation: Option<(String, Option<i64>)>,
    media_host_clear_prompt: bool,
    timeline: timeline_ui::TimelineState,
    auto_reup: auto_reup_ui::State,
    workflow_source: String,
    workflow_request: supermooo_workflows::auto::AutoRequest,
    workflow_output: String,
    workflow_saved_preferences: Option<Value>,
    workflow_lessons: bool,
    workflow_deliver: bool,
    workflow_delivery: crate::backend::delivery_backend::Options,
    workflow_posts: WorkflowPosts,
    audiobook: audiobook_ui::State,
    karaoke_video: String,
    karaoke: karaoke_ui::State,
    library: library_ui::State,
    watch: watch_ui::State,
    avatar: avatar_ui::State,
    live: live_ui::State,
    livegame: livegame_ui::State,
    music: music_ui::State,
    whiteboard: whiteboard_ui::State,
    campaigns: campaign_ui::State,
    campaign_scheduler: (
        supermooo_infrastructure::cancellation::Cancellation,
        tokio::task::JoinHandle<()>,
    ),
    watch_scheduler: tokio::task::JoinHandle<()>,
    auto_reup_scheduler: (
        supermooo_infrastructure::cancellation::Cancellation,
        tokio::task::JoinHandle<()>,
    ),
    disk_scheduler: (
        supermooo_infrastructure::cancellation::Cancellation,
        tokio::task::JoinHandle<()>,
    ),
    publish_status_scheduler: tokio::task::JoinHandle<()>,
    publish_dispatch_scheduler: tokio::task::JoinHandle<()>,
    analytics_scheduler: tokio::task::JoinHandle<()>,
    telegram_scheduler: (
        supermooo_infrastructure::cancellation::Cancellation,
        tokio::task::JoinHandle<()>,
    ),
    backup_scheduler: (
        supermooo_infrastructure::cancellation::Cancellation,
        tokio::task::JoinHandle<()>,
    ),
    karaoke_subtitles: String,
    karaoke_output: String,
    talkshow: talkshow_ui::TalkshowState,
    youtube: youtube_ui::YouTubeState,
    creator_talkshow: bool,
}

impl NativeApp {
    pub fn new(
        context: &eframe::CreationContext<'_>,
        backend: Arc<Backend>,
        runtime: tokio::runtime::Handle,
        workspace_pointer: Option<PathBuf>,
    ) -> Self {
        setup_fonts(&context.egui_ctx);
        ui_style::setup(&context.egui_ctx);
        let (sender, receiver) = mpsc::channel();
        let events = Events {
            sender,
            context: context.egui_ctx.clone(),
        };
        backend.refresh(&runtime, events.clone());
        backend.ensure_queue(&runtime, events.clone());
        let watch_scheduler = backend.start_watch_scheduler(&runtime, events.clone());
        let auto_reup_scheduler = backend.start_auto_reup_scheduler(&runtime, events.clone());
        let campaign_scheduler = backend.start_campaign_scheduler(&runtime, events.clone());
        let backup_scheduler = backend.start_backup_scheduler(&runtime, events.clone());
        let disk_scheduler = backend.start_disk_monitor(&runtime, events.clone());
        let publish_status_scheduler =
            backend.start_publish_status_scheduler(&runtime, events.clone());
        let publish_dispatch_scheduler =
            backend.start_publish_dispatch_scheduler(&runtime, events.clone());
        let analytics_scheduler = backend.start_analytics(&runtime, events.clone());
        let telegram_scheduler =
            crate::backend::telegram_backend::start_scheduler(&backend, &runtime);
        let mut app = Self {
            backend: backend.clone(),
            runtime,
            receiver,
            events,
            snapshot: Snapshot::default(),
            selected: "S00",
            search: String::new(),
            request: MediaRequest::default(),
            input: String::new(),
            auxiliary_input: String::new(),
            output: String::new(),
            download_scan_target: String::new(),
            download_scan_options: crate::backend::CatalogOptions {
                limit: 50,
                ..Default::default()
            },
            download_scan_cancel: None,
            download_keep_old: false,
            download_import_pending: false,
            download_batch_pending: false,
            download_scan_rows: Vec::new(),
            download_scan_busy: false,
            download_scan_selected: HashSet::new(),
            download_filter: String::new(),
            download_catalog_pending: None,
            download_comments: Default::default(),
            download_history: Default::default(),
            download_preview: Default::default(),
            download_thumbnails: Default::default(),
            plex_server: None,
            plex_pending: false,
            filters: HashMap::new(),
            active_job: None,
            progress: 0.0,
            status: "Chọn công cụ, nhập thông số rồi bấm Chạy công cụ.".into(),
            result: String::new(),
            errors: VecDeque::new(),
            show_help: false,
            confirm_exit: false,
            confirm_retry: None,
            confirm_restart: None,
            review: Default::default(),
            reup: Default::default(),
            job_steps_id: None,
            job_steps: Vec::new(),
            job_steps_loading: false,
            job_steps_revision: 0,
            job_steps_updated: None,
            exiting: false,
            first_snapshot: true,
            settings_dirty: false,
            workspace_settings: workspace_ui::State::new(workspace_pointer),
            storage: storage_ui::State::default(),
            tool_paths: Vec::new(),
            request_cache: HashMap::new(),
            toast: None,
            ai_capabilities: None,
            analytics: None,
            analytics_form: Default::default(),
            music_charts: music_charts_ui::State::new(&backend),
            keyword_analysis: keyword_ui::State::new(&backend),
            viral_tab: keyword_ui::ViralTab::Overview,
            trending_search: keyword_ui::TrendingState::new(&backend),
            viral_overview: keyword_ui::OverviewState::new(&backend),
            platform_trends: platform_trends_ui::State::new(&backend),
            country_form: Default::default(),
            analytics_queueing: false,
            analytics_settings: None,
            analytics_settings_pending: false,
            connections: Vec::new(),
            youtube_quota: None,
            account_form: AccountForm::default(),
            route_form: Default::default(),
            account_tab: Default::default(),
            account_browser: account_browser_ui::State::default(),
            oauth_form: OAuthClientForm::default(),
            platform_secrets: platform_secrets_ui::State::default(),
            telegram: telegram_ui::State::default(),
            media_host_form: MediaHostForm::default(),
            oauth_sessions: HashMap::new(),
            oauth_starting: false,
            destinations: Vec::new(),
            account_operations: HashMap::new(),
            disconnect_prompt: None,
            channel_edit: None,
            editor: subtitle_editor::SubtitleEditorState::default(),
            ai_settings: ai_settings::AiSettingsState::default(),
            tts_studio: tts_studio::TtsStudioState::default(),
            dubbing: dubbing_ui::DubbingState::default(),
            outputs: Vec::new(),
            outputs_revision: 0,
            outputs_loading: false,
            outputs_attempted: false,
            output_library: Default::default(),
            publish_destinations: Vec::new(),
            publications: Vec::new(),
            publishing_actions: Vec::new(),
            publishing_actions_resolving: HashSet::new(),
            publishing_revision: 0,
            publishing_loading: false,
            publishing_loaded: false,
            publish_video: String::new(),
            publish_images: String::new(),
            publish_title: String::new(),
            publish_description: String::new(),
            publish_destination: String::new(),
            publish_privacy: "Private".into(),
            publish_native_schedule: false,
            publish_tiktok_mode: "Inbox".into(),
            publish_tiktok_privacy: String::new(),
            publish_tiktok_consent: false,
            publish_tiktok_commercial: false,
            publish_tiktok_your_brand: false,
            publish_tiktok_branded: false,
            publish_tiktok_comment: false,
            publish_tiktok_duet: false,
            publish_tiktok_stitch: false,
            publish_tiktok_loading: None,
            publish_tiktok_creator: None,
            publishing_web_job: None,
            publishing_web_values: HashMap::new(),
            publish_confirmation: None,
            media_host_clear_prompt: false,
            timeline: timeline_ui::TimelineState::default(),
            auto_reup: auto_reup_ui::State::default(),
            workflow_source: String::new(),
            workflow_request: supermooo_workflows::auto::AutoRequest {
                mode: "review".into(),
                ..Default::default()
            },
            workflow_output: String::new(),
            workflow_saved_preferences: None,
            workflow_lessons: false,
            workflow_deliver: false,
            workflow_delivery: Default::default(),
            workflow_posts: WorkflowPosts::default(),
            audiobook: audiobook_ui::State::default(),
            karaoke_video: String::new(),
            karaoke: Default::default(),
            library: Default::default(),
            watch: Default::default(),
            avatar: Default::default(),
            live: Default::default(),
            livegame: Default::default(),
            music: Default::default(),
            whiteboard: Default::default(),
            campaigns: Default::default(),
            campaign_scheduler,
            watch_scheduler,
            auto_reup_scheduler,
            backup_scheduler,
            disk_scheduler,
            publish_status_scheduler,
            publish_dispatch_scheduler,
            analytics_scheduler,
            telegram_scheduler,
            karaoke_subtitles: String::new(),
            karaoke_output: String::new(),
            talkshow: Default::default(),
            youtube: Default::default(),
            creator_talkshow: false,
        };
        if let Ok(settings) = backend.settings.get("ui.s13")
            && let Some(saved) = media_preferences::saved_requests(&settings)
        {
            app.request_cache = saved;
        }
        app.restore_media(Action::Info);
        app
    }

    fn report_error(&mut self, message: String) {
        self.errors.push_back(message.clone());
        let log = self.backend.paths.data_root.join("logs/native.log");
        self.runtime.spawn_blocking(move || {
            use std::io::Write;
            let result = (|| -> std::io::Result<()> {
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(log)?;
                writeln!(file, "{} ERROR {message}", supermooo_core::now_ms())
            })();
            if let Err(error) = result {
                eprintln!("Không ghi được nhật ký lỗi: {error}");
            }
        });
    }

    fn refresh(&self) {
        self.backend.refresh(&self.runtime, self.events.clone());
    }

    fn receive(&mut self, context: &egui::Context) {
        while let Ok(event) = self.receiver.try_recv() {
            match event {
                Event::TikTokCreatorInfo(destination, result) => {
                    if self.publish_tiktok_loading.as_deref() == Some(destination.as_str()) {
                        self.publish_tiktok_loading = None;
                        if destination == self.publish_destination {
                            match result {
                                Ok(info) => self.publish_tiktok_creator = Some((destination, info)),
                                Err(error) => self.report_error(error),
                            }
                        }
                    }
                }
                Event::ReviewBatchQueued(id, result) => self.review_batch_received(&id, result),
                Event::DubbingBatchPrepared(result) => self.dubbing_batch_prepared(result),
                Event::DubbingFrame(revision, result) => {
                    self.dubbing_frame_received(context, revision, result)
                }
                Event::DubbingCover(result) => self.dubbing_cover_received(result),
                Event::JobSteps(revision, id, result) => {
                    if revision == self.job_steps_revision
                        && self.job_steps_id.as_deref() == Some(id.as_str())
                    {
                        self.job_steps_loading = false;
                        self.job_steps_updated = Some(Instant::now());
                        match result {
                            Ok(steps) => self.job_steps = steps,
                            Err(error) => self.report_error(error),
                        }
                    }
                }
                Event::YouTubeLibrary(id, result) => self.youtube_library_received(&id, result),
                Event::YouTubeBatchQueued(id, result) => self.youtube_batch_received(&id, result),
                Event::TtsBatchQueued(id, result) => self.tts_batch_received(&id, result),
                Event::TalkshowBatchQueued(id, result) => self.talkshow_batch_received(&id, result),
                Event::TtsHistory(revision, result) => self.tts_history_received(revision, result),
                Event::OutputFiles(revision, result) => {
                    if revision == self.outputs_revision {
                        self.outputs_loading = false;
                        match result {
                            Ok(rows) => self.outputs = rows,
                            Err(error) => self.report_error(error),
                        }
                    }
                }
                Event::PublishingSnapshot(revision, result) => {
                    if revision == self.publishing_revision {
                        self.publishing_loading = false;
                        match result {
                            Ok(snapshot) => {
                                self.publish_destinations = snapshot.destinations;
                                if !self
                                    .publish_destinations
                                    .iter()
                                    .any(|row| row.id == self.publish_destination)
                                {
                                    self.publish_destination = self
                                        .publish_destinations
                                        .first()
                                        .map(|row| row.id.clone())
                                        .unwrap_or_default();
                                }
                                self.publications = snapshot.publications;
                                self.publishing_actions = snapshot.actions;
                            }
                            Err(error) => self.report_error(error),
                        }
                    }
                }
                Event::WorkflowPublications(revision, result) => {
                    if self.workflow_posts.revision == revision {
                        self.workflow_posts.loading = false;
                        match result {
                            Ok(rows) => self.workflow_posts.rows = rows,
                            Err(error) => self.report_error(error),
                        }
                    }
                }
                Event::PublishingActionResolved(id, result) => {
                    self.publishing_actions_resolving.remove(&id);
                    match result {
                        Ok(()) => {
                            self.publishing_actions.retain(|item| item.id != id);
                            self.publishing_loaded = false;
                            self.refresh();
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::TtsVoices(owner, revision, result) => match owner {
                    crate::backend::VoiceListOwner::Audiobook => {
                        self.audiobook_voices_received(revision, result)
                    }
                    crate::backend::VoiceListOwner::Studio => {
                        self.tts_voices_received(revision, result)
                    }
                    crate::backend::VoiceListOwner::Dubbing => {
                        self.dubbing_voices_received(revision, result)
                    }
                    crate::backend::VoiceListOwner::Talkshow => {
                        self.talkshow_voices_received(revision, result)
                    }
                    crate::backend::VoiceListOwner::YouTube => {
                        self.youtube_voices_received(revision, result)
                    }
                    crate::backend::VoiceListOwner::Review => {
                        self.review_voices_received(revision, result)
                    }
                    crate::backend::VoiceListOwner::Reup => {
                        self.reup_voices_received(revision, result)
                    }
                    crate::backend::VoiceListOwner::Avatar => self.avatar_voices(result),
                    crate::backend::VoiceListOwner::LiveGame => {
                        self.livegame_voices_received(result)
                    }
                },
                Event::AiControl(id, result) => self.ai_control_received(id, result),
                Event::Snapshot(snapshot) => {
                    if self.first_snapshot {
                        set_theme(context, &snapshot.theme);
                        self.first_snapshot = false;
                    }
                    if !self.settings_dirty {
                        self.tool_paths = snapshot.tool_paths.clone();
                    }
                    self.snapshot = snapshot;
                }
                Event::Started(id, title) => {
                    if self.active_job.as_deref() == Some(&id) {
                        self.status = format!("Đang chạy: {title}");
                    }
                    self.toast = Some((format!("Đã bắt đầu: {title}"), Instant::now()));
                }
                Event::Progress(id, fraction, message) => {
                    self.subtitle_translation_progress(&id, fraction, &message);
                    if self.active_job.as_deref() == Some(&id) {
                        if fraction.is_finite() && fraction >= 0.0 {
                            self.progress = fraction;
                        }
                        self.status = message;
                    }
                }
                Event::Finished(id, result) => {
                    if self.workflow_posts.job == id {
                        self.workflow_posts.requested_at = None;
                    }
                    self.output_library_finished(&id, &result);
                    self.download_history_finished(&id, &result);
                    let comments_handled = self.download_comments_finished(&id, &result);
                    if self.download_catalog_pending.as_deref() == Some(&id) {
                        self.download_catalog_pending = None;
                        if let Ok(value) = &result {
                            if let Some(count) = value["catalogSaved"].as_u64() {
                                self.toast = Some((
                                    format!("Đã lưu {count} mục vào Thư viện (S12)."),
                                    Instant::now(),
                                ));
                                self.library_changed();
                            }
                            if let Some(count) = value["catalogExported"].as_u64() {
                                self.toast =
                                    Some((format!("Đã xuất {count} video."), Instant::now()));
                            }
                        }
                    }
                    if self.publishing_web_job.as_deref() == Some(&id) {
                        self.publishing_web_job = None;
                        self.workflow_posts.requested_at = None;
                        if let Ok(value) = &result {
                            if let Some(publication) = value["webPublication"].as_str() {
                                self.publishing_web_values.remove(publication);
                            }
                            if let Some(message) = value["message"].as_str() {
                                self.toast = Some((message.into(), Instant::now()));
                            }
                            self.publishing_loaded = false;
                        }
                    }
                    self.campaign_finished(&id, &result);
                    self.live_finished(&id, &result);
                    self.livegame_finished(&id, &result);
                    self.storage_finished(&id, &result);
                    self.music_finished(&id, &result);
                    self.music_charts_finished(&id, &result);
                    self.keyword_finished(&id, &result);
                    self.trending_finished(&id, &result);
                    self.overview_finished(&id, &result);
                    self.platform_trends_finished(&id, &result);
                    self.telegram_finished(&id, &result);
                    self.whiteboard_finished(&id, &result);
                    self.avatar_finished(&id, &result);
                    self.watch_finished(&id, &result);
                    self.library_finished(&id, &result);
                    self.karaoke_finished(&id, &result);
                    self.audiobook_finished(&id, &result);
                    self.tts_finished(&id, &result);
                    self.talkshow_finished(&id, &result);
                    self.youtube_finished(&id, &result);
                    self.review_finished(&id, &result);
                    self.reup_finished(&id, &result);
                    if let Ok(value) = &result
                        && let Some(posts) = value["publicationIds"].as_array()
                        && !posts.is_empty()
                    {
                        self.publishing_loaded = false;
                        self.workflow_posts.requested_at = None;
                        self.toast = Some((
                            format!("Đã đưa {} bài vào lịch đăng.", posts.len()),
                            Instant::now(),
                        ));
                    }
                    self.timeline_finished(&id, &result);
                    self.motion_finished(&id, &result);
                    self.dubbing_finished(&id, &result);
                    self.dubbing_locate_finished(&id, &result);
                    self.subtitle_asr_finished(&id, &result);
                    if self.active_job.as_deref() == Some(&id) {
                        self.active_job = None;
                        match result {
                            Ok(value) => {
                                self.progress = 1.0;
                                self.status = "Đã hoàn thành.".into();
                                self.result = serde_json::to_string_pretty(&value)
                                    .unwrap_or_else(|_| value.to_string());
                                self.toast = Some(("Đã hoàn thành tác vụ.".into(), Instant::now()));
                            }
                            Err(error) => {
                                self.status = error.clone();
                                self.report_error(error);
                            }
                        }
                    } else if !comments_handled && let Err(error) = result {
                        self.report_error(error);
                    }
                }
                Event::CampaignsChanged => self.campaigns_changed(),
                Event::Suno(id, outcome) => self.suno_finished(id, outcome),
                Event::DownloadHistory(result) => self.download_history_received(result),
                Event::DownloadThumbnail(url, image) => {
                    self.download_thumbnails.received(context, url, image);
                    self.download_thumbnails
                        .start(&self.backend, &self.runtime, &self.events);
                }
                Event::DownloadCommentSaved(job, campaign, rows) => {
                    self.download_comment_saved(&job, campaign, rows)
                }
                Event::AutoReup(revision, result) => self.auto_reup_result(revision, result),
                Event::AutoReupChanged => self.auto_reup_changed(),
                Event::PublishingChanged => {
                    self.publishing_loaded = false;
                    self.workflow_posts.requested_at = None;
                }
                Event::DiskWarning(message) => self.toast = Some((message, Instant::now())),
                Event::Saved => {
                    self.toast = Some(("Đã lưu cài đặt.".into(), Instant::now()));
                    self.refresh();
                }
                Event::Error(error) => self.report_error(error),
                Event::AiCapabilities(capabilities) => {
                    self.ai_capabilities = Some(capabilities);
                    self.toast = Some(("AI worker đã sẵn sàng.".into(), Instant::now()));
                }
                Event::Analytics(result) => {
                    self.analytics_form.loading = false;
                    match result {
                        Ok(report) => {
                            self.analytics_form.chart = 0;
                            self.analytics = Some(report);
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::AnalyticsSettings(saved, result) => {
                    self.analytics_settings_pending = false;
                    match result {
                        Ok(settings) => {
                            self.analytics_settings = Some(settings);
                            if saved {
                                self.toast =
                                    Some(("Đã lưu ngân sách thống kê.".into(), Instant::now()));
                            }
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::AnalyticsQueued(result) => {
                    self.analytics_queueing = false;
                    match result {
                        Ok((0, _)) => {
                            self.toast = Some((
                                "Chưa có số liệu đến hạn đồng bộ hoặc đã hết ngân sách hôm nay."
                                    .into(),
                                Instant::now(),
                            ))
                        }
                        Ok((jobs, posts)) => {
                            self.toast = Some((
                                format!("Đã xếp {jobs} tác vụ thống kê ({posts} bài)."),
                                Instant::now(),
                            ))
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::AnalyticsHealth(scan) => {
                    self.refresh();
                    self.publishing_loaded = false;
                    if scan.campaigns_paused > 0 {
                        self.campaigns_changed();
                    }
                    if let Some(report) = &self.analytics
                        && !self.analytics_form.loading
                    {
                        self.analytics_form.loading = true;
                        self.backend.load_analytics(
                            &self.runtime,
                            self.events.clone(),
                            report.breakdown.request.clone(),
                        );
                    }
                    let paused = if scan.campaigns_paused > 0 {
                        format!(" Đã tạm dừng {} chiến dịch.", scan.campaigns_paused)
                    } else {
                        String::new()
                    };
                    self.toast = Some((
                        format!("Có {} cảnh báo sức khỏe kênh.{paused}", scan.events),
                        Instant::now(),
                    ));
                }
                Event::AnalyticsCountry(result) => {
                    self.country_form.loading = false;
                    match result {
                        Ok(report) => self.country_form.report = Some(report),
                        Err(error) => self.report_error(error),
                    }
                }
                Event::Connections(rows) => self.connections = rows,
                Event::YouTubeQuota(usage) => self.youtube_quota = Some(usage),
                Event::DownloadScan(result) => {
                    self.download_scan_busy = false;
                    self.download_scan_cancel = None;
                    match result {
                        Ok(result) => {
                            if !result.rows.is_empty() && !self.download_keep_old {
                                self.download_scan_rows.clear();
                                self.download_scan_selected.clear();
                                self.download_thumbnails.clear_pending();
                            }
                            let mut seen: HashSet<_> = self
                                .download_scan_rows
                                .iter()
                                .filter_map(|row| row["webpage_url"].as_str().map(str::to_owned))
                                .collect();
                            let count = self.download_scan_rows.len();
                            self.download_scan_rows
                                .extend(result.rows.into_iter().filter(|row| {
                                    row["webpage_url"]
                                        .as_str()
                                        .is_some_and(|url| seen.insert(url.to_owned()))
                                }));
                            let added = self.download_scan_rows.len() - count;
                            self.download_thumbnails
                                .queue(&self.download_scan_rows[count..]);
                            self.download_thumbnails.start(
                                &self.backend,
                                &self.runtime,
                                &self.events,
                            );
                            self.toast = Some((
                                if result.cancelled {
                                    format!("Đã huỷ. Giữ {added} mục vừa đọc.")
                                } else {
                                    format!("Đã thêm {added} mục.")
                                },
                                Instant::now(),
                            ));
                            if !result.errors.is_empty() {
                                self.report_error(result.errors.join("\n"));
                            }
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::DownloadImport(result) => {
                    self.download_import_pending = false;
                    match result {
                        Ok(urls) => {
                            self.toast = Some((
                                format!("Đã nhập {} URL.", urls.lines().count()),
                                Instant::now(),
                            ));
                            self.download_scan_target = urls;
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::DownloadBatch(result) => {
                    self.download_batch_pending = false;
                    match result {
                        Ok(count) => {
                            self.download_scan_selected.clear();
                            self.toast =
                                Some((format!("Đã xếp {count} tác vụ tải."), Instant::now()));
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::PlexServer(saved, result) => {
                    self.plex_pending = false;
                    match result {
                        Ok(value) => {
                            self.plex_server = Some(value);
                            if saved {
                                self.toast = Some((
                                    "Đã lưu địa chỉ Plex Media Server.".into(),
                                    Instant::now(),
                                ));
                            }
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::SubtitlesLoaded(request, result) => self.subtitle_loaded(request, result),
                Event::SubtitlesSaved(revision, result) => self.subtitle_saved(revision, result),
                Event::SubtitlesTranslated(id, revision, result) => {
                    self.subtitle_translated(&id, revision, result)
                }
                Event::Destinations(rows) => self.destinations = rows,
                Event::AccountOperation(id, connection_id, result) => {
                    if self
                        .account_operations
                        .get(&connection_id)
                        .is_some_and(|(active, _)| active == &id)
                    {
                        self.account_operations.remove(&connection_id);
                    }
                    let edit = self
                        .channel_edit
                        .as_mut()
                        .filter(|edit| edit.operation.as_deref() == Some(&id));
                    match result {
                        Ok(AccountOutcome::ChannelInfo(info)) => {
                            if let Some(edit) = edit {
                                edit.operation = None;
                                let keywords = info.keywords.map(|keywords| keywords.join(", "));
                                edit.fields = Some(ChannelFields {
                                    description: info.description,
                                    original_keywords: keywords.clone(),
                                    keywords,
                                });
                            }
                        }
                        Ok(AccountOutcome::Complete(message)) => {
                            if edit.is_some() {
                                self.channel_edit = None;
                            }
                            self.toast = Some((message, Instant::now()));
                        }
                        Err(error) if edit.is_some() => {
                            if let Some(edit) = edit {
                                edit.operation = None;
                                edit.error = Some(error);
                            }
                        }
                        Err(error) => self.report_error(error),
                    }
                    self.backend
                        .load_connections(&self.runtime, self.events.clone());
                    self.refresh();
                }
                Event::BrowserBatchProgress(id, index, total, name) => {
                    self.browser_batch_progress(&id, index, total, &name);
                }
                Event::BrowserBatchFinished(id, message, errors) => {
                    self.browser_batch_finished(&id, message, errors);
                }
                Event::BrowserVerification(result) => self.browser_verification_received(result),
                Event::AccountNetwork(result) => self.account_network_received(result),
                Event::OAuthStarted(result) => {
                    self.oauth_starting = false;
                    match result {
                        Ok(start) => {
                            let session = start.session;
                            if let Err(error) = platform::open_url(&start.authorize_url) {
                                if let Err(cancel_error) =
                                    self.backend.oauth.sessions.cancel(&session.id)
                                {
                                    self.report_error(cancel_error.to_string());
                                }
                                self.report_error(error.to_string());
                            }
                            self.oauth_sessions
                                .insert(session.connection_id.clone(), session);
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::ConnectionUpdate(created, result) => {
                    self.account_form.saving = false;
                    match result {
                        Ok(rows) => {
                            self.connections = rows;
                            self.backend
                                .load_connections(&self.runtime, self.events.clone());
                            if created {
                                self.account_form.name.clear();
                                self.account_form.home_url.clear();
                            }
                            self.toast = Some((
                                if created {
                                    "Đã thêm tài khoản."
                                } else {
                                    "Đã lưu phương án kết nối."
                                }
                                .into(),
                                Instant::now(),
                            ));
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::OAuthClient(platform, saved, result) => {
                    if platform == self.oauth_form.platform {
                        self.oauth_form.pending = false;
                        match result {
                            Ok((hint, options)) => {
                                self.oauth_form.options = options;
                                self.oauth_form.status = hint.map_or_else(
                                    || "Chưa cấu hình.".into(),
                                    |hint| format!("Đã lưu (Client ID {hint}). Nhập lại để thay."),
                                );
                                if saved {
                                    self.toast = Some((
                                        "Đã lưu OAuth client bằng DPAPI.".into(),
                                        Instant::now(),
                                    ));
                                }
                            }
                            Err(error) => self.report_error(error),
                        }
                    }
                }
                Event::OAuthOptionsSaved(result) => {
                    self.oauth_form.pending = false;
                    match result {
                        Ok(()) => {
                            self.toast = Some((
                                "Đã lưu quyền và callback OAuth; kết nối lại để cấp quyền mới."
                                    .into(),
                                Instant::now(),
                            ))
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::PlatformSecret(saved, result) => {
                    self.receive_platform_secret(saved, result);
                }
                Event::PlatformSecretCleared(result) => {
                    self.receive_platform_secret_cleared(result);
                }
                Event::TelegramLoaded(result) => self.telegram_loaded(result),
                Event::TelegramSaved(period, result) => self.telegram_saved(period, result),
                Event::MediaHostLoaded(result) => {
                    self.media_host_form.pending = false;
                    match result {
                        Ok(settings) => {
                            self.media_host_form.settings = settings;
                            self.media_host_form.status =
                                if self.media_host_form.settings.has_credentials {
                                    "Đã cấu hình. Để trống ô khoá để giữ khoá cũ.".into()
                                } else {
                                    "Chưa cấu hình. Instagram cần media host công khai qua HTTPS."
                                        .into()
                                };
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::MediaHostSaved(result) => {
                    self.media_host_form.pending = false;
                    match result {
                        Ok(settings) => {
                            self.media_host_form.settings = settings;
                            self.media_host_form.access_key.clear();
                            self.media_host_form.secret_key.clear();
                            self.media_host_form.status =
                                "Đã lưu cấu hình media host bằng DPAPI.".into();
                            self.toast = Some(("Đã lưu media host.".into(), Instant::now()));
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::MediaHostCleared(result) => {
                    self.media_host_form.pending = false;
                    match result {
                        Ok(()) => {
                            self.media_host_form.settings =
                                supermooo_publishing::media_host::MediaHostSettings::default();
                            self.media_host_form.access_key.clear();
                            self.media_host_form.secret_key.clear();
                            self.media_host_form.status = "Đã xoá cấu hình media host.".into();
                            self.toast =
                                Some(("Đã xoá cấu hình media host.".into(), Instant::now()));
                        }
                        Err(error) => self.report_error(error),
                    }
                }
                Event::MediaHostTested(result) => {
                    self.media_host_form.testing = false;
                    match result {
                        Ok(()) => {
                            self.media_host_form.status =
                                "PUT, GET có chữ ký và DELETE đều thành công.".into();
                            self.toast =
                                Some(("Kiểm tra media host thành công.".into(), Instant::now()));
                        }
                        Err(error) => self.report_error(error),
                    }
                }
            }
        }
        self.poll_oauth(context);
    }

    fn poll_oauth(&mut self, context: &egui::Context) {
        let ids: Vec<_> = self.oauth_sessions.keys().cloned().collect();
        for connection_id in ids {
            let Some(previous) = self.oauth_sessions.get(&connection_id).cloned() else {
                continue;
            };
            let Some(current) = self.backend.oauth.sessions.get(&previous.id) else {
                self.oauth_sessions.remove(&connection_id);
                continue;
            };
            if previous.state != current.state && current.state.is_final() {
                match current.state {
                    OAuthSessionState::Connected => {
                        self.toast = Some((current.message.clone(), Instant::now()));
                    }
                    OAuthSessionState::Failed | OAuthSessionState::Expired => {
                        self.report_error(current.message.clone())
                    }
                    _ => {}
                }
                self.backend
                    .load_connections(&self.runtime, self.events.clone());
                self.refresh();
            }
            self.oauth_sessions.insert(connection_id, current);
        }
        if self.oauth_starting
            || self
                .oauth_sessions
                .values()
                .any(|session| !session.state.is_final())
        {
            context.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn navigation(&mut self, context: &egui::Context) {
        egui::SidePanel::left("navigation")
            .default_width(272.0)
            .min_width(238.0)
            .max_width(340.0)
            .resizable(true)
            .frame(ui_style::sidebar_frame(context))
            .show(context, |ui| {
                ui_style::sidebar_style(ui);
                ui_style::brand(ui);
                ui.add_space(15.0);
                let search = ui
                    .add_sized(
                        [ui.available_width(), 38.0],
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Tìm màn hình · Ctrl+K")
                            .margin(egui::Margin::symmetric(10, 6))
                            .vertical_align(egui::Align::Center)
                            .desired_width(f32::INFINITY),
                    )
                    .on_hover_text("Ctrl+K");
                if context
                    .input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::K))
                {
                    search.request_focus();
                }
                if search.has_focus() && context.input(|input| input.key_pressed(egui::Key::Escape))
                {
                    self.search.clear();
                }
                ui.add_space(8.0);
                let selection_id = egui::Id::new("navigation_selection");
                let follow_selection = context.data_mut(|data| {
                    let previous = data.get_temp::<&'static str>(selection_id);
                    data.insert_temp(selection_id, self.selected);
                    previous.is_some_and(|previous| previous != self.selected)
                });
                let query = navigation_key(self.search.trim());
                let matches = |screen: &screens::Screen| {
                    if query.is_empty() {
                        return true;
                    }
                    let title = navigation_key(screen.title);
                    let id = screen.id.to_ascii_lowercase();
                    query
                        .split_whitespace()
                        .all(|part| title.contains(part) || id.contains(part))
                };
                let mut any = false;
                let mut first_match = None;
                let footer_height = if query.is_empty() { 103.0 } else { 0.0 };
                egui::ScrollArea::vertical()
                    .id_salt("navigation_scroll")
                    .auto_shrink([false, false])
                    .max_height((ui.available_height() - footer_height).max(0.0))
                    .show(ui, |ui| {
                        for category in CATEGORIES {
                            let screens: Vec<_> = SCREENS
                                .iter()
                                .filter(|screen| {
                                    screen.category == *category
                                        && (!query.is_empty()
                                            || !matches!(screen.id, "S15" | "S16"))
                                        && matches(screen)
                                })
                                .collect();
                            if screens.is_empty() {
                                continue;
                            }
                            any = true;
                            let is_active = screens.iter().any(|screen| screen.id == self.selected);
                            let mut links = |ui: &mut egui::Ui| {
                                for screen in &screens {
                                    first_match.get_or_insert(screen.id);
                                    let selected = self.selected == screen.id;
                                    let response = ui_style::nav_button(
                                        ui,
                                        screen.title,
                                        selected,
                                        screen_icon(screen),
                                    );
                                    if selected && follow_selection {
                                        response.scroll_to_me(None);
                                    }
                                    if response.clicked() {
                                        self.selected = screen.id;
                                        self.search.clear();
                                    }
                                    response
                                        .on_hover_text(format!("{} · {}", screen.title, screen.id));
                                }
                            };
                            if *category == "TỔNG QUAN" || !query.is_empty() {
                                links(ui);
                            } else {
                                ui.add_space(5.0);
                                egui::CollapsingHeader::new(ui_style::title(
                                    category_label(category),
                                    14.0,
                                ))
                                .id_salt(category)
                                .default_open(*category == "BIÊN TẬP & BIẾN ĐỔI VIDEO")
                                .open((is_active && follow_selection).then_some(true))
                                .show_unindented(ui, links);
                            }
                        }
                        if !any {
                            ui.add_space(10.0);
                            ui.weak("Không tìm thấy màn hình.");
                        }
                    });
                if query.is_empty() {
                    ui.separator();
                    for screen in SCREENS
                        .iter()
                        .filter(|screen| matches!(screen.id, "S15" | "S16"))
                    {
                        if ui_style::nav_button(
                            ui,
                            screen.title,
                            self.selected == screen.id,
                            screen_icon(screen),
                        )
                        .clicked()
                        {
                            self.selected = screen.id;
                        }
                    }
                } else if (search.has_focus() || search.lost_focus())
                    && context.input(|input| input.key_pressed(egui::Key::Enter))
                    && let Some(screen) = first_match
                {
                    self.selected = screen;
                    self.search.clear();
                    search.surrender_focus();
                }
            });
    }

    fn overview(&mut self, ui: &mut egui::Ui) {
        use ui_style::Icon;

        let accent = ui.visuals().hyperlink_color;
        let muted = ui.visuals().weak_text_color();
        let warn = ui.visuals().warn_fg_color;
        let error = ui.visuals().error_fg_color;
        let success = ui_style::success(ui);
        if ui_style::workflow_banner(ui) {
            self.selected = "S07";
            return;
        }
        ui.add_space(18.0);
        ui.heading("Bắt đầu dự án");
        let actions = [
            (
                "Lồng tiếng video",
                "Nhận diện, dịch và thay giọng",
                Icon::Mic,
                "S01",
            ),
            (
                "Dựng video",
                "Biên tập video trên Timeline",
                Icon::Video,
                "S17",
            ),
            (
                "Tải & quét video",
                "Lấy video, playlist và kênh",
                Icon::Download,
                "S09",
            ),
            (
                "Biên tập phụ đề",
                "Chỉnh lời và căn thời gian",
                Icon::Text,
                "S02",
            ),
            (
                "Phòng thu giọng",
                "Tạo giọng đọc từ kịch bản",
                Icon::Mic,
                "S05",
            ),
            (
                "Nhạc AI & Playlist",
                "Lên kế hoạch và dựng playlist",
                Icon::Layers,
                "S25",
            ),
        ];
        let action_columns = match ui.available_width() {
            width if width >= 870.0 => 3,
            width if width >= 580.0 => 2,
            _ => 1,
        };
        for row in actions.chunks(action_columns) {
            ui.columns(action_columns, |columns| {
                for (column, &(label, description, icon, target)) in columns.iter_mut().zip(row) {
                    if ui_style::quick_action(column, label, description, icon).clicked() {
                        self.selected = target;
                    }
                }
            });
        }
        ui.add_space(18.0);
        ui.heading("Tiến độ công việc");
        let metrics = [
            (
                "Đang chạy",
                self.snapshot.running_jobs,
                Icon::Spark,
                accent,
                "S15",
            ),
            (
                "Đang chờ",
                self.snapshot.queued_jobs,
                Icon::Layers,
                muted,
                "S15",
            ),
            (
                "Xong hôm nay",
                self.snapshot.succeeded_today,
                Icon::Video,
                success,
                "S15",
            ),
            (
                "Lỗi hôm nay",
                self.snapshot.failed_today,
                Icon::Text,
                error,
                "S15",
            ),
            (
                "Cần xử lý",
                self.snapshot.open_actions,
                Icon::Publish,
                warn,
                "S14",
            ),
        ];
        let metric_columns = if ui.available_width() >= 730.0 { 5 } else { 3 };
        for row in metrics.chunks(metric_columns) {
            ui.columns(metric_columns, |columns| {
                for (column, &(label, value, symbol, color, target)) in columns.iter_mut().zip(row)
                {
                    let response = ui_style::metric(column, label, value, symbol, color);
                    if response.clicked() {
                        self.selected = target;
                    }
                }
            });
        }
        ui.add_space(14.0);
        if ui.available_width() >= 760.0 {
            ui.columns(2, |columns| {
                self.overview_jobs(&mut columns[0]);
                self.overview_system(&mut columns[1]);
            });
        } else {
            self.overview_jobs(ui);
            ui.add_space(12.0);
            self.overview_system(ui);
        }
        ui.add_space(14.0);
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("Dữ liệu");
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                for (name, value) in &self.snapshot.table_counts {
                    ui.vertical(|ui| {
                        ui.set_min_width(125.0);
                        ui.label(ui_style::title(value.to_string(), 22.0));
                        ui.weak(name);
                    });
                }
            });
        });
    }

    fn overview_jobs(&mut self, ui: &mut egui::Ui) {
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.heading("Tác vụ gần đây");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Xem tất cả").clicked() {
                        self.selected = "S15";
                    }
                });
            });
            ui.separator();
            if self.snapshot.jobs.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(33.0);
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
                    ui.painter()
                        .rect_filled(rect, 10, ui.visuals().faint_bg_color);
                    ui_style::icon(
                        ui.painter(),
                        rect.center(),
                        ui_style::Icon::Layers,
                        ui.visuals().weak_text_color(),
                    );
                    ui.label(ui_style::title("Chưa có tác vụ", 15.0));
                    ui.weak("Tác vụ bạn chạy sẽ xuất hiện tại đây.");
                    ui.add_space(37.0);
                });
            }
            for (index, job) in self.snapshot.jobs.iter().take(6).enumerate() {
                if index > 0 {
                    ui.separator();
                }
                let color = match job.status.as_str() {
                    "Succeeded" => ui_style::success(ui),
                    "Running" => ui.visuals().hyperlink_color,
                    "Failed" => ui.visuals().error_fg_color,
                    _ => ui.visuals().weak_text_color(),
                };
                egui::containers::Sides::new()
                    .height(27.0)
                    .shrink_left()
                    .show(
                        ui,
                        |ui| {
                            ui.add(egui::Label::new(&job.title).truncate())
                                .on_hover_text(&job.title);
                        },
                        |ui| {
                            ui_style::pill(ui, job_status(&job.status), color);
                        },
                    );
                if job.status == "Running" {
                    ui.add(
                        egui::ProgressBar::new(job.progress.clamp(0.0, 1.0) as f32)
                            .desired_width(ui.available_width())
                            .show_percentage(),
                    );
                }
            }
        });
    }

    fn overview_system(&mut self, ui: &mut egui::Ui) {
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.heading("Sức khoẻ hệ thống");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Cài đặt").clicked() {
                        self.selected = "S16";
                    }
                });
            });
            ui.separator();
            for (name, path) in &self.snapshot.tools {
                ui.horizontal(|ui| {
                    let color = if path.is_ok() {
                        ui_style::success(ui)
                    } else {
                        ui.visuals().warn_fg_color
                    };
                    ui_style::indicator(ui, color);
                    let details = match path {
                        Ok(path) => path.display().to_string(),
                        Err(error) => error.clone(),
                    };
                    ui.label(name).on_hover_text(details);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.weak(if path.is_ok() {
                            "Đã tìm thấy"
                        } else {
                            "Chưa tìm thấy"
                        });
                    });
                });
            }
            ui.separator();
            if ui.button("Kiểm tra / khởi động AI worker").clicked() {
                self.backend
                    .check_ai_worker(&self.runtime, self.events.clone());
            }
            if let Some(capabilities) = &mut self.ai_capabilities {
                ui.add(
                    egui::TextEdit::multiline(capabilities)
                        .font(egui::TextStyle::Monospace)
                        .desired_rows(5)
                        .desired_width(f32::INFINITY),
                );
            }
            let plan = &self.backend.resources.plan;
            ui.small(format!(
                "Media: {} lượt × {} luồng · AI: {} luồng · Mạng: {} lượt",
                plan.media_parallel, plan.media_threads, plan.ai_threads, plan.network_parallel
            ));
        });
    }

    fn capture_media_paths(&mut self) {
        self.request.input_path = PathBuf::from(self.input.trim().trim_matches('"'));
        self.request.auxiliary_path = PathBuf::from(self.auxiliary_input.trim().trim_matches('"'));
        if self.request.action == Action::BurnSubtitles {
            self.request.subtitle_path = self.request.auxiliary_path.clone();
        }
        self.request.output_folder = if self.output.trim().is_empty() {
            None
        } else {
            Some(PathBuf::from(self.output.trim().trim_matches('"')))
        };
    }

    fn restore_media(&mut self, action: Action) {
        self.request = self
            .request_cache
            .get(action.key())
            .cloned()
            .unwrap_or_else(|| MediaRequest {
                action,
                ..Default::default()
            });
        self.input = self.request.input_path.to_string_lossy().into_owned();
        self.output = self
            .request
            .output_folder
            .as_ref()
            .map_or_else(String::new, |path| path.to_string_lossy().into_owned());
        self.auxiliary_input = if action == Action::BurnSubtitles {
            &self.request.subtitle_path
        } else {
            &self.request.auxiliary_path
        }
        .to_string_lossy()
        .into_owned();
    }

    fn download_panel(&mut self, ui: &mut egui::Ui) {
        if self.download_history_panel(ui) {
            return;
        }
        self.media(ui, Some(Action::Download));
        ui.separator();
        ui.collapsing("Plex Media Server", |ui| {
            if let Some(server) = &mut self.plex_server {
                ui.add_enabled_ui(!self.plex_pending, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Địa chỉ server");
                        ui.text_edit_singleline(server);
                        if ui
                            .add_enabled(
                                !server.trim().is_empty(),
                                egui::Button::new("Lưu địa chỉ"),
                            )
                            .clicked()
                        {
                            self.plex_pending = true;
                            self.backend.configure_plex(
                                &self.runtime,
                                Some(server.clone()),
                                self.events.clone(),
                            );
                        }
                    });
                });
            } else if !self.plex_pending && ui.button("Đọc địa chỉ Plex").clicked() {
                self.plex_pending = true;
                self.backend
                    .configure_plex(&self.runtime, None, self.events.clone());
            }
            if self.plex_pending {
                ui.spinner();
            }
            ui.label("Nhập token ở Cài đặt → Nền tảng → Plex · Token.");
        });
        ui.strong("Quét nguồn");
        let input_enabled = !self.download_scan_busy
            && !self.download_import_pending
            && !self.download_batch_pending;
        ui.add_enabled_ui(input_enabled, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut self.download_scan_target)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY)
                    .hint_text("Mỗi dòng một URL hoặc từ khóa"),
            );
            ui.horizontal_wrapped(|ui| {
                if ui.button("Nhập danh sách URL…").clicked() {
                    match platform::pick_url_list(false) {
                        Ok(Some(path)) => {
                            self.download_import_pending = true;
                            self.backend.import_download_urls(
                                &self.runtime,
                                path,
                                self.events.clone(),
                            );
                        }
                        Ok(None) => {}
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
                if ui.button("Lưu Excel mẫu…").clicked() {
                    match platform::pick_url_list(true) {
                        Ok(Some(path)) => self.backend.export_download_template(
                            &self.runtime,
                            path,
                            self.events.clone(),
                        ),
                        Ok(None) => {}
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
            });
            ui.collapsing("Bộ lọc và số lượng", |ui| {
                let options = &mut self.download_scan_options;
                ui.horizontal_wrapped(|ui| {
                    ui.label("Loại");
                    let kinds = [
                        ("auto".to_owned(), "Tự động"),
                        ("video".to_owned(), "Video / playlist"),
                        ("channel".to_owned(), "Kênh / hồ sơ"),
                        ("search".to_owned(), "Tìm kiếm"),
                        ("hashtag".to_owned(), "Hashtag"),
                        ("trending".to_owned(), "Xu hướng / khám phá"),
                    ];
                    combo(
                        ui,
                        "s09_scan_kind",
                        &mut options.kind,
                        &kinds,
                        self.filters.entry("s09_scan_kind").or_default(),
                    );
                    ui.label("Nền tảng");
                    let platforms = [
                        (String::new(), "Tự động"),
                        ("youtube".to_owned(), "YouTube"),
                        ("bilibili".to_owned(), "Bilibili"),
                        ("tiktok".to_owned(), "TikTok"),
                        ("douyin".to_owned(), "Douyin"),
                        ("instagram".to_owned(), "Instagram"),
                        ("xiaohongshu".to_owned(), "Xiaohongshu"),
                        ("weibo".to_owned(), "Weibo"),
                        ("kuaishou".to_owned(), "Kuaishou"),
                    ];
                    combo(
                        ui,
                        "s09_search_platform",
                        &mut options.platform,
                        &platforms,
                        self.filters.entry("s09_search_platform").or_default(),
                    );
                    if options.platform.is_empty() || options.platform == "youtube" {
                        ui.label("Loại nội dung YouTube");
                        let types = [
                            ("videos".to_owned(), "Video"),
                            ("shorts".to_owned(), "Shorts"),
                            ("streams".to_owned(), "Phát trực tiếp"),
                        ];
                        combo(
                            ui,
                            "s09_content_type",
                            &mut options.content_type,
                            &types,
                            self.filters.entry("s09_content_type").or_default(),
                        );
                    }
                    if options.kind == "trending" {
                        use crate::backend::{
                            download_profiles::XHS_TOPICS,
                            download_scan::DOUYIN_TOPICS,
                            platform_trends::{self, Mode},
                            viral_backend::Source,
                        };
                        let mut topics = vec![(String::new(), "Tất cả")];
                        match options.platform.as_str() {
                            "douyin" => topics.extend(
                                DOUYIN_TOPICS
                                    .iter()
                                    .map(|(key, label, _)| ((*key).to_owned(), *label)),
                            ),
                            "xiaohongshu" => topics.extend(
                                XHS_TOPICS
                                    .iter()
                                    .map(|(key, label, _, _)| ((*key).to_owned(), *label)),
                            ),
                            name @ ("tiktok" | "bilibili") => {
                                let source = if name == "tiktok" {
                                    Source::TikTok
                                } else {
                                    Source::Bilibili
                                };
                                topics.extend(
                                    platform_trends::topics(source, Mode::Videos)
                                        .iter()
                                        .map(|(key, label)| ((*key).to_owned(), *label)),
                                );
                            }
                            _ => {}
                        }
                        if !topics.iter().any(|(key, _)| key == &options.category) {
                            options.category.clear();
                        }
                        if topics.len() > 1 {
                            ui.label("Chuyên mục");
                            combo(
                                ui,
                                "s09_topic",
                                &mut options.category,
                                &topics,
                                self.filters.entry("s09_topic").or_default(),
                            );
                        }
                    }
                    ui.label("Tối đa mỗi nguồn");
                    ui.add(egui::DragValue::new(&mut options.limit).range(1..=200));
                    ui.label("Sắp xếp");
                    let sorts = [
                        ("default".to_owned(), "Mặc định"),
                        ("latest".to_owned(), "Mới nhất"),
                        ("oldest".to_owned(), "Cũ nhất"),
                        ("popular".to_owned(), "Phổ biến nhất"),
                    ];
                    combo(
                        ui,
                        "s09_scan_sort",
                        &mut options.sort,
                        &sorts,
                        self.filters.entry("s09_scan_sort").or_default(),
                    );
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label("Ngày đăng từ");
                    ui.add(
                        egui::TextEdit::singleline(&mut options.date_from)
                            .desired_width(100.0)
                            .hint_text("dd/mm/yyyy"),
                    );
                    ui.label("đến");
                    ui.add(
                        egui::TextEdit::singleline(&mut options.date_to)
                            .desired_width(100.0)
                            .hint_text("dd/mm/yyyy"),
                    );
                    ui.checkbox(&mut self.download_keep_old, "Giữ kết quả cũ");
                });
            });
            ui.horizontal_wrapped(|ui| {
                let has_input = !self.download_scan_target.trim().is_empty();
                if ui
                    .add_enabled(
                        has_input || self.download_scan_options.kind == "trending",
                        egui::Button::new("Lấy danh sách"),
                    )
                    .clicked()
                {
                    self.start_download_scan(self.download_scan_target.clone());
                }
                if ui
                    .add_enabled(
                        has_input,
                        egui::Button::new("Xếp trực tiếp các URL vào tải"),
                    )
                    .clicked()
                {
                    self.queue_download_urls(
                        self.download_scan_target
                            .lines()
                            .map(str::to_owned)
                            .collect(),
                    );
                }
            });
        });
        if let Some(cancel) = &self.download_scan_cancel {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui
                    .add_enabled(!cancel.is_cancelled(), egui::Button::new("Huỷ quét"))
                    .clicked()
                {
                    cancel.cancel();
                }
            });
        } else if self.download_import_pending || self.download_batch_pending {
            ui.spinner();
        }
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.download_filter).hint_text("Lọc kết quả"));
            if ui.button("Bỏ chọn").clicked() {
                self.download_scan_selected.clear();
            }
        });
        let needle = self.download_filter.trim().to_lowercase();
        let visible = |row: &Value| -> bool {
            needle.is_empty()
                || ["title", "uploader", "channel", "webpage_url"]
                    .iter()
                    .filter_map(|key| row[*key].as_str())
                    .any(|text| text.to_lowercase().contains(&needle))
        };
        let mut select_all = false;
        let mut export = false;
        let mut save = false;
        let selected_urls: Vec<_> = self
            .download_scan_rows
            .iter()
            .filter(|row| row["topic"].as_bool() != Some(true))
            .filter_map(|row| row["webpage_url"].as_str())
            .filter(|url| self.download_scan_selected.contains(*url))
            .map(str::to_owned)
            .collect();
        ui.horizontal_wrapped(|ui| {
            if ui.button("Chọn tất cả đang hiển thị").clicked() {
                select_all = true;
            }
            ui.label(format!("Đã chọn {} mục", selected_urls.len()));
            if ui
                .add_enabled(
                    !selected_urls.is_empty() && !self.download_batch_pending,
                    egui::Button::new("Xếp các mục đã chọn vào tải"),
                )
                .clicked()
            {
                self.queue_download_urls(selected_urls.clone());
            }
            let ready = self.download_catalog_pending.is_none();
            save = ui
                .add_enabled(
                    ready && !self.download_scan_selected.is_empty(),
                    egui::Button::new("Lưu vào thư viện"),
                )
                .clicked();
            export = ui
                .add_enabled(
                    ready
                        && self
                            .download_scan_rows
                            .iter()
                            .any(|row| visible(row) && row["directory"].as_bool() != Some(true)),
                    egui::Button::new("Xuất Excel…"),
                )
                .clicked();
        });
        self.download_comment_controls(ui, selected_urls);
        if select_all {
            self.download_scan_selected.extend(
                self.download_scan_rows
                    .iter()
                    .filter(|row| visible(row) && row["directory"].as_bool() != Some(true))
                    .filter_map(|row| row["webpage_url"].as_str())
                    .map(str::to_owned),
            );
        }
        if save || export {
            let use_selection = !self.download_scan_selected.is_empty();
            let rows = self
                .download_scan_rows
                .iter()
                .filter(|row| {
                    row["directory"].as_bool() != Some(true)
                        && if use_selection {
                            row["webpage_url"]
                                .as_str()
                                .is_some_and(|url| self.download_scan_selected.contains(url))
                        } else {
                            visible(row)
                        }
                })
                .cloned()
                .collect();
            if save {
                self.submit_download_catalog(crate::backend::LibraryCommand::SaveCatalog { rows });
            } else {
                match platform::save_video_catalog() {
                    Ok(Some(path)) => self.submit_download_catalog(
                        crate::backend::LibraryCommand::ExportCatalog { rows, path },
                    ),
                    Ok(None) => {}
                    Err(error) => self.report_error(error.to_string()),
                }
            }
        }
        let mut scan_directory = None;
        let mut open_url: Option<String> = None;
        let mut comment_url: Option<String> = None;
        for row in self.download_scan_rows.iter().filter(|row| visible(row)) {
            let title = row
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Không có tiêu đề");
            let uploader = row
                .get("uploader")
                .or_else(|| row.get("channel"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let url = row
                .get("webpage_url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let directory = row["directory"].as_bool().unwrap_or_default();
            let topic = row["topic"].as_bool() == Some(true);
            ui.push_id(url, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if directory {
                        ui.label(title);
                        if ui
                            .add_enabled(
                                !self.download_scan_busy && !url.is_empty(),
                                egui::Button::new("Mở thư mục"),
                            )
                            .clicked()
                        {
                            scan_directory = Some(url.to_owned());
                        }
                        return;
                    }
                    let mut selected = self.download_scan_selected.contains(url);
                    if ui.checkbox(&mut selected, "").changed() {
                        if selected {
                            self.download_scan_selected.insert(url.to_owned());
                        } else {
                            self.download_scan_selected.remove(url);
                        }
                    }
                    self.download_thumbnails.show(ui, row);
                    ui.label(if uploader.is_empty() {
                        title.to_owned()
                    } else {
                        format!("{title} · {uploader}")
                    })
                    .context_menu(|ui| {
                        if ui.button("Mở liên kết").clicked() {
                            open_url = Some(url.into());
                            ui.close();
                        }
                        if ui.button("Sao chép liên kết").clicked() {
                            ui.ctx().copy_text(url.into());
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                !topic && !self.download_comments.is_busy(),
                                egui::Button::new("Lấy bình luận"),
                            )
                            .clicked()
                        {
                            comment_url = Some(url.into());
                            ui.close();
                        }
                    });
                    if !topic && ui.button("Dùng để tải").clicked() && !url.is_empty() {
                        self.request.url = url.to_owned();
                        self.toast = Some(("Đã đưa URL vào tác vụ tải.".into(), Instant::now()));
                    }
                });
                if !url.is_empty() {
                    ui.small(url);
                }
            });
        }
        if let Some(url) = open_url
            && let Err(error) = platform::open_url(&url)
        {
            self.report_error(error.to_string());
        }
        if let Some(url) = comment_url {
            self.start_download_comments(vec![url]);
        }
        if let Some(url) = scan_directory {
            self.download_scan_target.clone_from(&url);
            self.start_download_scan_with_options(
                url,
                crate::backend::CatalogOptions {
                    kind: "video".into(),
                    ..self.download_scan_options.clone()
                },
            );
        }
    }

    fn submit_download_catalog(&mut self, command: crate::backend::LibraryCommand) {
        match self.backend.submit_library_for(
            &self.runtime,
            command,
            "screen:S09",
            self.events.clone(),
        ) {
            Ok(id) => self.download_catalog_pending = Some(id),
            Err(error) => self.report_error(error.to_string()),
        }
    }

    fn start_download_scan(&mut self, target: String) {
        self.start_download_scan_with_options(target, self.download_scan_options.clone());
    }

    fn start_download_scan_with_options(
        &mut self,
        target: String,
        options: crate::backend::CatalogOptions,
    ) {
        let cancel = Cancellation::default();
        self.download_scan_busy = true;
        self.download_scan_cancel = Some(cancel.clone());
        self.backend.scan_download_source(
            &self.runtime,
            target,
            options,
            cancel,
            self.events.clone(),
        );
    }

    fn queue_download_urls(&mut self, urls: Vec<String>) {
        self.capture_media_paths();
        self.download_batch_pending = true;
        self.backend.queue_downloads(
            &self.runtime,
            urls,
            self.request.clone(),
            self.events.clone(),
        );
    }

    fn media(&mut self, ui: &mut egui::Ui, fixed_action: Option<Action>) {
        if let Some(action) = fixed_action
            && action != self.request.action
        {
            self.capture_media_paths();
            self.request_cache
                .insert(self.request.action.key().into(), self.request.clone());
            self.restore_media(action);
        }
        let enabled = self.active_job.is_none();
        ui.add_enabled_ui(enabled, |ui| {
            let choices: Vec<_> = Action::ALL
                .into_iter()
                .map(|action| (action, action.label()))
                .collect();
            let mut selected_action = self.request.action;
            if fixed_action.is_none() && combo(
                ui,
                "media_action",
                &mut selected_action,
                &choices,
                self.filters.entry("media_action").or_default(),
            ) {
                self.capture_media_paths();
                self.request_cache.insert(self.request.action.key().into(), self.request.clone());
                self.restore_media(selected_action);
            }
            ui.add_space(10.0);
            ui.label("Tệp nguồn");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.input)
                        .hint_text("Kéo tệp vào cửa sổ hoặc nhập đường dẫn")
                        .desired_width((ui.available_width() - 120.0).max(100.0)),
                );
                if ui.button("Chọn tệp…").clicked() {
                    match platform::pick_media_file() {
                        Ok(Some(path)) => self.input = path.to_string_lossy().into_owned(),
                        Ok(None) => {}
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
            });
            if matches!(
                self.request.action,
                Action::MergeAudio | Action::BackgroundMusic | Action::Watermark
            ) {
                ui.label(if self.request.action == Action::Watermark {
                    "Ảnh logo (để trống để dùng chữ)"
                } else if self.request.action == Action::MergeAudio {
                    "Tệp âm thanh / giọng đọc"
                } else {
                    "Nhạc nền"
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.auxiliary_input)
                            .desired_width((ui.available_width() - 140.0).max(100.0)),
                    );
                    if ui
                        .button(if self.request.action == Action::Watermark {
                            "Chọn ảnh…"
                        } else {
                            "Chọn âm thanh…"
                        })
                        .clicked()
                    {
                        match platform::pick_media_file() {
                            Ok(Some(path)) => {
                                self.auxiliary_input = path.to_string_lossy().into_owned()
                            }
                            Ok(None) => {}
                            Err(error) => self.report_error(error.to_string()),
                        }
                    }
                });
            }
            if self.request.action != Action::Info {
                ui.label("Thư mục xuất (để trống = MediaTools trong thư mục thành phẩm)");
                ui.add(egui::TextEdit::singleline(&mut self.output).desired_width(f32::INFINITY));
            }
            match self.request.action {
                Action::Download => {
                    ui.label("Liên kết video");
                    ui.text_edit_singleline(&mut self.request.url);
                    let formats: Vec<_> = supermooo_media::download::DownloadFormat::ALL.into_iter().map(|format| (format, format_label(format))).collect();
                    combo(ui, "download_format", &mut self.request.download_format, &formats, self.filters.entry("download_format").or_default());
                    ui.checkbox(&mut self.request.download_no_watermark, "Ưu tiên bản không watermark");
                    ui.horizontal(|ui| {
                        ui.label("Cắt từ");
                        ui.add(egui::TextEdit::singleline(&mut self.request.start_time).desired_width(75.0));
                        ui.label("đến");
                        ui.add(egui::TextEdit::singleline(&mut self.request.end_time).desired_width(75.0).hint_text("Hết video"));
                    });
                }
                Action::BurnSubtitles => {
                    ui.label("File phụ đề (SRT/ASS/SSA/VTT)");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.auxiliary_input).desired_width((ui.available_width()-140.0).max(100.0)));
                        if ui.button("Chọn phụ đề…").clicked() {
                            match platform::pick_media_file() {
                                Ok(Some(path)) => self.auxiliary_input = path.to_string_lossy().into_owned(),
                                Ok(None) => {}, Err(error) => self.report_error(error.to_string()),
                            }
                        }
                    });
                    let extension = Path::new(self.auxiliary_input.trim().trim_matches('"'))
                        .extension()
                        .and_then(|ext| ext.to_str());
                    if extension.is_none_or(|ext| ext.eq_ignore_ascii_case("srt")) {
                        combo(
                            ui,
                            "subtitle_style",
                            &mut self.request.subtitle_style,
                            &[
                                (SubtitlePresetChoice::CapCutYellow, "CapCut vàng"),
                                (SubtitlePresetChoice::NeonCyan, "Neon cyan"),
                                (SubtitlePresetChoice::ClassicWhite, "Trắng cổ điển"),
                                (SubtitlePresetChoice::BlackBox, "Nền đen"),
                            ],
                            self.filters.entry("subtitle_style").or_default(),
                        );
                        ui.horizontal(|ui| {
                            ui.label("Cỡ chữ (trên video 1080p)");
                            ui.add(egui::DragValue::new(&mut self.request.subtitle_font_size).range(16..=120));
                        });
                    }
                }
                Action::Split => {
                    combo(ui, "split_mode", &mut self.request.split_mode,
                        &[(supermooo_media::tools::SplitMode::EqualParts, "Chia đều theo số phần"), (supermooo_media::tools::SplitMode::ByDuration, "Theo thời lượng mỗi phần"), (supermooo_media::tools::SplitMode::SceneChange, "Theo chuyển cảnh")],
                        self.filters.entry("split_mode").or_default());
                    if self.request.split_mode == supermooo_media::tools::SplitMode::EqualParts {
                        ui.horizontal(|ui| { ui.label("Số phần"); ui.add(egui::DragValue::new(&mut self.request.split_parts).range(2..=500)); });
                    } else if self.request.split_mode == supermooo_media::tools::SplitMode::ByDuration {
                        ui.horizontal(|ui| { ui.label("Thời lượng mỗi phần (giây)"); ui.add(egui::DragValue::new(&mut self.request.split_segment_seconds).range(1.0..=36000.0)); });
                    } else {
                        ui.horizontal(|ui| { ui.label("Ngưỡng chuyển cảnh"); ui.add(egui::DragValue::new(&mut self.request.split_scene_threshold).range(0.05..=0.9).speed(0.01)); });
                        ui.horizontal(|ui| { ui.label("Độ dài tối thiểu (giây)"); ui.add(egui::DragValue::new(&mut self.request.split_min_seconds).range(0.5..=3600.0)); });
                    }
                    ui.checkbox(&mut self.request.reencode, "Mã hoá lại");
                }
                Action::Concat => {
                    ui.label("Danh sách clip, mỗi dòng một đường dẫn");
                    ui.add(egui::TextEdit::multiline(&mut self.request.input_paths_text).desired_rows(6).desired_width(f32::INFINITY));
                    ui.label("Các clip được chuẩn hoá về khung và fps của clip đầu.");
                }
                Action::Enhance => {
                    combo(
                        ui,
                        "enhance_level",
                        &mut self.request.enhance_level,
                        &[
                            (EnhanceLevel::Super, "Giữ độ phân giải"),
                            (EnhanceLevel::Ultra, "Nâng lên 1080p"),
                            (EnhanceLevel::FourK, "Nâng lên 4K"),
                        ],
                        self.filters.entry("enhance_level").or_default(),
                    );
                    ui.checkbox(&mut self.request.audio_boost, "Chuẩn hoá âm lượng");
                    ui.label("Làm nét và điều chỉnh màu; mức 1080p/4K phóng to khung hình.");
                }
                Action::Compress => {
                    ui.horizontal(|ui| {
                        ui.label("CRF");
                        ui.add(egui::DragValue::new(&mut self.request.crf).range(15..=40));
                    });
                    ui.label("Càng cao càng nhỏ file, kém nét hơn (15–40).");
                }
                Action::ChangeSpeed => {
                    ui.horizontal(|ui| {
                        ui.label("Tốc độ (x)");
                        ui.add(
                            egui::DragValue::new(&mut self.request.speed.speed_factor)
                                .range(0.25..=4.0)
                                .speed(0.05),
                        );
                        ui.label("Âm lượng (x)");
                        ui.add(
                            egui::DragValue::new(&mut self.request.speed.volume_factor)
                                .range(0.0..=4.0)
                                .speed(0.05),
                        );
                    });
                    ui.checkbox(&mut self.request.speed.reverse, "Phát ngược");
                    if self.request.speed.reverse {
                        ui.label("Nạp cả video vào bộ nhớ; chỉ nên dùng với clip ngắn.");
                    }
                }
                Action::Watermark => {
                    ui.label("Chữ watermark");
                    ui.add(
                        egui::TextEdit::multiline(&mut self.request.watermark.text)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    );
                    combo(
                        ui,
                        "logo_position",
                        &mut self.request.watermark.position,
                        &[
                            (LogoPosition::TopLeft, "Trên trái"),
                            (LogoPosition::TopRight, "Trên phải"),
                            (LogoPosition::BottomLeft, "Dưới trái"),
                            (LogoPosition::BottomRight, "Dưới phải"),
                            (LogoPosition::Center, "Chính giữa"),
                        ],
                        self.filters.entry("logo_position").or_default(),
                    );
                    ui.horizontal(|ui| {
                        ui.label("Cỡ chữ");
                        ui.add(
                            egui::DragValue::new(&mut self.request.watermark.font_size)
                                .range(8..=200),
                        );
                        ui.label("Độ mờ");
                        ui.add(
                            egui::DragValue::new(&mut self.request.watermark.opacity)
                                .range(0.0..=1.0)
                                .speed(0.01),
                        );
                    });
                    ui.label("Có ảnh logo thì ưu tiên ảnh; bỏ trống ảnh để dùng chữ.");
                }
                Action::MaskRegion => {
                    combo(
                        ui,
                        "mask_region",
                        &mut self.request.mask.region,
                        &[
                            (MaskRegion::Bottom, "Phía dưới"),
                            (MaskRegion::BottomThick, "Dải dưới rộng"),
                            (MaskRegion::Top, "Phía trên"),
                            (MaskRegion::Center, "Chính giữa"),
                            (MaskRegion::Custom, "Tuỳ chọn (%)"),
                        ],
                        self.filters.entry("mask_region").or_default(),
                    );
                    combo(
                        ui,
                        "mask_style",
                        &mut self.request.mask.style,
                        &[
                            (MaskStyle::Blur, "Làm mờ"),
                            (MaskStyle::Gradient, "Nền tối 90%"),
                            (MaskStyle::BlackBox, "Hộp đen"),
                            (MaskStyle::ColorBox, "Hộp màu"),
                        ],
                        self.filters.entry("mask_style").or_default(),
                    );
                    if self.request.mask.region == MaskRegion::Custom {
                        ui.horizontal(|ui| {
                            ui.label("X (%)");
                            ui.add(
                                egui::DragValue::new(&mut self.request.mask.custom.x)
                                    .range(0.0..=100.0),
                            );
                            ui.label("Y (%)");
                            ui.add(
                                egui::DragValue::new(&mut self.request.mask.custom.y)
                                    .range(0.0..=100.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("Rộng (%)");
                            ui.add(
                                egui::DragValue::new(&mut self.request.mask.custom.w)
                                    .range(0.0..=100.0),
                            );
                            ui.label("Cao (%)");
                            ui.add(
                                egui::DragValue::new(&mut self.request.mask.custom.h)
                                    .range(0.0..=100.0),
                            );
                        });
                    }
                    if self.request.mask.style == MaskStyle::ColorBox {
                        ui.horizontal(|ui| {
                            ui.label("Màu");
                            ui.text_edit_singleline(&mut self.request.mask.color);
                        });
                    }
                }
                Action::MergeAudio => {
                    ui.checkbox(
                        &mut self.request.merge_audio.replace_audio,
                        "Thay hẳn tiếng gốc",
                    );
                    ui.horizontal(|ui| {
                        ui.label("Âm lượng giọng");
                        ui.add(
                            egui::DragValue::new(&mut self.request.merge_audio.audio_volume)
                                .range(0.0..=4.0)
                                .speed(0.05),
                        );
                        ui.label("Âm lượng tiếng gốc");
                        ui.add(
                            egui::DragValue::new(&mut self.request.merge_audio.video_volume)
                                .range(0.0..=4.0)
                                .speed(0.05),
                        );
                    });
                    ui.checkbox(
                        &mut self.request.merge_audio.smart_ducking,
                        "Hạ tiếng gốc khi có lời (ducking)",
                    );
                }
                Action::BackgroundMusic => {
                    ui.horizontal(|ui| {
                        ui.label("Âm lượng video");
                        ui.add(
                            egui::DragValue::new(&mut self.request.background_music.video_volume)
                                .range(0.0..=4.0)
                                .speed(0.05),
                        );
                        ui.label("Âm lượng nhạc");
                        ui.add(
                            egui::DragValue::new(&mut self.request.background_music.music_volume)
                                .range(0.0..=4.0)
                                .speed(0.05),
                        );
                    });
                    ui.checkbox(
                        &mut self.request.background_music.loop_music,
                        "Lặp nhạc cho đủ độ dài video",
                    );
                    ui.horizontal(|ui| {
                        ui.label("Fade in (giây)");
                        ui.add(
                            egui::DragValue::new(&mut self.request.background_music.fade_in)
                                .range(0.0..=30.0)
                                .speed(0.1),
                        );
                        ui.label("Fade out (giây)");
                        ui.add(
                            egui::DragValue::new(&mut self.request.background_music.fade_out)
                                .range(0.0..=30.0)
                                .speed(0.1),
                        );
                    });
                    ui.checkbox(
                        &mut self.request.background_music.smart_ducking,
                        "Hạ nhạc khi video có tiếng (ducking)",
                    );
                }
                Action::Convert => {
                    let formats: Vec<_> = ConvertFormat::ALL
                        .into_iter()
                        .map(|format| (format, format.extension()))
                        .collect();
                    combo(
                        ui,
                        "media_format",
                        &mut self.request.target_format,
                        &formats,
                        self.filters.entry("media_format").or_default(),
                    );
                    if self.request.target_format == ConvertFormat::Mp4 {
                        let mut quality = match self.request.quality.as_str() {
                            "Ultra" => 2,
                            "High" => 1,
                            _ => 0,
                        };
                        combo(
                            ui,
                            "media_quality",
                            &mut quality,
                            &[(0, "Tiêu chuẩn"), (1, "Cao"), (2, "Rất cao")],
                            self.filters.entry("media_quality").or_default(),
                        );
                        self.request.quality = ["Standard", "High", "Ultra"][quality].into();
                    }
                }
                Action::ExtractAudio => {
                    if !matches!(
                        self.request.target_format,
                        ConvertFormat::Mp3 | ConvertFormat::Wav | ConvertFormat::Flac
                    ) {
                        self.request.target_format = ConvertFormat::Mp3;
                    }
                    combo(
                        ui,
                        "audio_format",
                        &mut self.request.target_format,
                        &[
                            (ConvertFormat::Mp3, "MP3"),
                            (ConvertFormat::Wav, "WAV"),
                            (ConvertFormat::Flac, "FLAC"),
                        ],
                        self.filters.entry("audio_format").or_default(),
                    );
                    ui.horizontal(|ui| {
                        ui.label("Bitrate MP3");
                        ui.text_edit_singleline(&mut self.request.bitrate);
                    });
                }
                Action::Trim => {
                    ui.horizontal(|ui| {
                        ui.label("Bắt đầu");
                        ui.text_edit_singleline(&mut self.request.start_time);
                        ui.label("Kết thúc");
                        ui.text_edit_singleline(&mut self.request.end_time);
                    });
                    ui.label("Nhập giây, mm:ss hoặc hh:mm:ss.");
                    ui.checkbox(
                        &mut self.request.reencode,
                        "Mã hoá lại để cắt chính xác từng khung hình",
                    );
                }
                Action::Transcribe => {
                    ui.small("Dùng nhà cung cấp ASR đã lưu ở S16. ASR cloud gửi âm thanh đến nhà cung cấp đó.");
                    let mut language=self.request.asr.language.as_str();
                    if combo(ui,"asr_language",&mut language,&[("","Tự nhận diện"),("vi","Tiếng Việt"),("en","Tiếng Anh"),("zh","Tiếng Trung"),("ja","Tiếng Nhật"),("ko","Tiếng Hàn")],self.filters.entry("asr_language").or_default()) {self.request.asr.language=language.into();}
                    ui.horizontal(|ui| {ui.label("Model ASR (để trống để dùng cài đặt)");ui.text_edit_singleline(&mut self.request.asr.model);});
                    ui.collapsing("Tuỳ chọn Whisper local", |ui| {
                        ui.checkbox(&mut self.request.asr.word_timestamps,"Lưu mốc từng từ");
                        ui.checkbox(&mut self.request.asr.vad_filter,"Bỏ khoảng không có tiếng nói (VAD)");
                        ui.label("Gợi ý từ vựng / tên riêng");
                        ui.text_edit_multiline(&mut self.request.asr.prompt);
                    });
                    ui.small("Xuất SRT và JSON. S02 nạp các câu nhận diện vào trình biên tập.");
                }
                Action::Info => {}
                Action::DownloadCatalog => {}
            }
            if matches!(self.request.action, Action::Compress | Action::Concat | Action::BurnSubtitles)
                || self.request.action == Action::Convert && self.request.target_format == ConvertFormat::Mp4
            {
                auto_reup_ui::export_picker(ui, &mut self.request.export);
            }
            ui.add_space(12.0);
            if ui.button(RichText::new("Chạy công cụ").strong()).clicked() {
                self.capture_media_paths();
                self.result.clear();
                self.progress = 0.0;
                self.request_cache
                    .insert(self.request.action.key().into(), self.request.clone());
                self.backend.remember_media(&self.runtime, self.request.clone(), self.events.clone());
                match self
                    .backend
                    .submit(&self.runtime, self.request.clone(), self.selected, self.events.clone())
                {
                    Ok(id) => {
                        if self.selected=="S02" && self.request.action==Action::Transcribe {self.register_subtitle_asr(&id);}
                        self.active_job = Some(id);
                        self.status = "Đang xếp tác vụ…".into();
                    }
                    Err(error) => self.report_error(error.to_string()),
                }
            }
        });
        ui.separator();
        ui.label(&self.status);
        if let Some(id) = &self.active_job {
            ui.add(egui::ProgressBar::new(self.progress as f32).show_percentage());
            if ui.button("Huỷ").clicked() {
                self.backend.cancel(id);
            }
        }
        if !self.result.is_empty() {
            ui.add(
                egui::TextEdit::multiline(&mut self.result)
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(16)
                    .desired_width(f32::INFINITY),
            );
        }
    }

    fn jobs(&mut self, ui: &mut egui::Ui, owner: Option<&str>) {
        let jobs: Vec<_> = self
            .snapshot
            .jobs
            .iter()
            .filter(|job| {
                owner.is_none_or(|owner| {
                    job.owner.as_deref() == Some(owner)
                        || (owner == "screen:S11"
                            && job
                                .owner
                                .as_deref()
                                .is_some_and(|owner| owner.starts_with("watch:")))
                })
            })
            .collect();
        if jobs.is_empty() {
            ui.label("Chưa có tác vụ.");
            return;
        }
        for job in jobs {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(&job.title);
                    ui.label(job_status(&job.status));
                    if matches!(job.status.as_str(), "Queued" | "Running")
                        && self.backend.can_cancel(&job.id)
                        && ui.button("Huỷ").clicked()
                    {
                        self.backend.cancel(&job.id);
                    }
                    if ["rust.media", "rust.tts", "rust.dubbing", "rust.youtube","rust.review","rust.review.operation","rust.reup","rust.reup.operation","rust.timeline","rust.watch","watch.check","rust.avatar","rust.live","rust.campaign"]
                        .contains(&job.job_type.as_str())
                        && matches!(
                            job.status.as_str(),
                            "Failed" | "Cancelled" | "WaitingManualRetry"
                        )
                        && !self.backend.can_cancel(&job.id)
                        && ui.button("Thử lại").clicked()
                    {
                        if job.status == "WaitingManualRetry" {
                            self.confirm_retry = Some(job.id.clone());
                        } else if let Err(error) =
                            self.backend
                                .retry_job(&self.runtime, &job.id, self.events.clone())
                        {
                            self.events.send(Event::Error(error.to_string()));
                        }
                    }
                    if matches!(job.job_type.as_str(),"rust.youtube"|"rust.review"|"rust.reup")
                        && matches!(
                            job.status.as_str(),
                            "Failed" | "Cancelled" | "WaitingManualRetry"
                        )
                        && !self.backend.can_cancel(&job.id)
                        && ui.button("Chạy lại từ đầu").clicked()
                    {
                        self.confirm_restart = Some(job.id.clone());
                    }
                    if matches!(job.job_type.as_str(),"rust.youtube"|"rust.review"|"rust.reup"|"pipeline") && ui.button(if self.job_steps_id.as_deref()==Some(job.id.as_str()){"Ẩn bước"}else{"Các bước"}).clicked() {
                        self.job_steps_id=if self.job_steps_id.as_deref()==Some(job.id.as_str()){None}else{Some(job.id.clone())};
                        self.job_steps.clear();self.job_steps_updated=None;self.job_steps_loading=false;
                    }
                });
                ui.add(egui::ProgressBar::new(job.progress as f32).show_percentage());
                if let Some(message) = &job.message {
                    ui.label(message);
                }
                if let Some(error) = &job.error {
                    if job.status == JobStatus::Queued.as_str() {
                        ui.label(error);
                    } else {
                        ui.colored_label(Color32::from_rgb(235, 100, 100), error);
                    }
                }
                if self.job_steps_id.as_deref()==Some(job.id.as_str()) {
                    if !self.job_steps_loading && self.job_steps_updated.is_none_or(|updated|updated.elapsed()>=Duration::from_secs(1)) {
                        self.job_steps_loading=true;
                        self.job_steps_revision=self.job_steps_revision.wrapping_add(1);
                        self.backend.load_job_steps(&self.runtime,&job.id,self.job_steps_revision,self.events.clone());
                    }
                    for step in &self.job_steps {
                        ui.horizontal(|ui|{
                            ui.label(format!("{}. {}",step.idx+1,pipeline_step_label(&step.kind)));
                            ui.label(if step.status=="Succeeded"&&step.attempts==0{"Bỏ qua"}else{job_status(&step.status)});
                            if step.attempts>0{ui.weak(format!("Lần {}",step.attempts));}
                            if step.cloud_billed {ui.small("Cloud").on_hover_text("Bước có thể dùng dịch vụ tính phí; gián đoạn cần thử lại thủ công.");}
                        });
                        if step.status!="Succeeded" && let Some(error)=&step.error {ui.colored_label(Color32::from_rgb(235,100,100),error);}
                    }
                    if self.job_steps.is_empty(){ui.weak(if self.job_steps_loading{"Đang tải các bước…"}else{"Chưa có bước nào được chạy."});}
                    ui.ctx().request_repaint_after(Duration::from_secs(1));
                }
                if let Some(result) = job
                    .result_json
                    .as_deref()
                    .and_then(|json| serde_json::from_str::<Value>(json).ok())
                {
                    if job.job_type == "rust.dubbing"
                        && let Some(warnings) = result.get("warnings").and_then(Value::as_array)
                        && !warnings.is_empty()
                    {
                        egui::CollapsingHeader::new(format!("Cảnh báo ({})", warnings.len()))
                            .id_salt(&job.id)
                            .show(ui, |ui| {
                                for warning in warnings.iter().filter_map(Value::as_str) {
                                    ui.colored_label(ui.visuals().warn_fg_color, warning);
                                }
                            });
                    }
                    if let Some(path) = result.get("path").and_then(Value::as_str)
                        && ui.button("Mở thư mục kết quả").clicked()
                        && let Err(error) = platform::reveal_file(Path::new(path))
                    {
                        self.events.send(Event::Error(error.to_string()));
                    }
                }
            });
            ui.add_space(4.0);
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui, context: &egui::Context) {
        ui.heading("Giao diện");
        let mut theme = match self.snapshot.theme.as_str() {
            "Light" => 1,
            "Dark" => 2,
            _ => 0,
        };
        if combo(
            ui,
            "theme",
            &mut theme,
            &[(0, "Theo hệ thống"), (1, "Sáng"), (2, "Tối")],
            self.filters.entry("theme").or_default(),
        ) {
            let theme = ["System", "Light", "Dark"][theme];
            set_theme(context, theme);
            self.snapshot.theme = theme.into();
            self.backend.save_field(
                &self.runtime,
                "ui",
                "Theme".into(),
                Value::String(theme.into()),
                self.events.clone(),
            );
        }
        ui.add_space(20.0);
        self.ai_settings_panel(ui);
        self.avatar_setup_panel(ui);
        ui.add_space(20.0);
        ui.heading("Đường dẫn & công cụ");
        self.workspace_panel(ui);
        path_row(ui, "Thư mục dữ liệu", &self.backend.paths.data_root);
        path_row(ui, "Model AI", &self.backend.paths.models);
        path_row(ui, "Python worker", &self.backend.paths.worker_root);
        for (kind, value) in &mut self.tool_paths {
            ui.label(kind.name());
            self.settings_dirty |= ui
                .add(
                    egui::TextEdit::singleline(value)
                        .hint_text("Để trống = tự tìm trong Tools và PATH")
                        .desired_width(f32::INFINITY),
                )
                .changed();
        }
        if ui.button("Lưu đường dẫn công cụ").clicked() {
            for (kind, value) in &self.tool_paths {
                self.backend.save_field(
                    &self.runtime,
                    "tools",
                    kind.setting().into(),
                    Value::String(value.trim().into()),
                    self.events.clone(),
                );
            }
            self.settings_dirty = false;
        }
        ui.add_space(20.0);
        ui.heading("Kiểm tra công cụ");
        for (name, result) in &self.snapshot.tools {
            ui.label(name);
            match result {
                Ok(path) => {
                    ui.label(path.display().to_string());
                }
                Err(error) => {
                    ui.colored_label(Color32::from_rgb(235, 170, 75), error);
                }
            }
        }
        ui.add_space(20.0);
        ui.label(format!(
            "SQLite schema: {}",
            supermooo_data::Database::latest_version()
        ));
        ui.add_space(20.0);
        self.storage_panel(ui);
        ui.add_space(20.0);
        self.media_host_panel(ui);
        ui.add_space(20.0);
        self.oauth_client_panel(ui);
        ui.collapsing("Nền tảng", |ui| self.platform_secrets_panel(ui));
        ui.collapsing("Ngân sách thống kê đăng bài", |ui| {
            self.analytics_settings_panel(ui)
        });
    }
}

impl eframe::App for NativeApp {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive(context);
        if context.input(|input| input.key_pressed(egui::Key::F1)) {
            self.show_help = true;
        }
        if context.input(|input| input.viewport().close_requested()) && self.dubbing_cover_busy() {
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.toast = Some(("Đang lưu ảnh bìa…".into(), Instant::now()));
        } else if context.input(|input| input.viewport().close_requested()) && self.subtitle_busy()
        {
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.toast = Some((
                "Đang đọc/lưu phụ đề; chờ hoàn tất trước khi thoát.".into(),
                Instant::now(),
            ));
        } else if context.input(|input| input.viewport().close_requested())
            && (self.backend.active_count() > 0 || self.subtitle_dirty() || self.timeline_dirty())
        {
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.exiting {
                self.confirm_exit = true;
            }
        }
        if context.input(|i| i.viewport().close_requested())
            && !self.exiting
            && self.backend.active_count() == 0
            && !self.subtitle_dirty()
            && !self.timeline_dirty()
            && !self.subtitle_busy()
            && !self.dubbing_cover_busy()
            && !(self.reup_preview_closed()
                && self.timeline_preview_closed()
                && self.karaoke.preview.is_closed()
                && self.music.preview.is_closed()
                && self.download_preview.is_closed())
        {
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.exiting = true;
        }
        let player_closed = if self.exiting {
            self.karaoke.preview.shutdown();
            self.music.preview.shutdown();
            self.download_preview.shutdown();
            self.reup_close_preview()
                & self.timeline_close_preview()
                & self.karaoke.preview.is_closed()
                & self.music.preview.is_closed()
                & self.download_preview.is_closed()
        } else {
            true
        };
        if self.exiting && !player_closed {
            context.request_repaint_after(Duration::from_millis(30));
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        if self.exiting
            && self.backend.active_count() == 0
            && player_closed
            && !self.subtitle_busy()
            && !self.dubbing_cover_busy()
        {
            context.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if matches!(self.selected, "S13" | "S02") && self.active_job.is_none() {
            for file in context.input(|input| input.raw.dropped_files.clone()) {
                if let Some(path) = file.path {
                    if self.selected == "S02"
                        && path.extension().is_some_and(|extension| {
                            extension.eq_ignore_ascii_case("srt")
                                || extension.eq_ignore_ascii_case("json")
                        })
                    {
                        self.open_subtitle_path(path);
                    } else {
                        self.input = path.to_string_lossy().into_owned();
                    }
                    break;
                }
            }
        }
        self.navigation(context);
        if !self.exiting {
            self.reup_preview_visible(self.selected == "S06");
            self.timeline_visible(self.selected == "S17");
            self.download_preview_visible();
            self.music_charts_visibility(
                self.selected == "S26",
                self.selected == "S26" && self.viral_tab == keyword_ui::ViralTab::Charts,
            );
            self.keyword_visibility(self.selected == "S26");
            if let Err(error) = self.karaoke.preview.visible(self.selected == "S27") {
                self.report_error(error.to_string());
            }
            if let Err(error) = self.music.preview.visible(self.selected == "S25") {
                self.report_error(error.to_string());
            }
        }
        if self.selected == "S06" {
            let paths = context.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|f| f.path.clone())
                    .collect::<Vec<_>>()
            });
            if !paths.is_empty() {
                self.reup_add_sources(paths);
            }
        }
        egui::TopBottomPanel::top("screen_header")
            .frame(ui_style::chrome(context, egui::Margin::symmetric(28, 10)))
            .show(context, |ui| {
                let screen = SCREENS
                    .iter()
                    .find(|screen| screen.id == self.selected)
                    .unwrap_or(&SCREENS[0]);
                egui::containers::Sides::new()
                    .height(52.0)
                    .shrink_left()
                    .show(
                        ui,
                        |ui| {
                            let accent = ui.visuals().hyperlink_color;
                            let (tile, _) = ui
                                .allocate_exact_size(egui::vec2(44.0, 44.0), egui::Sense::hover());
                            ui.painter()
                                .rect_filled(tile, 10, ui.visuals().selection.bg_fill);
                            ui_style::icon(
                                ui.painter(),
                                tile.center(),
                                screen_icon(screen),
                                accent,
                            );
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                if !matches!(screen.id, "S00" | "S15" | "S16") {
                                    ui.label(
                                        ui_style::title(category_label(screen.category), 13.0)
                                            .weak(),
                                    );
                                }
                                ui.add(
                                    egui::Label::new(ui_style::title(screen.title, 28.0))
                                        .truncate(),
                                );
                            });
                        },
                        |ui| {
                            if ui
                                .add(
                                    egui::Button::new("Hướng dẫn · F1")
                                        .min_size(egui::vec2(100.0, 33.0)),
                                )
                                .clicked()
                            {
                                self.show_help = true;
                            }
                            if ui
                                .add(egui::Button::new("Làm mới").min_size(egui::vec2(75.0, 33.0)))
                                .clicked()
                            {
                                self.refresh();
                            }
                        },
                    );
            });
        egui::TopBottomPanel::bottom("status_bar")
            .frame(ui_style::chrome(context, egui::Margin::symmetric(18, 4)))
            .show(context, |ui| {
                ui.horizontal(|ui| {
                    let active = self.backend.active_count();
                    ui_style::indicator(
                        ui,
                        if active > 0 {
                            ui.visuals().hyperlink_color
                        } else {
                            ui_style::success(ui)
                        },
                    );
                    let status = if active == 0 {
                        "Sẵn sàng".into()
                    } else {
                        format!("{active} tác vụ đang chạy")
                    };
                    if ui
                        .add(egui::Button::new(RichText::new(status).small()).frame(false))
                        .on_hover_text("Mở màn Tác vụ")
                        .clicked()
                    {
                        self.selected = "S15";
                    }
                    if let Some((message, at)) = &self.toast
                        && at.elapsed() < Duration::from_secs(6)
                    {
                        ui.separator();
                        ui.add(egui::Label::new(message).truncate())
                            .on_hover_text(message);
                        context.request_repaint_after(Duration::from_secs(1));
                    }
                });
            });
        if self.selected == "S06" && !self.exiting {
            self.reup_preview_panel(context);
        }
        if self.selected == "S27" && !self.exiting {
            self.karaoke_preview_panel(context);
        }
        if self.selected == "S25" && !self.exiting {
            self.music_preview_panel(context);
        }
        if self.selected == "S09" && !self.exiting {
            self.download_preview_panel(context);
        }
        if self.selected == "S17" && !self.exiting {
            let files = context.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|d| d.path.clone())
                    .collect::<Vec<_>>()
            });
            self.timeline_add_files(files);
            self.timeline_preview_panel(context);
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&context.style())
                    .inner_margin(egui::Margin::symmetric(28, 12)),
            )
            .show(context, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("screen_scroll", self.selected))
                    .show(ui, |ui| {
                        ui.add_space(10.0);
                        match self.selected {
                            "S00" => self.overview(ui),
                            "S13" => {
                                self.media(ui, None);
                                ui.add_space(16.0);
                                self.jobs(ui, Some("screen:S13"));
                            }
                            "S02" => self.subtitle_panel(ui),
                            "S01" => self.dubbing_panel(ui),
                            "S05" => self.tts_studio_panel(ui),
                            "S09" => {
                                self.download_panel(ui);
                                ui.add_space(16.0);
                                self.jobs(ui, Some("screen:S09"));
                            }
                            "S14" => self.publishing_panel(ui),
                            "S17" => self.timeline_panel(ui),
                            "S06" => self.reup_studio_panel(ui),
                            "S07" => self.auto_workflow_panel(ui),
                            "S08" => self.auto_reup_panel(ui),
                            "S28" => self.audiobook_panel(ui),
                            "S27" => self.karaoke_panel(ui),
                            "S12" => self.library_panel(ui),
                            "S11" => self.watch_panel(ui),
                            "S19" => self.avatar_panel(ui),
                            "S20" => self.live_panel(ui),
                            "S24" => self.livegame_panel(ui),
                            "S25" => self.music_panel(ui),
                            "S18" => self.whiteboard_panel(ui),
                            "S22" => self.campaign_panel(ui),
                            "S04" => self.review_panel(ui),
                            "S03" => self.creator_panel(ui),
                            "S15" => self.jobs(ui, None),
                            "S16" => self.settings(ui, context),
                            "S26" => self.viral_panel(ui),
                            "S23" => self.connections_panel(ui),
                            "S21" => self.outputs_panel(ui),
                            _ => {
                                ui.label("Màn hình không hợp lệ.");
                            }
                        }
                        ui.add_space(12.0);
                    });
            });
        if self.show_help {
            egui::Window::new(format!("Hướng dẫn {}", self.selected))
                .open(&mut self.show_help)
                .default_width(720.0)
                .show(context, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.label(screens::help(self.selected));
                    });
                });
        }
        if let Some(error) = self.errors.front() {
            let mut closed = false;
            egui::Modal::new(egui::Id::new("error")).show(context, |ui| {
                ui.set_max_width(640.0);
                ui.heading("Có lỗi xảy ra");
                ui.label(error);
                if ui.button("Đóng").clicked() {
                    closed = true;
                }
            });
            if closed {
                self.errors.pop_front();
            }
        }
        if self.confirm_exit {
            egui::Modal::new(egui::Id::new("confirm_exit")).show(context, |ui| {
                ui.heading("Đóng ứng dụng?");
                if self.subtitle_dirty() {
                    ui.label("Phụ đề có chỉnh sửa chưa xuất hoặc chưa áp dụng vào dự án.");
                }
                if self.timeline_dirty() {
                    ui.label("Dự án Timeline có chỉnh sửa chưa lưu.");
                }
                if self.backend.active_count() > 0 {
                    ui.label("Ứng dụng sẽ dừng các tác vụ đang chạy khi thoát.");
                }
                if ui.button("Bỏ chỉnh sửa và thoát").clicked() {
                    self.backend.cancel_active_operations();
                    self.exiting = true;
                    self.confirm_exit = false;
                }
                if ui.button("Tiếp tục làm việc").clicked() {
                    self.confirm_exit = false;
                }
            });
        }
        if self.media_host_clear_prompt {
            egui::Modal::new(egui::Id::new("media_host_clear")).show(context, |ui| {
                ui.heading("Xoá cấu hình media host?");
                ui.label("Instagram sẽ không đăng được cho tới khi cấu hình lại. Khoá truy cập đã lưu bằng DPAPI cũng sẽ bị xoá.");
                if ui.button("Xác nhận xoá").clicked() {
                    self.media_host_clear_prompt = false;
                    self.media_host_form.pending = true;
                    self.backend
                        .clear_media_host(&self.runtime, self.events.clone());
                }
                if ui.button("Để sau").clicked() {
                    self.media_host_clear_prompt = false;
                }
            });
        }
        self.disconnect_dialog(context);
        self.channel_edit_dialog(context);
        self.timeline_confirm(context);
        if let Some(id) = self.confirm_retry.clone() {
            egui::Modal::new(egui::Id::new("confirm_retry")).show(context,|ui|{
                ui.heading("Thử lại tác vụ bị gián đoạn?");
                ui.label("Tác vụ này cần xác nhận trước khi chạy lại. Nếu đã gọi dịch vụ cloud, chạy lại có thể phát sinh phí thêm.");
                if ui.button("Xác nhận thử lại").clicked() {
                    self.confirm_retry=None;
                    if let Err(error)=self.backend.retry_job(&self.runtime,&id,self.events.clone()) {self.report_error(error.to_string());}
                }
                if ui.button("Để sau").clicked() {self.confirm_retry=None;}
            });
        }
        self.subtitle_dialogs(context);
        if let Some(id) = self.confirm_restart.clone() {
            egui::Modal::new(egui::Id::new("confirm_restart")).show(context,|ui|{
                ui.heading("Chạy lại toàn bộ tác vụ?");
                ui.label("Thực hiện lại mọi bước, gồm cả tạo giọng. Dịch vụ cloud có thể tính phí thêm. Thành phẩm cũ được giữ và dùng tên mới.");
                if ui.button("Xác nhận chạy từ đầu").clicked() {
                    self.confirm_restart=None;
                    if let Err(error)=self.backend.restart_job(&self.runtime,&id,self.events.clone()) {self.report_error(error.to_string());}
                }
                if ui.button("Để sau").clicked() {self.confirm_restart=None;}
            });
        }
        if self.backend.active_count() > 0 || self.exiting {
            context.request_repaint_after(Duration::from_millis(200));
        }
    }
}

impl NativeApp {
    fn karaoke_burn_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Video");
            ui.text_edit_singleline(&mut self.karaoke_video);
            if ui.button("Chọn video…").clicked() {
                match platform::pick_movie_files() {
                    Ok(mut paths) => {
                        if let Some(path) = paths.pop() {
                            self.karaoke_video = path.to_string_lossy().into_owned();
                        }
                    }
                    Err(error) => self.report_error(error.to_string()),
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("Lời SRT/ASS");
            ui.text_edit_singleline(&mut self.karaoke_subtitles);
            if ui.button("Chọn phụ đề…").clicked() {
                match platform::pick_subtitle_file(false, false) {
                    Ok(Some(path)) => self.karaoke_subtitles = path.to_string_lossy().into_owned(),
                    Ok(None) => {}
                    Err(error) => self.report_error(error.to_string()),
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("Thư mục xuất (tuỳ chọn)");
            ui.text_edit_singleline(&mut self.karaoke_output);
        });
        let video = Path::new(self.karaoke_video.trim());
        let subtitles = Path::new(self.karaoke_subtitles.trim());
        if ui
            .add_enabled(
                video.is_file() && subtitles.is_file(),
                egui::Button::new("Dựng video karaoke"),
            )
            .clicked()
        {
            let output_folder = (!self.karaoke_output.trim().is_empty())
                .then(|| PathBuf::from(self.karaoke_output.trim()));
            let request = MediaRequest {
                action: Action::BurnSubtitles,
                input_path: video.to_owned(),
                subtitle_path: subtitles.to_owned(),
                output_folder,
                ..Default::default()
            };
            match self
                .backend
                .submit(&self.runtime, request, "S27", self.events.clone())
            {
                Ok(_) => self.toast = Some(("Đã xếp video karaoke.".into(), Instant::now())),
                Err(error) => self.report_error(error.to_string()),
            }
        }
    }

    fn auto_workflow_panel(&mut self, ui: &mut egui::Ui) {
        if self.workflow_saved_preferences.is_none() {
            self.load_workflow_preferences();
            self.workflow_saved_preferences = Some(self.workflow_preferences_value());
        }
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("Chế độ xử lý");
            ui.horizontal_wrapped(|ui| {
                for &(value, label) in supermooo_workflows::auto::VIDEO_MODES
                    .iter()
                    .chain(supermooo_workflows::auto::EXTRA_MODES.iter())
                    .chain([("highlights", "Điểm nổi bật")].iter())
                {
                    let selected = self.workflow_request.mode == value;
                    if ui
                        .add(
                            egui::Button::selectable(selected, label)
                                .min_size(egui::vec2(0.0, 36.0)),
                        )
                        .clicked()
                    {
                        self.workflow_request.mode = value.into();
                    }
                }
            });
        });
        ui.add_space(4.0);
        let extra = supermooo_workflows::auto::EXTRA_MODES
            .iter()
            .any(|(mode, _)| *mode == self.workflow_request.mode);
        let text_mode = matches!(self.workflow_request.mode.as_str(), "voice" | "script");
        let dropped = ui.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect()
        });
        self.append_workflow_sources(Ok(dropped));
        ui_style::card(ui).show(ui, |ui| {
            ui.heading("Nguồn đầu vào");
            ui.add(
                egui::TextEdit::multiline(&mut self.workflow_source)
                    .desired_rows(3)
                    .hint_text(match self.workflow_request.mode.as_str() {
                        "voice" | "script" => {
                            "Kéo thả hoặc nhập mỗi dòng một file TXT/DOCX hay thư mục"
                        }
                        "audio" => "Kéo thả hoặc nhập mỗi dòng một file âm thanh, thư mục hay URL",
                        _ => "Kéo thả hoặc nhập mỗi dòng một file media, thư mục hay URL",
                    })
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal_wrapped(|ui| {
                if ui.button("Thêm file…").clicked() {
                    let selected = match self.workflow_request.mode.as_str() {
                        "voice" | "script" => platform::pick_creator_scripts(),
                        "audio" => platform::pick_playlist_audio(),
                        "subtitles" => {
                            platform::pick_media_file().map(|path| path.into_iter().collect())
                        }
                        _ => platform::pick_movie_files(),
                    };
                    self.append_workflow_sources(selected);
                }
                if ui.button("Thêm thư mục…").clicked() {
                    let selected = platform::pick_folder("Chọn thư mục nguồn")
                        .map(|path| path.into_iter().collect());
                    self.append_workflow_sources(selected);
                }
            });
        });
        ui.add_space(4.0);
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("Tuỳ chọn xử lý");
            if extra {
                self.workflow_extra_options(ui);
            } else {
                auto_reup_ui::processing_options(ui, &mut self.workflow_request);
            }
            if matches!(
                self.workflow_request.mode.as_str(),
                "review" | "summary" | "highlights"
            ) {
                ui.checkbox(&mut self.workflow_lessons, "Dùng bài học từ kênh đã duyệt");
            }
            ui.separator();
            ui.label("Thư mục xuất");
            ui.add(
                egui::TextEdit::singleline(&mut self.workflow_output)
                    .hint_text("Để trống để dùng thư mục thành phẩm mặc định")
                    .desired_width(f32::INFINITY),
            );
        });
        if !extra || self.workflow_request.mode == "script" {
            ui.checkbox(&mut self.workflow_deliver, "Đăng bài sau khi xong");
            if self.workflow_deliver {
                self.workflow_delivery_panel(ui);
            }
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.workflow_source.trim().is_empty()
                        || (text_mode && !self.workflow_request.text.trim().is_empty()),
                    ui_style::primary("Xếp pipeline"),
                )
                .clicked()
                && let Err(error) = self.queue_auto_video()
            {
                self.report_error(error.to_string());
            }
            if ui.button("Mở lịch đăng").clicked() {
                self.selected = "S14";
            }
        });
        self.workflow_delivery_summary(ui);
        self.jobs(ui, Some("screen:S07"));
        let preferences = self.workflow_preferences_value();
        if self.workflow_saved_preferences.as_ref() != Some(&preferences) {
            if let Err(error) = self.backend.save_screen_preferences(
                &self.runtime,
                "ui.s07",
                preferences.clone(),
                self.events.clone(),
            ) {
                self.report_error(error.to_string());
            }
            self.workflow_saved_preferences = Some(preferences);
        }
    }

    fn workflow_delivery_summary(&mut self, ui: &mut egui::Ui) {
        let jobs: Vec<_> = self
            .snapshot
            .jobs
            .iter()
            .filter(|job| job.owner.as_deref() == Some("screen:S07"))
            .collect();
        if jobs.is_empty() {
            return;
        }

        let posts = &mut self.workflow_posts;
        let previous = posts.job.clone();
        if !jobs.iter().any(|job| job.id == posts.job) {
            posts.job.clone_from(&jobs[0].id);
        }
        ui.add_space(8.0);
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("Bài đăng của tác vụ");
            ui.horizontal_wrapped(|ui| {
                let choices = jobs
                    .iter()
                    .map(|job| (job.id.as_str(), job.title.as_str()))
                    .collect::<Vec<_>>();
                select(
                    ui,
                    "workflow-post-job",
                    &mut posts.job,
                    &choices,
                    self.filters.entry("workflow-post-job").or_default(),
                );
                if ui
                    .add_enabled(!posts.loading, egui::Button::new("Làm mới bài đăng"))
                    .clicked()
                {
                    posts.requested_at = None;
                }
                if posts.loading || self.publishing_web_job.is_some() {
                    ui.spinner();
                }
            });
            if posts.job != previous {
                posts.rows.clear();
                posts.prompt = None;
                return;
            }
            if posts.rows.is_empty() && posts.requested_at.is_some() && !posts.loading {
                ui.weak("Tác vụ này chưa có bài đăng.");
            }
            for publication in &posts.rows {
                ui.push_id(&publication.id, |ui| {
                    ui.separator();
                    ui.strong(&publication.title);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!(
                            "{} · {}",
                            publication.platform, publication.destination_title
                        ));
                        ui.label(workflow_post_status(&publication.status));
                        if let Some(at) = publication
                            .scheduled_at
                            .and_then(chrono::DateTime::from_timestamp_millis)
                        {
                            ui.weak(
                                at.with_timezone(&chrono::Local)
                                    .format("%d/%m/%Y %H:%M")
                                    .to_string(),
                            );
                        }
                    });
                    if let Some(error) = &publication.last_error {
                        ui.small(error);
                    }
                    ui.add_enabled_ui(self.publishing_web_job.is_none(), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if publication.workflow_approval && ui.button("Duyệt bài").clicked()
                            {
                                posts.prompt =
                                    Some((publication.id.clone(), WorkflowPostAction::Approve));
                            }
                            if publication.workflow_cancellable
                                && ui.button("Huỷ bài đăng").clicked()
                            {
                                posts.prompt =
                                    Some((publication.id.clone(), WorkflowPostAction::Cancel));
                            }
                        });
                    });
                });
            }
        });

        let track = jobs
            .iter()
            .any(|job| job.id == posts.job && matches!(job.status.as_str(), "Queued" | "Running"))
            || posts
                .rows
                .iter()
                .any(|row| !matches!(row.status.as_str(), "Published" | "Failed" | "Cancelled"));
        let interval = Duration::from_secs(5);
        if posts.job != previous
            || (!posts.loading
                && posts
                    .requested_at
                    .is_none_or(|at| track && at.elapsed() >= interval))
        {
            posts.revision = posts.revision.wrapping_add(1);
            posts.loading = true;
            posts.requested_at = Some(Instant::now());
            self.backend.load_workflow_publications(
                &self.runtime,
                posts.revision,
                posts.job.clone(),
                self.events.clone(),
            );
        }
        if track && !posts.loading {
            ui.ctx().request_repaint_after(interval);
        }
        self.workflow_post_confirmation(ui.ctx());
    }

    fn workflow_post_confirmation(&mut self, context: &egui::Context) {
        use crate::backend::CampaignCommand;
        let Some((id, action)) = self.workflow_posts.prompt.as_ref() else {
            return;
        };
        let Some(post) = self
            .workflow_posts
            .rows
            .iter()
            .find(|post| &post.id == id)
            .filter(|post| match action {
                WorkflowPostAction::Approve => post.workflow_approval,
                WorkflowPostAction::Cancel => post.workflow_cancellable,
            })
        else {
            self.workflow_posts.prompt = None;
            return;
        };
        let (label, description) = match action {
            WorkflowPostAction::Approve => (
                "Duyệt bài",
                "Xác nhận bạn có quyền sử dụng nội dung và muốn đưa bài vào lịch đăng.",
            ),
            WorkflowPostAction::Cancel => ("Huỷ bài đăng", "Bài này sẽ được huỷ trong lịch đăng."),
        };
        let response =
            egui::Modal::new(egui::Id::new("workflow_post_confirmation")).show(context, |ui| {
                ui.heading(label);
                ui.label(format!("{} · {}", post.title, post.destination_title));
                if matches!(action, WorkflowPostAction::Approve)
                    && let Some(error) = &post.last_error
                {
                    ui.colored_label(ui.visuals().warn_fg_color, error);
                }
                ui.label(description);
                ui.horizontal(|ui| {
                    let confirm = ui
                        .add_enabled(self.publishing_web_job.is_none(), ui_style::primary(label))
                        .clicked();
                    (confirm, ui.button("Quay lại").clicked())
                })
                .inner
            });
        let (confirm, back) = response.inner;
        if confirm {
            let command = match action {
                WorkflowPostAction::Approve => CampaignCommand::WorkflowApprove {
                    id: id.clone(),
                    acknowledged: true,
                },
                WorkflowPostAction::Cancel => CampaignCommand::WorkflowCancel { id: id.clone() },
            };
            self.workflow_posts.prompt = None;
            match self
                .backend
                .submit_campaign(&self.runtime, command, self.events.clone())
            {
                Ok(job) => self.publishing_web_job = Some(job),
                Err(error) => self.report_error(error.to_string()),
            }
        } else if back || response.should_close() {
            self.workflow_posts.prompt = None;
        }
    }
    fn load_workflow_preferences(&mut self) {
        let Ok(value) = self.backend.settings.get("ui.s07") else {
            return;
        };
        let text = |name: &str| {
            supermooo_data::settings::field(&value, name)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
        };
        let valid_mode = |mode: &str| {
            supermooo_workflows::auto::VIDEO_MODES
                .iter()
                .chain(supermooo_workflows::auto::EXTRA_MODES.iter())
                .any(|(key, _)| *key == mode)
                || mode == "highlights"
        };
        if let Some(mode) = text("Mode").filter(|mode| valid_mode(mode)) {
            self.workflow_request.mode = mode.into();
        }
        if let Some(language) = text("SourceLanguage").filter(|language| {
            *language == "auto"
                || supermooo_core::languages::ALL
                    .iter()
                    .any(|(key, _)| key == language)
        }) {
            self.workflow_request.source_language = language.into();
        }
        if let Some(language) = text("TargetLanguage").filter(|language| {
            supermooo_core::languages::ALL
                .iter()
                .any(|(key, _)| key == language)
        }) {
            self.workflow_request.target_language = language.into();
        }
        if let Some(voice) = text("VoiceId") {
            self.workflow_request.voice_id = voice.into();
        }
        for (name, target) in [
            ("Translate", &mut self.workflow_request.translate),
            ("Captions", &mut self.workflow_request.captions),
        ] {
            if let Some(value) =
                supermooo_data::settings::field(&value, name).and_then(Value::as_bool)
            {
                *target = value;
            }
        }
        if let Some(speed) =
            supermooo_data::settings::field(&value, "Speed").and_then(Value::as_f64)
        {
            self.workflow_request.speed = speed.clamp(0.5, 2.0);
        }
        if let Some(volume) =
            supermooo_data::settings::field(&value, "Volume").and_then(Value::as_f64)
        {
            self.workflow_request.volume = volume.clamp(0.0, 4.0);
        }
        if let Some(resolution) =
            supermooo_data::settings::field(&value, "Resolution").and_then(Value::as_i64)
        {
            self.workflow_request.resolution = resolution.clamp(360, 2160) as i32;
        }
        if let Some(aspect) = text("Aspect") {
            self.workflow_request.aspect = aspect.into();
        }
        if let Some(fit) =
            text("Fit").filter(|fit| matches!(*fit, "contain" | "cover" | "blur" | "crop" | "pad"))
        {
            self.workflow_request.fit = fit.into();
        }
        if let Some(export) = supermooo_data::settings::field(&value, "Export")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok())
        {
            self.workflow_request.export = Some(export);
        }
        if let Some(folder) = text("OutputFolder") {
            self.workflow_output = folder.into();
            self.workflow_request.output_folder = Some(PathBuf::from(self.workflow_output.trim()));
        }
    }

    fn workflow_preferences_value(&self) -> Value {
        serde_json::json!({
            "Mode": self.workflow_request.mode,
            "SourceLanguage": self.workflow_request.source_language,
            "TargetLanguage": self.workflow_request.target_language,
            "VoiceId": self.workflow_request.voice_id,
            "Translate": self.workflow_request.translate,
            "Captions": self.workflow_request.captions,
            "Speed": self.workflow_request.speed,
            "Volume": self.workflow_request.volume,
            "Aspect": self.workflow_request.aspect,
            "Resolution": self.workflow_request.resolution,
            "Fit": self.workflow_request.fit,
            "Export": self.workflow_request.export,
            "OutputFolder": self.workflow_output.trim(),
        })
    }

    fn append_workflow_sources(&mut self, selected: supermooo_core::AppResult<Vec<PathBuf>>) {
        match selected {
            Ok(paths) => {
                for path in paths {
                    if !self.workflow_source.is_empty() && !self.workflow_source.ends_with('\n') {
                        self.workflow_source.push('\n');
                    }
                    self.workflow_source.push_str(&path.to_string_lossy());
                }
            }
            Err(error) => self.report_error(error.to_string()),
        }
    }

    fn workflow_extra_options(&mut self, ui: &mut egui::Ui) {
        let request = &mut self.workflow_request;
        match request.mode.as_str() {
            "voice" | "script" => {
                ui.label(if request.mode == "script" {
                    "Kịch bản"
                } else {
                    "Văn bản cần đọc"
                });
                ui.add(
                    egui::TextEdit::multiline(&mut request.text)
                        .desired_rows(5)
                        .desired_width(f32::INFINITY),
                );
                ui.horizontal_wrapped(|ui| {
                    ui.label("Mã giọng đọc");
                    ui.text_edit_singleline(&mut request.voice_id);
                    ui.label("Ngôn ngữ đích");
                    select(
                        ui,
                        "workflow-voice-language",
                        &mut request.target_language,
                        supermooo_core::languages::ALL,
                        self.filters.entry("workflow-voice-language").or_default(),
                    );
                    ui.add(
                        egui::DragValue::new(&mut request.speed)
                            .range(0.5..=2.0)
                            .speed(0.05)
                            .prefix("Tốc độ ")
                            .suffix("×"),
                    );
                });
                if request.mode == "script" {
                    let mut pick_error = None;
                    ui.horizontal_wrapped(|ui| {
                        for (path, label, hint) in [
                            (
                                &mut request.slide,
                                "Chọn ảnh nền…",
                                "Để trống để dùng ảnh nền mặc định",
                            ),
                            (
                                &mut request.background_video,
                                "Chọn video nền…",
                                "Ưu tiên video nền nếu có",
                            ),
                        ] {
                            let mut value = path
                                .as_ref()
                                .map(|p| p.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            if ui
                                .add(egui::TextEdit::singleline(&mut value).hint_text(hint))
                                .changed()
                            {
                                *path =
                                    (!value.trim().is_empty()).then(|| PathBuf::from(value.trim()));
                            }
                            if ui.button(label).clicked() {
                                let picked = if label == "Chọn ảnh nền…" {
                                    platform::pick_image_files()
                                        .map(|paths| paths.into_iter().next())
                                } else {
                                    platform::pick_media_file()
                                };
                                match picked {
                                    Ok(Some(file)) => *path = Some(file),
                                    Ok(None) => {}
                                    Err(error) => pick_error = Some(error.to_string()),
                                }
                            }
                            ui.end_row();
                        }
                    });
                    ui.checkbox(&mut request.captions, "Gắn phụ đề vào video");
                    auto_reup_ui::export_picker(ui, &mut request.export);
                    if request.export.is_none() {
                        ui.add(
                            egui::DragValue::new(&mut request.resolution)
                                .range(360..=2160)
                                .suffix(" px"),
                        );
                    }
                    if let Some(error) = pick_error {
                        self.report_error(error);
                    }
                }
            }
            "subtitles" => {
                let mut source_languages = vec![("auto", "Tự nhận diện")];
                source_languages.extend_from_slice(supermooo_core::languages::ALL);
                ui.horizontal_wrapped(|ui| {
                    ui.label("Ngôn ngữ nguồn");
                    select(
                        ui,
                        "workflow-subtitle-source",
                        &mut request.source_language,
                        &source_languages,
                        self.filters.entry("workflow-subtitle-source").or_default(),
                    );
                    ui.checkbox(&mut request.translate, "Dịch phụ đề");
                    if request.translate {
                        select(
                            ui,
                            "workflow-subtitle-target",
                            &mut request.target_language,
                            supermooo_core::languages::ALL,
                            self.filters.entry("workflow-subtitle-target").or_default(),
                        );
                    }
                });
                let mut subtitle = request
                    .srt_path
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut error = None;
                ui.horizontal_wrapped(|ui| {
                    ui.label("Phụ đề có sẵn");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut subtitle)
                                .hint_text("Để trống để nhận diện lời thoại"),
                        )
                        .changed()
                    {
                        request.srt_path =
                            (!subtitle.trim().is_empty()).then(|| PathBuf::from(subtitle.trim()));
                    }
                    if ui.button("Chọn phụ đề…").clicked() {
                        match platform::pick_subtitle_file(false, false) {
                            Ok(Some(path)) => request.srt_path = Some(path),
                            Ok(None) => {}
                            Err(cause) => error = Some(cause.to_string()),
                        }
                    }
                });
                ui.checkbox(&mut request.captions, "Gắn phụ đề vào video");
                if let Some(error) = error {
                    self.report_error(error);
                }
            }
            "audio" => {
                select(
                    ui,
                    "workflow-audio-operation",
                    &mut request.operation,
                    &[
                        ("trim_silence", "Cắt khoảng lặng"),
                        ("denoise", "Khử nhiễu"),
                        ("vad", "Xuất mốc lời nói"),
                    ],
                    self.filters.entry("workflow-audio-operation").or_default(),
                );
            }
            _ => {}
        }
    }

    fn workflow_delivery_panel(&mut self, ui: &mut egui::Ui) {
        self.ensure_publishing_loaded();
        let options = &mut self.workflow_delivery;
        let mut reload = false;
        ui_style::card(ui).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("Kênh đích và lịch đăng");
            ui.horizontal_wrapped(|ui| {
                select(
                    ui,
                    "workflow-delivery-mode",
                    &mut options.mode,
                    &[
                        ("review", "Chờ tôi duyệt"),
                        ("automatic", "Tự đăng theo lịch"),
                    ],
                    self.filters.entry("workflow-delivery-mode").or_default(),
                );
                select(
                    ui,
                    "workflow-delivery-privacy",
                    &mut options.privacy,
                    &[
                        ("private", "Riêng tư"),
                        ("unlisted", "Không công khai"),
                        ("public", "Công khai"),
                    ],
                    self.filters.entry("workflow-delivery-privacy").or_default(),
                );
            });
            ui.label("Tiêu đề bài đăng");
            ui.add(
                egui::TextEdit::singleline(&mut options.title)
                    .hint_text("Để trống để dùng tên video")
                    .desired_width(f32::INFINITY)
                    .char_limit(100),
            );
            ui.label("Mô tả");
            ui.add(
                egui::TextEdit::multiline(&mut options.caption)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY)
                    .char_limit(5000),
            );
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::DragValue::new(&mut options.delay_minutes)
                        .range(0..=10080)
                        .prefix("Trễ ")
                        .suffix(" phút"),
                );
                ui.add(
                    egui::DragValue::new(&mut options.spacing_minutes)
                        .range(1..=10080)
                        .prefix("Cách ")
                        .suffix(" phút"),
                );
                ui.add(
                    egui::DragValue::new(&mut options.daily_limit)
                        .range(1..=1000)
                        .suffix(" bài/ngày"),
                );
            });
            ui.horizontal_wrapped(|ui| {
                let filter = self.filters.entry("workflow-delivery-channel").or_default();
                ui.add(egui::TextEdit::singleline(filter).hint_text("Tìm kênh đích"));
                reload = ui
                    .add_enabled(!self.publishing_loading, egui::Button::new("Tải lại kênh"))
                    .clicked();
                if self.publishing_loading {
                    ui.spinner();
                }
            });
            let query = navigation_key(self.filters["workflow-delivery-channel"].trim());
            let mut found = false;
            for channel in self
                .publish_destinations
                .iter()
                .filter(|channel| !channel.web && channel.enabled)
            {
                let mut selected = options.destination_ids.contains(&channel.id);
                let label = format!("{} · {}", channel.title, channel.platform);
                if !selected && !navigation_key(&label).contains(&query) {
                    continue;
                }
                found = true;
                if ui.checkbox(&mut selected, label).changed() {
                    if selected {
                        options.destination_ids.push(channel.id.clone());
                    } else {
                        options.destination_ids.retain(|id| id != &channel.id);
                    }
                }
            }
            for id in options.destination_ids.clone() {
                if !self
                    .publish_destinations
                    .iter()
                    .any(|channel| channel.id == id && !channel.web && channel.enabled)
                {
                    ui.horizontal(|ui| {
                        ui.label(format!("Kênh không còn khả dụng · {id}"));
                        if ui.small_button("Bỏ chọn").clicked() {
                            options.destination_ids.retain(|selected| selected != &id);
                        }
                    });
                }
            }
            if !found && !self.publishing_loading {
                ui.weak("Không tìm thấy kênh API khả dụng. Kiểm tra kết nối ở Tài khoản & kênh.");
            }
        });
        if reload {
            self.publishing_loaded = false;
            self.ensure_publishing_loaded();
        }
    }

    fn queue_auto_video(&mut self) -> supermooo_core::AppResult<()> {
        use supermooo_workflows::auto::{EXTRA_MODES, expand_sources};
        let mut request = self.workflow_request.clone();
        let extra = EXTRA_MODES.iter().any(|(mode, _)| *mode == request.mode);
        if !extra {
            request.validate_video()?;
        }
        request.delivery = ((!extra || request.mode == "script") && self.workflow_deliver)
            .then(|| serde_json::to_value(&self.workflow_delivery))
            .transpose()?;
        let mut sources = if matches!(request.mode.as_str(), "voice" | "script")
            && !request.text.trim().is_empty()
            && self.workflow_source.trim().is_empty()
        {
            vec![String::new()]
        } else {
            expand_sources(&self.workflow_source, &request.mode)?
        };
        if sources.is_empty() {
            if matches!(request.mode.as_str(), "voice" | "script")
                && self.workflow_source.trim().is_empty()
                && !request.text.trim().is_empty()
            {
                sources.push(String::new());
            } else {
                return Err("Thêm nguồn có định dạng phù hợp.".into());
            }
        }
        if request
            .srt_path
            .as_ref()
            .is_some_and(|p| !p.as_os_str().is_empty())
            && sources.len() > 1
            && matches!(
                request.mode.as_str(),
                "localize" | "subtitles" | "review" | "summary" | "highlights"
            )
        {
            return Err("Phụ đề SRT có sẵn chỉ dùng cho một nguồn.".into());
        }
        let folder = (!self.workflow_output.trim().is_empty())
            .then(|| PathBuf::from(self.workflow_output.trim()));
        if self.workflow_lessons
            && matches!(request.mode.as_str(), "review" | "summary" | "highlights")
        {
            let prompt =
                supermooo_data::channel_lessons::ChannelLessons::new(self.backend.database.clone())
                    .prompt(None)?;
            request.lessons = (!prompt.instruction.is_empty()).then_some(prompt.instruction);
        }
        let mut queued = 0;
        for source in sources {
            let result = match request.mode.as_str() {
                "localize" | "subtitles" | "voice" | "script" | "audio" => {
                    let name = if supermooo_workflows::review_pipeline::is_url(&source) {
                        format!("nguon_{}", &supermooo_core::platform::new_id()?[..8])
                    } else if source.is_empty() {
                        "van_ban".to_owned()
                    } else {
                        Path::new(&source)
                            .file_stem()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    };
                    let command = crate::backend::auto_localize_backend::Command {
                        source,
                        name,
                        output_folder: folder.clone(),
                        request: request.clone(),
                    };
                    if extra {
                        self.backend
                            .submit_auto_extra(&self.runtime, command, self.events.clone())
                    } else {
                        self.backend.submit_auto_localize(
                            &self.runtime,
                            command,
                            self.events.clone(),
                        )
                    }
                }
                "reup" => self.backend.submit_reup(
                    &self.runtime,
                    request.reup(source, String::new(), folder.clone(), String::new())?,
                    "S07",
                    self.events.clone(),
                ),
                _ => self.backend.submit_review(
                    &self.runtime,
                    request.review(source, String::new(), folder.clone()),
                    "S07",
                    self.events.clone(),
                ),
            };
            match result {
                Ok(_) => queued += 1,
                Err(error) => self.report_error(error.to_string()),
            }
        }
        if queued > 0 {
            self.toast = Some((format!("Đã xếp {queued} pipeline."), Instant::now()));
        }
        Ok(())
    }

    fn ensure_publishing_loaded(&mut self) {
        if !self.publishing_loaded {
            self.publishing_loaded = true;
            self.publishing_revision = self.publishing_revision.wrapping_add(1);
            self.publishing_loading = true;
            self.backend.load_publishing(
                &self.runtime,
                self.publishing_revision,
                self.events.clone(),
            );
        }
    }

    fn publishing_panel(&mut self, ui: &mut egui::Ui) {
        self.ensure_publishing_loaded();
        ui.heading("Đăng bài & lịch đăng");
        ui.collapsing(
            format!("Cần xử lý ({})", self.snapshot.open_actions),
            |ui| {
                if self.publishing_actions.is_empty() && !self.publishing_loading {
                    ui.label("Không có mục nào cần xử lý.");
                }
                for item in &self.publishing_actions {
                    ui.push_id(&item.id, |ui| {
                        let label = match item.kind.as_str() {
                            "AccountHealth" => Some("Sức khỏe kênh"),
                            "CampaignPaused" => Some("Chiến dịch đã tự dừng"),
                            _ => None,
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(&item.title);
                            if let Some(label) = label {
                                ui.label(label);
                            }
                            if let Some(at) =
                                chrono::DateTime::from_timestamp_millis(item.created_at)
                            {
                                ui.label(
                                    at.with_timezone(&chrono::Local)
                                        .format("%d/%m/%Y %H:%M")
                                        .to_string(),
                                );
                            }
                        });
                        ui.label(&item.detail);
                        if ui
                            .add_enabled(
                                !self.publishing_actions_resolving.contains(&item.id),
                                egui::Button::new("Đánh dấu đã xử lý"),
                            )
                            .clicked()
                        {
                            self.publishing_actions_resolving.insert(item.id.clone());
                            self.backend.resolve_publishing_action(
                                &self.runtime,
                                item.id.clone(),
                                self.events.clone(),
                            );
                        }
                        ui.separator();
                    });
                }
            },
        );
        ui.collapsing("Hiệu quả đăng bài", |ui| {
            self.publishing_analytics_panel(ui);
            ui.collapsing("YouTube theo quốc gia", |ui| {
                self.country_report_panel(ui)
            });
        });
        ui.label("Với kênh dùng phiên web, chọn bài để hẹn giờ hoặc mở trang đăng thủ công.");
        if ui.button("Làm mới kênh và bài đăng").clicked() {
            self.publishing_revision = self.publishing_revision.wrapping_add(1);
            self.publishing_loading = true;
            self.backend.load_publishing(
                &self.runtime,
                self.publishing_revision,
                self.events.clone(),
            );
        }
        if self.publishing_loading {
            ui.spinner();
        }
        ui.separator();
        ui.strong("Soạn bài nháp");
        ui.horizontal(|ui| {
            ui.label("Video");
            ui.text_edit_singleline(&mut self.publish_video);
            if ui.button("Chọn thành phẩm…").clicked() {
                match platform::pick_media_file() {
                    Ok(Some(path)) => {
                        self.publish_video = path.to_string_lossy().into_owned();
                        self.publish_images.clear();
                    }
                    Ok(None) => {}
                    Err(error) => self.report_error(error.to_string()),
                }
            }
        });
        if ui.button("Ảnh / carousel").clicked() {
            match platform::pick_image_files() {
                Ok(paths) if !paths.is_empty() => {
                    self.publish_images = paths
                        .iter()
                        .map(|path| path.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.publish_video.clear();
                    self.publish_privacy = "Public".into();
                }
                Ok(_) => {}
                Err(error) => self.report_error(error.to_string()),
            }
        }
        ui.add(
            egui::TextEdit::multiline(&mut self.publish_images)
                .hint_text("Mỗi dòng một ảnh · Facebook JPG/PNG, Instagram JPEG · tối đa 10 ảnh")
                .desired_rows(3),
        );
        ui.label("Kênh đích");
        let destinations = self
            .publish_destinations
            .iter()
            .map(|row| (row.id.as_str(), format!("{} · {}", row.title, row.platform)))
            .collect::<Vec<_>>();
        let choices = destinations
            .iter()
            .map(|(id, label)| (*id, label.as_str()))
            .collect::<Vec<_>>();
        let changed_destination = select(
            ui,
            "publish_destination",
            &mut self.publish_destination,
            &choices,
            self.filters.entry("publish_destination").or_default(),
        );
        if changed_destination {
            self.publish_tiktok_creator = None;
            self.publish_tiktok_privacy.clear();
            self.publish_tiktok_consent = false;
            self.publish_tiktok_comment = false;
            self.publish_tiktok_duet = false;
            self.publish_tiktok_stitch = false;
        }
        ui.label("Tiêu đề");
        ui.text_edit_singleline(&mut self.publish_title);
        ui.label("Mô tả");
        ui.add(egui::TextEdit::multiline(&mut self.publish_description).desired_rows(4));
        select(
            ui,
            "publish_privacy",
            &mut self.publish_privacy,
            &[
                ("Private", "Riêng tư"),
                ("Unlisted", "Không công khai"),
                ("Public", "Công khai"),
            ],
            self.filters.entry("publish_privacy").or_default(),
        );
        let tiktok_selected = self
            .publish_destinations
            .iter()
            .any(|row| row.id == self.publish_destination && row.platform == "TikTok" && !row.web);
        let mut direct_ready = true;
        if tiktok_selected {
            ui.collapsing("Tuỳ chọn TikTok", |ui| {
                if select(
                    ui,
                    "publish_tiktok_mode",
                    &mut self.publish_tiktok_mode,
                    &[
                        ("Inbox", "Gửi vào hộp thư"),
                        ("DirectPost", "Đăng trực tiếp"),
                    ],
                    self.filters.entry("publish_tiktok_mode").or_default(),
                ) {
                    self.publish_tiktok_consent = false;
                    self.publish_tiktok_privacy.clear();
                }
                if self.publish_tiktok_mode == "DirectPost" {
                    if ui
                        .add_enabled(
                            self.publish_tiktok_loading.is_none(),
                            egui::Button::new("Lấy thông tin tài khoản TikTok"),
                        )
                        .clicked()
                    {
                        self.publish_tiktok_privacy.clear();
                        self.publish_tiktok_consent = false;
                        self.publish_tiktok_creator = None;
                        let destination = self.publish_destination.clone();
                        self.publish_tiktok_loading = Some(destination.clone());
                        self.backend.load_tiktok_creator(
                            &self.runtime,
                            destination,
                            self.events.clone(),
                        );
                    }
                    if self.publish_tiktok_loading.is_some() {
                        ui.spinner();
                    }
                    let Some((_, creator)) = self
                        .publish_tiktok_creator
                        .as_ref()
                        .filter(|(id, _)| id == &self.publish_destination)
                    else {
                        direct_ready = false;
                        return;
                    };
                    ui.label(format!(
                        "{} · @{}",
                        creator.creator_nickname, creator.creator_username
                    ));
                    if let Some(seconds) = creator.max_video_post_duration_sec {
                        ui.small(format!("Thời lượng tối đa {seconds} giây"));
                    }
                    let privacy: Vec<_> = [
                        ("SELF_ONLY", "Chỉ mình tôi"),
                        ("PUBLIC_TO_EVERYONE", "Mọi người"),
                        ("MUTUAL_FOLLOW_FRIENDS", "Bạn bè cùng theo dõi"),
                        ("FOLLOWER_OF_CREATOR", "Người theo dõi"),
                    ]
                    .into_iter()
                    .filter(|(value, _)| {
                        creator
                            .privacy_level_options
                            .iter()
                            .any(|allowed| allowed == value)
                    })
                    .collect();
                    select(
                        ui,
                        "publish_tiktok_privacy",
                        &mut self.publish_tiktok_privacy,
                        &privacy,
                        self.filters.entry("publish_tiktok_privacy").or_default(),
                    );
                    ui.add_enabled_ui(!creator.comment_disabled, |ui| {
                        ui.checkbox(&mut self.publish_tiktok_comment, "Cho phép bình luận");
                    });
                    ui.add_enabled_ui(!creator.duet_disabled, |ui| {
                        ui.checkbox(&mut self.publish_tiktok_duet, "Cho phép Duet");
                    });
                    ui.add_enabled_ui(!creator.stitch_disabled, |ui| {
                        ui.checkbox(&mut self.publish_tiktok_stitch, "Cho phép Stitch");
                    });
                    ui.checkbox(
                        &mut self.publish_tiktok_consent,
                        "Tôi đồng ý Music Usage Confirmation và Branded Content Policy nếu áp dụng",
                    );
                    ui.checkbox(
                        &mut self.publish_tiktok_commercial,
                        "Công bố nội dung thương mại",
                    );
                    if self.publish_tiktok_commercial {
                        ui.checkbox(&mut self.publish_tiktok_your_brand, "Nhãn Your Brand");
                        ui.checkbox(&mut self.publish_tiktok_branded, "Nhãn Branded Content");
                    }
                }
            });
            direct_ready &= self.publish_tiktok_mode != "DirectPost"
                || (self
                    .publish_tiktok_creator
                    .as_ref()
                    .is_some_and(|(id, creator)| {
                        id == &self.publish_destination
                            && creator
                                .privacy_level_options
                                .contains(&self.publish_tiktok_privacy)
                    })
                    && self.publish_tiktok_consent);
        }
        let image_paths = self
            .publish_images
            .lines()
            .map(|line| line.trim().trim_matches('"'))
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect::<Vec<_>>();
        let image_refs = image_paths.iter().map(PathBuf::as_path).collect::<Vec<_>>();
        if ui
            .add_enabled(
                (Path::new(&self.publish_video).is_file() || !image_refs.is_empty())
                    && !self.publish_destination.is_empty()
                    && !self.publish_title.trim().is_empty()
                    && direct_ready,
                egui::Button::new("Tạo nháp publication"),
            )
            .clicked()
        {
            let platform_settings = (tiktok_selected && self.publish_tiktok_mode == "DirectPost")
                .then(|| {
                    serde_json::json!({
                        "TikTok": {
                            "Mode": self.publish_tiktok_mode,
                            "PrivacyLevel": self.publish_tiktok_privacy,
                            "UserConsented": self.publish_tiktok_consent,
                            "DiscloseContent": self.publish_tiktok_commercial,
                            "YourBrand": self.publish_tiktok_your_brand,
                            "BrandedContent": self.publish_tiktok_branded,
                            "AllowComment": self.publish_tiktok_comment,
                            "AllowDuet": self.publish_tiktok_duet,
                            "AllowStitch": self.publish_tiktok_stitch,
                        }
                    })
                });
            match self.backend.create_publication_draft(
                supermooo_publishing::drafts::DraftRequest {
                    video: Path::new(self.publish_video.trim()),
                    images: (!image_refs.is_empty()).then_some(image_refs.as_slice()),
                    destination: &self.publish_destination,
                    title: self.publish_title.trim(),
                    description: self.publish_description.trim(),
                    privacy: &self.publish_privacy,
                    scheduled_at: None,
                    platform_settings: platform_settings.as_ref(),
                },
            ) {
                Ok(id) => {
                    self.publish_tiktok_consent = false;
                    self.publish_images.clear();
                    self.toast = Some((format!("Đã tạo nháp {id}."), Instant::now()));
                    self.publishing_loaded = false
                }
                Err(error) => self.report_error(error.to_string()),
            }
        }
        ui.separator();
        ui.strong("Bài đăng");
        let mut web_command = None;
        let mut api_upload = None;
        let mut web_error = None;
        for publication in &self.publications {
            ui.push_id(&publication.id, |ui| {
                ui.group(|ui| {
                    ui.label(format!(
                        "{} · {}",
                        publication.title, publication.destination_title
                    ));
                    ui.small(format!(
                        "{} · {}",
                        publication.status, publication.video_path
                    ));
                    if let Some(error) = &publication.last_error {
                        ui.colored_label(Color32::RED, error);
                    }
                    if let Some(url) = &publication.remote_url {
                        ui.label(url);
                    }
                    if (publication.reup_approval || publication.workflow_approval)
                        && ui
                            .add_enabled(
                                self.publishing_web_job.is_none(),
                                egui::Button::new(if publication.reup_approval {
                                    "Duyệt bài Auto Reup"
                                } else {
                                    "Duyệt bài workflow"
                                }),
                            )
                            .clicked()
                    {
                        self.publish_confirmation = Some((publication.id.clone(), None));
                    }
                    if publication.web
                        && publication.status == "Draft"
                        && !publication.reup_approval
                        && !publication.workflow_approval
                    {
                        ui.add_enabled_ui(self.publishing_web_job.is_none(), |ui| {
                            let value = self
                                .publishing_web_values
                                .entry(publication.id.clone())
                                .or_default();
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("Đăng thủ công ngay").clicked() {
                                    web_command = Some(crate::backend::CampaignCommand::WebQueue {
                                        id: publication.id.clone(),
                                        at: None,
                                    });
                                }
                                ui.add(
                                    egui::TextEdit::singleline(value)
                                        .hint_text("YYYY-MM-DD HH:mm (giờ Việt Nam)"),
                                );
                                if ui.button("Hẹn giờ").clicked() {
                                    if let Some(at) = publish_time(value) {
                                        web_command =
                                            Some(crate::backend::CampaignCommand::WebQueue {
                                                id: publication.id.clone(),
                                                at: Some(at),
                                            });
                                    } else {
                                        web_error = Some(
                                            "Nhập giờ hẹn theo định dạng YYYY-MM-DD HH:mm.".into(),
                                        );
                                    }
                                }
                            });
                        });
                    }
                    if publication.api_upload_available || publication.api_schedule_available {
                        ui.add_enabled_ui(self.publishing_web_job.is_none(), |ui| {
                            if publication.api_upload_available
                                && ui
                                    .button(format!("Đăng qua {} API", publication.platform))
                                    .clicked()
                            {
                                self.publish_confirmation = Some((publication.id.clone(), None));
                            }
                            if publication.api_schedule_available {
                                ui.horizontal_wrapped(|ui| {
                                    let text = self
                                        .publishing_web_values
                                        .entry(publication.id.clone())
                                        .or_default();
                                    ui.add(
                                        egui::TextEdit::singleline(text)
                                            .hint_text("YYYY-MM-DD HH:mm (giờ Việt Nam)"),
                                    );
                                    if ui.button("Hẹn giờ qua API").clicked() {
                                        if let Some(at) = publish_time(text) {
                                            self.publish_native_schedule = publication
                                                .use_native_schedule
                                                && publication.native_schedule_available;
                                            self.publish_confirmation =
                                                Some((publication.id.clone(), Some(at)));
                                        } else {
                                            web_error = Some(
                                                "Nhập giờ hẹn theo định dạng YYYY-MM-DD HH:mm."
                                                    .into(),
                                            );
                                        }
                                    }
                                    if matches!(
                                        publication.status.as_str(),
                                        "Scheduled" | "RetryScheduled"
                                    ) && ui.button("Huỷ lịch").clicked()
                                    {
                                        web_command =
                                            Some(crate::backend::CampaignCommand::ApiCancel {
                                                id: publication.id.clone(),
                                            });
                                    }
                                });
                            }
                        });
                    }
                    if publication.pending_manual {
                        ui.horizontal_wrapped(|ui| {
                            let platform = match publication.platform.as_str() {
                                "YouTube" => SocialPlatform::YouTube,
                                "Facebook" => SocialPlatform::Facebook,
                                "Instagram" => SocialPlatform::Instagram,
                                "TikTok" => SocialPlatform::TikTok,
                                _ => SocialPlatform::Other,
                            };
                            if platform != SocialPlatform::Other
                                && ui.button("Mở trang đăng").clicked()
                                && let Err(error) = platform::open_url(platform.manual_upload_url())
                            {
                                web_error = Some(error.to_string());
                            }
                            if ui.button("Mở thư mục video").clicked()
                                && let Err(error) =
                                    platform::reveal_file(Path::new(&publication.video_path))
                            {
                                web_error = Some(error.to_string());
                            }
                            if ui.button("Sao chép tiêu đề").clicked() {
                                ui.ctx().copy_text(publication.title.clone());
                            }
                            if ui.button("Sao chép mô tả").clicked() {
                                let mut description = publication.description.trim().to_owned();
                                let mut seen = std::collections::BTreeSet::new();
                                let tags = publication
                                    .tags
                                    .iter()
                                    .filter_map(|tag| {
                                        let tag = format!(
                                            "#{}",
                                            tag.chars()
                                                .filter(|ch| !ch.is_whitespace() && *ch != '#')
                                                .collect::<String>()
                                        );
                                        (tag.len() > 1
                                            && !description
                                                .to_lowercase()
                                                .contains(&tag.to_lowercase())
                                            && seen.insert(tag.to_lowercase()))
                                        .then_some(tag)
                                    })
                                    .collect::<Vec<_>>()
                                    .join(" ");
                                if !tags.is_empty() {
                                    if !description.is_empty() {
                                        description.push_str("\n\n");
                                    }
                                    description.push_str(&tags);
                                }
                                ui.ctx().copy_text(description);
                            }
                        });
                        ui.add_enabled_ui(self.publishing_web_job.is_none(), |ui| {
                            let value = self
                                .publishing_web_values
                                .entry(publication.id.clone())
                                .or_default();
                            ui.horizontal_wrapped(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(value)
                                        .hint_text("Dán liên kết bài đã đăng"),
                                );
                                if ui
                                    .add_enabled(
                                        !value.trim().is_empty(),
                                        egui::Button::new("Đã đăng xong"),
                                    )
                                    .clicked()
                                {
                                    web_command =
                                        Some(crate::backend::CampaignCommand::WebComplete {
                                            id: publication.id.clone(),
                                            url: value.trim().into(),
                                        });
                                }
                            });
                        });
                    }
                })
            });
        }
        if let Some((id, at)) = self.publish_confirmation.clone() {
            let publication = self
                .publications
                .iter()
                .find(|publication| publication.id == id);
            if let Some(publication) = publication {
                egui::Modal::new(egui::Id::new("publish_api_confirmation")).show(ui.ctx(), |ui| {
                    ui.heading(if publication.reup_approval {
                        "Duyệt bài Auto Reup"
                    } else if publication.workflow_approval {
                        "Duyệt bài workflow"
                    } else if at.is_some() {
                        "Xác nhận hẹn giờ"
                    } else {
                        "Xác nhận đăng bài"
                    });
                    ui.label(format!(
                        "{} · {} · {}",
                        publication.title, publication.platform, publication.destination_title
                    ));
                    if publication.reup_approval || publication.workflow_approval {
                        ui.label("Xác nhận bạn có quyền sử dụng video và muốn duyệt bài này.");
                    }
                    if let Some(at) = at.and_then(chrono::DateTime::from_timestamp_millis) {
                        ui.label(format!(
                            "Giờ Việt Nam {}",
                            at.with_timezone(
                                &chrono::FixedOffset::east_opt(7 * 3600).expect("UTC+7")
                            )
                            .format("%d/%m/%Y %H:%M")
                        ));
                    }
                    if at.is_some() && publication.native_schedule_available {
                        ui.checkbox(
                            &mut self.publish_native_schedule,
                            "Dùng lịch phía nền tảng",
                        );
                        if self.publish_native_schedule {
                            ui.label("App sẽ tải video lên trước giờ đăng để nền tảng tự công khai đúng lịch.");
                        }
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Xác nhận").clicked() {
                            self.publish_confirmation = None;
                            if publication.reup_approval {
                                web_command = Some(crate::backend::CampaignCommand::ReupApprove {
                                    id,
                                    acknowledged: true,
                                });
                            } else if publication.workflow_approval {
                                web_command =
                                    Some(crate::backend::CampaignCommand::WorkflowApprove {
                                        id,
                                        acknowledged: true,
                                    });
                            } else if let Some(at) = at {
                                web_command = Some(crate::backend::CampaignCommand::ApiSchedule {
                                    id,
                                    at,
                                    native: self.publish_native_schedule
                                        && publication.native_schedule_available,
                                });
                            } else {
                                api_upload = Some(id);
                            }
                        }
                        if ui.button("Quay lại").clicked() {
                            self.publish_confirmation = None;
                        }
                    });
                });
            } else {
                self.publish_confirmation = None;
            }
        }
        if let Some(command) = web_command {
            match self
                .backend
                .submit_campaign(&self.runtime, command, self.events.clone())
            {
                Ok(id) => self.publishing_web_job = Some(id),
                Err(error) => web_error = Some(error.to_string()),
            }
        }
        if let Some(publication_id) = api_upload {
            match self.backend.submit_publish_upload(
                &self.runtime,
                &publication_id,
                self.events.clone(),
            ) {
                Ok(id) => self.publishing_web_job = Some(id),
                Err(error) => web_error = Some(error.to_string()),
            }
        }
        if let Some(error) = web_error {
            self.report_error(error);
        }
        if self.publishing_web_job.is_some() {
            ui.spinner();
        }
        if self.publications.is_empty() && !self.publishing_loading {
            ui.label("Chưa có bài đăng.");
        }
        self.jobs(ui, Some("screen:S14"));
    }
    fn outputs_panel(&mut self, ui: &mut egui::Ui) {
        if self.output_library_panel(ui) {
            return;
        }
        if !self.outputs_attempted {
            self.outputs_attempted = true;
            self.outputs_revision = self.outputs_revision.wrapping_add(1);
            self.outputs_loading = true;
            self.backend
                .load_outputs(&self.runtime, self.outputs_revision, self.events.clone());
        }
        ui.heading("Kho thành phẩm");
        ui.label(
            "Các file thành phẩm đã ghi vào media_file, gồm TTS, audio xử lý và video localize.",
        );
        if ui.button("Làm mới kho thành phẩm").clicked() {
            self.outputs_revision = self.outputs_revision.wrapping_add(1);
            self.outputs_loading = true;
            self.backend
                .load_outputs(&self.runtime, self.outputs_revision, self.events.clone());
        }
        if self.outputs_loading {
            ui.spinner();
        }
        let filter = self.filters.entry("outputs_filter").or_default();
        ui.text_edit_singleline(filter);
        let filter = filter.to_lowercase();
        let mut open_error = None;
        egui::ScrollArea::vertical()
            .max_height(620.0)
            .show(ui, |ui| {
                for row in &self.outputs {
                    if !filter.is_empty()
                        && !row.path.to_lowercase().contains(&filter)
                        && !row
                            .operation
                            .as_deref()
                            .unwrap_or_default()
                            .contains(&filter)
                    {
                        continue;
                    }
                    ui.push_id(row.id, |ui| {
                        ui.horizontal(|ui| {
                            if ui.button("Mở thư mục").clicked()
                                && let Err(error) = platform::reveal_file(Path::new(&row.path))
                            {
                                open_error = Some(error.to_string());
                            }
                            ui.label(
                                Path::new(&row.path)
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy(),
                            );
                            ui.small(format!(
                                "{} · {:.1} MB",
                                row.operation.as_deref().unwrap_or("output"),
                                row.size_bytes.unwrap_or(0) as f64 / 1048576.0
                            ));
                        });
                        ui.small(&row.path);
                    });
                }
            });
        if let Some(error) = open_error {
            self.report_error(error);
        }
        if self.outputs.is_empty() && !self.outputs_loading {
            ui.label("Chưa có thành phẩm.");
        }
    }
    fn start_account_action(&mut self, id: String, action: AccountAction) -> Option<String> {
        if self.account_operations.contains_key(&id) {
            return None;
        }
        let label = action.label();
        match self
            .backend
            .account_operation(&self.runtime, id.clone(), action, self.events.clone())
        {
            Ok(operation) => {
                self.account_operations
                    .insert(id, (operation.clone(), label));
                Some(operation)
            }
            Err(error) => {
                self.report_error(error.to_string());
                None
            }
        }
    }

    fn channel_edit_dialog(&mut self, context: &egui::Context) {
        let Some(mut edit) = self.channel_edit.take() else {
            return;
        };
        let mut close = false;
        let mut update = None;
        let busy = edit.operation.is_some();
        egui::Modal::new(egui::Id::new("edit_channel_info")).show(context, |ui| {
            ui.set_width(520.0);
            ui.heading(format!("Sửa thông tin kênh · {}", edit.title));
            if let Some(fields) = &mut edit.fields {
                ui.add_enabled_ui(!busy, |ui| {
                    ui.label("Mô tả kênh");
                    ui.add(
                        egui::TextEdit::multiline(&mut fields.description)
                            .desired_width(f32::INFINITY)
                            .desired_rows(6),
                    );
                    if let Some(keywords) = &mut fields.keywords {
                        ui.label("Từ khoá kênh");
                        ui.add(egui::TextEdit::singleline(keywords).desired_width(f32::INFINITY));
                        ui.small("Mô tả tối đa 1000 ký tự. Từ khoá cách nhau bằng dấu phẩy, tối đa 500 ký tự sau khi ghép.");
                        ui.small("Mỗi lần lưu dùng 51 units quota YouTube.");
                    }
                    if ui.button("Lưu lên nền tảng").clicked() {
                        update = Some(ChannelInfo {
                            description: fields.description.clone(),
                            keywords: fields.keywords.as_ref()
                                .filter(|keywords| Some(*keywords) != fields.original_keywords.as_ref())
                                .map(|keywords| keywords.split(',').map(str::to_owned).collect()),
                        });
                    }
                });
            }
            if let Some(error) = &edit.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if edit.fields.is_some() {
                        "Đang lưu lên nền tảng…"
                    } else {
                        "Đang đọc thông tin kênh…"
                    });
                    if edit.fields.is_none()
                        && ui.button("Huỷ đọc").clicked()
                        && let Some(operation) = &edit.operation
                    {
                        self.backend.cancel(operation);
                    }
                });
            } else {
                close = ui.button("Đóng").clicked();
            }
        });
        if close {
            return;
        }
        if let Some(info) = update {
            edit.error = None;
            edit.operation = self.start_account_action(
                edit.connection_id.clone(),
                AccountAction::UpdateChannel(edit.destination_id.clone(), info),
            );
        }
        self.channel_edit = Some(edit);
    }

    fn disconnect_dialog(&mut self, context: &egui::Context) {
        let Some((id, name)) = self.disconnect_prompt.clone() else {
            return;
        };
        let mut choice = None;
        let mut close = false;
        egui::Modal::new(egui::Id::new("disconnect_account")).show(context,|ui| {
            ui.set_max_width(620.0);
            ui.heading(format!("Ngắt kết nối {name}?"));
            ui.label("Token OAuth trên máy sẽ bị xoá. ID tài khoản/kênh và lịch sử đăng được giữ; bài đang chờ đăng sẽ chờ kết nối lại.");
            ui.label("Thu hồi tại nền tảng còn huỷ quyền app đã được cấp. Muốn dùng lại, bạn cần đăng nhập và cấp quyền lại.");
            ui.horizontal_wrapped(|ui| {
                if ui.button("Chỉ xoá trên máy").clicked() {choice=Some(false);}
                if ui.button("Thu hồi tại nền tảng").clicked() {choice=Some(true);}
                if ui.button("Bỏ qua").clicked() {close=true;}
            });
        });
        if let Some(revoke) = choice {
            self.disconnect_prompt = None;
            self.start_account_action(id, AccountAction::Disconnect { revoke });
        } else if close {
            self.disconnect_prompt = None;
        }
    }

    fn publishing_analytics_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.analytics_queueing,
                    egui::Button::new("Đồng bộ thống kê ngay"),
                )
                .clicked()
            {
                self.analytics_queueing = true;
                self.backend
                    .queue_analytics(&self.runtime, self.events.clone());
            }
        });
        self.analytics_report_panel(ui);
        if let Some(report) = &self.analytics {
            ui.horizontal_wrapped(|ui| {
                for row in &report.budget {
                    ui.label(format!(
                        "{} · {}/{} lượt hôm nay (UTC)",
                        row.platform, row.used, row.budget
                    ));
                }
            });
            if report.top_posts.is_empty() {
                ui.label("Chưa có bài đã đăng trong báo cáo.");
            } else {
                egui::Grid::new("publish_analytics_posts")
                    .striped(true)
                    .show(ui, |ui| {
                        for title in [
                            "Bài đăng",
                            "Kênh",
                            "Lượt xem/phát",
                            "Lượt thích",
                            "Bình luận",
                            "Chia sẻ",
                        ] {
                            ui.strong(title);
                        }
                        ui.end_row();
                        for post in &report.top_posts {
                            ui.label(&post.title);
                            ui.label(format!("{} · {}", post.platform, post.destination_title));
                            for value in [post.views, post.likes, post.comments, post.shares] {
                                ui.label(
                                    value.map_or_else(|| "—".into(), |value| format!("{value:.0}")),
                                );
                            }
                            ui.end_row();
                        }
                    });
            }
            ui.collapsing("Giờ đăng gợi ý (giờ Việt Nam)", |ui| {
                if report.best_times.is_empty() {
                    ui.label("Chưa có kênh.");
                }
                for channel in &report.best_times {
                    ui.strong(format!("{} · {}", channel.platform, channel.title));
                    if channel.hours.is_empty() {
                        ui.label(format!("Cần ít nhất {} bài cùng khung giờ. Có {} bài dùng được.", channel.minimum, channel.usable));
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            for slot in &channel.hours {
                                let day = ["Chủ nhật", "Thứ Hai", "Thứ Ba", "Thứ Tư", "Thứ Năm", "Thứ Sáu", "Thứ Bảy"][slot.weekday as usize];
                                ui.label(format!("{day} {:02}:00 · {:.2} lượt xem/phát trên 1.000 người theo dõi · {} bài", slot.hour, slot.score, slot.samples));
                            }
                        });
                    }
                }
            });
            ui.collapsing("Cảnh báo kênh", |ui| {
                if report.health.is_empty() {
                    ui.label("Chưa có cảnh báo.");
                }
                for warning in &report.health {
                    let when = chrono::DateTime::from_timestamp_millis(warning.created_at)
                        .map(|at| {
                            at.with_timezone(&chrono::Local)
                                .format("%d/%m/%Y %H:%M")
                                .to_string()
                        })
                        .unwrap_or_default();
                    ui.strong(format!(
                        "{} · {when}",
                        warning.destination_title.as_deref().unwrap_or("Kênh")
                    ));
                    ui.label(&warning.detail);
                    if warning.campaigns_paused > 0 {
                        ui.label(format!(
                            "Đã tạm dừng {} chiến dịch.",
                            warning.campaigns_paused
                        ));
                    }
                }
            });
        }
    }

    fn analytics_settings_panel(&mut self, ui: &mut egui::Ui) {
        ui.label("Số lượt đồng bộ mỗi ngày (UTC). Đặt 0 để tắt đồng bộ.");
        if let Some(settings) = &mut self.analytics_settings {
            ui.add_enabled_ui(!self.analytics_settings_pending, |ui| {
                for (platform, budget) in supermooo_publishing::analytics_store::PLATFORMS
                    .into_iter()
                    .zip(&mut settings.budgets)
                {
                    ui.horizontal(|ui| {
                        ui.label(platform);
                        ui.add(egui::DragValue::new(budget).range(0..=i32::MAX));
                    });
                }
                ui.horizontal(|ui| {
                    ui.label("Số ngày giữ số liệu chi tiết");
                    ui.add(egui::DragValue::new(&mut settings.retention_days).range(1..=i32::MAX));
                });
                ui.checkbox(
                    &mut settings.health_auto_pause,
                    "Tự tạm dừng chiến dịch khi kênh có dấu hiệu bất thường",
                );
                if ui.button("Lưu ngân sách thống kê").clicked() {
                    self.analytics_settings_pending = true;
                    self.backend.analytics_settings(
                        &self.runtime,
                        self.events.clone(),
                        Some(settings.clone()),
                    );
                }
            });
        } else if self.analytics_settings_pending {
            ui.spinner();
        } else if ui.button("Đọc ngân sách thống kê").clicked() {
            self.analytics_settings_pending = true;
            self.backend
                .analytics_settings(&self.runtime, self.events.clone(), None);
        }
    }

    fn connections_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Tài khoản & kênh");
        if !self.account_form.loaded || ui.button("Làm mới tài khoản").clicked() {
            self.account_form.loaded = true;
            self.backend
                .load_connections(&self.runtime, self.events.clone());
        }
        use account_routes_ui::Tab;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.account_tab, Tab::Accounts, "Tài khoản");
            ui.selectable_value(&mut self.account_tab, Tab::Routes, "Tuyến mạng & IP");
            ui.selectable_value(
                &mut self.account_tab,
                Tab::Browsers,
                "Trình duyệt tài khoản",
            );
        });
        match self.account_tab {
            Tab::Routes => return self.account_routes_panel(ui),
            Tab::Browsers => return self.account_browser_panel(ui),
            Tab::Accounts => {}
        }
        if let Some(quota) = &self.youtube_quota
            && quota.limit > 0
        {
            ui.label(format!(
                "Quota YouTube (ước tính, dùng chung OAuth project): {}/{} units · reset {}",
                quota.used,
                quota.limit,
                quota
                    .resets_at
                    .with_timezone(&chrono::Local)
                    .format("%d/%m %H:%M")
            ));
        }
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong("Thêm tài khoản");
            combo(
                ui,
                "account_platform",
                &mut self.account_form.platform,
                &[
                    (SocialPlatform::YouTube, "YouTube"),
                    (SocialPlatform::Facebook, "Facebook"),
                    (SocialPlatform::Instagram, "Instagram"),
                    (SocialPlatform::TikTok, "TikTok"),
                    (SocialPlatform::Other, "Khác"),
                ],
                self.filters.entry("account_platform").or_default(),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.account_form.name).hint_text("Tên tài khoản"),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.account_form.home_url)
                    .hint_text("URL kênh / trang (không bắt buộc)"),
            );
            if !self.account_form.platform.supports_web_session() {
                self.account_form.mode = ConnectionMode::OAuth;
            }
            let mut choices = vec![(ConnectionMode::OAuth, "1 — API chính thức (OAuth)")];
            if self.account_form.platform.supports_web_session() {
                choices.push((ConnectionMode::WebSession, "2 — Phiên web"));
            }
            combo(
                ui,
                "account_mode",
                &mut self.account_form.mode,
                &choices,
                self.filters.entry("account_mode").or_default(),
            );
            if ui
                .add_enabled(
                    !self.account_form.saving && !self.account_form.name.trim().is_empty(),
                    egui::Button::new("Thêm tài khoản"),
                )
                .clicked()
            {
                self.account_form.saving = true;
                self.backend.create_connection(
                    &self.runtime,
                    self.events.clone(),
                    self.account_form.platform,
                    self.account_form.name.clone(),
                    self.account_form.home_url.clone(),
                    self.account_form.mode,
                );
            }
        });
        ui.label("Cấu hình OAuth client trong Cài đặt & hệ thống → Đăng bài.");
        if self.connections.is_empty() {
            ui.label("Chưa có tài khoản trong cơ sở dữ liệu.");
        }
        let mut auth_errors = Vec::new();
        let mut open_error = None;
        let mut account_action = None;
        let mut disconnect = None;
        let mut edit_channel = None;
        for connection in &self.connections {
            let busy = self.account_operations.contains_key(&connection.id);
            let login_active = self
                .oauth_sessions
                .get(&connection.id)
                .is_some_and(|session| !session.state.is_final());
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(&connection.display_name);
                    ui.label(&connection.platform);
                });
                ui.push_id(&connection.id, |ui| {
                    let active = self
                        .oauth_sessions
                        .get(&connection.id)
                        .is_some_and(|session| !session.state.is_final());
                    let mut mode = if connection.mode == "web_session" {
                        ConnectionMode::WebSession
                    } else {
                        ConnectionMode::OAuth
                    };
                    let mut choices = vec![(ConnectionMode::OAuth, "1 — API chính thức (OAuth)")];
                    if matches!(
                        connection.platform.as_str(),
                        "YouTube" | "Facebook" | "TikTok"
                    ) {
                        choices.push((ConnectionMode::WebSession, "2 — Phiên web"));
                    }
                    ui.add_enabled_ui(
                        !self.account_form.saving && !active && !self.oauth_starting && !busy,
                        |ui| {
                            if combo(
                                ui,
                                "connection_mode",
                                &mut mode,
                                &choices,
                                self.filters.entry("connection_mode").or_default(),
                            ) {
                                self.account_form.saving = true;
                                self.backend.change_connection_mode(
                                    &self.runtime,
                                    self.events.clone(),
                                    connection.id.clone(),
                                    mode,
                                );
                            }
                        },
                    );
                });
                ui.small(format!(
                    "{} · {}",
                    match connection.api_status.as_str() {
                        "Connected" => "Đã kết nối",
                        "NeedsReauth" => "Cần đăng nhập lại",
                        "Revoked" => "Đã thu hồi quyền",
                        _ => "Chưa kết nối",
                    },
                    connection.home_url
                ));
                if connection.mode == "web_session" {
                    ui.small(if connection.web_session_present {
                        "Phiên web: đã lưu mã hóa"
                    } else {
                        "Phiên web: chưa lưu"
                    });
                    if ui
                        .add_enabled(
                            !busy && !login_active,
                            egui::Button::new("Mở hồ sơ trình duyệt"),
                        )
                        .clicked()
                    {
                        account_action = Some((connection.id.clone(), AccountAction::OpenBrowser));
                    }
                    if ui
                        .add_enabled(
                            !busy && !login_active,
                            egui::Button::new("Lưu phiên từ trình duyệt"),
                        )
                        .on_hover_text("Đọc cookie từ tab đang mở qua DevTools localhost và lưu mã hóa trên máy.")
                        .clicked()
                    {
                        account_action =
                            Some((connection.id.clone(), AccountAction::CaptureWebSession));
                    }
                    if ui
                        .add_enabled(
                            !busy && !login_active,
                            egui::Button::new("Kiểm tra phiên HTTP"),
                        )
                        .clicked()
                    {
                        account_action =
                            Some((connection.id.clone(), AccountAction::CheckWebSession));
                    }
                }
                if !connection.home_url.trim().is_empty()
                    && ui.button("Mở trang tài khoản").clicked()
                    && let Err(error) = platform::open_url(&connection.home_url)
                {
                    open_error = Some(error.to_string());
                }
                if connection.mode == "oauth"
                    && matches!(
                        connection.platform.as_str(),
                        "YouTube" | "Facebook" | "Instagram" | "TikTok"
                    )
                {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !self.oauth_starting && !busy,
                                egui::Button::new("Kết nối OAuth"),
                            )
                            .clicked()
                        {
                            self.oauth_starting = true;
                            self.backend.connect_account(
                                &self.runtime,
                                connection.id.clone(),
                                self.events.clone(),
                            );
                        }
                        if let Some(session) = self.oauth_sessions.get(&connection.id)
                            && !session.state.is_final()
                            && ui.button("Huỷ đăng nhập").clicked()
                            && let Err(error) = self.backend.oauth.sessions.cancel(&session.id)
                        {
                            auth_errors.push(error.to_string());
                        }
                    });
                }
                if let Some(detail) = &connection.status_detail {
                    ui.label(detail);
                }
                if let Some(expires) = connection
                    .token_expires_at
                    .and_then(chrono::DateTime::from_timestamp_millis)
                {
                    ui.small(format!(
                        "Hạn access token: {}",
                        expires
                            .with_timezone(&chrono::Local)
                            .format("%d/%m/%Y %H:%M")
                    ));
                }
                if connection.mode == "oauth" {
                    ui.horizontal_wrapped(|ui| {
                        let available = !busy && !login_active && !self.oauth_starting;
                        if ui
                            .add_enabled(
                                available && connection.api_status == "Connected",
                                egui::Button::new("Đồng bộ kênh"),
                            )
                            .clicked()
                        {
                            account_action =
                                Some((connection.id.clone(), AccountAction::SyncDestinations));
                        }
                        if matches!(connection.platform.as_str(), "YouTube" | "TikTok")
                            && ui
                                .add_enabled(
                                    available && connection.api_status == "Connected",
                                    egui::Button::new("Gia hạn token"),
                                )
                                .clicked()
                        {
                            account_action =
                                Some((connection.id.clone(), AccountAction::RefreshToken));
                        }
                        if ui
                            .add_enabled(
                                !busy && !self.oauth_starting,
                                egui::Button::new("Ngắt kết nối…"),
                            )
                            .clicked()
                        {
                            disconnect = Some((
                                connection.id.clone(),
                                format!("{} · {}", connection.platform, connection.display_name),
                            ));
                        }
                    });
                }
                if let Some((operation, label)) = self.account_operations.get(&connection.id) {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("Đang {label}…"));
                        if ui.button("Huỷ thao tác").clicked() {
                            self.backend.cancel(operation);
                        }
                    });
                }
                if let Some(session) = self.oauth_sessions.get(&connection.id) {
                    ui.label(&session.message);
                }
                for destination in self
                    .destinations
                    .iter()
                    .filter(|destination| destination.connection_id == connection.id)
                {
                    ui.push_id(&destination.id, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(format!(
                                "{} · {}{}",
                                destination.platform,
                                destination.title,
                                if destination.enabled {
                                    ""
                                } else {
                                    " (đã tắt)"
                                }
                            ));
                            if connection.mode != "oauth"
                                || !matches!(destination.platform.as_str(), "YouTube" | "Facebook")
                            {
                                return;
                            }
                            let blocked = if connection.api_status == "Connected" {
                                destination.channel_edit_block
                            } else {
                                Some("Hãy kết nối lại tài khoản trước khi sửa kênh.")
                            };
                            let mut button = ui.add_enabled(
                                blocked.is_none() && !busy && !login_active && !self.oauth_starting,
                                egui::Button::new("Sửa thông tin kênh…"),
                            );
                            if let Some(reason) = blocked {
                                button = button.on_disabled_hover_text(reason);
                            }
                            if button.clicked() {
                                edit_channel = Some(destination.clone());
                            }
                        });
                    });
                }
            });
        }
        if let Some((id, action)) = account_action {
            self.start_account_action(id, action);
        }
        if let Some(destination) = edit_channel
            && let Some(operation) = self.start_account_action(
                destination.connection_id.clone(),
                AccountAction::ReadChannel(destination.id.clone()),
            )
        {
            self.channel_edit = Some(ChannelEdit {
                connection_id: destination.connection_id,
                destination_id: destination.id,
                title: destination.title,
                operation: Some(operation),
                fields: None,
                error: None,
            });
        }
        if disconnect.is_some() {
            self.disconnect_prompt = disconnect;
        }
        if self.oauth_starting {
            ui.label("Đang kiểm tra tuyến mạng và chuẩn bị đăng nhập…");
        }
        for error in auth_errors {
            self.report_error(error);
        }
        if let Some(error) = open_error {
            self.report_error(error);
        }
    }

    fn media_host_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Đăng bài · Media host Instagram");
        if !self.media_host_form.loaded {
            self.media_host_form.loaded = true;
            self.media_host_form.pending = true;
            self.media_host_form.status = "Đang đọc cấu hình…".into();
            self.backend
                .load_media_host(&self.runtime, self.events.clone());
        }
        ui.label(
            "S3, Cloudflare R2 hoặc MinIO dùng để Instagram tải video qua URL HTTPS công khai.",
        );
        ui.label(&self.media_host_form.status);
        ui.add_enabled_ui(
            !self.media_host_form.pending && !self.media_host_form.testing,
            |ui| {
                ui.label("Endpoint HTTPS");
                ui.text_edit_singleline(&mut self.media_host_form.settings.endpoint);
                ui.label("Region");
                ui.text_edit_singleline(&mut self.media_host_form.settings.region);
                ui.label("Bucket");
                ui.text_edit_singleline(&mut self.media_host_form.settings.bucket);
                ui.checkbox(
                    &mut self.media_host_form.settings.path_style,
                    "Dùng path-style URL (MinIO hoặc S3 tương thích)",
                );
                ui.label("Tiền tố file tạm");
                ui.text_edit_singleline(&mut self.media_host_form.settings.prefix);
                ui.horizontal(|ui| {
                    ui.label("Hạn URL (giờ)");
                    ui.add(
                        egui::DragValue::new(&mut self.media_host_form.settings.hours)
                            .range(1..=24),
                    );
                });
                ui.label("Access key ID");
                ui.text_edit_singleline(&mut self.media_host_form.access_key);
                ui.label("Secret access key");
                ui.add(
                    egui::TextEdit::singleline(&mut self.media_host_form.secret_key).password(true),
                );
            },
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.media_host_form.pending && !self.media_host_form.testing,
                    egui::Button::new("Lưu media host"),
                )
                .clicked()
            {
                self.media_host_form.pending = true;
                let settings = self.media_host_form.settings.clone();
                let access = std::mem::take(&mut self.media_host_form.access_key);
                let secret = std::mem::take(&mut self.media_host_form.secret_key);
                self.backend.save_media_host(
                    &self.runtime,
                    self.events.clone(),
                    settings,
                    access,
                    secret,
                );
            }
            if ui
                .add_enabled(
                    !self.media_host_form.pending
                        && !self.media_host_form.testing
                        && !self.media_host_form.settings.endpoint.trim().is_empty(),
                    egui::Button::new("Kiểm tra kết nối"),
                )
                .clicked()
            {
                self.media_host_form.testing = true;
                self.media_host_form.status =
                    "Đang PUT, đọc URL có chữ ký rồi xoá file thử…".into();
                self.backend.test_media_host(
                    &self.runtime,
                    self.events.clone(),
                    self.media_host_form.settings.clone(),
                    (
                        self.media_host_form.access_key.clone(),
                        self.media_host_form.secret_key.clone(),
                    ),
                );
            }
            if ui
                .add_enabled(
                    !self.media_host_form.pending
                        && !self.media_host_form.testing
                        && (self.media_host_form.settings.has_credentials
                            || !self.media_host_form.settings.endpoint.trim().is_empty()),
                    egui::Button::new("Xoá cấu hình"),
                )
                .clicked()
            {
                self.media_host_clear_prompt = true;
            }
        });
    }

    fn oauth_client_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Đăng bài · OAuth client");
        let changed = ui
            .add_enabled_ui(!self.oauth_form.pending, |ui| {
                combo(
                    ui,
                    "oauth_platform",
                    &mut self.oauth_form.platform,
                    &[
                        ("YouTube", "YouTube"),
                        ("Facebook", "Facebook / Instagram (Meta)"),
                        ("TikTok", "TikTok"),
                    ],
                    self.filters.entry("oauth_platform").or_default(),
                )
            })
            .inner;
        if changed || !self.oauth_form.loaded {
            self.oauth_form.loaded = true;
            self.oauth_form.pending = true;
            self.oauth_form.client_id.clear();
            self.oauth_form.secret.clear();
            self.oauth_form.status = "Đang đọc cấu hình…".into();
            self.backend.oauth_client(
                &self.runtime,
                self.events.clone(),
                self.oauth_form.platform.into(),
                None,
            );
        }
        ui.label(&self.oauth_form.status);
        ui.label("Client ID / App ID / Client key");
        ui.text_edit_singleline(&mut self.oauth_form.client_id);
        ui.label("Client Secret / App Secret");
        ui.add(egui::TextEdit::singleline(&mut self.oauth_form.secret).password(true));
        if ui
            .add_enabled(
                !self.oauth_form.pending,
                egui::Button::new("Lưu OAuth client"),
            )
            .clicked()
        {
            self.oauth_form.pending = true;
            let credentials = (
                std::mem::take(&mut self.oauth_form.client_id),
                std::mem::take(&mut self.oauth_form.secret),
            );
            self.backend.oauth_client(
                &self.runtime,
                self.events.clone(),
                self.oauth_form.platform.into(),
                Some(credentials),
            );
        }
        ui.add_space(12.0);
        let save_options = ui.add_enabled_ui(!self.oauth_form.pending,|ui| {
            let options=&mut self.oauth_form.options;
            match self.oauth_form.platform {
                "YouTube"=>{
                    ui.checkbox(&mut options.youtube_analytics,"Xin quyền YouTube Analytics");
                    ui.checkbox(&mut options.youtube_force_ssl,"Xin quyền phụ đề, bình luận và sửa thông tin kênh YouTube");
                    ui.checkbox(&mut options.youtube_monetary,"Xin quyền thống kê doanh thu YouTube");
                }
                "Facebook"=>{
                    ui.checkbox(&mut options.meta_insights,"Xin quyền thống kê Facebook / Instagram");
                    ui.checkbox(&mut options.meta_page_info,"Xin quyền sửa thông tin Page");
                    combo(ui,"meta_callback_host",&mut options.meta_loopback_ip,&[(false,"localhost (Meta Development)"),(true,"127.0.0.1")],self.filters.entry("meta_callback_host").or_default());
                    if options.meta_webview {
                        ui.label("Đang lưu lựa chọn trình duyệt nhúng; luồng này chưa được chuyển đầy đủ sang Rust.");
                        if ui.button("Dùng trình duyệt hệ thống").clicked() {options.meta_webview=false;}
                    } else {ui.label("Đăng nhập bằng trình duyệt hệ thống.");}
                }
                "TikTok"=>{
                    ui.checkbox(&mut options.tiktok_publish,"Xin quyền Direct Post khi kết nối TikTok");
                    ui.checkbox(&mut options.tiktok_audited,"Ứng dụng TikTok đã qua audit Direct Post");
                    ui.checkbox(&mut options.tiktok_stats,"Xin quyền thống kê TikTok");
                }
                _=>{},
            }
            ui.button("Lưu quyền & callback").clicked()
        }).inner;
        if save_options {
            self.oauth_form.pending = true;
            self.backend.save_oauth_options(
                &self.runtime,
                self.oauth_form.options.clone(),
                self.events.clone(),
            );
        }
        if let Ok(provider) = supermooo_publishing::oauth_provider::OAuthProvider::for_platform(
            self.oauth_form.platform,
        ) {
            ui.label("Callback cần đăng ký trong cấu hình OAuth của nền tảng:");
            ui.monospace(format!(
                "http://{}:{}/callback/{}",
                provider.callback_host(&self.oauth_form.options),
                supermooo_publishing::oauth_callback::DEFAULT_PORT,
                provider.callback_name()
            ));
        }
    }
}

fn publish_time(input: &str) -> Option<i64> {
    chrono::NaiveDateTime::parse_from_str(input.trim(), "%Y-%m-%d %H:%M")
        .ok()?
        .and_local_timezone(chrono::FixedOffset::east_opt(7 * 3600)?)
        .single()
        .map(|value| value.timestamp_millis())
}

impl Drop for NativeApp {
    fn drop(&mut self) {
        self.campaign_scheduler.0.cancel();
        self.campaign_scheduler.1.abort();
        self.watch_scheduler.abort();
        self.auto_reup_scheduler.0.cancel();
        self.auto_reup_scheduler.1.abort();
        self.backup_scheduler.0.cancel();
        self.backup_scheduler.1.abort();
        self.disk_scheduler.0.cancel();
        self.disk_scheduler.1.abort();
        self.publish_status_scheduler.abort();
        self.publish_dispatch_scheduler.abort();
        self.analytics_scheduler.abort();
        self.telegram_scheduler.0.cancel();
        self.telegram_scheduler.1.abort();
        self.backend.cancel_active_operations();
    }
}

fn combo<T: Clone + PartialEq>(
    ui: &mut egui::Ui,
    id: &'static str,
    selected: &mut T,
    choices: &[(T, &str)],
    filter: &mut String,
) -> bool {
    let mut changed = false;
    let label = choices
        .iter()
        .find(|(value, _)| value == selected)
        .map_or("Chọn…", |(_, label)| *label);
    egui::ComboBox::from_id_salt(id)
        .selected_text(label)
        .width(230.0)
        .show_ui(ui, |ui| {
            ui.text_edit_singleline(filter);
            let search = filter.to_lowercase();
            for (value, label) in choices {
                if label.to_lowercase().contains(&search) {
                    changed |= ui
                        .selectable_value(selected, value.clone(), *label)
                        .changed();
                }
            }
        });
    changed
}

fn screen_icon(screen: &screens::Screen) -> ui_style::Icon {
    use ui_style::Icon;
    match screen.id {
        "S00" => Icon::Overview,
        "S01" | "S05" | "S25" | "S27" | "S28" => Icon::Mic,
        "S02" | "S04" | "S12" => Icon::Text,
        "S03" | "S06" | "S18" | "S19" | "S20" | "S24" => Icon::Video,
        "S07" | "S08" => Icon::Spark,
        "S09" => Icon::Download,
        "S14" | "S22" | "S23" => Icon::Publish,
        "S16" => Icon::Settings,
        _ => Icon::Layers,
    }
}

fn category_label(category: &str) -> &str {
    match category {
        "SÁNG TẠO NỘI DUNG" => "Sáng tạo nội dung",
        "BIÊN TẬP & BIẾN ĐỔI VIDEO" => "Biên tập video",
        "QUY TRÌNH & DỮ LIỆU" => "Quy trình & dữ liệu",
        "PHÁT HÀNH & LIVESTREAM" => "Phát hành & livestream",
        _ => category,
    }
}

fn navigation_key(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .map(|character| match character {
            'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ'
            | 'ẩ' | 'ẫ' | 'ậ' => 'a',
            'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' => {
                'e'
            }
            'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' => 'i',
            'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ'
            | 'ở' | 'ỡ' | 'ợ' => 'o',
            'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' => {
                'u'
            }
            'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' => 'y',
            'đ' => 'd',
            other => other,
        })
        .collect()
}

fn path_row(ui: &mut egui::Ui, name: &str, path: &Path) {
    ui.label(RichText::new(name).strong());
    ui.label(path.display().to_string());
}
fn set_theme(context: &egui::Context, theme: &str) {
    context.set_theme(match theme {
        "Light" => egui::ThemePreference::Light,
        "Dark" => egui::ThemePreference::Dark,
        _ => egui::ThemePreference::System,
    });
}
fn setup_fonts(context: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut semibold = None;
    if let Some(windows) = std::env::var_os("WINDIR") {
        let directory = PathBuf::from(windows).join("Fonts");
        match std::fs::read(directory.join("segoeui.ttf")) {
            Ok(bytes) => {
                fonts
                    .font_data
                    .insert("segoe".into(), egui::FontData::from_owned(bytes).into());
                fonts
                    .families
                    .entry(egui::FontFamily::Proportional)
                    .or_default()
                    .insert(0, "segoe".into());
            }
            Err(error) => eprintln!("Không đọc được Segoe UI; dùng font đi kèm: {error}"),
        }
        if let Ok(bytes) = std::fs::read(directory.join("seguisb.ttf")) {
            fonts.font_data.insert(
                "segoe-semibold".into(),
                egui::FontData::from_owned(bytes).into(),
            );
            semibold = Some("segoe-semibold".to_owned());
        }
    }
    let mut heading = fonts.families[&egui::FontFamily::Proportional].clone();
    if let Some(font) = semibold {
        heading.insert(0, font);
    }
    fonts
        .families
        .insert(ui_style::semibold(14.0).family, heading);
    context.set_fonts(fonts);
}

fn pipeline_step_label(kind: &str) -> &str {
    match kind {
        "script_read" => "Đọc kịch bản",
        "tts" => "Tạo giọng đọc",
        "assemble_dub" => "Ghép giọng",
        "slideshow" => "Dựng slide",
        "intro_outro" => "Nối intro/outro",
        "quality_check" => "Kiểm tra thành phẩm",
        "download" => "Tải video nguồn",
        "probe" => "Đọc thông tin phim",
        "segment_source" => "Chia phần phim",
        "extract_audio" => "Tách âm thanh",
        "asr" => "Nhận diện thoại",
        "translate" => "Dịch thoại",
        "storyboard" => "Chọn cảnh và lời bình",
        "narration" => "Tạo lời bình hai giọng",
        "render_project" => "Dựng các cảnh",
        "deliver" => "Đưa sang lịch đăng",
        _ => kind,
    }
}
fn job_status(status: &str) -> &str {
    match status {
        "Queued" => "Đang chờ",
        "Running" => "Đang chạy",
        "Succeeded" => "Hoàn thành",
        "Failed" => "Lỗi",
        "Cancelled" => "Đã huỷ",
        "WaitingManualRetry" => "Chờ thử lại thủ công",
        _ => status,
    }
}

fn workflow_post_status(status: &str) -> &str {
    match status {
        "Draft" => "Nháp · chờ duyệt",
        "Validating" => "Đang kiểm tra",
        "AwaitingApproval" => "Chờ duyệt",
        "Scheduled" => "Đã xếp lịch",
        "Uploading" => "Đang tải lên",
        "Processing" => "Đang xử lý",
        "AwaitingUser" => "Chờ đăng thủ công",
        "RetryScheduled" => "Sẽ thử lại",
        "NeedsAction" => "Cần xử lý",
        "Unknown" => "Không xác định",
        "Failed" => "Lỗi",
        "Cancelled" => "Đã huỷ",
        "Published" => "Đã đăng",
        _ => status,
    }
}

fn format_label(format: supermooo_media::download::DownloadFormat) -> &'static str {
    match format {
        supermooo_media::download::DownloadFormat::Best => "Tốt nhất",
        supermooo_media::download::DownloadFormat::Best4K => "Tối đa 4K",
        supermooo_media::download::DownloadFormat::P1080 => "Tối đa 1080p",
        supermooo_media::download::DownloadFormat::P720 => "Tối đa 720p",
        supermooo_media::download::DownloadFormat::P480 => "Tối đa 480p",
        supermooo_media::download::DownloadFormat::AudioBest => "Âm thanh MP3",
        supermooo_media::download::DownloadFormat::VideoMuted => "Video không tiếng",
    }
}

pub fn paths_json(paths: &AppPaths) -> Value {
    serde_json::json!({ "appRoot": paths.app_root, "dataRoot": paths.data_root, "workspace": paths.workspace,
        "models": paths.models, "workerRoot": paths.worker_root, "diagnostics": paths.diagnostics })
}
