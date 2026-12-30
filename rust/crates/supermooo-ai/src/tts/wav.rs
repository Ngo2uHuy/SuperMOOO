use std::{fs::File, io::Read, path::Path};
use supermooo_core::AppResult;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WavFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
}
pub struct WavInfo {
    pub format: WavFormat,
    pub offset: usize,
    pub length: usize,
}
impl WavFormat {
    fn bytes_per_second(self) -> AppResult<u64> {
        let bytes = u64::from(self.sample_rate)
            * u64::from(self.channels)
            * u64::from(self.bits_per_sample / 8);
        if bytes == 0 {
            return Err("Audio rỗng hoặc định dạng WAV không hợp lệ.".into());
        }
        Ok(bytes)
    }
}
pub fn parse(wav: &[u8]) -> AppResult<WavInfo> {
    if wav.len() < 12 || &wav[..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return Err("Không phải file WAV hợp lệ.".into());
    }
    let mut format = None;
    let mut pos = 12usize;
    while pos.saturating_add(8) <= wav.len() {
        let id = &wav[pos..pos + 4];
        let size = u32::from_le_bytes(wav[pos + 4..pos + 8].try_into()?) as usize;
        let body = pos + 8;
        if id == b"fmt " && size >= 16 && body + 16 <= wav.len() {
            format = Some(WavFormat {
                sample_rate: u32::from_le_bytes(wav[body + 4..body + 8].try_into()?),
                channels: u16::from_le_bytes(wav[body + 2..body + 4].try_into()?),
                bits_per_sample: u16::from_le_bytes(wav[body + 14..body + 16].try_into()?),
            });
        } else if id == b"data" {
            return Ok(WavInfo {
                format: format.ok_or("WAV thiếu khối fmt trước data.")?,
                offset: body,
                length: size.min(wav.len() - body),
            });
        }
        pos = body.saturating_add(size).saturating_add(size & 1);
    }
    Err("WAV thiếu khối fmt/data.".into())
}
pub fn describe(wav: &[u8]) -> AppResult<(f64, u32)> {
    let info = parse(wav)?;
    if info.length == 0 {
        return Err("Audio rỗng.".into());
    }
    Ok((
        info.length as f64 / info.format.bytes_per_second()? as f64,
        info.format.sample_rate,
    ))
}
pub fn describe_file(path: &Path) -> AppResult<(f64, u32)> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut head = vec![0; size.min(4096) as usize];
    file.read_exact(&mut head)?;
    let info = parse(&head)?;
    let data = size.saturating_sub(info.offset as u64);
    if data == 0 {
        return Err("Audio rỗng.".into());
    }
    Ok((
        data as f64 / info.format.bytes_per_second()? as f64,
        info.format.sample_rate,
    ))
}
pub fn edge_silence(path: &Path, threshold_db: f64) -> AppResult<(f64, f64)> {
    if !threshold_db.is_finite() {
        return Err("Ngưỡng khoảng lặng không hợp lệ.".into());
    }
    let wav = std::fs::read(path)?;
    let info = parse(&wav)?;
    let format = info.format;
    if format.bits_per_sample != 16 || format.channels == 0 || format.sample_rate == 0 {
        return Ok((0.0, 0.0));
    }
    let frame = usize::from(format.channels) * 2;
    let window = (format.sample_rate as usize / 100).max(1);
    let windows = info.length / frame / window;
    if windows == 0 {
        return Ok((0.0, 0.0));
    }
    let limit = 32768.0 * 10f64.powf(threshold_db / 20.0);
    let loud = |index: usize| {
        let start = info.offset + index * window * frame;
        let data = &wav[start..start + window * frame];
        let sum = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|sample| f64::from(i16::from_le_bytes([sample[0], sample[1]])).powi(2))
            .sum::<f64>();
        (sum / (data.len() / 2) as f64).sqrt() >= limit
    };
    let first = (0..windows).find(|index| loud(*index));
    let Some(first) = first else {
        return Ok((0.0, 0.0));
    };
    let last = (first..windows)
        .rfind(|index| loud(*index))
        .unwrap_or(first);
    let total = info.length as f64 / frame as f64 / f64::from(format.sample_rate);
    Ok((
        first as f64 * window as f64 / f64::from(format.sample_rate),
        (total - (last + 1) as f64 * window as f64 / f64::from(format.sample_rate)).max(0.0),
    ))
}
pub fn from_pcm16(pcm: &[u8], sample_rate: u32, channels: u16) -> AppResult<Vec<u8>> {
    build(
        pcm,
        WavFormat {
            sample_rate,
            channels,
            bits_per_sample: 16,
        },
    )
}
pub fn concat(wavs: &[Vec<u8>]) -> AppResult<Vec<u8>> {
    if wavs.len() == 1 {
        return Ok(wavs[0].clone());
    }
    let mut pcm = Vec::new();
    let mut first = None;
    for wav in wavs {
        let info = parse(wav)?;
        if first.is_some_and(|format| format != info.format) {
            return Err("Các khối audio khác định dạng, không nối được.".into());
        }
        first = Some(info.format);
        pcm.extend_from_slice(&wav[info.offset..info.offset + info.length]);
    }
    build(&pcm, first.ok_or("Không có audio để nối.")?)
}
fn build(pcm: &[u8], format: WavFormat) -> AppResult<Vec<u8>> {
    let byte_rate = u32::try_from(format.bytes_per_second()?)?;
    let align = u16::try_from(u32::from(format.channels) * u32::from(format.bits_per_sample) / 8)?;
    let length = u32::try_from(pcm.len())?;
    let riff_length = length
        .checked_add(36)
        .ok_or("WAV vượt giới hạn kích thước.")?;
    if !pcm.len().is_multiple_of(usize::from(align)) {
        return Err("PCM thiếu mẫu hoàn chỉnh.".into());
    }
    let mut result = Vec::with_capacity(44 + pcm.len());
    result.extend_from_slice(b"RIFF");
    result.extend_from_slice(&riff_length.to_le_bytes());
    result.extend_from_slice(b"WAVEfmt ");
    result.extend_from_slice(&16u32.to_le_bytes());
    result.extend_from_slice(&1u16.to_le_bytes());
    result.extend_from_slice(&format.channels.to_le_bytes());
    result.extend_from_slice(&format.sample_rate.to_le_bytes());
    result.extend_from_slice(&byte_rate.to_le_bytes());
    result.extend_from_slice(&align.to_le_bytes());
    result.extend_from_slice(&format.bits_per_sample.to_le_bytes());
    result.extend_from_slice(b"data");
    result.extend_from_slice(&length.to_le_bytes());
    result.extend_from_slice(pcm);
    Ok(result)
}
pub fn looks_like_container(data: &[u8]) -> bool {
    [b"ID3".as_slice(), b"OggS", b"fLaC"]
        .iter()
        .any(|prefix| data.starts_with(prefix))
}
