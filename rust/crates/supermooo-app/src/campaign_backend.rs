use super::{Backend, Event, Events};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_publishing::{
    campaigns::{Plan, Store},
    drafts::{LibraryEntry, LibraryMetadata},
};

pub(super) const JOB: &str = "rust.campaign";

#[derive(Clone, Serialize, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CampaignCommand {
    List,
    Get {
        id: String,
    },
    Save {
        plan: Box<Plan>,
    },
    Status {
        id: String,
        status: String,
    },
    Remove {
        id: String,
    },
    PauseAll,
    Preview {
        plan: Box<Plan>,
        days: i32,
    },
    Run,
    Approvals {
        id: Option<String>,
    },
    Decide {
        ids: Vec<String>,
        approve: bool,
    },
    WebQueue {
        id: String,
        at: Option<i64>,
    },
    WebComplete {
        id: String,
        url: String,
    },
    ApiSchedule {
        id: String,
        at: i64,
        #[serde(default)]
        native: bool,
    },
    ApiCancel {
        id: String,
    },
    ReupApprove {
        id: String,
        acknowledged: bool,
    },
    WorkflowApprove {
        id: String,
        acknowledged: bool,
    },
    WorkflowCancel {
        id: String,
    },
    LibraryList {
        filter: String,
        offset: i64,
    },
    LibraryImport {
        paths: Vec<PathBuf>,
    },
    LibrarySave {
        entry: Box<LibraryEntry>,
    },
}

impl Backend {
    pub fn submit_campaign(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: CampaignCommand,
        events: Events,
    ) -> AppResult<String> {
        let title = match command {
            CampaignCommand::List => "Tải danh sách chiến dịch",
            CampaignCommand::Get { .. } => "Mở chiến dịch",
            CampaignCommand::Save { .. } => "Lưu chiến dịch",
            CampaignCommand::Status { .. } => "Đổi trạng thái chiến dịch",
            CampaignCommand::Remove { .. } => "Xoá chiến dịch",
            CampaignCommand::PauseAll => "Dừng tất cả chiến dịch",
            CampaignCommand::Preview { .. } => "Xem trước lịch chiến dịch",
            CampaignCommand::Run => "Lập lịch chiến dịch",
            CampaignCommand::Approvals { .. } => "Tải bài chờ duyệt",
            CampaignCommand::Decide { approve: true, .. } => "Duyệt bài chiến dịch",
            CampaignCommand::Decide { .. } => "Từ chối bài chiến dịch",
            CampaignCommand::WebQueue { at: Some(_), .. } => "Hẹn giờ đăng thủ công",
            CampaignCommand::WebQueue { .. } => "Chuyển bài sang đăng thủ công",
            CampaignCommand::WebComplete { .. } => "Ghi nhận bài đã đăng thủ công",
            CampaignCommand::ApiSchedule { .. } => "Hẹn giờ đăng qua API",
            CampaignCommand::ApiCancel { .. } => "Huỷ lịch đăng",
            CampaignCommand::ReupApprove { .. } => "Duyệt bài Auto Reup",
            CampaignCommand::WorkflowApprove { .. } => "Duyệt bài workflow",
            CampaignCommand::WorkflowCancel { .. } => "Huỷ bài workflow",
            CampaignCommand::LibraryList { .. } => "Tải kho đăng bài",
            CampaignCommand::LibraryImport { .. } => "Nhập video vào kho đăng bài",
            CampaignCommand::LibrarySave { .. } => "Lưu thông tin video",
        };
        let planning = matches!(
            command,
            CampaignCommand::Preview { .. }
                | CampaignCommand::Run
                | CampaignCommand::LibraryImport { .. }
        );
        let web = matches!(
            command,
            CampaignCommand::WebQueue { .. }
                | CampaignCommand::WebComplete { .. }
                | CampaignCommand::ApiSchedule { .. }
                | CampaignCommand::ApiCancel { .. }
                | CampaignCommand::ReupApprove { .. }
                | CampaignCommand::WorkflowApprove { .. }
                | CampaignCommand::WorkflowCancel { .. }
        );
        let library = matches!(
            command,
            CampaignCommand::LibraryList { .. }
                | CampaignCommand::LibraryImport { .. }
                | CampaignCommand::LibrarySave { .. }
        );
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: title.into(),
                payload: serde_json::to_value(command)?,
                lane: if planning {
                    JobLane::Publish
                } else {
                    JobLane::Media
                },
                priority: if planning {
                    priority::NORMAL
                } else {
                    priority::INTERACTIVE
                },
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some(
                    if web {
                        "screen:S14"
                    } else if library {
                        "screen:S21"
                    } else {
                        "screen:S22"
                    }
                    .into(),
                ),
            },
            false,
            events,
        )
    }

    pub(super) async fn execute_campaign(
        &self,
        command: CampaignCommand,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        if let CampaignCommand::LibraryImport { paths } = command {
            if paths.is_empty() || paths.len() > 200 {
                return Err("Chọn từ 1 đến 200 video để nhập kho.".into());
            }
            let mut ids = Vec::new();
            let mut errors = Vec::new();
            for path in paths {
                cancel.check()?;
                match self
                    .ingest_library_video(path.clone(), LibraryMetadata::default(), cancel)
                    .await
                {
                    Ok(id) => ids.push(id),
                    Err(error) => errors.push(format!("{}: {error}", path.display())),
                }
            }
            cancel.check()?;
            return Ok(json!({"libraryImported":ids,"errors":errors}));
        }
        let store = Store(self.database.clone());
        let drafts = self.drafts.clone();
        let oauth = self.oauth.clone();
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || {
            cancel.check()?;
            match command {
                CampaignCommand::List=>{
                    let (sources,destinations)=store.choices()?;
                    Ok(json!({"campaigns":store.list()?,"sources":sources,"destinations":destinations}))
                }
                CampaignCommand::Get{id}=>Ok(json!({"campaignPlan":store.get(&id)?})),
                CampaignCommand::Save{plan}=>Ok(json!({"campaignSaved":store.save(*plan)?})),
                CampaignCommand::Status{id,status}=>{
                    store.set_status(&id,&status)?;
                    Ok(json!({"campaignStatus":store.get(&id)?.campaign}))
                }
                CampaignCommand::Remove{id}=>{
                    store.remove(&id)?;
                    Ok(json!({"campaignRemoved":id}))
                }
                CampaignCommand::PauseAll=>Ok(json!({"campaignPaused":store.pause_all()?})),
                CampaignCommand::Preview{plan,days}=>Ok(json!({"campaignPreview":store.preview(*plan,days,oauth.breaker(),&cancel)?})),
                CampaignCommand::Run=>Ok(json!({"campaignRun":store.run(oauth.breaker(),&cancel)?})),
                CampaignCommand::Approvals{id}=>Ok(json!({"campaignApprovals":store.approvals(id.as_deref())?})),
                CampaignCommand::Decide{ids,approve}=>Ok(json!({"campaignDecision":store.decide(ids,approve,oauth.breaker(),&cancel)?})),
                CampaignCommand::WebQueue{id,at}=>{
                    drafts.queue_web(&id,at)?;
                    Ok(json!({"webPublication":id,"message":if at.is_some(){"Đã hẹn giờ đăng thủ công."}else{"Bài đã chuyển sang đăng thủ công."}}))
                }
                CampaignCommand::WebComplete{id,url}=>{
                    drafts.complete_web(&id,&url)?;
                    Ok(json!({"webPublication":id,"message":"Đã ghi nhận bài đăng."}))
                }
                CampaignCommand::ApiSchedule { id, at, native } => {
                    supermooo_publishing::dispatch::schedule(&store.0, &id, at, native)?;
                    let message = if native { "Đã xếp lịch tải video lên nền tảng." } else { "Đã hẹn giờ đăng qua API." };
                    Ok(json!({"webPublication":id,"message":message}))
                }
                CampaignCommand::ApiCancel { id } => {
                    supermooo_publishing::dispatch::cancel_schedule(&store.0, &id)?;
                    Ok(json!({"webPublication":id,"message":"Đã huỷ lịch đăng."}))
                }
                CampaignCommand::ReupApprove { id, acknowledged } => {
                    supermooo_publishing::reup_delivery::approve(&store.0,&id,false,acknowledged,oauth.breaker())?;
                    Ok(json!({"webPublication":id,"message":"Đã duyệt bài Auto Reup."}))
                }
                CampaignCommand::WorkflowApprove { id, acknowledged } => {
                    supermooo_publishing::reup_delivery::approve_workflow(
                        &store.0, &id, acknowledged, oauth.breaker(),
                    )?;
                    Ok(json!({"webPublication":id,"message":"Đã duyệt bài workflow."}))
                }
                CampaignCommand::WorkflowCancel { id } => {
                    supermooo_publishing::dispatch::cancel_workflow(&store.0, &id)?;
                    Ok(json!({"webPublication":id,"message":"Đã huỷ bài workflow."}))
                }
                CampaignCommand::LibraryList{filter,offset}=>Ok(json!({"publishingLibrary":drafts.library(&filter,offset)?,"offset":offset})),
                CampaignCommand::LibrarySave{entry}=>{
                    drafts.edit_library(&entry)?;
                    Ok(json!({"publishingLibrarySaved":entry.id}))
                }
                CampaignCommand::LibraryImport{..}=>unreachable!(),
            }
        }).await?
    }

    pub fn start_campaign_scheduler(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
    ) -> (Cancellation, tokio::task::JoinHandle<()>) {
        let backend = self.clone();
        let cancel = Cancellation::default();
        let stop = cancel.clone();
        let task = runtime.spawn(async move {
            let mut timer = tokio::time::interval(Duration::from_secs(60));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! { _=stop.cancelled()=>break, _=timer.tick()=>{} }
                match backend.execute_campaign(CampaignCommand::Run, &stop).await {
                    Ok(value)
                        if ["created", "assisted", "paused", "late"].iter().any(|key| {
                            value["campaignRun"][key].as_u64().unwrap_or_default() > 0
                        }) =>
                    {
                        events.send(Event::CampaignsChanged)
                    }
                    Ok(_) => {}
                    Err(error) if !stop.is_cancelled() => {
                        eprintln!("Không lập được lịch chiến dịch: {error}")
                    }
                    Err(_) => break,
                }
            }
        });
        (cancel, task)
    }
}
