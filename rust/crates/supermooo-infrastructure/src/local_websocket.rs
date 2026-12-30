use base64::{Engine, engine::general_purpose::STANDARD};
use std::{io, time::Duration};
use supermooo_core::AppResult;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub fn accept_key(key: &str) -> AppResult<String> {
    if !STANDARD.decode(key).is_ok_and(|nonce| nonce.len() == 16) {
        return Err("Khóa bắt tay WebSocket không hợp lệ.".into());
    }
    let input = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    Ok(STANDARD.encode(digest(input.as_bytes())?))
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn digest(input: &[u8]) -> AppResult<[u8; 20]> {
    use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA1_ALG_HANDLE, BCryptHash};
    let mut output = [0_u8; 20];
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA1_ALG_HANDLE,
            std::ptr::null(),
            0,
            input.as_ptr(),
            input.len().try_into()?,
            output.as_mut_ptr(),
            20,
        )
    };
    if status < 0 {
        return Err(format!("Không tạo được phản hồi WebSocket ({status:#x}).").into());
    }
    Ok(output)
}

#[cfg(not(windows))]
fn digest(_: &[u8]) -> AppResult<[u8; 20]> {
    Err("WebSocket cục bộ hiện yêu cầu Windows.".into())
}

pub async fn send(
    socket: &mut (impl AsyncWriteExt + Unpin),
    opcode: u8,
    data: &[u8],
) -> io::Result<()> {
    let mut header = [0; 10];
    header[0] = 0x80 | opcode;
    let length = data.len();
    let header_len = if length < 126 {
        header[1] = length as u8;
        2
    } else if let Ok(length) = u16::try_from(length) {
        header[1] = 126;
        header[2..4].copy_from_slice(&length.to_be_bytes());
        4
    } else {
        header[1] = 127;
        header[2..].copy_from_slice(&(length as u64).to_be_bytes());
        10
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        socket.write_all(&header[..header_len]).await?;
        socket.write_all(data).await
    })
    .await?
}

pub async fn read_control(socket: &mut (impl AsyncReadExt + Unpin)) -> io::Result<(u8, Vec<u8>)> {
    let mut header = [0_u8; 6];
    socket.read_exact(&mut header[..2]).await?;
    let opcode = header[0] & 0x0f;
    let length = usize::from(header[1] & 0x7f);
    if header[0] & 0xf0 != 0x80
        || header[1] & 0x80 == 0
        || length > 125
        || (!matches!(opcode, 8..=10) && !(opcode == 1 && length == 0))
        || (opcode == 8 && length == 1)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid overlay WebSocket frame",
        ));
    }
    socket.read_exact(&mut header[2..]).await?;
    let mut data = vec![0; length];
    socket.read_exact(&mut data).await?;
    for (index, byte) in data.iter_mut().enumerate() {
        *byte ^= header[2 + index % 4];
    }
    Ok((opcode, data))
}

pub(crate) async fn connect_loopback(
    client: &reqwest::Client,
    address: reqwest::Url,
) -> AppResult<reqwest::Upgraded> {
    let nonce = STANDARD.encode(random_block()?);
    let accepted = accept_key(&nonce)?;
    let response = client
        .get(address)
        .header(reqwest::header::CONNECTION, "Upgrade")
        .header(reqwest::header::UPGRADE, "websocket")
        .header("Sec-WebSocket-Key", nonce)
        .header("Sec-WebSocket-Version", "13")
        .send()
        .await?;
    if response.status() != reqwest::StatusCode::SWITCHING_PROTOCOLS
        || response
            .headers()
            .get(reqwest::header::UPGRADE)
            .and_then(|value| value.to_str().ok())
            .is_none_or(|value| !value.eq_ignore_ascii_case("websocket"))
        || response
            .headers()
            .get("Sec-WebSocket-Accept")
            .and_then(|value| value.to_str().ok())
            != Some(&accepted)
    {
        return Err("TikFinity không trả bắt tay WebSocket hợp lệ.".into());
    }
    Ok(response.upgrade().await?)
}

fn random_block() -> AppResult<[u8; 16]> {
    let id = supermooo_core::platform::new_id()?.replace('-', "");
    if id.len() != 32 {
        return Err("Không tạo được khóa WebSocket.".into());
    }
    let mut output = [0; 16];
    for (index, byte) in output.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&id[index * 2..index * 2 + 2], 16)?;
    }
    Ok(output)
}

pub(crate) async fn read_text(
    socket: &mut reqwest::Upgraded,
    max: usize,
) -> AppResult<Option<Vec<u8>>> {
    let mut message = Vec::new();
    let mut continuing = false;
    loop {
        let mut head = [0_u8; 2];
        socket.read_exact(&mut head).await?;
        let fin = head[0] & 0x80 != 0;
        let opcode = head[0] & 0x0f;
        let control = matches!(opcode, 8..=10);
        let length = head[1] & 0x7f;
        if head[0] & 0x70 != 0
            || head[1] & 0x80 != 0
            || (control && (!fin || length > 125))
            || (!control && !matches!((opcode, continuing), (0, true) | (1, false)))
            || (opcode == 8 && length == 1)
        {
            return Err("Gói WebSocket TikFinity không hợp lệ.".into());
        }
        let size: usize = match length {
            126 => socket.read_u16().await?.into(),
            127 => socket.read_u64().await?.try_into()?,
            size => size.into(),
        };
        if (length == 126 && size < 126) || (length == 127 && size <= 65_535) {
            return Err("Độ dài WebSocket TikFinity không hợp lệ.".into());
        }
        if control {
            let mut data = [0_u8; 125];
            socket.read_exact(&mut data[..size]).await?;
            if opcode == 8 {
                return Ok(None);
            }
            if opcode == 9 {
                send_masked_control(socket, 10, &data[..size]).await?;
            }
            continue;
        }
        if size > max.saturating_sub(message.len()) {
            return Err("Gói WebSocket TikFinity vượt giới hạn.".into());
        }
        let start = message.len();
        message.resize(start + size, 0);
        socket.read_exact(&mut message[start..]).await?;
        if fin {
            return Ok(Some(message));
        }
        continuing = true;
    }
}

async fn send_masked_control(
    socket: &mut reqwest::Upgraded,
    opcode: u8,
    data: &[u8],
) -> AppResult<()> {
    let random = random_block()?;
    let mask = &random[..4];
    let mut frame = [0_u8; 131];
    frame[0] = 0x80 | opcode;
    frame[1] = 0x80 | data.len() as u8;
    frame[2..6].copy_from_slice(mask);
    for (index, &byte) in data.iter().enumerate() {
        frame[6 + index] = byte ^ mask[index % 4];
    }
    socket.write_all(&frame[..6 + data.len()]).await?;
    socket.flush().await?;
    Ok(())
}
