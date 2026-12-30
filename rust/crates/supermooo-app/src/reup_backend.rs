use super::{Backend, Events};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    ffmpeg::Progress,
    reup::{self, ReupRenderer},
};
use supermooo_workflows::reup::{ReupRequest, ReupServices};

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReupAction {
    #[default]
    Run,
    Presets,
    ApplyPreset,
    Graph,
    Render,
    Frame,
    Preview,
    Library,
    Fonts,
    Projects,
    OpenProject,
    SaveProject,
    Info,
}
impl ReupAction {
    pub(super) fn is_operation(self) -> bool {
        matches!(
            self,
            Self::Frame
                | Self::Preview
                | Self::Graph
                | Self::Library
                | Self::Fonts
                | Self::Projects
                | Self::OpenProject
                | Self::SaveProject
                | Self::Info
        )
    }
    fn label(self) -> &'static str {
        match self {
            Self::Frame => "Khung xem trước Reup",
            Self::Library => "Video đã tải",
            Self::Fonts => "Danh sách font",
            Self::Projects => "Danh sách dự án Reup",
            Self::OpenProject => "Mở dự án Reup",
            Self::SaveProject => "Lưu hồ sơ Reup",
            Self::Info => "Thông tin video nguồn",
            _ => "Xem trước Reup",
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReupCommand {
    pub action: ReupAction,
    #[serde(flatten)]
    pub request: ReupRequest,
    pub preset_id: String,
    pub output_path: PathBuf,
    pub at: f64,
    pub seconds: f64,
    pub query: String,
    pub project_folder: PathBuf,
}
impl Backend {
    pub fn submit_reup(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        mut request: ReupRequest,
        owner: &'static str,
        events: Events,
    ) -> AppResult<String> {
        request.source = request.source.trim().into();
        supermooo_workflows::reup::validate(&request)?;
        super::delivery_backend::validate(self, request.delivery.as_ref())?;
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: "rust.reup".into(),
                title: format!(
                    "Reup: {}",
                    if request.name.is_empty() {
                        request.source.as_str()
                    } else {
                        &request.name
                    }
                ),
                payload: serde_json::to_value(request)?,
                lane: JobLane::Media,
                priority: priority::NORMAL,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some(format!("screen:{owner}")),
            },
            false,
            events,
        )
    }
    pub fn submit_reup_operation(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: ReupCommand,
        events: Events,
    ) -> AppResult<String> {
        if !command.action.is_operation() {
            return Err("Dùng pipeline Reup để xuất video.".into());
        }
        if matches!(
            command.action,
            ReupAction::Frame | ReupAction::Preview | ReupAction::Graph | ReupAction::SaveProject
        ) {
            command.request.profile.validate()?;
        }
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: "rust.reup.operation".into(),
                title: command.action.label().into(),
                payload: serde_json::to_value(command)?,
                lane: JobLane::Media,
                priority: priority::INTERACTIVE,
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S06".into()),
            },
            false,
            events,
        )
    }
    pub(super) async fn execute_reup_job(
        &self,
        mut request: ReupRequest,
        job_id: &str,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let (repository, id) = (self.jobs.clone(), job_id.to_owned());
        let prior = tokio::task::spawn_blocking(move || repository.steps(&id)).await??;
        if prior.is_empty() {
            supermooo_workflows::reup::validate(&request)?;
            super::delivery_backend::validate(self, request.delivery.as_ref())?;
        }
        let restored = prior
            .iter()
            .rev()
            .find(|s| s.status == "Succeeded")
            .and_then(|s| s.state_json.as_deref())
            .map(serde_json::from_str::<supermooo_core::pipelines::PipelineSnapshot>)
            .transpose()?
            .map(|s| s.state);
        let configured = restored
            .as_ref()
            .and_then(|s| s.get("outputDir"))
            .map(PathBuf::from)
            .or_else(|| request.output_folder.clone());
        if request.name.trim().is_empty() {
            request.name = Path::new(&request.source)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
        }
        request.name = supermooo_workflows::youtube::safe_name(&request.name, 0);
        let (paths, settings, database, source, name) = (
            self.paths.clone(),
            self.settings.clone(),
            self.database.clone(),
            request.source.clone(),
            request.name.clone(),
        );
        let (folder, download_root) = tokio::task::spawn_blocking(move || -> AppResult<_> {
            static FOLDERS: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _guard = FOLDERS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let value = settings.get("paths")?;
            let root =
                supermooo_data::settings::field(&value, "OutputRoot").and_then(Value::as_str);
            let folder = match configured {
                Some(p) => std::path::absolute(p)?,
                None if !supermooo_workflows::review_pipeline::is_url(&source) => {
                    supermooo_workflows::projects::ProjectIndex::new(
                        paths.clone(),
                        database.clone(),
                    )
                    .folder_for("reup", Path::new(&source))?
                }
                None => paths.output_root(root)?.join("Reup").join(&name),
            };
            std::fs::create_dir_all(&folder)?;
            let store = supermooo_data::projects::ProjectStore::new(database);
            store.update_matching_kind("reup", &name, &folder.to_string_lossy(), |state| {
                if !state.contains_key("source") {
                    state.insert("source".into(), source.into());
                }
                Ok(())
            })?;
            Ok((folder, paths.download_root(root)?))
        })
        .await??;
        request.output_folder = Some(folder.clone());
        if request.output_name.is_empty() {
            let template = &request.profile.output.file_name_template;
            let date = chrono::Local::now().format("%Y%m%d").to_string();
            let mut name = String::new();
            let mut cursor = 0;
            while let Some(at) = template[cursor..].find('{').map(|i| i + cursor) {
                name.push_str(&template[cursor..at]);
                let Some(end) = template[at..].find('}').map(|i| i + at) else {
                    cursor = at;
                    break;
                };
                let key = &template[at + 1..end];
                name.push_str(if key.eq_ignore_ascii_case("name") {
                    &request.name
                } else if key.eq_ignore_ascii_case("preset") {
                    &request.profile.preset_id
                } else if key.eq_ignore_ascii_case("date") {
                    &date
                } else {
                    &template[at..=end]
                });
                cursor = end + 1;
            }
            name.push_str(&template[cursor..]);
            request.output_name =
                format!("{}.mp4", supermooo_workflows::youtube::safe_name(&name, 0));
        }
        let encoder = self
            .encoders
            .select(&request.profile.output.encoder, cancel)
            .await?;
        let mut result = supermooo_workflows::reup::run(
            ReupServices {
                paths: self.paths.clone(),
                ffmpeg: self.ffmpeg.clone(),
                probe: self.probe.clone(),
                tts: self.tts.clone(),
                cleanup: self.cleanup.clone(),
                downloader: self.downloader.clone(),
                download_root,
                encoder,
                delivery: Arc::new(super::delivery_backend::DeliverStep::new(self)),
            },
            self.jobs.clone(),
            self.settings.clone(),
            job_id,
            &request,
            progress,
            cancel,
        )
        .await?;
        self.register_outputs(vec![result.path.clone()], "reup", cancel)
            .await?;
        let (database, name, source, path, profile) = (
            self.database.clone(),
            request.name,
            result.source.clone(),
            result.path.clone(),
            request.profile,
        );
        let indexed = tokio::task::spawn_blocking(move || {
            supermooo_data::projects::ProjectStore::new(database).update_matching_kind(
                "reup",
                &name,
                &folder.to_string_lossy(),
                |state| {
                    state.insert(
                        "source".into(),
                        source.to_string_lossy().into_owned().into(),
                    );
                    state.insert("reupProfile".into(), serde_json::to_value(profile)?);
                    state.insert("video".into(), path.to_string_lossy().into_owned().into());
                    Ok(())
                },
            )
        })
        .await??;
        if !indexed {
            result.warnings.push(
                "Video đã xuất; giữ nguyên chỉ mục vì thư mục xuất đang thuộc dự án khác.".into(),
            );
        }
        if supermooo_workflows::review_pipeline::is_url(&request.source) {
            self.register_outputs(vec![result.source.clone()], "download", cancel)
                .await?;
        }
        Ok(serde_json::to_value(result)?)
    }
    pub async fn execute_reup_command(
        self: &Arc<Self>,
        command: ReupCommand,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        if command.action == ReupAction::Run {
            let batch = serde_json::from_value(
                json!({"requests":[{"kind":"reup","request":command.request}]}),
            )?;
            let result = self.run_queue_batch(batch, cancel).await?;
            let job = result["jobs"]
                .as_array()
                .and_then(|j| j.first())
                .ok_or("Hàng đợi không trả kết quả Reup.")?;
            if job["status"] != "Succeeded" {
                return Err(job["error"]
                    .as_str()
                    .or_else(|| job["attemptError"].as_str())
                    .unwrap_or("Tác vụ Reup chưa hoàn tất.")
                    .to_owned()
                    .into());
            }
            return Ok(serde_json::from_str(
                job["resultJson"].as_str().ok_or("Thiếu kết quả Reup.")?,
            )?);
        }
        if command.action == ReupAction::Presets {
            return Ok(serde_json::to_value(reup::presets()?)?);
        }
        if command.action == ReupAction::ApplyPreset {
            return Ok(serde_json::to_value(reup::apply_preset(
                &command.preset_id,
                &command.request.profile,
            )?)?);
        }
        match command.action {
            ReupAction::Library => {
                let files = self.files.clone();
                let query = command.query;
                return tokio::task::spawn_blocking(move || -> AppResult<Value> {
                    let mut rows = files.query(
                        Some(&["download", "output"]),
                        (!query.trim().is_empty()).then_some(query.as_str()),
                        1000,
                        0,
                    )?;
                    rows.retain(|r| {
                        (r.kind == "download" || r.operation.as_deref() == Some("download"))
                            && Path::new(&r.path).is_file()
                            && supermooo_workflows::reup::is_video(Path::new(&r.path))
                    });
                    Ok(serde_json::to_value(rows)?)
                })
                .await?;
            }
            ReupAction::Fonts => {
                return Ok(serde_json::to_value(
                    tokio::task::spawn_blocking(supermooo_core::platform::installed_font_families)
                        .await??,
                )?);
            }
            ReupAction::Info => {
                return Ok(serde_json::to_value(
                    self.probe
                        .probe(Path::new(&command.request.source), cancel)
                        .await?,
                )?);
            }
            ReupAction::Projects => {
                let store = supermooo_data::projects::ProjectStore::new(self.database.clone());
                return tokio::task::spawn_blocking(move||->AppResult<Value>{Ok(serde_json::to_value(store.list("reup")?.into_iter().filter(|p|Path::new(&p.folder).is_dir()).map(|p|json!({"name":p.name,"folder":p.folder,"updatedAt":p.updated_at})).collect::<Vec<_>>())?)}).await?;
            }
            ReupAction::OpenProject | ReupAction::SaveProject => {
                if command.project_folder.as_os_str().is_empty() {
                    return Err("Chọn dự án Reup trước.".into());
                }
                let store = supermooo_data::projects::ProjectStore::new(self.database.clone());
                let folder = std::path::absolute(&command.project_folder)?;
                return tokio::task::spawn_blocking(move||->AppResult<Value>{
                    let project=store.by_folder(&folder.to_string_lossy())?.ok_or("Không tìm thấy dự án Reup.")?;
                    if project.kind!="reup" {return Err("Thư mục đang thuộc dự án khác.".into());}
                    let value=Value::Object(project.state.clone());
                    let source=supermooo_data::settings::field(&value,"source").and_then(Value::as_str).ok_or("Dự án không có thông tin video nguồn.")?;
                    if command.action==ReupAction::SaveProject {
                        command.request.profile.validate()?;
                        let given=&command.request.source;
                        let same=if supermooo_workflows::review_pipeline::is_url(source)||supermooo_workflows::review_pipeline::is_url(given){source==given}else{std::path::absolute(source)?.to_string_lossy().eq_ignore_ascii_case(&std::path::absolute(given)?.to_string_lossy())};
                        if !same {return Err("Video nguồn đã đổi; xuất video để tạo chỉ mục dự án mới.".into());}
                        if !store.update_matching_kind("reup",&project.name,&folder.to_string_lossy(),|state|{state.insert("reupProfile".into(),serde_json::to_value(command.request.profile)?);Ok(())})? {return Err("Chỉ mục dự án đã thay đổi; tải lại danh sách trước khi lưu.".into());}
                        return Ok(json!({"saved":true,"folder":folder}));
                    }
                    let profile=supermooo_data::settings::field(&value,"reupProfile").or_else(||supermooo_data::settings::field(&value,"profile")).filter(|v|!v.is_null()).map(|v|serde_json::from_value::<supermooo_media::reup::ReupEffectProfile>(v.clone())).transpose()?;
                    if let Some(p)=&profile {p.validate()?;}
                    Ok(json!({"source":source,"profile":profile,"folder":folder,"name":project.name}))
                }).await?;
            }
            _ => {}
        }
        let p = &command.request.profile;
        let source = Path::new(&command.request.source);
        let output = &command.output_path;
        let encoder = if matches!(
            command.action,
            ReupAction::Frame | ReupAction::Graph | ReupAction::Preview
        ) {
            supermooo_media::encoder::EncoderProfile::X264
        } else {
            self.encoders.select(&p.output.encoder, cancel).await?
        };
        let renderer = ReupRenderer {
            paths: &self.paths,
            ffmpeg: &self.ffmpeg,
            probe: &self.probe,
            encoder,
        };
        match command.action {
            ReupAction::Graph => {
                let g = renderer.prepare(source, p, false, cancel).await?;
                Ok(
                    json!({"inputArgs":g.input_args.iter().map(|s|s.to_string_lossy()).collect::<Vec<_>>(),"filter":g.filter,"videoLabel":g.video_label,"audioLabel":g.audio_label,"width":g.width,"height":g.height,"durationSeconds":g.duration,"ass":g.ass}),
                )
            }
            ReupAction::Render => {
                let result = renderer.render(source, p, output, None, cancel).await?;
                self.register_outputs(vec![result.path.clone()], "reup", cancel)
                    .await?;
                Ok(serde_json::to_value(result)?)
            }
            ReupAction::Frame => {
                renderer
                    .frame(source, p, command.at, output, cancel)
                    .await?;
                Ok(json!({"path":output,"kind":"frame"}))
            }
            ReupAction::Preview => {
                let result = renderer
                    .preview(
                        source,
                        p,
                        command.at,
                        if command.seconds > 0.0 {
                            command.seconds
                        } else {
                            5.0
                        },
                        output,
                        cancel,
                    )
                    .await?;
                Ok(serde_json::to_value(result)?)
            }
            _ => Err("Thao tác Reup không hợp lệ.".into()),
        }
    }
}
