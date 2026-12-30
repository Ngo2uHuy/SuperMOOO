#![allow(unsafe_code)]

use serde_json::{Value, json};
use std::{ffi::c_void, ptr};
use supermooo_core::AppResult;
use windows_sys::Win32::Networking::WinHttp::*;

struct Handle(*mut c_void);
impl Handle {
    fn new(handle: *mut c_void) -> AppResult<Self> {
        if handle.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(Self(handle))
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

pub(crate) struct DevToolsSocket {
    socket: Handle,
    _connection: Handle,
    _session: Handle,
}

impl DevToolsSocket {
    pub(crate) fn connect(port: u16, path: &str) -> AppResult<Self> {
        Self::connect_loopback("127.0.0.1", port, path, 10_000)
    }

    pub(crate) fn connect_loopback(
        host: &str,
        port: u16,
        path: &str,
        receive_ms: i32,
    ) -> AppResult<Self> {
        let wide = |text: &str| text.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        let agent = wide("SuperMOOO Motion");
        let host = wide(host);
        let path = wide(path);
        // Every handle stays on the browser capture thread.
        unsafe {
            let session = Handle::new(WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            ))?;
            check(WinHttpSetTimeouts(session.0, 3000, 3000, 10000, receive_ms))?;
            let connection = Handle::new(WinHttpConnect(session.0, host.as_ptr(), port, 0))?;
            let request = Handle::new(WinHttpOpenRequest(
                connection.0,
                ptr::null(),
                path.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                0,
            ))?;
            let features = WINHTTP_DISABLE_REDIRECTS;
            check(WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_DISABLE_FEATURE,
                (&features as *const u32).cast(),
                4,
            ))?;
            check(WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET,
                ptr::null(),
                0,
            ))?;
            check(WinHttpSendRequest(
                request.0,
                ptr::null(),
                0,
                ptr::null(),
                0,
                0,
                0,
            ))?;
            check(WinHttpReceiveResponse(request.0, ptr::null_mut()))?;
            let socket = Handle::new(WinHttpWebSocketCompleteUpgrade(request.0, 0))?;
            Ok(Self {
                socket,
                _connection: connection,
                _session: session,
            })
        }
    }

    pub(crate) fn send(&self, message: &[u8]) -> AppResult<()> {
        let len = u32::try_from(message.len())?;
        let code = unsafe {
            WinHttpWebSocketSend(
                self.socket.0,
                WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE,
                message.as_ptr().cast(),
                len,
            )
        };
        if code != 0 {
            return Err(std::io::Error::from_raw_os_error(code as i32).into());
        }
        Ok(())
    }

    pub(crate) fn receive(&self) -> AppResult<Vec<u8>> {
        self.receive_bounded(48 * 1024 * 1024)
    }

    pub(crate) fn receive_bounded(&self, limit: usize) -> AppResult<Vec<u8>> {
        let mut response = Vec::new();
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let mut count = 0;
            let mut kind = 0;
            let code = unsafe {
                WinHttpWebSocketReceive(
                    self.socket.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut count,
                    &mut kind,
                )
            };
            if code != 0 {
                return Err(std::io::Error::from_raw_os_error(code as i32).into());
            }
            if response.len() + count as usize > limit {
                return Err(format!("Gói WebSocket vượt {limit} byte.").into());
            }
            response.extend_from_slice(&buffer[..count as usize]);
            match kind {
                WINHTTP_WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE => {}
                WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE => return Ok(response),
                WINHTTP_WEB_SOCKET_CLOSE_BUFFER_TYPE => {
                    return Err("Máy chủ đã đóng kết nối WebSocket.".into());
                }
                _ => return Err("Máy chủ trả gói WebSocket không phải văn bản.".into()),
            }
        }
    }
}

pub fn read_site_cookies(port: u16, page_id: &str, url: &str) -> AppResult<Vec<Value>> {
    if page_id.is_empty()
        || page_id.len() > 128
        || !page_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err("Mã trang DevTools không hợp lệ.".into());
    }
    let path = format!("/devtools/page/{page_id}");
    let socket = DevToolsSocket::connect_loopback("127.0.0.1", port, &path, 3_000)?;
    socket.send(&serde_json::to_vec(&json!({
        "id": 1,
        "method": "Network.getCookies",
        "params": {"urls": [url]},
    }))?)?;
    let response: Value = serde_json::from_slice(&socket.receive_bounded(1024 * 1024)?)
        .map_err(|_| "Không đọc được phản hồi cookie từ trình duyệt.")?;
    if response["id"].as_u64() != Some(1) {
        return Err("Phản hồi cookie từ trình duyệt không hợp lệ.".into());
    }
    response["result"]["cookies"]
        .as_array()
        .cloned()
        .ok_or_else(|| "Trình duyệt không trả cookie cho trang tài khoản.".into())
}

fn check(status: i32) -> AppResult<()> {
    if status == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
