use super::{Backend, Event, Events};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use supermooo_ai::tts::{native::TtsRequest, routing, service::VoiceTone, voices::VoiceInfo};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest},
    platform,
};
use supermooo_infrastructure::cancellation::Cancellation;
#[derive(Clone, Copy)]
pub enum VoiceListOwner {
    Audiobook,
    Avatar,
    Studio,
    Dubbing,
    Talkshow,
    YouTube,
    Review,
    Reup,
    LiveGame,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TtsAction {
    #[default]
    Synthesize,
    Preview,
    Warm,
    Status,
    Voices,
    Route,
    SaveTone,
    Clone,
    DeleteClone,
    Studio,
    ProcessAudio,
    PreviewFile,
    RvcConvert,
    RvcStatus,
    RvcImport,
    Talkshow,
    TalkshowPreview,
    TalkshowScript,
    TalkshowModels,
    TalkshowProjects,
    TalkshowOpen,
    TalkshowLessons,
}
impl TtsAction {
    fn label(self) -> &'static str {
        match self {
            Self::Synthesize => "Tổng hợp giọng nói",
            Self::Preview => "Nghe thử giọng",
            Self::Warm => "Nạp giọng",
            Self::Status => "Trạng thái TTS",
            Self::Voices => "Danh sách giọng",
            Self::Route => "Định tuyến giọng",
            Self::SaveTone => "Lưu chất giọng",
            Self::Clone => "Tạo giọng clone",
            Self::DeleteClone => "Xoá giọng clone",
            Self::Studio => "Xuất giọng đọc từ kịch bản",
            Self::ProcessAudio => "Xử lý audio",
            Self::PreviewFile => "Nghe audio lịch sử",
            Self::RvcConvert => "Chuyển giọng RVC",
            Self::RvcStatus => "Kiểm tra RVC và danh sách model",
            Self::RvcImport => "Nhập model RVC",
            Self::Talkshow => "Tạo Talkshow",
            Self::TalkshowPreview => "Xem trước sân khấu",
            Self::TalkshowScript => "AI viết kịch bản Talkshow",
            Self::TalkshowModels => "Tải model AI Talkshow",
            Self::TalkshowProjects => "Tải dự án Talkshow",
            Self::TalkshowOpen => "Mở dự án Talkshow",
            Self::TalkshowLessons => "Tải bài học từ kênh",
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TtsCommand {
    pub title: Option<String>,
    pub source_path: Option<std::path::PathBuf>,
    pub rvc_model_path: Option<std::path::PathBuf>,
    pub rvc_index_path: Option<std::path::PathBuf>,
    pub rvc_pitch: i32,
    pub talkshow_request: Option<supermooo_workflows::talkshow::TalkshowRequest>,
    pub talkshow_script: Option<supermooo_workflows::talkshow::ScriptRequest>,
    pub audio_request: Option<supermooo_workflows::audio_process::AudioProcessRequest>,
    pub studio_request: Option<supermooo_workflows::tts_studio::StudioRequest>,
    pub clone_request: Option<supermooo_ai::tts::cloning::VoiceCloneRequest>,
    pub action: TtsAction,
    pub family: Option<String>,
    pub language: Option<String>,
    pub voice_id: Option<String>,
    pub request: TtsRequest,
    pub tone: Option<VoiceTone>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsBatchRequest {
    pub files: Vec<std::path::PathBuf>,
    #[serde(default)]
    pub template: supermooo_workflows::tts_studio::StudioRequest,
    pub output_folder: Option<std::path::PathBuf>,
}
impl Backend {
    pub async fn enqueue_tts_scripts(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        batch: TtsBatchRequest,
        cancel: &Cancellation,
        events: Events,
    ) -> AppResult<Vec<String>> {
        if batch.files.is_empty() || batch.files.len() > 200 {
            return Err("Chọn từ 1 đến 200 kịch bản TXT.".into());
        }
        if !["wav", "mp3", "flac"].contains(&batch.template.format.as_str()) {
            return Err("Định dạng phải là wav, mp3 hoặc flac.".into());
        }
        let (paths, settings, token) = (self.paths.clone(), self.settings.clone(), cancel.clone());
        let requests = tokio::task::spawn_blocking(move || -> AppResult<Vec<TtsCommand>> {
            let configured = settings.get("paths")?;
            let folder = match batch
                .output_folder
                .filter(|folder| !folder.as_os_str().is_empty())
            {
                Some(folder) => std::path::absolute(folder)?,
                None => paths
                    .output_root(
                        supermooo_data::settings::field(&configured, "OutputRoot")
                            .and_then(Value::as_str),
                    )?
                    .join("TtsStudio"),
            };
            let mut reserved = std::collections::HashSet::new();
            let mut requests = Vec::new();
            for source in batch.files {
                token.check()?;
                if !source
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
                {
                    return Err(format!("Chỉ hỗ trợ kịch bản TXT: {}", source.display()).into());
                }
                let mut request = batch.template.clone();
                request.text = supermooo_workflows::subtitles::read_text(&source)?;
                let stem = source.file_stem().ok_or("Thiếu tên kịch bản TXT.")?;
                let mut number = 0;
                loop {
                    let mut name = stem.to_os_string();
                    if number > 0 {
                        name.push(format!("_{number}"));
                    }
                    name.push(".");
                    name.push(&request.format);
                    let output = folder.join(name);
                    let key = output.to_string_lossy().to_lowercase();
                    if !output.exists()
                        && !supermooo_media::ffmpeg::partial_path(&output).exists()
                        && reserved.insert(key)
                    {
                        request.output_path = output;
                        break;
                    }
                    number += 1;
                }
                supermooo_workflows::tts_studio::validate(&request)
                    .map_err(|error| format!("{}: {error}", source.display()))?;
                requests.push(TtsCommand {
                    title: Some(format!("Giọng đọc: {}", stem.to_string_lossy())),
                    action: TtsAction::Studio,
                    studio_request: Some(request),
                    ..Default::default()
                });
            }
            Ok(requests)
        })
        .await??;
        let mut ids = Vec::new();
        for request in requests {
            let result = cancel
                .check()
                .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)
                .and_then(|()| self.submit_tts(runtime, request, "S05", events.clone()));
            match result {
                Ok(id) => ids.push(id),
                Err(error) => {
                    for id in &ids {
                        self.cancel(id);
                    }
                    return Err(error);
                }
            }
        }
        if cancel.is_cancelled() {
            for id in &ids {
                self.cancel(id);
            }
            return Err(supermooo_infrastructure::cancellation::Cancelled.into());
        }
        Ok(ids)
    }
    pub fn submit_tts_batch(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        batch: TtsBatchRequest,
        events: Events,
    ) -> AppResult<String> {
        let id = platform::new_id()?;
        let cancel = Cancellation::default();
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), cancel.clone());
        let (backend, key, handle) = (self.clone(), id.clone(), runtime.clone());
        runtime.spawn(async move {
            let result = backend
                .enqueue_tts_scripts(&handle, batch, &cancel, events.clone())
                .await;
            backend
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&key);
            events.send(Event::TtsBatchQueued(
                key,
                result.map_err(|error| error.to_string()),
            ));
            backend.refresh(&handle, events);
        });
        Ok(id)
    }
    async fn tts_voices(
        &self,
        family: Option<&str>,
        language: Option<&str>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<VoiceInfo>> {
        if let Some(provider) = family
            && supermooo_ai::tts::cloud::is_cloud(provider)
        {
            return self.tts.cloud.voices(provider, language, cancel).await;
        }
        if let Some(language) = language
            && supermooo_core::languages::locale_code(language)? != "auto"
        {
            let family = routing::pick(language)?
                .strip_prefix("native.")
                .ok_or("Model TTS native không hợp lệ.")?;
            return self.tts.native.voices.list(family, Some(language)).await;
        }
        let family = family
            .map(|family| family.strip_prefix("native.").unwrap_or(family))
            .filter(|family| *family != "supertonic");
        let families = routing::NATIVES
            .iter()
            .filter_map(|provider| provider.strip_prefix("native."))
            .filter(|current| family.is_none_or(|selected| *current == selected));
        let mut voices = Vec::new();
        for family in families {
            voices.extend(self.tts.native.voices.list(family, language).await?);
        }
        Ok(voices)
    }
    pub async fn execute_tts(
        &self,
        command: TtsCommand,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        self.execute_tts_progress(command, None, cancel).await
    }
    pub(super) async fn execute_tts_progress(
        &self,
        command: TtsCommand,
        progress: Option<supermooo_media::ffmpeg::Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let voice = command
            .voice_id
            .as_deref()
            .unwrap_or(&command.request.voice_id);
        let language = command
            .language
            .as_deref()
            .or(command.request.language.as_deref());
        let action = command.action;
        let result: AppResult<Value> = match action {
            TtsAction::PreviewFile => {
                let source = command.source_path.ok_or("Chọn file audio để nghe.")?;
                let info = self.probe.probe(&source, cancel).await?;
                let audio = info
                    .audio
                    .ok_or("File lịch sử không có âm thanh để nghe.")?;
                let preview = if info.container.as_deref() == Some("wav")
                    && audio.codec == "pcm_s16le"
                    && audio.channels <= 2
                {
                    source.clone()
                } else {
                    let preview = self
                        .paths
                        .cache("preview")
                        .join(format!("history-{}.wav", platform::new_id()?));
                    let mut job = supermooo_media::ffmpeg::FfmpegJob::new(
                        vec![
                            "-i".into(),
                            source.as_os_str().to_owned(),
                            "-vn".into(),
                            "-ac".into(),
                            "2".into(),
                            "-ar".into(),
                            "44100".into(),
                            "-c:a".into(),
                            "pcm_s16le".into(),
                        ],
                        Some(preview.clone()),
                        Some(info.duration_seconds),
                        "Chuẩn bị WAV nghe thử",
                    );
                    job.light = info.duration_seconds <= 15.0;
                    self.ffmpeg.run(job, progress, cancel).await?;
                    preview
                };
                Ok(serde_json::json!({"path":source,"previewPath":preview}))
            }
            TtsAction::ProcessAudio => {
                self.execute_audio_process(
                    command.audio_request.ok_or("Thiếu yêu cầu xử lý audio.")?,
                    progress,
                    cancel,
                )
                .await
            }
            TtsAction::RvcImport => {
                let model = command
                    .rvc_model_path
                    .ok_or("Chọn file .pth để nhập model RVC.")?;
                if !model.is_file()
                    || model
                        .extension()
                        .is_none_or(|e| !e.eq_ignore_ascii_case("pth"))
                {
                    return Err("Model RVC phải là file .pth có thật.".into());
                }
                let index = command.rvc_index_path;
                if index.as_ref().is_some_and(|p| {
                    !p.is_file()
                        || p.extension()
                            .is_none_or(|e| !e.eq_ignore_ascii_case("index"))
                }) {
                    return Err("Index RVC phải là file .index có thật.".into());
                }
                let folder = self.paths.models.join("rvc");
                let filename = model.file_stem().ok_or("Thiếu tên model RVC.")?;
                let mut model_name = filename.to_os_string();
                model_name.push(".pth");
                let mut index_name = filename.to_os_string();
                index_name.push(".index");
                let target = folder.join(model_name);
                let target_index = folder.join(index_name);
                let (name, indexed) = (filename.to_string_lossy().into_owned(), index.is_some());
                let imported_index = indexed.then(|| target_index.clone());
                let token = cancel.clone();
                let imported=tokio::task::spawn_blocking(move || -> AppResult<std::path::PathBuf> {
                    use std::io::Write;
                    token.check()?;
                    if target.exists() || (indexed && target_index.exists()){return Err("Model hoặc index cùng tên đã có; đổi tên file nguồn trước khi nhập để giữ bản cũ.".into());}
                    let work=supermooo_media::overlay::TemporaryDirectory::new_in(&folder,"aivs-rvc-import")?;
                    let copy=|source:&std::path::Path,dest:&std::path::Path| -> AppResult<()> {
                        let mut input=std::fs::File::open(source)?;let mut output=std::fs::File::create(dest)?;
                        let mut block=vec![0;1024*1024];
                        loop {use std::io::Read;token.check()?;let count=input.read(&mut block)?;if count==0{break;}output.write_all(&block[..count])?;}
                        output.sync_all()?;Ok(())
                    };
                    let staged=work.path().join("model.pth");copy(&model,&staged)?;
                    let staged_index=work.path().join("model.index");if let Some(index)=index {copy(&index,&staged_index)?;}
                    token.check()?;std::fs::create_dir_all(&folder)?;
                    std::fs::hard_link(&staged,&target)?;
                    if indexed {
                        std::fs::hard_link(&staged_index,&target_index).map_err(|error|format!("Model đã nhập nhưng chưa nhập được index: {error}"))?;
                    }
                    Ok(target)
                }).await??;
                Ok(
                    serde_json::json!({"rvcImported":true,"model":{"name":name,"modelPath":imported,"indexPath":imported_index}}),
                )
            }
            TtsAction::RvcStatus => {
                let capabilities = self.ai.capabilities(cancel).await?;
                let capability = capabilities.voice_conversion.unwrap_or_default();
                let models = if capability.available {
                    self.ai.list_voice_models(supermooo_ai::worker::proto::ListVoiceModelsRequest{models_dir:self.paths.models.join("rvc").to_string_lossy().into_owned()},cancel).await?.models.into_iter().map(|model|serde_json::json!({"name":model.name,"modelPath":model.model_path,"indexPath":model.index_path})).collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                Ok(
                    serde_json::json!({"rvcAvailable":capability.available,"reason":capability.reason,"models":models}),
                )
            }
            TtsAction::RvcConvert => {
                let input = command.source_path.ok_or("Thiếu audio nguồn RVC.")?;
                let model = command.rvc_model_path.ok_or("Chọn model RVC .pth.")?;
                if !input.is_file() || !model.is_file() {
                    return Err("Không tìm thấy audio hoặc model RVC.".into());
                }
                if model
                    .extension()
                    .is_none_or(|extension| !extension.eq_ignore_ascii_case("pth"))
                {
                    return Err("Model RVC phải là file .pth.".into());
                }
                if !(-24..=24).contains(&command.rvc_pitch) {
                    return Err("Cao độ RVC từ -24 đến 24 nửa cung.".into());
                }
                let index = command
                    .rvc_index_path
                    .map(std::path::absolute)
                    .transpose()?;
                if index.as_ref().is_some_and(|p| {
                    !p.is_file()
                        || p.extension()
                            .is_none_or(|extension| !extension.eq_ignore_ascii_case("index"))
                }) {
                    return Err("Index RVC phải là file .index có thật.".into());
                }
                let output = std::path::absolute(&command.request.output_path)?;
                if output
                    .extension()
                    .is_none_or(|ext| !ext.eq_ignore_ascii_case("wav"))
                {
                    return Err("Audio RVC cần xuất WAV.".into());
                }
                let mut inputs = vec![input.as_path(), model.as_path()];
                if let Some(index) = &index {
                    inputs.push(index);
                }
                supermooo_media::stage::protect_output(&output, &inputs)?;
                let capability = self
                    .ai
                    .capabilities(cancel)
                    .await?
                    .voice_conversion
                    .unwrap_or_default();
                if !capability.available {
                    return Err(format!("RVC chưa khả dụng: {}", capability.reason).into());
                }
                let prepared = self.wav.prepare(&input, 44100, cancel).await?;
                let work =
                    supermooo_media::overlay::TemporaryDirectory::new(&self.paths, "aivs-rvc")?;
                let converted = work.path().join("converted.wav");
                tokio::fs::create_dir_all(output.parent().ok_or("Thiếu thư mục xuất RVC.")?)
                    .await?;
                let mut completed = false;
                self.ai
                    .convert_voice_events(
                        supermooo_ai::worker::proto::VoiceConvertRequest {
                            input_path: prepared.path.to_string_lossy().into_owned(),
                            output_path: converted.to_string_lossy().into_owned(),
                            model_path: std::path::absolute(model)?.to_string_lossy().into_owned(),
                            index_path: index
                                .map(|path| path.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                            pitch_semitones: command.rvc_pitch,
                            f0_method: "rmvpe".into(),
                            index_rate: 0.5,
                            device: String::new(),
                        },
                        cancel,
                        |event| {
                            match event.event {
                                Some(supermooo_ai::worker::proto::task_event::Event::Progress(
                                    value,
                                )) => {
                                    if let Some(progress) = &progress {
                                        progress(value.fraction, &value.message);
                                    }
                                }
                                Some(
                                    supermooo_ai::worker::proto::task_event::Event::Completed(
                                        value,
                                    ),
                                ) => {
                                    if !converted
                                        .to_string_lossy()
                                        .eq_ignore_ascii_case(&value.output_path)
                                    {
                                        return Err(
                                            "Worker trả file RVC không đúng đường dẫn.".into()
                                        );
                                    }
                                    completed = true;
                                }
                                None => return Err("Worker trả sự kiện RVC rỗng.".into()),
                            }
                            Ok(())
                        },
                    )
                    .await?;
                if !completed || !converted.is_file() {
                    return Err("Worker chưa hoàn tất chuyển giọng RVC.".into());
                }
                let info = self.probe.probe(&converted, cancel).await?;
                if info.audio.is_none()
                    || !info.duration_seconds.is_finite()
                    || info.duration_seconds <= 0.05
                {
                    return Err("Worker trả audio RVC không hợp lệ.".into());
                }
                self.ffmpeg
                    .run(
                        supermooo_media::ffmpeg::FfmpegJob::new(
                            vec![
                                "-i".into(),
                                converted.as_os_str().to_owned(),
                                "-vn".into(),
                                "-ac".into(),
                                "2".into(),
                                "-ar".into(),
                                "44100".into(),
                                "-c:a".into(),
                                "pcm_s16le".into(),
                            ],
                            Some(output.clone()),
                            Some(info.duration_seconds),
                            "Hoàn tất audio RVC",
                        ),
                        progress,
                        cancel,
                    )
                    .await?;
                Ok(
                    serde_json::json!({"path":output,"previewPath":output,"provider":"rvc","durationSeconds":info.duration_seconds}),
                )
            }
            TtsAction::TalkshowProjects => {
                let store = supermooo_data::projects::ProjectStore::new(self.database.clone());
                let rows = tokio::task::spawn_blocking(move || store.list("talkshow")).await??;
                Ok(
                    serde_json::json!({"talkshowProjects":rows.into_iter().map(|row|serde_json::json!({"name":row.name,"folder":row.folder})).collect::<Vec<_>>()}),
                )
            }
            TtsAction::TalkshowOpen => {
                let folder = command.source_path.ok_or("Chọn dự án Talkshow để mở.")?;
                let store = supermooo_data::projects::ProjectStore::new(self.database.clone());
                let request = tokio::task::spawn_blocking(
                    move || -> AppResult<supermooo_workflows::talkshow::TalkshowRequest> {
                        let record = store
                            .by_folder(&folder.to_string_lossy())?
                            .filter(|record| record.kind == "talkshow")
                            .ok_or("Không tìm thấy dự án Talkshow.")?;
                        let state = serde_json::Value::Object(record.state);
                        let project = supermooo_data::settings::field(&state, "project")
                            .ok_or("Dự án chưa có cấu hình Talkshow.")?;
                        let stem = folder
                            .file_name()
                            .ok_or("Thiếu tên thư mục dự án Talkshow.")?;
                        let parent = folder.parent().ok_or("Thiếu thư mục xuất Talkshow.")?;
                        let mut number = 0;
                        let output = loop {
                            let mut name = stem.to_os_string();
                            if number > 0 {
                                name.push(format!("_{number}"));
                            }
                            name.push(".mp4");
                            let path = parent.join(name);
                            if !path.exists()
                                && !path.with_extension("srt").exists()
                                && !supermooo_media::ffmpeg::partial_path(&path).exists()
                            {
                                break path;
                            }
                            number += 1;
                        };
                        supermooo_workflows::talkshow::TalkshowRequest::from_project(
                            project, output,
                        )
                    },
                )
                .await??;
                Ok(serde_json::json!({"talkshowRequest":request}))
            }
            TtsAction::TalkshowLessons => {
                let request = command.talkshow_script.unwrap_or_default();
                let lessons =
                    supermooo_data::channel_lessons::ChannelLessons::new(self.database.clone());
                let value=tokio::task::spawn_blocking(move || ->AppResult<Value>{Ok(serde_json::json!({"lessonChannels":lessons.channels()?,"lessonPrompt":if request.apply_lessons{Some(lessons.prompt(request.lesson_destination_id.as_deref())?)}else{None}}))}).await??;
                Ok(value)
            }
            TtsAction::TalkshowScript => {
                let mut request = command
                    .talkshow_script
                    .ok_or("Thiếu yêu cầu viết kịch bản Talkshow.")?;
                let store = self.settings.clone();
                let lessons =
                    supermooo_data::channel_lessons::ChannelLessons::new(self.database.clone());
                let (apply, destination) =
                    (request.apply_lessons, request.lesson_destination_id.clone());
                let (custom, learned, warnings) =
                    tokio::task::spawn_blocking(move || -> AppResult<(String, String,Vec<String>)> {
                        let value = store.get("prompts.script")?;
                        let custom = supermooo_data::settings::field(&value, "Talkshow")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .into();
                        let (learned,warnings) = if apply {
                            match lessons.prompt(destination.as_deref()) {
                                Ok(prompt)=>(prompt.instruction,Vec::new()),
                                Err(error)=>(String::new(),vec![format!("Không đọc được bài học từ kênh; viết tiếp không có bài học: {error}")]),
                            }
                        } else {
                            (String::new(),Vec::new())
                        };
                        Ok((custom, learned,warnings))
                    })
                    .await??;
                if !learned.is_empty() {
                    request.lessons = Some(match request.lessons {
                        Some(existing) if !existing.trim().is_empty() => {
                            format!("{existing}\n\n{learned}")
                        }
                        _ => learned,
                    });
                }
                let turns = supermooo_workflows::talkshow::generate_script(
                    &self.llm, &custom, &request, progress, cancel,
                )
                .await?;
                Ok(
                    serde_json::json!({"talkshowScript":supermooo_workflows::talkshow::format_script(&turns),"turns":turns,"warnings":warnings}),
                )
            }
            TtsAction::TalkshowModels => {
                let request = command.talkshow_script.unwrap_or_default();
                let provider = match request.provider {
                    Some(provider) => provider,
                    None => self.llm.models_settings().await?.text_provider,
                };
                let models = self.llm.list_models(&provider, cancel).await?;
                Ok(serde_json::json!({"talkshowModels":models}))
            }
            TtsAction::Talkshow => {
                let request = command.talkshow_request.ok_or("Thiếu kịch bản Talkshow.")?;
                supermooo_workflows::talkshow::validate(&request)?;
                let encoder = self
                    .encoders
                    .select(&self.resources.plan.encoder, cancel)
                    .await?;
                let result = supermooo_workflows::talkshow::execute(
                    &self.paths,
                    &self.tts,
                    &self.ffmpeg,
                    &request,
                    encoder,
                    progress,
                    cancel,
                )
                .await?;
                let (database, project, output) =
                    (self.database.clone(), request.clone(), result.path.clone());
                tokio::task::spawn_blocking(move || -> AppResult<()> {
                    let turns = if project.turns.is_empty() {supermooo_workflows::talkshow::parse(&project.script,f64::from(project.pause_ms)/1000.0)?} else {project.turns.clone()};
                    let known = serde_json::json!({"title":project.title,"language":project.language,"turns":turns,
                        "host":{"voiceId":project.voice_a,"speed":project.speed_a},"guest":{"voiceId":project.voice_b,"speed":project.speed_b},
                        "stage":project.stage_path,"scenery":project.scenery_path,"music":project.music_path.as_ref().map(|p|p.to_string_lossy()).unwrap_or_default(),"musicVolume":project.music_volume,"height":project.height,
                        "captions":project.captions,"screenKey":project.screen_key,"export":project.export,"outputFolder":output.parent()});
                    let mut metadata=project.project_metadata;metadata.extend(known.as_object().ok_or("Cấu hình Talkshow không hợp lệ.")?.clone());let state=serde_json::Value::Object(metadata);
                    supermooo_data::projects::ProjectStore::new(database).update("talkshow",&project.title,&output.with_extension("").to_string_lossy(),|values| {values.insert("project".into(),state); values.insert("outputVideo".into(),output.to_string_lossy().into_owned().into()); Ok(())})
                }).await??;
                Ok(serde_json::to_value(result)?)
            }
            TtsAction::TalkshowPreview => {
                let request = command.talkshow_request.ok_or("Thiếu sân khấu Talkshow.")?;
                let (stage, scenery) =
                    supermooo_workflows::talkshow::stage_paths(&self.paths, &request)?;
                let path = self
                    .paths
                    .cache("frames")
                    .join(format!("talkshow-{}.png", platform::new_id()?));
                let path = supermooo_media::stage::preview(
                    &self.ffmpeg,
                    &stage,
                    &scenery,
                    request.screen_key,
                    path,
                    cancel,
                )
                .await?;
                Ok(serde_json::json!({"previewPath":path}))
            }
            TtsAction::Studio => Ok(serde_json::to_value(
                supermooo_workflows::tts_studio::synthesize_script(
                    &self.paths,
                    &self.tts,
                    &self.ffmpeg,
                    &command
                        .studio_request
                        .ok_or("Thiếu kịch bản phòng thu giọng.")?,
                    progress,
                    cancel,
                )
                .await?,
            )?),
            TtsAction::Clone => Ok(serde_json::to_value(
                self.tts
                    .clone_voice(
                        &command.clone_request.ok_or("Thiếu thông tin mẫu clone.")?,
                        cancel,
                    )
                    .await?,
            )?),
            TtsAction::DeleteClone => {
                self.tts.delete_clone(voice, cancel).await?;
                Ok(serde_json::json!({"deleted":voice}))
            }
            TtsAction::Synthesize => Ok(serde_json::to_value(
                self.tts
                    .synthesize(&command.request, command.tone, cancel)
                    .await?,
            )?),
            TtsAction::Preview => Ok(serde_json::to_value(
                self.tts
                    .preview(voice, language, command.tone, cancel)
                    .await?,
            )?),
            TtsAction::Warm => {
                self.tts.warm(voice, language, cancel).await?;
                Ok(serde_json::json!({"warmed":true}))
            }
            TtsAction::Status => Ok(serde_json::to_value(
                self.tts.native.runtime.status().await?,
            )?),
            TtsAction::Voices => Ok(serde_json::to_value(
                self.tts_voices(command.family.as_deref(), language, cancel)
                    .await?,
            )?),
            TtsAction::Route => {
                let (provider, voice) = self.tts.route(voice, language, cancel).await?;
                Ok(serde_json::json!({"provider":provider,"voiceId":voice}))
            }
            TtsAction::SaveTone => {
                let (tts, voice, tone) = (
                    self.tts.clone(),
                    voice.to_owned(),
                    command.tone.unwrap_or_default(),
                );
                tokio::task::spawn_blocking(move || tts.save_tone(&voice, tone)).await??;
                Ok(serde_json::json!({"saved":true}))
            }
        };
        let result = result?;
        if matches!(
            action,
            TtsAction::Studio | TtsAction::Synthesize | TtsAction::Talkshow | TtsAction::RvcConvert
        ) && let Some(path) = result.get("path").and_then(Value::as_str)
        {
            self.register_outputs(
                vec![std::path::PathBuf::from(path)],
                if matches!(action, TtsAction::Talkshow) {
                    "talkshow"
                } else if matches!(action, TtsAction::RvcConvert) {
                    "voice"
                } else {
                    "tts"
                },
                cancel,
            )
            .await?;
        }
        Ok(result)
    }
    pub fn load_tts_history(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        revision: u64,
        events: Events,
    ) {
        let files = self.files.clone();
        runtime.spawn_blocking(move || {
            let result = files.query(Some(&["output"]), None, 200, 0).map(|rows| {
                rows.into_iter()
                    .filter(|row| {
                        row.operation
                            .as_deref()
                            .is_some_and(|op| ["tts", "voice", "audio"].contains(&op))
                    })
                    .collect()
            });
            events.send(Event::TtsHistory(
                revision,
                result.map_err(|error| error.to_string()),
            ));
        });
    }
    pub fn load_tts_voices(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        owner: VoiceListOwner,
        revision: u64,
        family: Option<String>,
        language: Option<String>,
        events: Events,
    ) -> AppResult<String> {
        let id = platform::new_id()?;
        let cancel = Cancellation::default();
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), cancel.clone());
        let operation_id = id.clone();
        let backend = self.clone();
        runtime.spawn(async move {
            let result = backend
                .tts_voices(family.as_deref(), language.as_deref(), &cancel)
                .await;
            backend
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&operation_id);
            events.send(Event::TtsVoices(
                owner,
                revision,
                result.map_err(|error| error.to_string()),
            ));
        });
        Ok(id)
    }
    pub fn submit_tts(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: TtsCommand,
        screen: &'static str,
        events: Events,
    ) -> AppResult<String> {
        let studio = matches!(command.action, TtsAction::Studio);
        let audio = matches!(
            command.action,
            TtsAction::ProcessAudio | TtsAction::RvcConvert
        );
        let preview_file = matches!(command.action, TtsAction::PreviewFile);
        let talkshow = matches!(command.action, TtsAction::Talkshow);
        let script = matches!(command.action, TtsAction::TalkshowScript);
        let script_paid = if script {
            let provider = match command
                .talkshow_script
                .as_ref()
                .and_then(|s| s.provider.clone())
            {
                Some(provider) => provider,
                None => supermooo_data::settings::field(
                    &self.settings.get("ai.models")?,
                    "TextProvider",
                )
                .and_then(Value::as_str)
                .unwrap_or("gemini")
                .to_owned(),
            };
            !["local", "bundled"].contains(&provider.as_str())
        } else {
            false
        };
        let manual = script_paid
            || [
                command
                    .studio_request
                    .as_ref()
                    .map(|request| request.voice_id.as_str()),
                command.voice_id.as_deref(),
                command
                    .talkshow_request
                    .as_ref()
                    .map(|request| request.voice_a.as_str()),
                command
                    .talkshow_request
                    .as_ref()
                    .map(|request| request.voice_b.as_str()),
                Some(command.request.voice_id.as_str()),
            ]
            .into_iter()
            .flatten()
            .any(|voice| {
                supermooo_ai::tts::routing::provider_for(voice)
                    .is_some_and(supermooo_ai::tts::cloud::is_cloud)
            });
        let title = command
            .title
            .clone()
            .unwrap_or_else(|| command.action.label().into());
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: Self::tts_job_type().into(),
                title,
                payload: serde_json::to_value(command)?,
                lane: if studio || audio || preview_file || talkshow {
                    JobLane::Media
                } else {
                    JobLane::AiWorker
                },
                priority: if studio || audio || talkshow || script {
                    supermooo_core::jobs::priority::NORMAL
                } else {
                    supermooo_core::jobs::priority::INTERACTIVE
                },
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some(format!("screen:{screen}")),
            },
            manual,
            events,
        )
    }
}
