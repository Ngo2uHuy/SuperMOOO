use super::Backend;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, future::Future, path::PathBuf, pin::Pin, sync::Arc};
use supermooo_core::{AppResult, pipelines::StepOutput};
use supermooo_data::Database;
use supermooo_infrastructure::{
    cancellation::Cancellation,
    pipelines::{PipelineStep, StepContext, decode_options},
};
use supermooo_media::probe::MediaProbe;
use supermooo_publishing::{
    drafts::LibraryMetadata,
    oauth_connect::OAuthConnectService,
    reup_delivery::{self, VideoDelivery},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Options {
    pub mode: String,
    pub destination_ids: Vec<String>,
    pub title: String,
    pub caption: String,
    pub privacy: String,
    pub delay_minutes: i64,
    pub spacing_minutes: i64,
    pub daily_limit: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mode: "review".into(),
            destination_ids: Vec::new(),
            title: String::new(),
            caption: String::new(),
            privacy: "private".into(),
            delay_minutes: 0,
            spacing_minutes: 10,
            daily_limit: 20,
        }
    }
}

fn parse(value: Value) -> AppResult<Options> {
    if !value.is_object() {
        return Err("Cấu hình đăng bài phải là đối tượng JSON.".into());
    }
    let mut options: Options = decode_options(value)?;
    let mut seen = HashSet::new();
    options.destination_ids = options
        .destination_ids
        .iter()
        .map(|id| id.trim())
        .filter(|id| !id.is_empty() && seen.insert(*id))
        .map(str::to_owned)
        .collect();
    if !(1..=50).contains(&options.destination_ids.len()) {
        return Err("Chọn từ 1 đến 50 kênh đích.".into());
    }
    if !matches!(options.mode.as_str(), "review" | "automatic") {
        return Err("Chế độ đăng phải là review hoặc automatic.".into());
    }
    if !matches!(options.privacy.as_str(), "private" | "unlisted" | "public") {
        return Err("Quyền riêng tư phải là private, unlisted hoặc public.".into());
    }
    if !(0..=10080).contains(&options.delay_minutes)
        || !(1..=10080).contains(&options.spacing_minutes)
        || !(1..=1000).contains(&options.daily_limit)
    {
        return Err("Kiểm tra độ trễ, khoảng cách bài hoặc giới hạn ngày.".into());
    }
    if options.title.encode_utf16().count() > 100 || options.caption.encode_utf16().count() > 5000 {
        return Err("Tiêu đề tối đa 100 ký tự, mô tả tối đa 5.000 ký tự.".into());
    }
    Ok(options)
}

pub(super) fn validate(backend: &Backend, value: Option<&Value>) -> AppResult<()> {
    if let Some(value) = value {
        let options = parse(value.clone())?;
        reup_delivery::validate_workflow_destinations(&backend.database, &options.destination_ids)?;
    }
    Ok(())
}

pub(super) struct DeliverStep {
    database: Database,
    probe: Arc<MediaProbe>,
    oauth: Arc<OAuthConnectService>,
}

impl DeliverStep {
    pub(super) fn new(backend: &Backend) -> Self {
        Self {
            database: backend.database.clone(),
            probe: backend.probe.clone(),
            oauth: backend.oauth.clone(),
        }
    }
}

impl PipelineStep for DeliverStep {
    fn kind(&self) -> &'static str {
        "deliver"
    }

    fn execute<'a>(
        &'a self,
        context: StepContext<'a>,
        options: Value,
        cancel: &'a Cancellation,
    ) -> Pin<Box<dyn Future<Output = AppResult<StepOutput>> + Send + 'a>> {
        Box::pin(async move {
            let options = parse(options)?;
            let paths = context
                .state
                .get("videos")
                .or_else(|| context.state.get("video"))
                .ok_or("Không tìm thấy video thành phẩm để xếp lịch đăng.")?;
            let mut seen = HashSet::new();
            let paths = paths
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(std::path::absolute)
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .filter(|path| seen.insert(path.to_string_lossy().to_lowercase()))
                .collect::<Vec<_>>();
            if !(1..=50).contains(&paths.len()) {
                return Err("Lịch đăng nhận từ 1 đến 50 video đã xuất.".into());
            }
            let title = [
                Some(options.title.as_str()),
                context.state.get("seoTitle").map(String::as_str),
                context.input["name"].as_str(),
            ]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|value| !value.is_empty());
            let caption = if options.caption.trim().is_empty() {
                context.state.get("seoCaption").map_or("", String::as_str)
            } else {
                options.caption.as_str()
            };
            let mut warnings = supermooo_workflows::voice_steps::read_warnings(context.state)?;
            let mut publications = Vec::<String>::new();
            for (slot, path) in paths.iter().enumerate() {
                cancel.check()?;
                (context.progress)(slot as f64 / paths.len() as f64, "Xếp lịch đăng");
                let media = self.probe.probe(path, cancel).await?;
                let (width, height) = media.display_size();
                if width <= 0
                    || height <= 0
                    || !media.duration_seconds.is_finite()
                    || media.duration_seconds <= 0.0
                {
                    return Err(
                        "Video thành phẩm thiếu hình hoặc thời lượng để xếp lịch đăng.".into(),
                    );
                }
                let metadata = LibraryMetadata {
                    title: title.filter(|value| !value.is_empty()).map_or_else(
                        || {
                            path.file_stem()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned()
                        },
                        str::to_owned,
                    ),
                    caption: (!caption.is_empty()).then(|| caption.to_owned()),
                    duration_ms: Some((media.duration_seconds * 1000.0).round() as i64),
                    width: Some(width),
                    height: Some(height),
                    pipeline: true,
                    ..Default::default()
                };
                let (database, oauth, options, cancel, job, path) = (
                    self.database.clone(),
                    self.oauth.clone(),
                    options.clone(),
                    cancel.clone(),
                    context.job_id.to_owned(),
                    PathBuf::from(path),
                );
                let result = tokio::task::spawn_blocking(move || {
                    reup_delivery::schedule_workflow(
                        &database,
                        VideoDelivery {
                            path: &path,
                            project_id: &job,
                            destinations: &options.destination_ids,
                            metadata,
                            privacy: &options.privacy,
                            automatic: options.mode == "automatic",
                            earliest: None,
                            delay_minutes: options.delay_minutes,
                            spacing_minutes: options.spacing_minutes,
                            daily_limit: options.daily_limit,
                        },
                        slot,
                        oauth.breaker(),
                        &cancel,
                    )
                })
                .await??;
                if let Some(quality) = result["quality"].as_str() {
                    warnings.push(format!(
                        "Thành phẩm có lỗi kiểm tra; bài đăng chờ duyệt: {quality}"
                    ));
                }
                publications.extend(serde_json::from_value::<Vec<String>>(
                    result["publicationIds"].clone(),
                )?);
            }
            Ok(StepOutput {
                values: [
                    ("deliveries".into(), publications.len().to_string()),
                    (
                        "publicationIds".into(),
                        serde_json::to_string(&publications)?,
                    ),
                    ("warnings".into(), warnings.join("\n")),
                ]
                .into_iter()
                .collect(),
                files: Vec::new(),
            })
        })
    }
}
