use super::{Action, Backend, Event, Events};
use serde_json::Value;
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Weak},
};
use supermooo_core::{
    AppResult,
    jobs::{JobRequest, JobsSettings},
    platform,
};
use supermooo_infrastructure::{
    cancellation::Cancellation,
    job_queue::{JobContext, JobEvent, JobHandler, JobQueue},
};

const MEDIA: &str = "rust.media";
const TTS: &str = "rust.tts";
const DUBBING: &str = "rust.dubbing";
const DUBBING_LOCATE: &str = super::dubbing_text::LOCATE;
const YOUTUBE: &str = "rust.youtube";
const REVIEW: &str = "rust.review";
const REVIEW_OPERATION: &str = "rust.review.operation";
const REUP: &str = "rust.reup";
const AUTO_REUP_DOWNLOAD: &str = super::auto_reup_backend::DOWNLOAD;
const AUTO_REUP_TRANSFORM: &str = super::auto_reup_backend::TRANSFORM;
const AUTO_REUP_LOCALIZE: &str = super::auto_reup_backend::LOCALIZE;
const AUTO_REUP_REVIEW: &str = super::auto_reup_backend::REVIEW;
const AUTO_LOCALIZE: &str = super::auto_localize_backend::JOB;
const AUTO_EXTRA: &str = super::auto_extra_backend::JOB;
const REUP_OPERATION: &str = "rust.reup.operation";
const TIMELINE: &str = "rust.timeline";
const MOTION: &str = "rust.motion";
const KARAOKE: &str = "rust.karaoke";
const AUDIOBOOK: &str = super::audiobook_backend::JOB;
const LIBRARY: &str = "rust.library";
const AVATAR: &str = super::avatar_backend::JOB;
const LIVE: &str = super::live_backend::JOB;
const LIVEGAME: &str = super::livegame_backend::JOB;
const LIVEGAME_BACKGROUND: &str = super::livegame_background::JOB;
const MUSIC: &str = super::music_backend::JOB;
const MUSIC_CHARTS: &str = super::music_charts_backend::JOB;
const KEYWORD: &str = super::keyword_backend::JOB;
const TRENDING: &str = super::trending_backend::JOB;
const VIRAL: &str = super::viral_backend::JOB;
const PLATFORM_TRENDS: &str = super::platform_trends::JOB;
const TELEGRAM: &str = super::telegram_backend::JOB;
const WHITEBOARD: &str = super::whiteboard_backend::JOB;
const CAMPAIGN: &str = super::campaign_backend::JOB;
const PUBLISH_UPLOAD: &str = super::publish_backend::JOB;
const ANALYTICS_SYNC: &str = supermooo_publishing::analytics_sync::JOB;
const WATCH: &str = super::watch_backend::JOB;
const LEGACY_WATCH: &str = "watch.check";
const BACKUP_CREATE: &str = super::backup_backend::CREATE;
const BACKUP_STAGE: &str = super::backup_backend::STAGE;
const BACKUP_CONTROL: &str = super::backup_backend::CONTROL;
#[derive(serde::Deserialize)]
#[serde(tag = "kind", content = "request", rename_all = "camelCase")]
enum QueuedRequest {
    AnalyticsSync,
    Media(Box<super::MediaRequest>),
    Downloads {
        urls: Vec<String>,
        #[serde(default)]
        options: Box<super::MediaRequest>,
    },
    Tts(Box<super::TtsCommand>),
    Dubbing(Box<super::DubbingRequest>),
    LocateSubtitles(super::dubbing_text::LocateRequest),
    DubbingBatch(Box<super::dubbing_batch::DubbingBatch>),
    #[serde(skip)]
    PreparedDubbingBatch(super::dubbing_batch::PreparedDubbing),
    AutoLocalize(Box<super::auto_localize_backend::Command>),
    AutoExtra(Box<super::auto_localize_backend::Command>),
    Scripts(Box<super::TtsBatchRequest>),
    Talkshows(Box<super::TalkshowBatchRequest>),
    Youtube(Box<supermooo_workflows::youtube::YouTubeRequest>),
    YoutubeScripts(Box<super::YouTubeBatchRequest>),
    Review(Box<supermooo_workflows::review::ReviewRequest>),
    ReviewOperation(Box<super::ReviewCommand>),
    Reup(Box<supermooo_workflows::reup::ReupRequest>),
    ReupOperation(Box<super::ReupCommand>),
    Timeline(Box<super::TimelineCommand>),
    Motion(Box<super::MotionCommand>),
    Karaoke(Box<super::KaraokeCommand>),
    Audiobook(Box<super::AudiobookCommand>),
    Library(Box<super::LibraryCommand>),
    Avatar(Box<super::AvatarCommand>),
    Live(Box<super::LiveCommand>),
    LiveGame(Box<super::LiveGameCommand>),
    Storage(Box<super::StorageCommand>),
    PublishUpload(Box<super::PublishUpload>),
    Music(Box<super::MusicCommand>),
    MusicCharts(Box<super::music_charts_backend::Command>),
    KeywordAnalysis(Box<super::keyword_backend::Command>),
    TrendingSearch(Box<super::trending_backend::Request>),
    ViralReport(Box<super::viral_backend::Query>),
    PlatformTrends(Box<super::platform_trends::Job>),
    ViralTelegram(super::viral_backend::Period),
    Whiteboard(Box<super::WhiteboardCommand>),
    Campaign(Box<super::CampaignCommand>),
    Watch(Box<super::WatchCommand>),
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueBatchRequest {
    #[serde(default)]
    requests: Vec<QueuedRequest>,
    #[serde(default)]
    retry_ids: Vec<String>,
    #[serde(default)]
    restart_ids: Vec<String>,
    cancel_after_ms: Option<u64>,
}
struct Handler {
    backend: Weak<Backend>,
    events: Events,
    runtime: tokio::runtime::Handle,
    kind: &'static str,
}
impl JobHandler for Handler {
    fn job_type(&self) -> &str {
        self.kind
    }
    fn run<'a>(
        &'a self,
        context: JobContext,
        cancel: &'a Cancellation,
    ) -> Pin<Box<dyn Future<Output = AppResult<Value>> + Send + 'a>> {
        Box::pin(async move {
            cancel.check()?;
            let backend = self.backend.upgrade().ok_or("Ứng dụng đã đóng.")?;
            let progress = backend.job_progress(&context.id, &self.events, &self.runtime);
            match self.kind {
                AUTO_REUP_DOWNLOAD => {
                    backend
                        .execute_auto_reup_download(
                            serde_json::from_value(context.payload)?,
                            progress,
                            cancel,
                        )
                        .await
                }
                AUTO_REUP_LOCALIZE | AUTO_LOCALIZE => {
                    backend
                        .execute_auto_localize(
                            serde_json::from_value(context.payload)?,
                            &context.id,
                            progress,
                            cancel,
                        )
                        .await
                }
                AUTO_EXTRA => {
                    backend
                        .execute_auto_extra(
                            serde_json::from_value(context.payload)?,
                            &context.id,
                            progress,
                            cancel,
                        )
                        .await
                }
                BACKUP_CREATE | BACKUP_STAGE | BACKUP_CONTROL => {
                    let command = match self.kind {
                        BACKUP_CREATE => {
                            super::StorageCommand::Create(serde_json::from_value(context.payload)?)
                        }
                        BACKUP_STAGE => {
                            super::StorageCommand::Stage(serde_json::from_value(context.payload)?)
                        }
                        _ => serde_json::from_value(context.payload)?,
                    };
                    backend
                        .execute_storage(command, Some(progress), cancel, self.events.clone())
                        .await
                }
                CAMPAIGN => {
                    backend
                        .execute_campaign(serde_json::from_value(context.payload)?, cancel)
                        .await
                }
                PUBLISH_UPLOAD => {
                    backend
                        .execute_publish_upload(
                            serde_json::from_value(context.payload)?,
                            &context.id,
                            progress,
                            cancel,
                        )
                        .await
                }
                ANALYTICS_SYNC => {
                    supermooo_publishing::analytics_sync::run(
                        &backend.database,
                        &backend.oauth,
                        serde_json::from_value(context.payload)?,
                        &context.id,
                        cancel,
                    )
                    .await
                }
                LIVE => {
                    backend
                        .execute_live(serde_json::from_value(context.payload)?, cancel)
                        .await
                }
                LIVEGAME => {
                    backend
                        .execute_livegame(serde_json::from_value(context.payload)?, cancel)
                        .await
                }
                LIVEGAME_BACKGROUND => {
                    backend
                        .build_livegame_backgrounds(
                            serde_json::from_value(context.payload)?,
                            Some(progress),
                            cancel,
                        )
                        .await
                }
                MUSIC => {
                    backend
                        .execute_music(serde_json::from_value(context.payload)?, cancel)
                        .await
                }
                MUSIC_CHARTS => {
                    backend
                        .execute_music_charts(serde_json::from_value(context.payload)?, cancel)
                        .await
                }
                KEYWORD => {
                    backend
                        .execute_keyword(serde_json::from_value(context.payload)?, cancel)
                        .await
                }
                TRENDING => {
                    backend
                        .execute_trending_search(serde_json::from_value(context.payload)?, cancel)
                        .await
                }
                VIRAL => {
                    backend
                        .execute_viral_report(serde_json::from_value(context.payload)?, cancel)
                        .await
                }
                PLATFORM_TRENDS => {
                    backend
                        .execute_platform_trends(serde_json::from_value(context.payload)?, cancel)
                        .await
                }
                TELEGRAM => {
                    progress(-1.0, "Đang chuẩn bị báo cáo Telegram…");
                    super::telegram_backend::send_report(
                        &backend,
                        serde_json::from_value(context.payload["period"].clone())?,
                        cancel,
                    )
                    .await
                }
                WHITEBOARD => {
                    backend
                        .execute_whiteboard(serde_json::from_value(context.payload)?, cancel)
                        .await
                }
                AVATAR => {
                    backend
                        .execute_avatar(
                            serde_json::from_value(context.payload)?,
                            &context.id,
                            progress,
                            cancel,
                        )
                        .await
                }
                WATCH => {
                    backend
                        .execute_watch(
                            serde_json::from_value(context.payload)?,
                            &context.id,
                            progress,
                            cancel,
                        )
                        .await
                }
                LEGACY_WATCH => {
                    let id = context.payload["id"]
                        .as_i64()
                        .ok_or("Tác vụ theo dõi thiếu mã mục.")?;
                    backend
                        .execute_watch(
                            super::WatchCommand::Check { id },
                            &context.id,
                            progress,
                            cancel,
                        )
                        .await
                }
                LIBRARY => {
                    backend
                        .execute_library(
                            serde_json::from_value(context.payload)?,
                            &context.id,
                            &self.events,
                            progress,
                            cancel,
                        )
                        .await
                }
                KARAOKE => {
                    backend
                        .execute_karaoke(
                            serde_json::from_value(context.payload)?,
                            &context.id,
                            progress,
                            cancel,
                        )
                        .await
                }
                AUDIOBOOK => {
                    backend
                        .execute_audiobook(
                            serde_json::from_value(context.payload)?,
                            progress,
                            cancel,
                        )
                        .await
                }
                MOTION => {
                    backend
                        .execute_motion(
                            serde_json::from_value(context.payload)?,
                            Some(progress),
                            cancel,
                        )
                        .await
                }
                TIMELINE => {
                    backend
                        .execute_timeline(
                            serde_json::from_value(context.payload)?,
                            Some(progress),
                            cancel,
                        )
                        .await
                }
                REUP | AUTO_REUP_TRANSFORM => {
                    backend
                        .execute_reup_job(
                            serde_json::from_value(context.payload)?,
                            &context.id,
                            Some(progress),
                            cancel,
                        )
                        .await
                }
                REUP_OPERATION => {
                    let command: super::ReupCommand = serde_json::from_value(context.payload)?;
                    if !command.action.is_operation() {
                        return Err("Thao tác xem trước Reup không hợp lệ.".into());
                    }
                    backend.execute_reup_command(command, cancel).await
                }
                REVIEW_OPERATION => {
                    let mut command: super::ReviewCommand =
                        serde_json::from_value(context.payload)?;
                    legacy_asr(
                        &mut command.options.asr_provider,
                        &mut command.options.asr_model,
                    );
                    if matches!(
                        command.action,
                        super::ReviewAction::Run
                            | super::ReviewAction::RenderProject
                            | super::ReviewAction::Narrate
                    ) {
                        return Err("Dùng pipeline review để dựng hoặc xuất cảnh.".into());
                    }
                    let billed = command.possible_billed();
                    progress(-1.0, command.action.label());
                    match backend.execute_review_command(command, cancel).await {
                        Err(error) if billed && !cancel.is_cancelled() => Err(
                            supermooo_infrastructure::job_queue::WaitingManualRetry(format!(
                                "{}; tác vụ AI có thể đã tính phí. Kiểm tra rồi thử lại thủ công.",
                                error
                            ))
                            .into(),
                        ),
                        result => result,
                    }
                }
                REVIEW | AUTO_REUP_REVIEW => {
                    let qa_speech =
                        self.kind == AUTO_REUP_REVIEW || context.payload["qaSpeech"] == true;
                    let mut request: supermooo_workflows::review::ReviewRequest =
                        serde_json::from_value(context.payload)?;
                    legacy_asr(
                        &mut request.options.asr_provider,
                        &mut request.options.asr_model,
                    );
                    backend
                        .execute_review_job(request, &context.id, qa_speech, Some(progress), cancel)
                        .await
                }
                MEDIA => {
                    let mut request: super::MediaRequest = serde_json::from_value(context.payload)?;
                    legacy_asr(&mut request.asr.provider, &mut request.asr.model);
                    backend.execute(request, Some(progress), cancel).await
                }
                TTS => {
                    backend
                        .execute_tts_progress(
                            serde_json::from_value(context.payload)?,
                            Some(progress),
                            cancel,
                        )
                        .await
                }
                DUBBING => {
                    let mut request: super::DubbingRequest =
                        serde_json::from_value(context.payload)?;
                    legacy_asr(&mut request.asr_provider, &mut request.asr_model);
                    backend
                        .execute_dubbing(request, Some(progress), cancel)
                        .await
                }
                DUBBING_LOCATE => {
                    backend
                        .locate_burned_subtitles(
                            serde_json::from_value(context.payload)?,
                            progress,
                            cancel,
                        )
                        .await
                }
                YOUTUBE => {
                    backend
                        .execute_youtube_job(
                            serde_json::from_value(context.payload)?,
                            &context.id,
                            Some(progress),
                            cancel,
                        )
                        .await
                }
                _ => Err("Loại tác vụ chưa được hỗ trợ.".into()),
            }
        })
    }
}

fn legacy_asr(provider: &mut Option<String>, model: &mut String) {
    // Job xếp trước bản có ASR cloud vẫn chạy local khi khôi phục.
    if provider.is_none() {
        let whisper = supermooo_ai::asr::AsrProvider::Whisper;
        *provider = Some(whisper.id().into());
        if model.trim().is_empty() {
            *model = whisper.default_model().into();
        }
    }
}

pub(super) fn create_queue(
    repository: supermooo_data::jobs::JobRepository,
    settings: &supermooo_data::settings::SettingsStore,
    disk: supermooo_infrastructure::disk_monitor::DiskMonitor,
) -> AppResult<Arc<JobQueue>> {
    let value = settings.get("jobs")?;
    let count = |name, default| {
        supermooo_data::settings::field(&value, name)
            .and_then(Value::as_i64)
            .unwrap_or(default)
            .clamp(1, 32) as i32
    };
    Ok(JobQueue::new(
        repository,
        JobsSettings {
            media: count("Media", 1),
            network: count("Network", 3),
            ai_worker: count("AiWorker", 1),
            cloud: count("Cloud", 2),
            publish: count("Publish", 2),
        },
        disk,
    ))
}
impl Backend {
    pub fn load_job_steps(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        id: &str,
        revision: u64,
        events: Events,
    ) {
        let (repository, id) = (self.jobs.clone(), id.to_owned());
        runtime.spawn_blocking(move || {
            let result = repository.steps(&id).map_err(|e| e.to_string());
            events.send(Event::JobSteps(revision, id, result));
        });
    }
    pub async fn run_queue_batch(
        self: &Arc<Self>,
        mut batch: QueueBatchRequest,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        if batch
            .requests
            .iter()
            .any(|request| matches!(request, QueuedRequest::DubbingBatch(_)))
        {
            let backend = self.clone();
            let token = cancel.clone();
            batch.requests = tokio::task::spawn_blocking(move || {
                let mut reserved = std::collections::HashSet::new();
                batch
                    .requests
                    .into_iter()
                    .map(|request| {
                        token.check()?;
                        match request {
                            QueuedRequest::DubbingBatch(batch) => {
                                Ok(QueuedRequest::PreparedDubbingBatch(
                                    backend.prepare_dubbing_batch(*batch, &mut reserved)?,
                                ))
                            }
                            other => Ok(other),
                        }
                    })
                    .collect::<AppResult<Vec<_>>>()
            })
            .await??;
            cancel.check()?;
        }
        let count = batch
            .requests
            .iter()
            .map(|request| match request {
                QueuedRequest::Scripts(request) => request.files.len(),
                QueuedRequest::Talkshows(request) => request.files.len(),
                QueuedRequest::YoutubeScripts(request) => request.scripts.len(),
                QueuedRequest::PreparedDubbingBatch(jobs) => jobs.len(),
                QueuedRequest::Downloads { .. } => 1,
                _ => 1,
            })
            .sum::<usize>()
            + batch.retry_ids.len()
            + batch.restart_ids.len();
        if count == 0 || count > 200 {
            return Err("Batch cần từ 1 đến 200 tác vụ.".into());
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        let events = Events {
            sender,
            context: eframe::egui::Context::default(),
        };
        let runtime = tokio::runtime::Handle::current();
        self.ensure_queue(&runtime, events.clone());
        let mut ids = Vec::new();
        for request in batch.requests {
            let id = match request {
                QueuedRequest::AnalyticsSync => {
                    let backend = self.clone();
                    let (queued, _) =
                        tokio::task::spawn_blocking(move || backend.plan_analytics()).await??;
                    ids.extend(queued);
                    continue;
                }
                QueuedRequest::Reup(request) => {
                    self.submit_reup(&runtime, *request, "S06", events.clone())?
                }
                QueuedRequest::ReupOperation(command) => {
                    self.submit_reup_operation(&runtime, *command, events.clone())?
                }
                QueuedRequest::Timeline(command) => {
                    self.submit_timeline(&runtime, *command, "S17", events.clone())?
                }
                QueuedRequest::Motion(command) => {
                    self.submit_motion(&runtime, *command, events.clone())?
                }
                QueuedRequest::Karaoke(command) => {
                    self.submit_karaoke(&runtime, *command, events.clone())?
                }
                QueuedRequest::Audiobook(command) => {
                    self.submit_audiobook(&runtime, *command, events.clone())?
                }
                QueuedRequest::Library(command) => {
                    self.submit_library(&runtime, *command, events.clone())?
                }
                QueuedRequest::Avatar(command) => {
                    self.submit_avatar(&runtime, *command, events.clone())?
                }
                QueuedRequest::Live(command) => {
                    self.submit_live(&runtime, *command, events.clone())?
                }
                QueuedRequest::LiveGame(command) => {
                    self.submit_livegame(&runtime, *command, events.clone())?
                }
                QueuedRequest::Storage(command) => {
                    self.submit_storage(&runtime, *command, events.clone())?
                }
                QueuedRequest::PublishUpload(request) => {
                    self.submit_publish_upload(&runtime, &request.publication_id, events.clone())?
                }
                QueuedRequest::Music(command) => {
                    self.submit_music(&runtime, *command, events.clone())?
                }
                QueuedRequest::MusicCharts(command) => {
                    self.submit_music_charts(&runtime, *command, events.clone())?
                }
                QueuedRequest::KeywordAnalysis(command) => {
                    self.submit_keyword(&runtime, *command, events.clone())?
                }
                QueuedRequest::TrendingSearch(request) => {
                    self.submit_trending_search(&runtime, *request, events.clone())?
                }
                QueuedRequest::ViralReport(query) => {
                    self.submit_viral_report(&runtime, *query, events.clone())?
                }
                QueuedRequest::PlatformTrends(job) => {
                    self.submit_platform_trends(&runtime, *job, events.clone())?
                }
                QueuedRequest::ViralTelegram(period) => {
                    self.submit_telegram_report(&runtime, period, events.clone())?
                }
                QueuedRequest::Whiteboard(command) => {
                    self.submit_whiteboard(&runtime, *command, events.clone())?
                }
                QueuedRequest::Campaign(command) => {
                    self.submit_campaign(&runtime, *command, events.clone())?
                }
                QueuedRequest::Watch(command) => {
                    self.submit_watch(&runtime, *command, events.clone())?
                }
                QueuedRequest::ReviewOperation(command) => {
                    self.submit_review_operation(&runtime, *command, events.clone())?
                }
                QueuedRequest::Review(request) => {
                    self.submit_review(&runtime, *request, "S04", events.clone())?
                }
                QueuedRequest::Youtube(request) => {
                    self.submit_youtube(&runtime, *request, events.clone())?
                }
                QueuedRequest::YoutubeScripts(request) => {
                    ids.extend(
                        self.enqueue_youtube_scripts(&runtime, *request, cancel, events.clone())
                            .await?,
                    );
                    continue;
                }
                QueuedRequest::Downloads { urls, options } => {
                    let backend = self.clone();
                    ids.extend(
                        tokio::task::spawn_blocking(move || {
                            backend.enqueue_downloads(urls, *options)
                        })
                        .await??,
                    );
                    continue;
                }
                QueuedRequest::Media(request) => {
                    self.submit(&runtime, *request, "S13", events.clone())?
                }
                QueuedRequest::Tts(request) => {
                    let screen = if matches!(
                        request.action,
                        super::TtsAction::Talkshow
                            | super::TtsAction::TalkshowPreview
                            | super::TtsAction::TalkshowScript
                            | super::TtsAction::TalkshowModels
                            | super::TtsAction::TalkshowProjects
                            | super::TtsAction::TalkshowOpen
                            | super::TtsAction::TalkshowLessons
                    ) {
                        "S03"
                    } else {
                        "S05"
                    };
                    self.submit_tts(&runtime, *request, screen, events.clone())?
                }
                QueuedRequest::Dubbing(request) => {
                    self.submit_dubbing(&runtime, *request, events.clone())?
                }
                QueuedRequest::LocateSubtitles(request) => {
                    self.submit_locate_subtitles(&runtime, request.source, events.clone())?
                }
                QueuedRequest::PreparedDubbingBatch(jobs) => {
                    ids.extend(self.enqueue_dubbing_batch(&runtime, jobs, &events)?);
                    continue;
                }
                QueuedRequest::DubbingBatch(_) => unreachable!(),
                QueuedRequest::AutoLocalize(request) => {
                    self.submit_auto_localize(&runtime, *request, events.clone())?
                }
                QueuedRequest::AutoExtra(request) => {
                    self.submit_auto_extra(&runtime, *request, events.clone())?
                }
                QueuedRequest::Talkshows(request) => {
                    if request.files.len() > 200 - ids.len() {
                        return Err("Batch tối đa 200 tác vụ.".into());
                    }
                    ids.extend(
                        self.enqueue_talkshow_scripts(&runtime, *request, cancel, events.clone())
                            .await?,
                    );
                    continue;
                }
                QueuedRequest::Scripts(request) => {
                    if request.files.len() > 200 - ids.len() {
                        return Err("Batch tối đa 200 tác vụ.".into());
                    }
                    ids.extend(
                        self.enqueue_tts_scripts(&runtime, *request, cancel, events.clone())
                            .await?,
                    );
                    continue;
                }
            };
            ids.push(id);
        }
        for id in batch.retry_ids {
            self.queue.retry(&runtime, &id)?;
            ids.push(id);
        }
        for id in batch.restart_ids {
            self.queue.restart(&runtime, &id)?;
            ids.push(id);
        }
        let started = std::time::Instant::now();
        let mut cancelled = false;
        let mut outcomes = std::collections::HashMap::new();
        loop {
            for event in receiver.try_iter() {
                match event {
                    Event::Finished(id, result) => {
                        outcomes.insert(id, result);
                    }
                    Event::Error(error) => return Err(error.into()),
                    _ => {}
                }
            }
            if ids.iter().all(|id| !self.queue.is_pending(id)) {
                break;
            }
            if !cancelled
                && (cancel.is_cancelled()
                    || batch
                        .cancel_after_ms
                        .is_some_and(|ms| started.elapsed().as_millis() >= u128::from(ms)))
            {
                cancelled = true;
                for id in &ids {
                    self.queue.cancel(&runtime, id);
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        for event in receiver.try_iter() {
            match event {
                Event::Finished(id, result) => {
                    outcomes.insert(id, result);
                }
                Event::Error(error) => return Err(error.into()),
                _ => {}
            }
        }
        let jobs = self.jobs.clone();
        let rows=tokio::task::spawn_blocking(move || ->AppResult<Vec<Value>> {
            ids.into_iter().map(|id| match jobs.snapshot(&id)? {
                Some(row)=>{
                    let mut row=serde_json::to_value(row)?;
                    if let Some(Err(error))=outcomes.remove(&id) {row["attemptError"]=error.into();}
                    Ok(row)
                },
                None=>Ok(serde_json::json!({"id":id,"status":"Failed","error":outcomes.remove(&id).and_then(Result::err).unwrap_or_else(||"Không ghi được tác vụ vào DB.".into())})),
            }).collect()
        }).await??;
        Ok(
            serde_json::json!({"succeeded":rows.iter().all(|row|row["status"]=="Succeeded"),"jobs":rows}),
        )
    }
    pub fn ensure_queue(self: &Arc<Self>, runtime: &tokio::runtime::Handle, events: Events) {
        let mut bound = self
            .queue_runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if bound.is_some() {
            return;
        }
        *bound = Some(runtime.clone());
        let (weak, handle, sink) = (Arc::downgrade(self), runtime.clone(), events.clone());
        self.queue.observe(Arc::new(move |event| {
            match event {
                JobEvent::Started(id, title) => sink.send(Event::Started(id, title)),
                JobEvent::Finished(id, result) => sink.send(Event::Finished(id, result)),
                JobEvent::Error(error) => sink.send(Event::Error(error)),
                JobEvent::Changed => {}
            }
            if let Some(backend) = weak.upgrade() {
                backend.refresh(&handle, sink.clone());
            }
        }));
        for kind in [
            MEDIA,
            TTS,
            DUBBING,
            DUBBING_LOCATE,
            YOUTUBE,
            REVIEW,
            REVIEW_OPERATION,
            REUP,
            AUTO_REUP_DOWNLOAD,
            AUTO_REUP_TRANSFORM,
            AUTO_REUP_LOCALIZE,
            AUTO_REUP_REVIEW,
            AUTO_LOCALIZE,
            AUTO_EXTRA,
            REUP_OPERATION,
            TIMELINE,
            MOTION,
            KARAOKE,
            AUDIOBOOK,
            LIBRARY,
            AVATAR,
            LIVE,
            LIVEGAME,
            LIVEGAME_BACKGROUND,
            MUSIC,
            MUSIC_CHARTS,
            KEYWORD,
            TRENDING,
            VIRAL,
            PLATFORM_TRENDS,
            TELEGRAM,
            WHITEBOARD,
            CAMPAIGN,
            PUBLISH_UPLOAD,
            ANALYTICS_SYNC,
            WATCH,
            LEGACY_WATCH,
            BACKUP_CREATE,
            BACKUP_STAGE,
            BACKUP_CONTROL,
        ] {
            self.queue.register(Arc::new(Handler {
                backend: Arc::downgrade(self),
                events: events.clone(),
                runtime: runtime.clone(),
                kind,
            }));
        }
        drop(bound);
        let backend = self.clone();
        runtime.spawn(async move {
            let result = async {
                let database = backend.database.clone();
                if let Err(error) = tokio::task::spawn_blocking(move || {
                    supermooo_publishing::dispatch::adopt_pending(&database)?;
                    supermooo_publishing::analytics_sync::adopt_pending(&database)
                })
                .await?
                {
                    eprintln!("Không phục hồi được tác vụ đăng bài hoặc thống kê: {error}");
                }
                backend.queue.start().await
            }
            .await;
            if let Err(error) = result {
                *backend
                    .queue_runtime
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                events.send(Event::Error(format!(
                    "Không khởi động được hàng đợi: {error}"
                )));
            }
        });
    }
    pub(super) fn enqueue_native(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        mut request: JobRequest,
        manual_retry: bool,
        events: Events,
    ) -> AppResult<String> {
        self.ensure_queue(runtime, events);
        request
            .payload
            .as_object_mut()
            .ok_or("Dữ liệu tác vụ phải là một object JSON.")?
            .insert("manualRetryOnInterrupted".into(), Value::Bool(manual_retry));
        let id = platform::new_id()?;
        self.queue.enqueue(runtime, id.clone(), request)?;
        Ok(id)
    }
    pub async fn stop_queue(&self) -> AppResult<()> {
        self.queue.stop().await?;
        let database = self.database.clone();
        tokio::task::spawn_blocking(move || {
            supermooo_publishing::dispatch::recover_ended(&database)
        })
        .await??;
        Ok(())
    }
    pub fn can_cancel(&self, id: &str) -> bool {
        self.queue.is_pending(id)
            || self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(id)
    }
    pub fn retry_job(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        id: &str,
        events: Events,
    ) -> AppResult<()> {
        self.ensure_queue(runtime, events);
        self.queue.retry(runtime, id)
    }
    pub(super) fn media_job_type() -> &'static str {
        MEDIA
    }
    pub fn restart_job(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        id: &str,
        events: Events,
    ) -> AppResult<()> {
        self.ensure_queue(runtime, events);
        self.queue.restart(runtime, id)
    }
    pub(super) fn tts_job_type() -> &'static str {
        TTS
    }
    pub(super) fn dubbing_job_type() -> &'static str {
        DUBBING
    }
    pub(super) fn youtube_job_type() -> &'static str {
        YOUTUBE
    }
    pub(super) fn media_needs_manual_retry(action: Action) -> bool {
        matches!(action, Action::Transcribe)
    }
}
