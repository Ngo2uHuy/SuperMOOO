use crate::{oauth::Pkce, oauth_callback::LoopbackCallback};
use reqwest::{RequestBuilder, Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use supermooo_core::{AppResult, platform};
use supermooo_data::{Database, secrets::SecretStore};
use supermooo_infrastructure::{
    cancellation::{Cancellation, Cancelled},
    network::router::{GlobalHttp, NetworkRouter},
};
use tokio::{sync::Mutex, time::Instant};

const RESOURCE: &str = "https://api.suno.com/mcp";
const ISSUER: &str = "https://studio-api-prod.suno.com/api/v2/external/oauth";
const METADATA: &str =
    "https://studio-api-prod.suno.com/.well-known/oauth-authorization-server/api/v2/external/oauth";
const SECRET_SCOPE: &str = "music:suno";
const SECRET_NAME: &str = "oauth";
const PROTOCOL: &str = "2025-03-26";
const MAX_REPLY: usize = 4 * 1024 * 1024;

#[derive(Clone)]
pub struct Tool {
    pub name: String,
    pub title: String,
    pub description: String,
    pub schema: Value,
    pub read_only: bool,
}

pub enum Action {
    Status,
    Connect,
    Disconnect,
    List,
    Call {
        name: String,
        arguments: Value,
        confirmed: bool,
    },
}

pub enum Outcome {
    Connected(bool),
    Tools(Vec<Tool>),
    Result(Value),
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
struct Token {
    client_id: String,
    access_token: String,
    refresh_token: Option<String>,
    expires_utc: chrono::DateTime<chrono::Utc>,
}

struct Session {
    protocol: String,
    id: Option<reqwest::header::HeaderValue>,
    initialized: bool,
    sequence: u64,
    tools: HashMap<String, Tool>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            protocol: PROTOCOL.into(),
            id: None,
            initialized: false,
            sequence: 0,
            tools: HashMap::new(),
        }
    }
}

pub struct Client {
    secrets: SecretStore,
    router: Arc<NetworkRouter>,
    session: Mutex<Session>,
}

impl Client {
    pub fn new(database: Database, router: Arc<NetworkRouter>) -> Self {
        Self {
            secrets: SecretStore::new(database),
            router,
            session: Mutex::default(),
        }
    }

    pub async fn execute(&self, action: Action, cancel: &Cancellation) -> AppResult<Outcome> {
        let seconds = match action {
            Action::Status | Action::Disconnect => 30,
            Action::Connect => 300,
            Action::List => 120,
            Action::Call { .. } => 600,
        };
        let deadline = Instant::now() + Duration::from_secs(seconds);
        let timed_out = if matches!(action, Action::Call { .. }) {
            "Công cụ Suno quá thời gian. Kiểm tra thư viện trước khi chạy lại."
        } else {
            "Tác vụ Suno quá thời gian."
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Cancelled.into()),
            _ = tokio::time::sleep_until(deadline) => Err(timed_out.into()),
            result = self.perform(action, deadline, cancel) => result,
        }
    }

    async fn perform(
        &self,
        action: Action,
        deadline: Instant,
        cancel: &Cancellation,
    ) -> AppResult<Outcome> {
        let mut session = self.session.lock().await;
        if matches!(action, Action::Status) {
            return Ok(Outcome::Connected(self.load_token()?.is_some()));
        }
        if matches!(action, Action::Disconnect) && self.load_token()?.is_none() {
            *session = Session::default();
            return Ok(Outcome::Connected(false));
        }
        let route = self.router.acquire(cancel).await?;
        route.run(async {
            match action {
                Action::Status => unreachable!(),
                Action::Connect => {
                    self.connect(&route, deadline, cancel).await?;
                    *session = Session::default();
                    Ok(Outcome::Connected(true))
                }
                Action::Disconnect => {
                    let token = self.load_token()?.ok_or("Phiên Suno đã thay đổi.")?;
                    let metadata = metadata(&route).await?;
                    let revoke = endpoint(&metadata, "revocation_endpoint")?;
                    send(route.client.post(revoke).form(&[
                        ("token", token.refresh_token.as_deref().unwrap_or(&token.access_token)),
                        ("client_id", token.client_id.as_str()),
                    ])).await?;
                    self.secrets.delete(SECRET_SCOPE, SECRET_NAME)?;
                    *session = Session::default();
                    Ok(Outcome::Connected(false))
                }
                Action::List => {
                    let token = self.access_token(&route).await?;
                    session.initialize(&route, &token).await?;
                    let mut cursor = None::<String>;
                    let mut names = HashSet::new();
                    let mut tools = Vec::new();
                    for _ in 0..20 {
                        let params = cursor.as_ref().map_or_else(|| json!({}), |value| json!({"cursor": value}));
                        let result = session.rpc(&route, &token, "tools/list", Some(params)).await?;
                        let items = result["tools"].as_array().ok_or("Suno trả danh sách công cụ không hợp lệ.")?;
                        for item in items {
                            let name = item["name"].as_str().filter(|name| !name.is_empty() && name.len() <= 256)
                                .ok_or("Suno trả tên công cụ không hợp lệ.")?;
                            if !names.insert(name.to_owned()) || tools.len() >= 256 {
                                return Err("Danh sách công cụ Suno bị trùng hoặc quá lớn.".into());
                            }
                            tools.push(Tool {
                                name: name.into(),
                                title: item["title"].as_str().unwrap_or(name).into(),
                                description: item["description"].as_str().unwrap_or_default().into(),
                                schema: item["inputSchema"].clone(),
                                read_only: item["annotations"]["readOnlyHint"].as_bool() == Some(true),
                            });
                        }
                        cursor = result["nextCursor"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
                        if cursor.is_none() {
                            session.tools = tools.iter().map(|tool| (tool.name.clone(), tool.clone())).collect();
                            return Ok(Outcome::Tools(tools));
                        }
                    }
                    Err("Suno trả quá nhiều trang công cụ.".into())
                }
                Action::Call { name, arguments, confirmed } => {
                    let tool = session.tools.get(&name).ok_or("Tải lại danh sách công cụ Suno trước khi chạy.")?;
                    if !tool.read_only && !confirmed {
                        return Err("Cần xác nhận trước khi chạy công cụ Suno này.".into());
                    }
                    validate(&tool.schema, &arguments)?;
                    let token = self.access_token(&route).await?;
                    session.initialize(&route, &token).await?;
                    let result = session.rpc(&route, &token, "tools/call", Some(json!({"name": name, "arguments": arguments}))).await?;
                    if result["isError"].as_bool() == Some(true) {
                        return Err("Suno báo lỗi khi chạy công cụ. Kiểm tra tham số và thư viện trước khi chạy lại.".into());
                    }
                    Ok(Outcome::Result(result))
                }
            }
        }, cancel).await
    }

    async fn connect(
        &self,
        route: &GlobalHttp,
        deadline: Instant,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let metadata = metadata(route).await?;
        let callback = LoopbackCallback::bind_suno().await?;
        let redirect = callback.redirect_uri().to_owned();
        let registration = json_response(
            route
                .client
                .post(endpoint(&metadata, "registration_endpoint")?)
                .json(&json!({
                    "client_name": "SuperMOOO",
                    "redirect_uris": [redirect],
                    "grant_types": ["authorization_code", "refresh_token"],
                    "response_types": ["code"],
                    "token_endpoint_auth_method": "none",
                })),
        )
        .await?;
        let client_id = registration["client_id"]
            .as_str()
            .filter(|value| !value.is_empty() && value.len() <= 1024)
            .ok_or("Suno không cấp client_id. Kiểm tra quyền MCP của tài khoản.")?;
        let state = Pkce::new_state()?;
        let verifier = Pkce::new_verifier()?;
        let challenge = Pkce::challenge_s256(&verifier);
        let mut authorize = endpoint(&metadata, "authorization_endpoint")?;
        authorize.query_pairs_mut().extend_pairs([
            ("response_type", "code"), ("client_id", client_id), ("redirect_uri", &redirect),
            ("scope", "api:v0 credits:spend download library:read library:search library:write offline_access profile:read"),
            ("state", &state), ("code_challenge", &challenge), ("code_challenge_method", "S256"), ("resource", RESOURCE),
        ]);
        platform::open_url(authorize.as_str())?;
        let code = callback.wait(&state, deadline, cancel).await?;
        let tokens = json_response(
            route
                .client
                .post(endpoint(&metadata, "token_endpoint")?)
                .form(&[
                    ("grant_type", "authorization_code"),
                    ("client_id", client_id),
                    ("code", &code),
                    ("redirect_uri", &redirect),
                    ("code_verifier", &verifier),
                    ("resource", RESOURCE),
                ]),
        )
        .await?;
        self.save_token(&parse_token(&tokens, client_id, None)?)
    }

    async fn access_token(&self, route: &GlobalHttp) -> AppResult<String> {
        let token = self
            .load_token()?
            .ok_or("Kết nối tài khoản Suno trước khi dùng công cụ.")?;
        if token.expires_utc > chrono::Utc::now() + chrono::TimeDelta::minutes(1) {
            return Ok(token.access_token);
        }
        let refresh = token
            .refresh_token
            .as_deref()
            .filter(|value| !value.is_empty())
            .ok_or("Phiên Suno đã hết hạn. Kết nối lại tài khoản.")?;
        let metadata = metadata(route).await?;
        let result = json_response(
            route
                .client
                .post(endpoint(&metadata, "token_endpoint")?)
                .form(&[
                    ("grant_type", "refresh_token"),
                    ("client_id", &token.client_id),
                    ("refresh_token", refresh),
                    ("resource", RESOURCE),
                ]),
        )
        .await?;
        let token = parse_token(&result, &token.client_id, Some(refresh))?;
        self.save_token(&token)?;
        Ok(token.access_token)
    }

    fn load_token(&self) -> AppResult<Option<Token>> {
        self.secrets
            .get(SECRET_SCOPE, SECRET_NAME)?
            .map(|secret| {
                let token: Token = serde_json::from_str(secret.as_str()?)
                    .map_err(|_| "Phiên Suno đã lưu không hợp lệ. Kết nối lại tài khoản.")?;
                if token.access_token.is_empty() || token.client_id.is_empty() {
                    return Err("Phiên Suno đã lưu thiếu thông tin đăng nhập.".into());
                }
                Ok(token)
            })
            .transpose()
    }

    fn save_token(&self, token: &Token) -> AppResult<()> {
        self.secrets.set(
            SECRET_SCOPE,
            SECRET_NAME,
            &serde_json::to_string(token)?,
            "ok",
        )
    }
}

impl Session {
    async fn initialize(&mut self, route: &GlobalHttp, token: &str) -> AppResult<()> {
        if self.initialized {
            return Ok(());
        }
        self.id = None;
        self.protocol = PROTOCOL.into();
        let result = self
            .rpc(
                route,
                token,
                "initialize",
                Some(json!({
                    "protocolVersion": PROTOCOL, "capabilities": {},
                    "clientInfo": {"name": "SuperMOOO", "version": "1.0"}
                })),
            )
            .await?;
        let version = result["protocolVersion"].as_str().unwrap_or(PROTOCOL);
        if !matches!(version, PROTOCOL | "2025-06-18" | "2025-11-25") {
            return Err("Phiên bản giao thức Suno MCP chưa được hỗ trợ.".into());
        }
        self.protocol = version.into();
        self.rpc(route, token, "notifications/initialized", None)
            .await?;
        self.initialized = true;
        Ok(())
    }

    async fn rpc(
        &mut self,
        route: &GlobalHttp,
        token: &str,
        method: &str,
        params: Option<Value>,
    ) -> AppResult<Value> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or("ID phiên Suno bị tràn.")?;
        let id = self.sequence;
        let notification = method == "notifications/initialized";
        let mut body = json!({"jsonrpc": "2.0", "method": method});
        if !notification {
            body["id"] = id.into();
        }
        if let Some(params) = params {
            body["params"] = params;
        }
        let mut request = route
            .client
            .post(RESOURCE)
            .bearer_auth(token)
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", &self.protocol)
            .json(&body);
        if let Some(session) = &self.id {
            request = request.header("Mcp-Session-Id", session.clone());
        }
        let response = request
            .send()
            .await
            .map_err(|_| "Không kết nối được Suno. Tác vụ chưa được tự chạy lại.")?;
        let status = response.status();
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND) {
            self.initialized = false;
            self.id = None;
        }
        check_status(status)?;
        if let Some(value) = response.headers().get("Mcp-Session-Id") {
            if value.len() > 1024 {
                return Err("Suno trả session ID quá dài.".into());
            }
            self.id = Some(value.clone());
        }
        if notification {
            return Ok(Value::Null);
        }
        let event_stream = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream"));
        let value = if event_stream {
            read_event(response, id).await?
        } else {
            serde_json::from_slice(&body_bytes(response, MAX_REPLY).await?)?
        };
        if !matching_id(&value, id) || value["jsonrpc"] != "2.0" {
            return Err("Suno trả phản hồi MCP không khớp yêu cầu.".into());
        }
        if !value["error"].is_null() {
            return Err(
                "Suno từ chối công cụ hoặc tham số. Kiểm tra quyền MCP và thông số.".into(),
            );
        }
        value
            .get("result")
            .cloned()
            .filter(|result| !result.is_null())
            .ok_or_else(|| "Suno không trả kết quả công cụ hợp lệ.".into())
    }
}

async fn read_event(mut response: Response, id: u64) -> AppResult<Value> {
    let mut pending = Vec::new();
    let mut data = Vec::new();
    let mut total = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Luồng phản hồi Suno bị gián đoạn.")?
    {
        total += chunk.len();
        if total > MAX_REPLY {
            return Err("Phản hồi Suno vượt giới hạn dung lượng.".into());
        }
        pending.extend_from_slice(&chunk);
        let mut read = 0;
        for line in pending.split_inclusive(|byte| *byte == b'\n') {
            let Some(line_without_lf) = line.strip_suffix(b"\n") else {
                break;
            };
            read += line.len();
            let line = line_without_lf
                .strip_suffix(b"\r")
                .unwrap_or(line_without_lf);
            if let Some(value) = line.strip_prefix(b"data:") {
                data.extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
                data.push(b'\n');
            } else if line.is_empty() && !data.is_empty() {
                let candidate: Value = serde_json::from_slice(&data)?;
                if matching_id(&candidate, id) {
                    return Ok(candidate);
                }
                data.clear();
            }
        }
        pending.drain(..read);
    }
    Err("Suno đóng luồng trước khi trả kết quả MCP.".into())
}

fn matching_id(value: &Value, id: u64) -> bool {
    value["id"]
        .as_u64()
        .or_else(|| value["id"].as_str()?.parse().ok())
        == Some(id)
}

async fn metadata(route: &GlobalHttp) -> AppResult<Value> {
    let value = json_response(route.client.get(METADATA)).await?;
    if value["issuer"].as_str() != Some(ISSUER) {
        return Err("Suno trả metadata OAuth khác issuer chính thức.".into());
    }
    Ok(value)
}

fn endpoint(metadata: &Value, key: &str) -> AppResult<Url> {
    let url: Url = metadata[key]
        .as_str()
        .ok_or("Suno thiếu endpoint OAuth.")?
        .parse()
        .map_err(|_| "Endpoint OAuth Suno không hợp lệ.")?;
    if url.scheme() != "https"
        || url.host_str() != Some("studio-api-prod.suno.com")
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || !url.path().starts_with("/api/v2/external/oauth/")
    {
        return Err("Endpoint OAuth Suno không hợp lệ.".into());
    }
    Ok(url)
}

async fn json_response(request: RequestBuilder) -> AppResult<Value> {
    let bytes = body_bytes(send(request).await?, 1024 * 1024).await?;
    serde_json::from_slice(&bytes).map_err(|_| "Suno trả JSON không hợp lệ.".into())
}

async fn send(request: RequestBuilder) -> AppResult<Response> {
    let response = request
        .send()
        .await
        .map_err(|_| "Không kết nối được Suno.")?;
    check_status(response.status())?;
    Ok(response)
}

fn check_status(status: StatusCode) -> AppResult<()> {
    if !status.is_success() {
        return Err(
            format!("Suno trả HTTP {status}. Kiểm tra đăng nhập, quyền MCP hoặc credit.").into(),
        );
    }
    Ok(())
}

async fn body_bytes(mut response: Response, limit: usize) -> AppResult<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Phản hồi Suno bị gián đoạn.")?
    {
        if bytes.len() + chunk.len() > limit {
            return Err("Phản hồi Suno vượt giới hạn dung lượng.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn parse_token(value: &Value, client_id: &str, previous: Option<&str>) -> AppResult<Token> {
    let access_token = value["access_token"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or("Suno chưa cấp access token.")?
        .to_owned();
    let refresh_token = value["refresh_token"]
        .as_str()
        .filter(|value| !value.is_empty())
        .or(previous)
        .map(str::to_owned);
    let lifetime = value["expires_in"].as_i64().unwrap_or(3600);
    let lifetime = chrono::TimeDelta::try_seconds(lifetime)
        .and_then(|value| chrono::Utc::now().checked_add_signed(value))
        .ok_or("Thời hạn token Suno không hợp lệ.")?;
    Ok(Token {
        client_id: client_id.into(),
        access_token,
        refresh_token,
        expires_utc: lifetime,
    })
}

fn validate(schema: &Value, arguments: &Value) -> AppResult<()> {
    let arguments = arguments
        .as_object()
        .ok_or("Tham số công cụ Suno phải là đối tượng JSON.")?;
    if serde_json::to_vec(arguments)?.len() > 256 * 1024 {
        return Err("Tham số công cụ Suno vượt giới hạn 256 KB.".into());
    }
    for field in schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if arguments.get(field).is_none_or(Value::is_null) {
            return Err(format!("Thiếu tham số Suno: {field}.").into());
        }
    }
    if schema["additionalProperties"].as_bool() == Some(false) {
        for field in arguments.keys() {
            if schema["properties"].get(field).is_none() {
                return Err(format!("Tham số Suno không tồn tại: {field}.").into());
            }
        }
    }
    Ok(())
}

pub fn audio_url(input: &str) -> AppResult<Url> {
    let url = Url::parse(input.trim())
        .ok()
        .filter(|url| {
            url.scheme() == "https"
                && url.port_or_known_default() == Some(443)
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
                && url
                    .host_str()
                    .is_some_and(|host| host.ends_with(".suno.ai") || host.ends_with(".suno.com"))
        })
        .ok_or("Chỉ nhập URL audio HTTPS do Suno trả về.")?;
    Ok(url)
}
