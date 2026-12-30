use super::{Backend, Events};
use chrono::{Local, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc, time::Duration};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
    now_ms,
};
use supermooo_data::watch::{Item, Store, Target, TargetInput};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::ffmpeg::Progress;

pub(super) const JOB: &str = "rust.watch";

#[derive(Clone, Serialize, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WatchCommand {
    List,
    Add {
        target: TargetInput,
    },
    Remove {
        id: i64,
    },
    Due,
    Check {
        id: i64,
    },
    Entities,
    Chart {
        platform: String,
        key: String,
        metric: String,
    },
    Audit,
    Channels,
    Lessons {
        destination: String,
    },
    Analyze {
        destination: String,
        use_ai: bool,
    },
    LessonStatus {
        id: String,
        destination: String,
        status: String,
    },
}

impl Backend {
    pub fn submit_watch(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: WatchCommand,
        events: Events,
    ) -> AppResult<String> {
        if let WatchCommand::Check { id } = command {
            let target = Store(self.database.clone()).get(id)?;
            return self.queue_watch(runtime, target, false, events);
        }
        let title = match command {
            WatchCommand::List | WatchCommand::Due => "Tải danh sách theo dõi",
            WatchCommand::Add { .. } => "Thêm mục theo dõi",
            WatchCommand::Remove { .. } => "Bỏ mục theo dõi",
            WatchCommand::Entities | WatchCommand::Chart { .. } => "Đọc chỉ số mạng xã hội",
            WatchCommand::Audit => "Đọc nhật ký API",
            WatchCommand::Channels | WatchCommand::Lessons { .. } => "Đọc bài học từ kênh",
            WatchCommand::Analyze { .. } => "Phân tích kênh đã đăng",
            WatchCommand::LessonStatus { .. } => "Cập nhật duyệt bài học",
            WatchCommand::Check { .. } => unreachable!(),
        };
        let ai = matches!(command, WatchCommand::Analyze { use_ai: true, .. });
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: title.into(),
                payload: serde_json::to_value(command)?,
                lane: if ai { JobLane::Cloud } else { JobLane::Media },
                priority: if ai {
                    priority::NORMAL
                } else {
                    priority::INTERACTIVE
                },
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some("screen:S11".into()),
            },
            ai,
            events,
        )
    }

    fn queue_watch(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        target: Target,
        automatic: bool,
        events: Events,
    ) -> AppResult<String> {
        let mut checks = self
            .watch_checks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        checks.retain(|_, id| self.queue.is_pending(id));
        let id = target.id;
        if let Some(job) = checks.get(&id) {
            return Ok(job.clone());
        }
        let store = Store(self.database.clone());
        if let Some(job) = store.pending(id)? {
            return Ok(job);
        }
        if automatic {
            let current = store.get(id)?;
            let expired = current.last_checked_at.is_none_or(|at| {
                at <= now_ms() - i64::from(current.input.frequency_hours.max(1)) * 3_600_000
            });
            if current.status != "active" || !expired {
                return Ok(String::new());
            }
        }
        let job = self.enqueue_native(
            runtime,
            JobRequest {
                job_type: JOB.into(),
                title: format!("Theo dõi: {}", target.input.name),
                payload: serde_json::to_value(WatchCommand::Check { id })?,
                lane: JobLane::Network,
                priority: if automatic {
                    priority::BACKGROUND
                } else {
                    priority::NORMAL
                },
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some(format!("watch:{id}")),
            },
            false,
            events,
        )?;
        checks.insert(id, job.clone());
        Ok(job)
    }

    pub fn start_watch_scheduler(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        events: Events,
    ) -> tokio::task::JoinHandle<()> {
        let backend = self.clone();
        let runtime_handle = runtime.clone();
        runtime.spawn(async move {
            let period = Duration::from_secs(30 * 60);
            let start = tokio::time::Instant::now() + period;
            let mut timer = tokio::time::interval_at(start, period);
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                timer.tick().await;
                let (backend, handle, events) =
                    (backend.clone(), runtime_handle.clone(), events.clone());
                let result = tokio::task::spawn_blocking(move || -> AppResult<()> {
                    let store = Store(backend.database.clone());
                    for target in store.due(now_ms())? {
                        if let Err(error) =
                            backend.queue_watch(&handle, target, true, events.clone())
                        {
                            eprintln!("Không xếp được kiểm tra định kỳ: {error}");
                        }
                    }
                    Ok(())
                })
                .await;
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => eprintln!("Không đọc được lịch theo dõi: {error}"),
                    Err(error) => eprintln!("Lịch theo dõi bị gián đoạn: {error}"),
                }
            }
        })
    }

    pub(super) async fn execute_watch(
        &self,
        command: WatchCommand,
        job: &str,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let store = Store(self.database.clone());
        let lessons = supermooo_data::channel_lessons::ChannelLessons::new(self.database.clone());
        if let WatchCommand::Analyze {
            destination,
            use_ai,
        } = command
        {
            progress(-1.0, "Đang so sánh chỉ số các video đã đăng…");
            return self
                .analyze_watch(lessons, destination, use_ai, cancel)
                .await;
        }
        if let WatchCommand::Check { id } = command {
            let reader = store.clone();
            let target = tokio::task::spawn_blocking(move || reader.get(id)).await??;
            let started = now_ms();
            progress(-1.0, "Đang kiểm tra nguồn theo dõi…");
            let result = async {
                let url = watch_source(&target)?;
                let rows = self.downloader.list_watch(&url, cancel).await?;
                let items = items(&target, rows);
                if items.is_empty() {
                    return Err("Nguồn chưa trả nội dung công khai để ghi chỉ số.".into());
                }
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(items)
            }
            .await;
            cancel.check()?;
            let job = job.to_owned();
            let token = cancel.clone();
            return tokio::task::spawn_blocking(move || -> AppResult<Value> {
                token.check()?;
                let error = result.as_ref().err().map(ToString::to_string);
                store.record(
                    &target,
                    &job,
                    started,
                    match (&result, &error) {
                        (Ok(items), _) => Ok(items.as_slice()),
                        (_, Some(error)) => Err(error.as_str()),
                        _ => unreachable!(),
                    },
                )?;
                let count = result?.into_iter().filter(|i| i.kind == "video").count();
                Ok(json!({"watchId":id,"itemsFound":count}))
            })
            .await?;
        }
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || -> AppResult<Value> {
            cancel.check()?;
            Ok(match command {
                WatchCommand::List => json!({"targets":store.targets()?}),
                WatchCommand::Add { target } => json!({"added":store.add(&target)?}),
                WatchCommand::Remove { id } => json!({"removed":store.remove(id)?}),
                WatchCommand::Due => json!({"due":store.due(now_ms())?}),
                WatchCommand::Entities => json!({"entities":store.entities()?}),
                WatchCommand::Chart {
                    platform,
                    key,
                    metric,
                } => json!({"samples":store.samples(&platform,&key,&metric)?}),
                WatchCommand::Audit => {
                    let date = Local::now().date_naive();
                    let start = date
                        .and_hms_opt(0, 0, 0)
                        .and_then(|d| d.and_local_timezone(Local).earliest())
                        .map_or_else(
                            || Utc::now().timestamp_millis().div_euclid(86_400_000) * 86_400_000,
                            |d| d.timestamp_millis(),
                        );
                    let end = date
                        .succ_opt()
                        .and_then(|d| d.and_hms_opt(0, 0, 0))
                        .and_then(|d| d.and_local_timezone(Local).earliest())
                        .map_or(start + 86_400_000, |d| d.timestamp_millis());
                    json!({"audit":store.audit()?,"quota":store.quota(start,end)?})
                }
                WatchCommand::Channels => json!({"channels":lessons.channels()?}),
                WatchCommand::Lessons { destination } => {
                    json!({"lessons":lessons.list(&destination)?})
                }
                WatchCommand::LessonStatus {
                    id,
                    destination,
                    status,
                } => {
                    lessons.status(&id, &destination, &status)?;
                    json!({"lessons":lessons.list(&destination)?})
                }
                WatchCommand::Analyze { .. } => unreachable!(),
                WatchCommand::Check { .. } => unreachable!(),
            })
        })
        .await?
    }

    async fn analyze_watch(
        &self,
        store: supermooo_data::channel_lessons::ChannelLessons,
        destination: String,
        use_ai: bool,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        use supermooo_ai::llm::{ChatMessage, ChatRole, LlmRequest};
        use supermooo_publishing::channel_learning;
        let (reader, id) = (store.clone(), destination.clone());
        let report =
            tokio::task::spawn_blocking(move || channel_learning::analyze(&reader, &id)).await??;
        cancel.check()?;
        let mut note = None;
        let mut proposed = Vec::new();
        if report.needed == 0 {
            if use_ai {
                let prompt=LlmRequest {
                    messages:vec![
                        ChatMessage{role:ChatRole::System,content:r#"Rút 3–6 bài học ngắn bằng tiếng Việt từ số liệu kênh, để áp dụng khi viết kịch bản, tiêu đề, câu mở đầu và chọn giờ đăng. Chỉ dẫn chứng bằng số trong dữ liệu. Trả JSON {"lessons":[{"lesson":"...","evidence":"..."}]}."#.into()},
                        ChatMessage{role:ChatRole::User,content:format!("Kênh: {} ({}). Số video đủ dữ liệu: {}/{}.\n{}",
                            report.channel.title,report.channel.platform,report.eligible,report.total,report.findings.join("\n"))},
                    ],max_tokens:2048,temperature:0.3,json_output:true,..Default::default()
                };
                let result = tokio::time::timeout(
                    Duration::from_secs(90),
                    self.llm.complete(None, &prompt, cancel),
                )
                .await;
                cancel.check()?;
                if let Ok(Ok(response)) = result
                    && let Ok(value) = serde_json::from_str::<Value>(
                        supermooo_workflows::storyboard::clean_json(&response.text),
                    )
                    && let Some(rows) = value["lessons"].as_array()
                {
                    for row in rows.iter().take(6) {
                        if let Some(text) = row["lesson"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            proposed.push((
                                text.chars().take(300).collect(),
                                row["evidence"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .trim()
                                    .chars()
                                    .take(300)
                                    .collect(),
                            ));
                        }
                    }
                }
                if proposed.is_empty() {
                    note = Some("AI chưa tóm tắt được. Hiển thị số liệu để duyệt bài học.");
                }
            }
            if proposed.is_empty() {
                proposed = report
                    .findings
                    .iter()
                    .take(6)
                    .map(|line| (line.clone(), line.clone()))
                    .collect();
            }
        }
        let token = cancel.clone();
        tokio::task::spawn_blocking(move || -> AppResult<Value> {
            token.check()?;
            if !proposed.is_empty() {
                store.replace_proposed(&destination, &proposed, report.eligible)?;
            }
            Ok(json!({"report":report,"lessons":store.list(&destination)?,"note":note}))
        })
        .await?
    }
}

fn watch_source(target: &Target) -> AppResult<String> {
    let source = target.input.url.trim();
    if source.is_empty()
        || source.len() > 4096
        || source.chars().any(|c| c.is_control() || c == '\\')
    {
        return Err("Nguồn theo dõi không hợp lệ.".into());
    }
    if source.starts_with("https://") || source.starts_with("http://") {
        if source.chars().any(char::is_whitespace)
            || source
                .split('/')
                .nth(2)
                .is_none_or(|host| host.is_empty() || host.contains('@'))
        {
            return Err("URL theo dõi không hợp lệ.".into());
        }
        return Ok(source.to_owned());
    }
    if source.contains("://") {
        return Err("Nguồn theo dõi chỉ nhận liên kết http(s).".into());
    }
    if target.input.platform == "youtube" {
        let id = |value: &str| {
            !value.is_empty()
                && value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        };
        return match target.input.target_type.as_str() {
            "channel" | "profile" if source.starts_with('@') && !source[1..].is_empty() => Ok(
                format!("https://www.youtube.com/@{}/videos", encode(&source[1..])),
            ),
            "channel" | "profile" if source.starts_with("UC") && id(source) => {
                Ok(format!("https://www.youtube.com/channel/{source}/videos"))
            }
            "hashtag" if !source.trim_start_matches('#').trim().is_empty() => Ok(format!(
                "https://www.youtube.com/hashtag/{}",
                encode(source.trim_start_matches('#').trim())
            )),
            "search" | "keyword" => Ok(format!("ytsearch10:{source}")),
            _ => Err("Nhập liên kết kênh YouTube, tên @kênh hoặc mã UC.".into()),
        };
    }
    if target.input.platform == "tiktok"
        && matches!(target.input.target_type.as_str(), "channel" | "profile")
        && let Some(handle) = source.strip_prefix('@').filter(|s| !s.is_empty())
    {
        return Ok(format!("https://www.tiktok.com/@{}", encode(handle)));
    }
    Err("Nhập liên kết công khai của kênh, hồ sơ hoặc nội dung.".into())
}

fn encode(s: &str) -> String {
    use std::fmt::Write;
    let mut encoded = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            encoded.push(b as char);
        } else {
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    encoded
}

fn items(target: &Target, values: Vec<Value>) -> Vec<Item> {
    let string = |row: &Value, key: &str| {
        row[key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let metric = |row: &Value, key: &str| row[key].as_i64().filter(|v| *v >= 0);
    let mut items = Vec::new();
    let mut keys = HashSet::new();
    if matches!(target.input.target_type.as_str(), "channel" | "profile")
        && let Some((row, key)) = values
            .iter()
            .find_map(|row| string(row, "channel_id").map(|id| (row, id)))
    {
        items.push(Item {
            key,
            kind: if target.input.target_type == "channel" {
                "channel"
            } else {
                "profile"
            },
            title: string(row, "channel").or_else(|| string(row, "uploader")),
            author: None,
            url: string(row, "channel_url"),
            metrics: [
                None,
                None,
                None,
                metric(row, "channel_follower_count"),
                None,
            ],
        });
    }
    for row in values {
        let Some(key) = string(&row, "id").filter(|key| keys.insert(key.clone())) else {
            continue;
        };
        items.push(Item {
            key,
            kind: "video",
            title: string(&row, "title"),
            author: string(&row, "uploader").or_else(|| string(&row, "channel")),
            url: string(&row, "webpage_url"),
            metrics: [
                metric(&row, "view_count"),
                metric(&row, "like_count"),
                metric(&row, "comment_count"),
                None,
                metric(&row, "repost_count"),
            ],
        });
    }
    items
}
