use crate::{
    error::{ProviderError, ProviderErrorKind},
    llama::{LlamaLease, LlamaServer, LlamaSpec},
};
use crate::{
    http::{AiHttp, AiRequest},
    llm::{ChatMessage, ChatRole, LlmRegistry, LlmRequest},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::VecDeque, path::PathBuf, sync::Arc, time::Duration};
use supermooo_core::{AppResult, languages, paths::AppPaths};
use supermooo_infrastructure::network::router::NetworkRouter;
use supermooo_infrastructure::{
    cancellation::{Cancellation, Cancelled},
    resources::RuntimeResources,
};
use tokio::task::JoinSet;

pub type TranslationProgress = Arc<dyn Fn(f64, &str) + Send + Sync>;
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TranslationBackend {
    LocalMt,
    Llm,
    GoogleFree,
}
impl TranslationBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LocalMt => "local-mt",
            Self::Llm => "llm",
            Self::GoogleFree => "google-free",
        }
    }
}
pub struct TranslatorRouter {
    pub llm: Arc<LlmRegistry>,
    local: Arc<LocalMtTranslator>,
    http: Arc<AiHttp>,
}
impl TranslatorRouter {
    pub fn new(
        llm: Arc<LlmRegistry>,
        local: Arc<LocalMtTranslator>,
        network: Arc<NetworkRouter>,
    ) -> Arc<Self> {
        Arc::new(Self {
            llm,
            local,
            http: AiHttp::new(network),
        })
    }
    pub async fn resolve(
        &self,
        requested: Option<&str>,
        cancel: &Cancellation,
    ) -> AppResult<TranslationBackend> {
        let settings = self.llm.models_settings().await?;
        match requested.unwrap_or(&settings.translator) {
            "local-mt" => Ok(TranslationBackend::LocalMt),
            "llm" => Ok(TranslationBackend::Llm),
            "google-free" => Ok(TranslationBackend::GoogleFree),
            value if requested.is_none() || value == "auto" => {
                if matches!(settings.text_provider.as_str(), "local" | "openai_compat")
                    || self
                        .llm
                        .keys
                        .has_key(&settings.text_provider, cancel)
                        .await?
                {
                    Ok(TranslationBackend::Llm)
                } else if self.local.is_available() {
                    Ok(TranslationBackend::LocalMt)
                } else {
                    Ok(TranslationBackend::GoogleFree)
                }
            }
            _ => Err("Bộ dịch chưa được đăng ký.".into()),
        }
    }
    pub async fn translate(
        &self,
        backend: TranslationBackend,
        texts: &[String],
        options: &TranslateOptions,
        progress: Option<TranslationProgress>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<String>> {
        match backend {
            TranslationBackend::LocalMt => {
                self.local.translate(texts, options, progress, cancel).await
            }
            TranslationBackend::Llm => self.translate_llm(texts, options, progress, cancel).await,
            TranslationBackend::GoogleFree => {
                self.translate_google(texts, options, progress, cancel)
                    .await
            }
        }
    }
    async fn translate_llm(
        &self,
        texts: &[String],
        options: &TranslateOptions,
        progress: Option<TranslationProgress>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<String>> {
        let target = languages::locale_code(&options.target_language)?;
        if target == "auto" {
            return Err("Chọn ngôn ngữ đích cụ thể để dịch.".into());
        }
        let style = match target.split('-').next().unwrap_or(&target) {
            "es" => {
                "Văn phong đích: tiếng Tây Ban Nha trung tính (dễ hiểu ở Mexico, Colombia và Tây Ban Nha), giật gân kiểu Reels. "
            }
            "de" => "Văn phong đích: tiếng Đức giải trí, nhịp nhanh. ",
            "ko" => {
                "Văn phong đích: giới trẻ Hàn xem Shorts, đuôi câu 해요체 kịch tính, ngắn gọn. "
            }
            _ => "",
        };
        let system = format!(
            "Dịch phụ đề từ {} sang {}. Dùng chữ viết, chính tả và cách diễn đạt phù hợp vùng của mã ngôn ngữ đích. Dịch thoát ý theo văn nói tự nhiên, không dịch từng chữ. Mỗi câu dịch phải đọc được trong thời lượng xấp xỉ câu gốc: giữ số âm tiết/độ dài đọc tương đương, rút gọn thay vì thêm ý. {style}Ngữ cảnh: {}. Trả đúng một JSON object dạng {{\"translations\":[{{\"id\":0,\"text\":\"bản dịch\"}}]}}. Giữ nguyên các id đầu vào, mỗi id đúng một lần. Không markdown, không giải thích.",
            languages::text_language(&options.source_language)?,
            languages::text_language(&target)?,
            options.context.as_deref().unwrap_or("Tổng hợp")
        );
        let pending: Vec<_> = texts
            .iter()
            .enumerate()
            .filter(|(_, text)| !text.trim().is_empty())
            .map(|(index, _)| index)
            .collect();
        let mut output = vec![String::new(); texts.len()];
        for (batch_number, batch) in pending.chunks(12).enumerate() {
            cancel.check()?;
            let provider = self.llm.models_settings().await?.text_provider;
            let payload = serde_json::to_string(
                &batch
                    .iter()
                    .enumerate()
                    .map(|(id, index)| json!({"id":id,"text":texts[*index].trim()}))
                    .collect::<Vec<_>>(),
            )?;
            let mut messages = vec![
                ChatMessage {
                    role: ChatRole::System,
                    content: system.clone(),
                },
                ChatMessage {
                    role: ChatRole::User,
                    content: payload,
                },
            ];
            for attempt in 0..=1 {
                let raw = self
                    .llm
                    .complete(
                        Some(&provider),
                        &LlmRequest {
                            messages: messages.clone(),
                            max_tokens: 4096,
                            temperature: 0.2,
                            json_output: true,
                            ..Default::default()
                        },
                        cancel,
                    )
                    .await?
                    .text;
                if let Some(translated) = parse_translations(&raw, batch.len()) {
                    for (index, text) in batch.iter().zip(translated) {
                        output[*index] = text;
                    }
                    break;
                }
                if attempt == 1 {
                    return Err(ProviderError::new(&provider,ProviderErrorKind::BadResponse,"AI trả nhóm phụ đề không hợp lệ (thiếu/trùng id hoặc rỗng); không dùng bản nguồn thay thế.").into());
                }
                messages.push(ChatMessage {
                    role: ChatRole::Assistant,
                    content: raw,
                });
                messages.push(ChatMessage {
                    role: ChatRole::User,
                    content:
                        "Sửa định dạng JSON. Đủ mọi id ban đầu, không đổi id và không thêm lời dẫn."
                            .into(),
                });
            }
            if let Some(progress) = &progress {
                let done = ((batch_number + 1) * 12).min(pending.len());
                progress(
                    done as f64 / pending.len() as f64,
                    &format!("Đã dịch {done}/{} câu.", pending.len()),
                );
            }
        }
        Ok(output)
    }
    async fn translate_google(
        &self,
        texts: &[String],
        options: &TranslateOptions,
        progress: Option<TranslationProgress>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<String>> {
        let source = languages::locale_code(&options.source_language)?;
        let target = languages::locale_code(&options.target_language)?;
        if target == "auto" {
            return Err("Chọn ngôn ngữ đích cụ thể để dịch.".into());
        }
        let mut output = vec![String::new(); texts.len()];
        let mut work: VecDeque<_> = texts
            .iter()
            .enumerate()
            .filter(|(_, text)| !text.trim().is_empty())
            .map(|(index, text)| (index, text.clone()))
            .collect();
        let total = work.len();
        let mut done = 0;
        let mut tasks = JoinSet::new();
        let result=async {
            loop {
                while tasks.len()<4&&let Some((index,text))=work.pop_front() {
                    let (http,source,target,cancel)=(self.http.clone(),source.clone(),target.clone(),cancel.clone());
                    tasks.spawn(async move {google_one(&http,&text,&source,&target,&cancel).await.map(|text|(index,text))});
                }
                if tasks.is_empty() {break;}
                let value=tokio::select! {biased;_=cancel.cancelled()=>return Err(Cancelled.into()),value=tasks.join_next()=>value};
                let (index,text)=value.ok_or("Mất tác vụ dịch Google.")?.map_err(|_|"Tác vụ dịch Google kết thúc bất thường.")??;output[index]=text;done+=1;
                if let Some(progress)=&progress {progress(done as f64/total as f64,&format!("Đã dịch {done}/{total} câu."));}
            }
            cancel.check()?;Ok::<_,Box<dyn std::error::Error+Send+Sync>>(())
        }.await;
        if result.is_err() {
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
        }
        result?;
        Ok(output)
    }
}
fn parse_translations(raw: &str, expected: usize) -> Option<Vec<String>> {
    let mut text = raw.trim();
    if text.starts_with("```") {
        text = text
            .split_once('\n')
            .map_or_else(|| text.trim_start_matches('`'), |(_, rest)| rest)
            .trim_end_matches(['`', '\n', '\r', ' ']);
    }
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let rows = value.get("translations")?.as_array()?;
    if rows.len() != expected {
        return None;
    }
    let mut output = vec![None; expected];
    for row in rows {
        let id = usize::try_from(row.get("id")?.as_i64()?).ok()?;
        let text = row.get("text")?.as_str()?.trim();
        if id >= expected || output[id].is_some() || text.is_empty() {
            return None;
        }
        output[id] = Some(text.to_owned());
    }
    output.into_iter().collect()
}
async fn google_one(
    http: &AiHttp,
    text: &str,
    source: &str,
    target: &str,
    cancel: &Cancellation,
) -> AppResult<String> {
    let source = if source == "auto" {
        source
    } else {
        source.split('-').next().unwrap_or(source)
    };
    let target = if target.starts_with("zh-") {
        target
    } else {
        target.split('-').next().unwrap_or(target)
    };
    let mut parts = Vec::new();
    for chunk in split_text(text, 1500) {
        for attempt in 0..=2 {
            let mut url =
                reqwest::Url::parse("https://translate.googleapis.com/translate_a/single")?;
            url.query_pairs_mut().extend_pairs([
                ("client", "gtx"),
                ("sl", source),
                ("tl", target),
                ("dt", "t"),
                ("q", &chunk),
            ]);
            let mut request = AiRequest::json(reqwest::Method::GET, url.to_string(), None);
            request.headers.insert(reqwest::header::USER_AGENT,reqwest::header::HeaderValue::from_static("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36"));
            match http
                .json("google-free", request, Duration::from_secs(12), cancel)
                .await
            {
                Ok(value) => {
                    let bad = || {
                        ProviderError::new(
                            "google-free",
                            ProviderErrorKind::BadResponse,
                            "Google Translate trả dữ liệu không đọc được.",
                        )
                    };
                    let rows = value
                        .get(0)
                        .and_then(serde_json::Value::as_array)
                        .ok_or_else(bad)?;
                    let mut translated = String::new();
                    for row in rows {
                        if let Some(array) = row.as_array() {
                            if array.is_empty() {
                                return Err(bad().into());
                            }
                            if let Some(text) = array[0].as_str() {
                                translated.push_str(text);
                            }
                        }
                    }
                    if translated.trim().is_empty() {
                        return Err(ProviderError::new(
                            "google-free",
                            ProviderErrorKind::BadResponse,
                            "Google Translate trả bản dịch rỗng.",
                        )
                        .into());
                    }
                    parts.push(translated.trim().to_owned());
                    break;
                }
                Err(error)
                    if attempt < 2
                        && error.downcast_ref::<ProviderError>().is_some_and(|error| {
                            matches!(
                                error.kind,
                                ProviderErrorKind::Network
                                    | ProviderErrorKind::Timeout
                                    | ProviderErrorKind::RateLimited
                            )
                        }) =>
                {
                    tokio::select! {biased;_=cancel.cancelled()=>return Err(Cancelled.into()),_=tokio::time::sleep(Duration::from_secs(attempt+1))=>{}}
                }
                Err(error) => return Err(error),
            }
        }
    }
    Ok(parts.join(" "))
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TranslateOptions {
    pub source_language: String,
    pub target_language: String,
    pub context: Option<String>,
}
impl Default for TranslateOptions {
    fn default() -> Self {
        Self {
            source_language: "auto".into(),
            target_language: "vi".into(),
            context: None,
        }
    }
}

pub struct LocalMtTranslator {
    server: Arc<LlamaServer>,
    parallelism: usize,
}
impl LocalMtTranslator {
    pub fn new(
        paths: AppPaths,
        resources: Arc<RuntimeResources>,
        model_path: Option<PathBuf>,
    ) -> AppResult<Arc<Self>> {
        let threads = resources.plan.ai_threads.max(1);
        let parallelism = (threads / 2).clamp(2, 4);
        let server = LlamaServer::new(
            LlamaSpec {
                provider: "local-mt",
                executable: paths.tool("llama_cpp/llama-server.exe"),
                model_path: model_path.unwrap_or_else(|| {
                    paths
                        .models
                        .join("translate/Hy-MT2/Hy-MT2-1.8B-Q4_K_M.gguf")
                }),
                model_label: "model dịch offline Hy-MT2".into(),
                threads,
                parallelism,
                context: 2048 * parallelism,
                idle_timeout: Duration::from_secs(600),
            },
            paths,
            resources,
        )?;
        Ok(Arc::new(Self {
            server,
            parallelism: parallelism as usize,
        }))
    }
    pub fn is_available(&self) -> bool {
        self.server.is_available()
    }
    pub async fn shutdown(&self) -> AppResult<()> {
        self.server.shutdown().await
    }
    pub async fn translate(
        &self,
        texts: &[String],
        options: &TranslateOptions,
        progress: Option<TranslationProgress>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<String>> {
        let target = languages::locale_code(&options.target_language)?;
        if target == "auto" {
            return Err("Chọn ngôn ngữ đích cụ thể để dịch.".into());
        }
        let target = target_name(&target)?;
        let mut output = vec![String::new(); texts.len()];
        let mut work = VecDeque::new();
        let mut context = VecDeque::new();
        for (index, text) in texts.iter().enumerate() {
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let chunks = split_text(text, 1500)
                .into_iter()
                .map(|chunk| {
                    let prompt = build_prompt(&chunk, target, &context);
                    (prompt, chunk.encode_utf16().count())
                })
                .collect::<Vec<_>>();
            work.push_back((index, chunks));
            context.push_back(text.to_owned());
            if context.len() > 3 {
                context.pop_front();
            }
        }
        cancel.check()?;
        if work.is_empty() {
            return Ok(output);
        }
        if let Some(progress) = &progress {
            progress(0.0, "Đang khởi động model dịch offline…");
        }
        let lease = Arc::new(self.server.acquire(cancel).await?);
        let mut tasks = JoinSet::new();
        let total = work.len();
        let mut done = 0;
        let result=async {
            loop {
                while tasks.len()<self.parallelism&&let Some((index,chunks))=work.pop_front() {
                    let (lease,cancel)=(lease.clone(),cancel.clone());
                    tasks.spawn(async move {translate_sentence(lease,chunks,&cancel).await.map(|text|(index,text))});
                }
                if tasks.is_empty() {break;}
                let completed=tokio::select! {biased;_=cancel.cancelled()=>return Err(Cancelled.into()),completed=tasks.join_next()=>completed};
                let (index,text)=completed.ok_or("Mất tác vụ dịch offline.")?.map_err(|error|format!("Tác vụ dịch kết thúc bất thường: {error}"))??;
                output[index]=text;done+=1;
                if let Some(progress)=&progress {progress(done as f64/total as f64,&format!("Đã dịch {done}/{total} câu."));}
            }
            cancel.check()?;
            Ok::<_,Box<dyn std::error::Error+Send+Sync>>(())
        }.await;
        if let Err(error) = result {
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
            if let Err(cleanup) = lease.stop().await {
                return Err(
                    format!("{error}; không dừng được llama-server của tác vụ: {cleanup}").into(),
                );
            }
            return Err(error);
        }
        Ok(output)
    }
}
async fn translate_sentence(
    lease: Arc<LlamaLease>,
    chunks: Vec<(String, usize)>,
    cancel: &Cancellation,
) -> AppResult<String> {
    let mut parts = Vec::new();
    for (prompt, length) in chunks {
        cancel.check()?;
        let request=lease.client.post(format!("http://127.0.0.1:{}/v1/chat/completions",lease.port)).timeout(Duration::from_secs(120)).json(&json!({"messages":[{"role":"user","content":prompt}],"temperature":0.7,"top_p":0.6,"top_k":20,"repeat_penalty":1.05,"max_tokens":1024.min(length*4+64),"stream":false}));
        let run = async {
            let mut response = request.send().await.map_err(network_error)?;
            if !response.status().is_success() {
                return Err(ProviderError::new(
                    "local-mt",
                    ProviderErrorKind::BadResponse,
                    format!("Bộ dịch offline trả HTTP {}.", response.status().as_u16()),
                )
                .into());
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(network_error)? {
                if bytes.len() + chunk.len() > 4_194_304 {
                    return Err(ProviderError::new(
                        "local-mt",
                        ProviderErrorKind::BadResponse,
                        "Phản hồi dịch offline vượt giới hạn.",
                    )
                    .into());
                }
                bytes.extend_from_slice(&chunk);
            }
            let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| {
                ProviderError::new(
                    "local-mt",
                    ProviderErrorKind::BadResponse,
                    "Bộ dịch offline trả dữ liệu không đọc được.",
                )
            })?;
            if value
                .pointer("/choices/0/finish_reason")
                .and_then(serde_json::Value::as_str)
                == Some("length")
            {
                return Err(ProviderError::new(
                    "local-mt",
                    ProviderErrorKind::BadResponse,
                    "Bộ dịch offline trả nội dung chưa hoàn tất (hết max_tokens).",
                )
                .into());
            }
            let text = value
                .pointer("/choices/0/message/content")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .ok_or_else(|| {
                    ProviderError::new(
                        "local-mt",
                        ProviderErrorKind::BadResponse,
                        "Bộ dịch offline trả bản dịch rỗng.",
                    )
                })?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(text.to_owned())
        };
        let text = tokio::select! {biased;_=cancel.cancelled()=>return Err(Cancelled.into()),result=run=>result?};
        parts.push(text);
    }
    Ok(parts.join(" "))
}
fn network_error(error: reqwest::Error) -> ProviderError {
    ProviderError::new(
        "local-mt",
        if error.is_timeout() {
            ProviderErrorKind::Timeout
        } else {
            ProviderErrorKind::Network
        },
        if error.is_timeout() {
            "Bộ dịch offline quá thời gian."
        } else {
            "Mất kết nối llama-server; sẽ khởi động lại ở lần dịch sau."
        },
    )
}
fn target_name(locale: &str) -> AppResult<(&'static str, &'static str)> {
    let name = match locale {
        "zh-TW" => ("Traditional Chinese", "繁体中文"),
        _ => match locale.split('-').next().unwrap_or(locale) {
            "vi" => ("Vietnamese", "越南语"),
            "ja" => ("Japanese", "日语"),
            "ko" => ("Korean", "韩语"),
            "en" => ("English", "英语"),
            "zh" => ("Chinese", "中文"),
            "fr" => ("French", "法语"),
            "de" => ("German", "德语"),
            "es" => ("Spanish", "西班牙语"),
            "pt" => ("Portuguese", "葡萄牙语"),
            "ru" => ("Russian", "俄语"),
            "it" => ("Italian", "意大利语"),
            "id" => ("Indonesian", "印度尼西亚语"),
            "th" => ("Thai", "泰语"),
            "tr" => ("Turkish", "土耳其语"),
            _ => {
                return Err(
                    format!("Bộ dịch offline chưa hỗ trợ ngôn ngữ đích '{locale}'.").into(),
                );
            }
        },
    };
    Ok(name)
}
fn build_prompt(text: &str, target: (&str, &str), context: &VecDeque<String>) -> String {
    if !context.is_empty() {
        return format!(
            "{}\n参考上面的信息，把下面的文本翻译成{}，注意不需要翻译上文，也不需要额外解释：\n\n{text}",
            context.iter().cloned().collect::<Vec<_>>().join("\n"),
            target.1
        );
    }
    if target.0 == "Chinese" {
        format!("将以下文本翻译为中文，注意只需要输出翻译后的结果，不要额外解释：\n\n{text}")
    } else {
        format!(
            "Translate the following text into {}.\nNote that you should only output the translated result without any additional explanation:\n\n{text}",
            target.0
        )
    }
}
pub fn split_text(text: &str, max_chars: usize) -> Vec<String> {
    let text = text.trim();
    let limit = max_chars.max(1);
    let mut sentences = Vec::new();
    let mut start = 0;
    let mut previous = '\0';
    let mut chars = text.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        if ch == '\n' || (ch.is_whitespace() && ".!?。！？".contains(previous)) {
            sentences.push(text[start..at].trim());
            while chars.peek().is_some_and(|(_, next)| {
                if ch == '\n' {
                    *next == '\n'
                } else {
                    next.is_whitespace()
                }
            }) {
                chars.next();
            }
            start = chars.peek().map_or(text.len(), |(at, _)| *at);
            previous = '\0';
        } else {
            previous = ch;
        }
    }
    sentences.push(text[start..].trim());
    let mut chunks = Vec::new();
    let mut current = String::new();
    for mut sentence in sentences {
        while sentence.encode_utf16().count() > limit {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
            }
            let mut units = 0;
            let mut cut = 0;
            let mut space = None;
            for (at, ch) in sentence.char_indices() {
                if units > limit {
                    break;
                }
                if ch == ' ' && units > limit / 2 {
                    space = Some(at);
                }
                if units + ch.len_utf16() > limit {
                    break;
                }
                units += ch.len_utf16();
                cut = at + ch.len_utf8();
            }
            let cut = space.unwrap_or(if cut > 0 {
                cut
            } else {
                sentence.chars().next().map_or(0, char::len_utf8)
            });
            if cut == 0 {
                break;
            }
            chunks.push(sentence[..cut].trim().into());
            sentence = sentence[cut..].trim();
        }
        if sentence.is_empty() {
            continue;
        }
        if !current.is_empty()
            && current.encode_utf16().count() + 1 + sentence.encode_utf16().count() > limit
        {
            chunks.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(sentence);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}
