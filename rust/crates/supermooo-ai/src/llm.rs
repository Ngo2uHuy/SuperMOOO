use crate::{
    error::{ProviderError, ProviderErrorKind},
    http::{AiHttp, AiRequest},
    keys::ApiKeyPool,
    llama::{LlamaServer, LlamaSpec},
    settings::AiModelsSettings,
};
use reqwest::{
    Method,
    header::{HeaderName, HeaderValue},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_data::{
    Database,
    secrets::Secret,
    settings::{SettingsStore, field},
};
use supermooo_infrastructure::{
    cancellation::{Cancellation, Cancelled},
    network::router::NetworkRouter,
    resources::RuntimeResources,
};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    System,
    User,
    Assistant,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LlmRequest {
    pub messages: Vec<ChatMessage>,
    pub model: Option<String>,
    pub max_tokens: i32,
    pub temperature: f64,
    pub json_output: bool,
}
impl Default for LlmRequest {
    fn default() -> Self {
        Self {
            messages: Vec::new(),
            model: None,
            max_tokens: 4096,
            temperature: 0.6,
            json_output: false,
        }
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmResponse {
    pub text: String,
    pub model: String,
    pub input_tokens: Option<i32>,
    pub output_tokens: Option<i32>,
}
#[derive(Serialize)]
pub struct ProviderCheck {
    pub ok: bool,
    pub error: Option<ProviderErrorKind>,
    pub message: String,
}
pub struct LlmSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub base_url: &'static str,
    pub default_model: &'static str,
    pub requires_key: bool,
}
pub const SPECS: &[LlmSpec] = &[
    LlmSpec {
        id: "openai",
        name: "OpenAI",
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-4.1-mini",
        requires_key: true,
    },
    LlmSpec {
        id: "gemini",
        name: "Google Gemini",
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        default_model: "gemini-3.8-flash",
        requires_key: true,
    },
    LlmSpec {
        id: "groq",
        name: "Groq",
        base_url: "https://api.groq.com/openai/v1",
        default_model: "openai/gpt-oss-20b",
        requires_key: true,
    },
    LlmSpec {
        id: "openrouter",
        name: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        default_model: "openrouter/auto",
        requires_key: true,
    },
    LlmSpec {
        id: "deepseek",
        name: "DeepSeek",
        base_url: "https://api.deepseek.com",
        default_model: "deepseek-flash",
        requires_key: true,
    },
    LlmSpec {
        id: "hf",
        name: "Hugging Face",
        base_url: "https://router.huggingface.co/v1",
        default_model: "Qwen/Qwen3.5-35B-A3B",
        requires_key: true,
    },
    LlmSpec {
        id: "anthropic",
        name: "Anthropic (Claude)",
        base_url: "https://api.anthropic.com/v1",
        default_model: "claude-sonnet-5-5",
        requires_key: true,
    },
    LlmSpec {
        id: "openai_compat",
        name: "OpenAI-compatible",
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-4o-mini",
        requires_key: false,
    },
    LlmSpec {
        id: "local",
        name: "Máy chủ cục bộ",
        base_url: "http://127.0.0.1:11434/v1",
        default_model: "llama3.1",
        requires_key: false,
    },
    LlmSpec {
        id: "bundled",
        name: "Qwen3 1.7B (chạy máy)",
        base_url: "",
        default_model: "qwen3-1.7b",
        requires_key: false,
    },
];
pub struct LlmRegistry {
    pub keys: Arc<ApiKeyPool>,
    http: Arc<AiHttp>,
    settings: SettingsStore,
    paths: AppPaths,
    resources: Arc<RuntimeResources>,
    bundled: tokio::sync::Mutex<Option<(i32, Arc<LlamaServer>)>>,
}
impl LlmRegistry {
    pub fn new(
        database: Database,
        paths: AppPaths,
        resources: Arc<RuntimeResources>,
        router: Arc<NetworkRouter>,
    ) -> Arc<Self> {
        Arc::new(Self {
            keys: ApiKeyPool::new(database.clone()),
            http: AiHttp::new(router),
            settings: SettingsStore::new(database),
            paths,
            resources,
            bundled: tokio::sync::Mutex::new(None),
        })
    }
    pub async fn models_settings(&self) -> AppResult<AiModelsSettings> {
        let settings = self.settings.clone();
        tokio::task::spawn_blocking(move || -> AppResult<_> {
            Ok(serde_json::from_value(settings.get("ai.models")?)?)
        })
        .await?
    }

    pub async fn complete_on_device(
        &self,
        provider: &str,
        request: &LlmRequest,
        cancel: &Cancellation,
    ) -> AppResult<LlmResponse> {
        if provider == "bundled" {
            return self.complete_bundled(request, cancel).await;
        }
        if provider != "local" {
            return Err("Cầu an AI chỉ dùng model LLM trên máy này.".into());
        }
        let settings = self.models_settings().await?;
        let mut endpoint = reqwest::Url::parse(&settings.local_llm_url)?;
        if !matches!(endpoint.scheme(), "http" | "https")
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
        {
            return Err("URL LLM local không hợp lệ.".into());
        }
        if endpoint.host_str() == Some("localhost") {
            endpoint.set_host(Some("127.0.0.1"))?;
        } else if !endpoint.host_str().is_some_and(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback())
        }) {
            return Err("URL LLM phải trỏ về máy này.".into());
        }
        endpoint.set_path(&format!(
            "{}/chat/completions",
            endpoint.path().trim_end_matches('/')
        ));
        let default = spec("local")?.default_model;
        let model = if settings.text_provider == "local" && !settings.text_model.trim().is_empty() {
            settings.text_model.as_str()
        } else {
            default
        };
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(4))
            .build()?;
        let call = async {
            let mut response = client
                .post(endpoint)
                .json(&openai_body("local", request, model))
                .send()
                .await?
                .error_for_status()?;
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                if bytes.len().saturating_add(chunk.len()) > 262_144 {
                    return Err("Phản hồi LLM local vượt 256 KiB.".into());
                }
                bytes.extend_from_slice(&chunk);
            }
            parse_openai("local", &serde_json::from_slice(&bytes)?, model)
        };
        tokio::select! { biased;
            _ = cancel.cancelled() => Err(Cancelled.into()),
            result = call => result,
        }
    }
    pub async fn complete(
        &self,
        provider: Option<&str>,
        request: &LlmRequest,
        cancel: &Cancellation,
    ) -> AppResult<LlmResponse> {
        cancel.check()?;
        if request.messages.is_empty()
            || request.max_tokens <= 0
            || !request.temperature.is_finite()
        {
            return Err(
                "Yêu cầu LLM cần hội thoại, max_tokens dương và temperature hữu hạn.".into(),
            );
        }
        let settings = self.models_settings().await?;
        let spec = spec(provider.unwrap_or(&settings.text_provider))?;
        let model = request
            .model
            .as_deref()
            .filter(|model| !model.trim().is_empty())
            .unwrap_or_else(|| {
                if settings.text_provider == spec.id && !settings.text_model.trim().is_empty() {
                    &settings.text_model
                } else {
                    spec.default_model
                }
            });
        if spec.id == "bundled" {
            return self.complete_bundled(request, cancel).await;
        }
        let body = if spec.id == "anthropic" {
            anthropic_body(request, model)
        } else {
            openai_body(spec.id, request, model)
        };
        let base = base_url(spec, &settings);
        for attempt in 0..=2 {
            let endpoint = format!(
                "{base}/{}",
                if spec.id == "anthropic" {
                    "messages"
                } else {
                    "chat/completions"
                }
            );
            let result = self
                .call(
                    spec,
                    AiRequest::json(Method::POST, endpoint, Some(body.clone())),
                    Duration::from_secs(180),
                    cancel,
                )
                .await;
            match result {
                Ok(value) => {
                    return if spec.id == "anthropic" {
                        parse_anthropic(&value, model)
                    } else {
                        parse_openai(spec.id, &value, model)
                    };
                }
                Err(error)
                    if spec.id != "anthropic"
                        && attempt < 2
                        && error
                            .downcast_ref::<ProviderError>()
                            .is_some_and(|error| error.kind == ProviderErrorKind::Network) =>
                {
                    tokio::select! {biased;_=cancel.cancelled()=>return Err(Cancelled.into()),_=tokio::time::sleep(Duration::from_secs(2*(attempt+1)))=>{}}
                }
                Err(error) => return Err(error),
            }
        }
        Err("Không hoàn tất được yêu cầu LLM.".into())
    }
    async fn call(
        &self,
        spec: &'static LlmSpec,
        request: AiRequest,
        timeout: Duration,
        cancel: &Cancellation,
    ) -> AppResult<Value> {
        let call = |key: Option<Arc<Secret>>| {
            let mut copy = AiRequest {
                method: request.method.clone(),
                url: request.url.clone(),
                headers: request.headers.clone(),
                body: request.body.clone(),
            };
            async move {
                if let Some(key) = &key {
                    if spec.id == "anthropic" {
                        copy = copy
                            .secret_header(HeaderName::from_static("x-api-key"), key.as_str()?)?;
                    } else if spec.id == "gemini" && copy.url.contains("/v1beta/models") {
                        copy = copy.secret_header(
                            HeaderName::from_static("x-goog-api-key"),
                            key.as_str()?,
                        )?;
                    } else {
                        copy = copy.bearer(key.as_str()?)?;
                    }
                }
                if spec.id == "anthropic" {
                    copy.headers.insert(
                        HeaderName::from_static("anthropic-version"),
                        HeaderValue::from_static("2023-06-01"),
                    );
                }
                self.http.json(spec.id, copy, timeout, cancel).await
            }
        };
        if spec.id == "local" {
            call(None).await
        } else {
            self.keys
                .execute(spec.id, !spec.requires_key, cancel, call)
                .await
        }
    }
    pub async fn list_models(
        &self,
        provider: &str,
        cancel: &Cancellation,
    ) -> AppResult<Vec<String>> {
        let spec = spec(provider)?;
        if provider == "bundled" {
            return Ok(if self.bundled_available() {
                vec!["qwen3-1.7b".into()]
            } else {
                Vec::new()
            });
        }
        let settings = self.models_settings().await?;
        let endpoint = format!(
            "{}/models{}",
            base_url(spec, &settings),
            if provider == "anthropic" {
                "?limit=100"
            } else {
                ""
            }
        );
        let value = self
            .call(
                spec,
                AiRequest::json(Method::GET, endpoint, None),
                Duration::from_secs(30),
                cancel,
            )
            .await?;
        let data = value
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| bad_response(provider, "không trả danh sách model hợp lệ."))?;
        Ok(data
            .iter()
            .filter_map(|entry| entry.get("id").and_then(Value::as_str))
            .map(|id| id.strip_prefix("models/").unwrap_or(id).to_owned())
            .collect())
    }
    pub async fn check(&self, provider: &str, cancel: &Cancellation) -> AppResult<ProviderCheck> {
        let spec = spec(provider)?;
        if provider == "bundled" {
            return Ok(ProviderCheck {
                ok: self.bundled_available(),
                error: if self.bundled_available() {
                    None
                } else {
                    Some(ProviderErrorKind::KeyMissing)
                },
                message: if self.bundled_available() {
                    "Model local sẵn sàng.".into()
                } else {
                    "Chưa có runtime/model Qwen3 1.7B đóng gói.".into()
                },
            });
        }
        let settings = self.models_settings().await?;
        let endpoint = if provider == "gemini" {
            "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1".into()
        } else {
            format!(
                "{}/models{}",
                base_url(spec, &settings),
                if provider == "anthropic" {
                    "?limit=1"
                } else {
                    ""
                }
            )
        };
        match self
            .call(
                spec,
                AiRequest::json(Method::GET, endpoint, None),
                Duration::from_secs(30),
                cancel,
            )
            .await
        {
            Ok(_) => Ok(ProviderCheck {
                ok: true,
                error: None,
                message: format!("Kết nối {} thành công.", spec.name),
            }),
            Err(error) => {
                if let Some(error) = error.downcast_ref::<ProviderError>() {
                    Ok(ProviderCheck {
                        ok: false,
                        error: Some(error.kind),
                        message: error.message.clone(),
                    })
                } else {
                    Err(error)
                }
            }
        }
    }
    fn bundled_available(&self) -> bool {
        self.paths.tool("llama_cpp/llama-server.exe").is_file()
            && self
                .paths
                .models
                .join("llm/Qwen3-1.7B/Qwen3-1.7B-Q4_K_M.gguf")
                .is_file()
    }
    async fn bundled_server(&self) -> AppResult<Arc<LlamaServer>> {
        let settings = self.settings.clone();
        let context = tokio::task::spawn_blocking(move || -> AppResult<_> {
            Ok(field(&settings.get("live")?, "NumCtx")
                .and_then(Value::as_i64)
                .unwrap_or(4096)
                .clamp(1024, 16384) as i32)
        })
        .await??;
        let mut state = self.bundled.lock().await;
        if let Some((old, server)) = &*state
            && *old == context
        {
            return Ok(server.clone());
        }
        if let Some((_, old)) = state.take() {
            old.shutdown().await?;
        }
        let server = LlamaServer::new(
            LlamaSpec {
                provider: "bundled",
                executable: self.paths.tool("llama_cpp/llama-server.exe"),
                model_path: self
                    .paths
                    .models
                    .join("llm/Qwen3-1.7B/Qwen3-1.7B-Q4_K_M.gguf"),
                model_label: "model LLM local Qwen3 1.7B".into(),
                threads: self.resources.plan.ai_threads,
                parallelism: 1,
                context,
                idle_timeout: Duration::from_secs(300),
            },
            self.paths.clone(),
            self.resources.clone(),
        )?;
        *state = Some((context, server.clone()));
        Ok(server)
    }
    async fn complete_bundled(
        &self,
        request: &LlmRequest,
        cancel: &Cancellation,
    ) -> AppResult<LlmResponse> {
        let server = self.bundled_server().await?;
        let lease = server.acquire(cancel).await?;
        let mut body = json!({"messages":request.messages,"temperature":request.temperature,"max_tokens":request.max_tokens,"stream":false,"chat_template_kwargs":{"enable_thinking":false}});
        if request.json_output {
            body["response_format"] = json!({"type":"json_object"});
        }
        let call = async {
            let mut response = lease
                .client
                .post(format!(
                    "http://127.0.0.1:{}/v1/chat/completions",
                    lease.port
                ))
                .timeout(Duration::from_secs(90))
                .json(&body)
                .send()
                .await
                .map_err(|error| {
                    ProviderError::new(
                        "bundled",
                        if error.is_timeout() {
                            ProviderErrorKind::Timeout
                        } else {
                            ProviderErrorKind::Network
                        },
                        "Không nhận được phản hồi từ model local.",
                    )
                })?;
            if !response.status().is_success() {
                return Err(bad_response(
                    "bundled",
                    &format!("trả HTTP {}.", response.status().as_u16()),
                )
                .into());
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| {
                ProviderError::new(
                    "bundled",
                    ProviderErrorKind::Network,
                    "Mất kết nối model local.",
                )
            })? {
                if bytes.len().saturating_add(chunk.len()) > 8_388_608 {
                    return Err(bad_response("bundled", "trả dữ liệu vượt giới hạn.").into());
                }
                bytes.extend_from_slice(&chunk);
            }
            let mut value: Value = serde_json::from_slice(&bytes)
                .map_err(|_| bad_response("bundled", "không trả JSON hợp lệ."))?;
            if let Some(content) = value
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
            {
                let cleaned = strip_think(content);
                value["choices"][0]["message"]["content"] = cleaned.into();
            }
            parse_openai("bundled", &value, "qwen3-1.7b")
        };
        let result =
            tokio::select! {biased;_=cancel.cancelled()=>Err(Cancelled.into()),result=call=>result};
        if result.is_err() {
            lease.stop().await?;
        }
        result
    }
    pub async fn shutdown(&self) -> AppResult<()> {
        if let Some((_, server)) = self.bundled.lock().await.take() {
            server.shutdown().await?;
        }
        Ok(())
    }
}
fn spec(id: &str) -> AppResult<&'static LlmSpec> {
    SPECS
        .iter()
        .find(|spec| spec.id == id)
        .ok_or_else(|| "Provider LLM chưa được đăng ký.".into())
}
fn base_url<'a>(spec: &LlmSpec, settings: &'a AiModelsSettings) -> &'a str {
    match spec.id {
        "local" => settings.local_llm_url.trim().trim_end_matches('/'),
        "openai_compat" => settings.open_ai_compat_url.trim().trim_end_matches('/'),
        _ => spec.base_url,
    }
}
fn bad_response(id: &str, message: &str) -> ProviderError {
    ProviderError::new(
        id,
        ProviderErrorKind::BadResponse,
        format!("{id} {message}"),
    )
}
fn parse_openai(id: &str, value: &Value, model: &str) -> AppResult<LlmResponse> {
    let choice = value
        .pointer("/choices/0")
        .filter(|choice| choice.is_object())
        .ok_or_else(|| bad_response(id, "không trả nội dung hợp lệ."))?;
    let content = choice
        .pointer("/message/content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if choice.get("finish_reason").and_then(Value::as_str) == Some("length") {
        return Err(bad_response(id,if content.is_empty() {"hết max_tokens trước khi trả nội dung (model có thinking); tăng max_tokens hoặc chọn model không thinking."}else{"trả nội dung chưa hoàn tất (hết max_tokens); chia yêu cầu thành các phần ngắn hơn."}).into());
    }
    if content.is_empty() {
        return Err(bad_response(id, "trả nội dung rỗng.").into());
    }
    Ok(LlmResponse {
        text: content.into(),
        model: if id == "bundled" {
            "qwen3-1.7b"
        } else {
            value.get("model").and_then(Value::as_str).unwrap_or(model)
        }
        .into(),
        input_tokens: usage(value.pointer("/usage/prompt_tokens"), id)?,
        output_tokens: usage(value.pointer("/usage/completion_tokens"), id)?,
    })
}
fn usage(value: Option<&Value>, id: &str) -> AppResult<Option<i32>> {
    value
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .ok_or_else(|| bad_response(id, "trả thống kê token không hợp lệ.").into())
        })
        .transpose()
}
fn parse_anthropic(value: &Value, model: &str) -> AppResult<LlmResponse> {
    if value.get("stop_reason").and_then(Value::as_str) == Some("max_tokens") {
        return Err(bad_response(
            "anthropic",
            "trả nội dung chưa hoàn tất (hết max_tokens); chia yêu cầu thành các phần ngắn hơn.",
        )
        .into());
    }
    let text = value
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<String>()
        .trim()
        .to_owned();
    if text.is_empty() {
        return Err(bad_response("anthropic", "trả nội dung rỗng.").into());
    }
    Ok(LlmResponse {
        text,
        model: value
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(model)
            .into(),
        input_tokens: usage(value.pointer("/usage/input_tokens"), "anthropic")?,
        output_tokens: usage(value.pointer("/usage/output_tokens"), "anthropic")?,
    })
}
fn openai_body(id: &str, request: &LlmRequest, model: &str) -> Value {
    let mut body =
        json!({"model":model,"messages":request.messages,"temperature":request.temperature});
    let mut maximum = request.max_tokens;
    match id {
        "openai" if model.starts_with("gpt-5") || model.starts_with("gpt-6") => {
            body["max_completion_tokens"] = maximum.into();
            body["reasoning_effort"] =
                if model.starts_with("gpt-6-astra") || model.starts_with("gpt-6.1-sol") {
                    "low"
                } else if ["gpt-5.1", "gpt-5.2", "gpt-5.4", "gpt-5.6", "gpt-6"]
                    .iter()
                    .any(|prefix| model.starts_with(prefix))
                {
                    "none"
                } else {
                    "minimal"
                }
                .into();
            if let Some(object) = body.as_object_mut() {
                object.remove("temperature");
            }
            maximum = 0;
        }
        "deepseek" => body["thinking"] = json!({"type":"disabled"}),
        "gemini" => {
            body["reasoning_effort"] = "low".into();
            maximum = maximum.max(4096);
        }
        "hf" if model.starts_with("Qwen/") => {
            body["chat_template_kwargs"] = json!({"enable_thinking":false})
        }
        _ => {}
    }
    if maximum > 0 {
        body["max_tokens"] = maximum.into();
    }
    if request.json_output {
        body["response_format"] = json!({"type":"json_object"});
    }
    body
}
fn anthropic_body(request: &LlmRequest, model: &str) -> Value {
    let mut system = request
        .messages
        .iter()
        .filter(|message| message.role == ChatRole::System)
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut turns: Vec<ChatMessage> = Vec::new();
    for message in request
        .messages
        .iter()
        .filter(|message| message.role != ChatRole::System)
    {
        if let Some(last) = turns.last_mut()
            && last.role == message.role
        {
            last.content.push_str("\n\n");
            last.content.push_str(&message.content);
        } else {
            turns.push(message.clone());
        }
    }
    if request.json_output {
        if !system.is_empty() {
            system.push_str("\n\n");
        }
        system.push_str("Chỉ trả về một JSON object hợp lệ, không thêm chữ nào khác.");
    }
    let mut body = json!({"model":model,"max_tokens":request.max_tokens,"temperature":request.temperature,"messages":turns});
    if !system.is_empty() {
        body["system"] = system.into();
    }
    body
}
fn strip_think(text: &str) -> String {
    let mut rest = text;
    let mut output = String::new();
    while let Some(start) = rest.find("<think>") {
        output.push_str(&rest[..start]);
        if let Some(end) = rest[start + 7..].find("</think>") {
            rest = &rest[start + 7 + end + 8..];
        } else {
            output.push_str(&rest[start..]);
            return output.trim().into();
        }
    }
    output.push_str(rest);
    output.trim().into()
}
