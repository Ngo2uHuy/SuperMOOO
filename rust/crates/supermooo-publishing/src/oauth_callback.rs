use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use supermooo_core::AppResult;
use supermooo_infrastructure::cancellation::{Cancellation, Cancelled};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::Instant,
};

pub const DEFAULT_PORT: u16 = 8765;

pub struct LoopbackCallback {
    listener: TcpListener,
    ipv6: Option<TcpListener>,
    redirect: reqwest::Url,
}

impl LoopbackCallback {
    pub(crate) async fn bind_suno() -> AppResult<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        Ok(Self {
            listener,
            ipv6: None,
            redirect: reqwest::Url::parse(&format!("http://127.0.0.1:{port}/callback/"))?,
        })
    }

    pub async fn bind(provider: &str, host: &str) -> AppResult<Self> {
        if !matches!(provider, "youtube" | "meta" | "tiktok")
            || !matches!(host, "127.0.0.1" | "localhost")
        {
            return Err("Địa chỉ callback OAuth không hợp lệ.".into());
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, DEFAULT_PORT))
            .await
            .map_err(|_| {
                format!(
                    "Không mở được cổng callback {DEFAULT_PORT}; kiểm tra phiên đăng nhập đang mở."
                )
            })?;
        let ipv6 = if host == "localhost" {
            Some(TcpListener::bind((Ipv6Addr::LOCALHOST,DEFAULT_PORT)).await.map_err(|_|"Không mở được callback localhost trên IPv6; kiểm tra cổng đang bận hoặc chọn callback 127.0.0.1 trong Cài đặt.")?)
        } else {
            None
        };
        let redirect =
            reqwest::Url::parse(&format!("http://{host}:{DEFAULT_PORT}/callback/{provider}"))?;
        Ok(Self {
            listener,
            ipv6,
            redirect,
        })
    }

    pub fn redirect_uri(&self) -> &str {
        self.redirect.as_str()
    }

    async fn accept(&self) -> std::io::Result<(TcpStream, SocketAddr)> {
        if let Some(ipv6) = &self.ipv6 {
            tokio::select! {accepted=self.listener.accept()=>accepted,accepted=ipv6.accept()=>accepted}
        } else {
            self.listener.accept().await
        }
    }

    pub async fn wait(
        self,
        expected_state: &str,
        deadline: Instant,
        cancel: &Cancellation,
    ) -> AppResult<String> {
        if expected_state.is_empty() {
            return Err("Thiếu state của phiên OAuth.".into());
        }
        loop {
            let (mut stream, peer) = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Cancelled.into()),
                _ = tokio::time::sleep_until(deadline) => return Err("Phiên đăng nhập đã hết hạn.".into()),
                accepted = self.accept() => accepted?,
            };
            if !peer.ip().is_loopback() {
                continue;
            }
            let request_deadline = deadline.min(Instant::now() + Duration::from_secs(2));
            let request = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Cancelled.into()),
                request = tokio::time::timeout_at(request_deadline, read_request(&mut stream)) => request,
            };
            let callback = match request {
                Ok(Ok(request)) => parse_callback(&request, &self.redirect, expected_state),
                _ => Callback::Invalid,
            };
            let (status, message) = match &callback {
                Callback::Invalid => (
                    "400 Bad Request",
                    "Phiên đăng nhập không hợp lệ. Quay lại ứng dụng để đăng nhập.",
                ),
                Callback::Denied => (
                    "200 OK",
                    "Bạn đã từ chối đăng nhập hoặc cấp quyền. Quay lại ứng dụng để thử lại.",
                ),
                Callback::Code(_) => (
                    "200 OK",
                    "Đã nhận kết quả đăng nhập. Quay lại ứng dụng để xem kết quả kết nối.",
                ),
            };
            // Không phản chiếu code, state hoặc lỗi do nền tảng gửi trong trang callback.
            let _ = tokio::time::timeout(
                Duration::from_secs(1),
                respond(&mut stream, status, message),
            )
            .await;
            match callback {
                Callback::Code(code) => return Ok(code),
                Callback::Denied => {
                    return Err("Bạn đã từ chối đăng nhập hoặc cấp quyền trên nền tảng.".into());
                }
                Callback::Invalid => {}
            }
        }
    }
}

enum Callback {
    Invalid,
    Denied,
    Code(String),
}

async fn read_request(stream: &mut TcpStream) -> AppResult<String> {
    let mut request = Vec::with_capacity(1024);
    let mut buffer = [0_u8; 1024];
    loop {
        let length = stream.read(&mut buffer).await?;
        if length == 0 {
            return Err("Callback đóng kết nối trước khi gửi đủ request.".into());
        }
        request.extend_from_slice(&buffer[..length]);
        if request.len() > 8192 {
            return Err("Callback OAuth vượt giới hạn kích thước.".into());
        }
        if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            if end + 4 != request.len() {
                return Err("Callback OAuth không được chứa body.".into());
            }
            return String::from_utf8(request)
                .map_err(|_| "Callback OAuth không đúng UTF-8.".into());
        }
    }
}

fn parse_callback(request: &str, redirect: &reqwest::Url, expected_state: &str) -> Callback {
    let mut lines = request.split("\r\n");
    let Some(first) = lines.next() else {
        return Callback::Invalid;
    };
    let parts: Vec<_> = first.split(' ').collect();
    if parts.len() != 3
        || parts[0] != "GET"
        || !matches!(parts[2], "HTTP/1.0" | "HTTP/1.1")
        || !parts[1].starts_with('/')
        || parts[1].starts_with("//")
        || parts[1].contains('#')
    {
        return Callback::Invalid;
    }
    let authority = format!(
        "{}:{}",
        redirect.host_str().unwrap_or_default(),
        redirect.port_or_known_default().unwrap_or_default()
    );
    let mut hosts = 0;
    for line in lines.take_while(|line| !line.is_empty()) {
        let Some((name, value)) = line.split_once(':') else {
            return Callback::Invalid;
        };
        if name.eq_ignore_ascii_case("host") {
            hosts += 1;
            if !value.trim().eq_ignore_ascii_case(&authority) {
                return Callback::Invalid;
            }
        }
        if name.eq_ignore_ascii_case("transfer-encoding")
            || (name.eq_ignore_ascii_case("content-length") && value.trim() != "0")
        {
            return Callback::Invalid;
        }
    }
    if hosts != 1 {
        return Callback::Invalid;
    }
    let Ok(url) = reqwest::Url::parse(&format!("http://{authority}{}", parts[1])) else {
        return Callback::Invalid;
    };
    if url.path() != redirect.path()
        || url.host_str() != redirect.host_str()
        || url.port() != redirect.port()
    {
        return Callback::Invalid;
    }
    let (mut state, mut code, mut denied) = (None, None, false);
    let mut error_seen = false;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "state" => {
                if state.replace(value.into_owned()).is_some() {
                    return Callback::Invalid;
                }
            }
            "code" => {
                if code.replace(value.into_owned()).is_some() {
                    return Callback::Invalid;
                }
            }
            "error" => {
                if error_seen {
                    return Callback::Invalid;
                }
                error_seen = true;
                denied = true;
            }
            _ => {}
        }
    }
    if !state
        .as_deref()
        .is_some_and(|state| state_equals(expected_state, state))
    {
        return Callback::Invalid;
    }
    if denied {
        return Callback::Denied;
    }
    match code {
        Some(code) if !code.is_empty() => Callback::Code(code),
        _ => Callback::Invalid,
    }
}

fn state_equals(expected: &str, actual: &str) -> bool {
    if expected.len() != actual.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (&left, &right) in expected.as_bytes().iter().zip(actual.as_bytes()) {
        difference |= std::hint::black_box(left ^ right);
    }
    std::hint::black_box(difference) == 0
}

async fn respond(stream: &mut TcpStream, status: &str, body: &str) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}
