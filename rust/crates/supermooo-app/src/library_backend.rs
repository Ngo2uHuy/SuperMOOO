use super::{Backend, Event, Events};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::{
    AppResult,
    jobs::{JobLane, JobRequest, priority},
};
use supermooo_data::{
    library::{Filter, Labels, PAGE, Store},
    media_files::{HistoryFile, MediaFileRecord, MediaFileStore, resolve_history_path},
};
use supermooo_infrastructure::{cancellation::Cancellation, network::router::parse_web_url};
use supermooo_media::ffmpeg::Progress;

const MAX_COMMENT_SOURCES: usize = 500;
pub const MAX_COMMENTS_PER_VIDEO: usize = 20_000;

#[derive(Clone, serde::Serialize, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LibraryCommand {
    Search {
        filter: Filter,
    },
    Update {
        id: i64,
        labels: Labels,
    },
    Remove {
        ids: Vec<i64>,
        missing_only: bool,
    },
    History {
        text: String,
        offset: usize,
    },
    DeleteHistory {
        files: Vec<HistoryFile>,
    },
    SaveDownload {
        id: i64,
    },
    SaveCatalog {
        rows: Vec<Value>,
    },
    ExportCatalog {
        rows: Vec<Value>,
        path: PathBuf,
    },
    Campaigns,
    CrawlComments {
        url: String,
        limit: usize,
    },
    CrawlCommentBatch {
        urls: Vec<String>,
        limit: usize,
    },
    Comments {
        id: i64,
        leads_only: bool,
    },
    DeleteCampaign {
        id: i64,
    },
    ExportComments {
        id: i64,
        leads_only: bool,
        path: PathBuf,
    },
    ExportCommentBatch {
        ids: Vec<i64>,
        path: PathBuf,
    },
}

impl Backend {
    pub fn load_download_history(
        &self,
        runtime: &tokio::runtime::Handle,
        offset: usize,
        events: Events,
    ) {
        let files = self.files.clone();
        runtime.spawn_blocking(move || {
            events.send(Event::DownloadHistory(
                history(&files, None, offset).map_err(|error| error.to_string()),
            ));
        });
    }

    pub fn submit_library(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: LibraryCommand,
        events: Events,
    ) -> AppResult<String> {
        self.submit_library_for(runtime, command, "screen:S12", events)
    }

    pub fn submit_library_for(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        command: LibraryCommand,
        owner: &'static str,
        events: Events,
    ) -> AppResult<String> {
        let title = match command {
            LibraryCommand::Search { .. } => "Tải thư viện tham khảo",
            LibraryCommand::Update { .. } => "Lưu nhãn thư viện",
            LibraryCommand::Remove { .. } => "Xoá mục khỏi thư viện",
            LibraryCommand::History { .. } => "Tải lịch sử file",
            LibraryCommand::DeleteHistory { .. } => "Xoá file khỏi kho",
            LibraryCommand::SaveDownload { .. } => "Lưu file vào thư viện",
            LibraryCommand::SaveCatalog { .. } => "Lưu kết quả quét vào thư viện",
            LibraryCommand::ExportCatalog { .. } => "Xuất danh sách video",
            LibraryCommand::Campaigns => "Tải danh sách chiến dịch bình luận",
            LibraryCommand::CrawlComments { .. } => "Quét bình luận",
            LibraryCommand::CrawlCommentBatch { .. } => "Lấy bình luận video",
            LibraryCommand::Comments { .. } => "Tải bình luận đã lưu",
            LibraryCommand::DeleteCampaign { .. } => "Xoá chiến dịch bình luận",
            LibraryCommand::ExportComments { .. } => "Xuất báo cáo bình luận",
            LibraryCommand::ExportCommentBatch { .. } => "Xuất bình luận video",
        };
        let crawl = matches!(
            command,
            LibraryCommand::CrawlComments { .. } | LibraryCommand::CrawlCommentBatch { .. }
        );
        self.enqueue_native(
            runtime,
            JobRequest {
                job_type: "rust.library".into(),
                title: title.into(),
                payload: serde_json::to_value(&command)?,
                lane: if crawl {
                    JobLane::Network
                } else {
                    JobLane::Media
                },
                priority: if crawl {
                    priority::NORMAL
                } else {
                    priority::INTERACTIVE
                },
                max_attempts: 1,
                not_before: None,
                parent_id: None,
                owner: Some(owner.into()),
            },
            crawl || matches!(command, LibraryCommand::DeleteHistory { .. }),
            events,
        )
    }

    pub(super) async fn execute_library(
        &self,
        command: LibraryCommand,
        job_id: &str,
        events: &Events,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let store = Store(self.database.clone());
        if let LibraryCommand::CrawlComments { url, limit } = command {
            let (id, count) = self.crawl_comments(url.trim(), limit, cancel).await?;
            return Ok(json!({"campaignCreated":id,"rows":count}));
        }
        if let LibraryCommand::CrawlCommentBatch { urls, limit } = command {
            if urls.is_empty()
                || urls.len() > MAX_COMMENT_SOURCES
                || !(1..=MAX_COMMENTS_PER_VIDEO).contains(&limit)
            {
                return Err("Chọn 1 đến 500 video và 1 đến 20.000 bình luận mỗi video.".into());
            }
            let mut seen = HashSet::new();
            let urls = urls
                .iter()
                .map(|url| parse_web_url(url.trim()).map(|url| url.to_string()))
                .collect::<AppResult<Vec<_>>>()?;
            let urls: Vec<_> = urls
                .into_iter()
                .filter(|url| seen.insert(url.clone()))
                .collect();
            let mut ids = Vec::new();
            let mut errors = Vec::new();
            let mut count = 0;
            for (index, url) in urls.iter().enumerate() {
                cancel.check()?;
                progress(
                    index as f64 / urls.len() as f64,
                    &format!("Đang lấy bình luận video {}/{}…", index + 1, urls.len()),
                );
                match self.crawl_comments(url, limit, cancel).await {
                    Ok((id, rows)) => {
                        ids.push(id);
                        count += rows;
                        events.send(Event::DownloadCommentSaved(job_id.into(), id, rows));
                    }
                    Err(error) => {
                        cancel.check()?;
                        errors.push(format!("Video {}: {error}", index + 1));
                    }
                }
            }
            if ids.is_empty() {
                return Err(errors
                    .into_iter()
                    .take(5)
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into());
            }
            progress(1.0, "Đã lấy bình luận.");
            return Ok(json!({"commentCampaigns":ids,"rows":count,"errors":errors}));
        }
        if let LibraryCommand::DeleteHistory { files: selection } = command {
            if selection.is_empty()
                || selection.len() > PAGE
                || selection
                    .iter()
                    .any(|file| file.id < 1 || file.path.trim().is_empty())
            {
                return Err("Chọn từ 1 đến 100 file trong kho.".into());
            }
            let paths = self.settings.get("paths")?;
            let configured_output =
                supermooo_data::settings::field(&paths, "OutputRoot").and_then(Value::as_str);
            let roots = [
                self.download_folder(configured_output)?,
                self.paths.output_root(configured_output)?,
            ];
            let files = self.files.clone();
            let cancel = cancel.clone();
            return tokio::task::spawn_blocking(move || {
                let roots = roots
                    .iter()
                    .map(|root| resolve_history_path(&std::path::absolute(root)?))
                    .collect::<AppResult<Vec<_>>>()?;
                let mut removed = Vec::new();
                let mut errors = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for file in selection.into_iter().filter(|file| seen.insert(file.id)) {
                    cancel.check()?;
                    match files.remove_history_file(&file, &roots) {
                        Ok(true) => removed.push(file.id),
                        Ok(false) => {}
                        Err(error) => errors.push(error.to_string()),
                    }
                }
                Ok(json!({"historyRemoved":removed,"errors":errors}))
            })
            .await?;
        }
        let files = self.files.clone();
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || -> AppResult<Value> {
            cancel.check()?;
            Ok(match command {
                LibraryCommand::Search { filter } => json!({"entries": store.query(&filter)?}),
                LibraryCommand::Update { id, labels } => {
                    json!({"entry": store.update(id, &labels)?})
                }
                LibraryCommand::Remove { ids, missing_only } => {
                    json!({"removed": store.remove(&ids, missing_only)?})
                }
                LibraryCommand::History { text, offset } => {
                    json!({"history": history(&files, Some(&text), offset)?})
                }
                LibraryCommand::SaveDownload { id } => json!({"saved": store.save_download(id)?}),
                LibraryCommand::SaveCatalog { rows } => {
                    let videos = super::download_scan::catalog_videos(rows, &cancel)?;
                    cancel.check()?;
                    json!({"catalogSaved": store.save_catalog_videos(&videos)?})
                }
                LibraryCommand::ExportCatalog { rows, path } => {
                    let count = super::download_scan::export_catalog(rows, &path, &cancel)?;
                    json!({"catalogExported": count, "filePath": path})
                }
                LibraryCommand::Campaigns => json!({"campaigns": store.campaigns()?}),
                LibraryCommand::CrawlComments { .. } | LibraryCommand::CrawlCommentBatch { .. } => {
                    unreachable!()
                }
                LibraryCommand::DeleteHistory { .. } => unreachable!(),
                LibraryCommand::Comments { id, leads_only } => {
                    json!({"comments": store.comments(id, leads_only)?})
                }
                LibraryCommand::DeleteCampaign { id } => {
                    json!({"campaignDeleted": store.delete_campaign(id)?})
                }
                LibraryCommand::ExportComments {
                    id,
                    leads_only,
                    path,
                } => {
                    let platform = store.platform_for_campaign(id)?;
                    let comments = store.comments(id, leads_only)?;
                    export(&path, [(platform, comments.as_slice())], &cancel)?;
                    json!({"exported":std::path::absolute(path)?,"rows":comments.len()})
                }
                LibraryCommand::ExportCommentBatch { ids, path } => {
                    if ids.is_empty()
                        || ids.len() > MAX_COMMENT_SOURCES
                        || ids.iter().any(|&id| id < 1)
                    {
                        return Err("Chọn từ 1 đến 500 chiến dịch bình luận.".into());
                    }
                    let mut seen = HashSet::new();
                    let mut campaigns = Vec::new();
                    let mut count = 0;
                    for id in ids.into_iter().filter(|id| seen.insert(*id)) {
                        cancel.check()?;
                        let platform = store.platform_for_campaign(id)?;
                        let comments = store.comments(id, false)?;
                        count += comments.len();
                        if count > 1_048_575 {
                            return Err(
                                "Bảng bình luận vượt giới hạn 1.048.575 dòng dữ liệu.".into()
                            );
                        }
                        campaigns.push((platform, comments));
                    }
                    export(
                        &path,
                        campaigns
                            .iter()
                            .map(|(platform, comments)| (platform.clone(), comments.as_slice())),
                        &cancel,
                    )?;
                    json!({"commentExported":count,"filePath":std::path::absolute(path)?})
                }
            })
        })
        .await?
    }

    async fn crawl_comments(
        &self,
        url: &str,
        limit: usize,
        cancel: &Cancellation,
    ) -> AppResult<(i64, usize)> {
        if !(1..=MAX_COMMENTS_PER_VIDEO).contains(&limit) {
            return Err("Số bình luận phải từ 1 đến 20.000.".into());
        }
        let parsed = parse_web_url(url)?;
        let platform = supermooo_media::download::detect_platform(parsed.as_str());
        let native = super::viral_backend::sources::comment_sources::fetch(
            self,
            parsed.as_str(),
            &platform,
            limit,
            cancel,
        )
        .await?;
        let value = match native {
            Some(value) => value,
            None => {
                self.downloader
                    .comments(parsed.as_str(), limit, cancel)
                    .await?
                    .1
            }
        };
        let path = parsed.path().to_ascii_lowercase();
        let content_type = match platform.as_str() {
            "facebook" | "tiktok" if path.contains("/reel/") || path.contains("/reels/") => {
                format!("{platform}_reel")
            }
            "facebook" | "tiktok" if path.contains("/live") => {
                format!("{platform}_live")
            }
            "xiaohongshu" => "xiaohongshu_note".into(),
            "weibo" => "weibo_post".into(),
            _ => format!("{platform}_video"),
        };
        let url = url.to_owned();
        let store = Store(self.database.clone());
        let worker_cancel = cancel.clone();
        let (id, count, leads, title) = tokio::task::spawn_blocking(move || -> AppResult<_> {
            let title = value["title"]
                .as_str()
                .or_else(|| value["uploader"].as_str())
                .unwrap_or(&url);
            let mut comments = Vec::new();
            if let Some(rows) = value["comments"].as_array() {
                for row in rows.iter().take(limit) {
                    worker_cancel.check()?;
                    if let Some(text) = row["text"]
                        .as_str()
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                    {
                        comments.push(comment(row, text));
                    }
                }
            }
            worker_cancel.check()?;
            let id = store.save_campaign(title, &url, &platform, &content_type, &comments)?;
            Ok((
                id,
                comments.len(),
                comments.iter().filter(|row| row.lead).count(),
                title.to_owned(),
            ))
        })
        .await??;
        if leads > 0 && !cancel.is_cancelled() {
            let message = format!(
                "Lead alert\nNội dung: {title}\n{parsed}\nTổng bình luận: {count}\nKhách tiềm năng: {leads}"
            );
            if super::telegram_backend::notify_reup(self, &message, None, cancel)
                .await
                .is_err()
                && !cancel.is_cancelled()
            {
                eprintln!("Không gửi được thông báo Telegram cho chiến dịch bình luận {id}.");
            }
        }
        Ok((id, count))
    }
}

fn history(
    files: &MediaFileStore,
    text: Option<&str>,
    offset: usize,
) -> AppResult<Vec<MediaFileRecord>> {
    files.query(Some(&["download", "output"]), text, PAGE + 1, offset)
}

fn comment(row: &Value, text: &str) -> supermooo_data::library::Comment {
    let lower = text.to_lowercase();
    let words: Vec<_> = lower
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|s| !s.is_empty())
        .collect();
    const POSITIVE: &str = "tuyệt vời|tuyệt|chất lượng|đẹp|xịn|thích|ưng|yêu|ngon|tốt|uy tín|xuất sắc|đỉnh|mượt|cute|hời|siêu phẩm|rất tốt|hài lòng|chất|xịn xò|giá rẻ|đáng mua|ủng hộ|chăm sóc tốt|giao nhanh|đóng gói cẩn thận|dễ thương|10 điểm|10/10|love|good|best|perfect|fast|nice|awesome|chuẩn|chính hãng|chất lượng cao|ưng ý|ưng bụng|cháy hàng|đỉnh nóc kịch trần|keo lì|hết nước chấm|mê|chúc shop đắt hàng|tiện lợi|rẻ mà xịn|quá đã|cực đẹp|chất vải đẹp|chất xịn|đáng đồng tiền|đã nhận được hàng|5 sao|shop uy tín|đẹp lắm|sẽ ủng hộ tiếp|dùng rất thích|thơm ngon|dễ dùng|đúng mẫu|đúng mô tả|giao hàng thần tốc|hàng chuẩn|shop nhiệt tình";
    const NEGATIVE: &str = "xấu|tệ|dở|lừa đảo|rác|kém|hỏng|đắt|thất vọng|hoàn tiền|giật|lag|lừa|không nên mua|chậm|phí tiền|vứt|đau đầu|tệ hại|tệ lắm|không như quảng cáo|lừa người|chửi|bùng|hàng giả|bị lỗi|lỗi|không chạy được|hàng nhái|fake|bad|worst|scam|trash|thất đức|đểu|hàng đểu|hàng rởm|bom hàng|treo đầu dê bán thịt chó|giao sai|mất tiền oan|đừng mua|tẩy chay|chậm như rùa|bục chỉ|chất lượng tệ|thái độ kém|1 sao|2 sao|hư hại|vỡ nát|giao thiếu|không trả lời|quá tệ|hàng rác|phí tiền của|bực mình";
    const BUY: &str = "báo giá|inbox|tư vấn|giá bao nhiêu|bao nhiêu|chốt|đặt hàng|ship|cần mua|liên hệ|check ib|ib|giá sao|zalo|đặt 1 cái|đặt 2 cái|mua ở đâu|còn hàng không|còn không|gửi link|order|xin giá|mua ntn|ship cod|phí ship|có size|màu đen còn ko|rep ib|cho xin sđt|check tin nhắn|mua sỉ|sỉ giá sao";
    let mut at = 0;
    let mut score = lower.matches("⭐⭐⭐⭐⭐").count() as i32;
    for emoji in ["❤️", "😍", "👍", "🔥", "💯"] {
        score += lower.matches(emoji).count() as i32;
    }
    let stars = lower.matches('⭐').count() - lower.matches("⭐⭐⭐⭐⭐").count() * 5;
    score -= stars as i32;
    for emoji in ["😡", "🤬", "👎", "💩", "🤮"] {
        score -= lower.matches(emoji).count() as i32;
    }
    while at < words.len() {
        let best = POSITIVE
            .split('|')
            .map(|p| (p, 1))
            .chain(NEGATIVE.split('|').map(|p| (p, -1)))
            .filter_map(|(phrase, sign)| {
                let mut tokens = phrase.split_whitespace();
                let count = tokens.clone().count();
                (count <= words.len() - at
                    && tokens.by_ref().eq(words[at..at + count].iter().copied()))
                .then_some((count, sign))
            })
            .max_by_key(|(count, _)| *count);
        if let Some((count, sign)) = best {
            let negation =
                |word: &str| matches!(word, "không" | "chẳng" | "chưa" | "not" | "never");
            let inverted = at.checked_sub(1).is_some_and(|before| {
                negation(words[before])
                    || (matches!(words[before], "hề" | "rất" | "thật" | "quá")
                        && before > 0
                        && negation(words[before - 1]))
            });
            score += if inverted { -sign } else { sign };
            at += count;
        } else {
            at += 1;
        }
    }
    let buy = BUY.split('|').any(|phrase| {
        lower.match_indices(phrase).any(|(start, value)| {
            let word = |c: char| c.is_alphanumeric() || c == '_';
            !lower[..start].chars().next_back().is_some_and(word)
                && !lower[start + value.len()..]
                    .chars()
                    .next()
                    .is_some_and(word)
        })
    });
    let mut labels = contacts(text);
    let has_phone = labels.iter().any(|label| label.starts_with("SĐT"));
    let has_email = labels.iter().any(|label| label.starts_with("Email"));
    if buy {
        labels.push("Hỏi mua / Tư vấn".into());
    }
    let timestamp = row["timestamp"]
        .as_i64()
        .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        });
    supermooo_data::library::Comment {
        id: 0,
        author: row["author"].as_str().unwrap_or("Ẩn danh").into(),
        text: text.into(),
        profile: row["author_url"].as_str().unwrap_or_default().into(),
        likes: row["like_count"].as_i64().unwrap_or_default(),
        created: timestamp.unwrap_or_else(|| row["time_text"].as_str().unwrap_or_default().into()),
        sentiment: if score > 0 {
            "positive"
        } else if score < 0 {
            "negative"
        } else {
            "neutral"
        }
        .into(),
        lead: !labels.is_empty(),
        lead_type: labels.join(" | "),
        has_phone,
        has_email,
    }
}

fn contacts(text: &str) -> Vec<String> {
    let mut labels = Vec::new();
    let mut phones = Vec::new();
    for (index, first) in text.char_indices() {
        if !matches!(first, '0' | '8' | '+')
            || text[..index]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        let mut last_digit = false;
        let mut digits = String::new();
        for c in text[index..].chars() {
            if c.is_ascii_digit() {
                digits.push(c);
                last_digit = true;
                if digits.len() > 12 {
                    break;
                }
            } else if (last_digit && matches!(c, ' ' | '.' | '-' | '(' | ')'))
                || (digits.is_empty() && c == '+')
            {
                last_digit = false;
            } else {
                break;
            }
        }
        if let Some(number) = digits
            .strip_prefix("84")
            .filter(|number| (9..=10).contains(&number.len()))
        {
            digits = format!("0{number}");
        }
        if digits.starts_with('0') && (10..=11).contains(&digits.len()) && !phones.contains(&digits)
        {
            phones.push(digits);
        }
    }
    if !phones.is_empty() {
        labels.push(format!("SĐT: {}", phones.join(", ")));
    }
    let emails: Vec<_> = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || "._%+-@".contains(c)))
        .map(|s| s.trim_matches('.'))
        .filter(|s| {
            s.split_once('@').is_some_and(|(user, host)| {
                !user.is_empty()
                    && host.rsplit_once('.').is_some_and(|(domain, tld)| {
                        !domain.is_empty()
                            && !domain.contains('@')
                            && tld.len() >= 2
                            && tld.bytes().all(|b| b.is_ascii_alphabetic())
                    })
            })
        })
        .collect();
    if !emails.is_empty() {
        labels.push(format!("Email: {}", emails.join(", ")));
    }
    labels
}

fn export<'a>(
    path: &Path,
    campaigns: impl IntoIterator<Item = (String, &'a [supermooo_data::library::Comment])>,
    cancel: &Cancellation,
) -> AppResult<()> {
    let header = [
        "STT",
        "Tác giả",
        "Link trang cá nhân",
        "Nội dung bình luận",
        "Likes",
        "Thời gian",
        "Cảm xúc",
        "Phân loại lead",
        "Nguồn",
    ];
    let mut table = vec![header.map(str::to_owned)];
    for (platform, comments) in campaigns {
        for comment in comments {
            cancel.check()?;
            let lead = if comment.lead_type.is_empty() {
                if comment.lead {
                    "Lead khách hàng"
                } else {
                    "Thường"
                }
            } else {
                &comment.lead_type
            };
            table.push([
                table.len().to_string(),
                comment.author.clone(),
                comment.profile.clone(),
                comment.text.clone(),
                comment.likes.to_string(),
                comment.created.clone(),
                sentiment(&comment.sentiment).into(),
                lead.into(),
                platform.clone(),
            ]);
        }
    }
    supermooo_workflows::tabular::write(path, &table, cancel)
}

pub(crate) fn sentiment(sentiment: &str) -> &'static str {
    match sentiment {
        "positive" => "Tích cực",
        "negative" => "Tiêu cực",
        _ => "Trung tính",
    }
}
