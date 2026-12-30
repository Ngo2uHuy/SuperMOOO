use std::fmt;

pub const WIDTH: usize = 9;
pub const HEIGHT: usize = 8;
pub const FRAME_BYTES: usize = WIDTH * HEIGHT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidFrame;

impl fmt::Display for InvalidFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Cần đúng {FRAME_BYTES} byte (ảnh xám {WIDTH}x{HEIGHT}).")
    }
}

impl std::error::Error for InvalidFrame {}

pub fn d_hash(gray_9x8: &[u8]) -> Result<u64, InvalidFrame> {
    if gray_9x8.len() != FRAME_BYTES {
        return Err(InvalidFrame);
    }

    let mut hash = 0;
    for y in 0..HEIGHT {
        for x in 0..WIDTH - 1 {
            if gray_9x8[y * WIDTH + x] > gray_9x8[y * WIDTH + x + 1] {
                hash |= 1_u64 << (y * (WIDTH - 1) + x);
            }
        }
    }
    Ok(hash)
}

pub const fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoSignature {
    pub frame_hashes: Vec<u64>,
}

impl VideoSignature {
    pub fn frame_ratios(count: u32) -> Vec<f64> {
        (1..=count)
            .map(|i| f64::from(i) / (f64::from(count) + 1.0))
            .collect()
    }

    pub fn from_frames<'a>(
        gray_frames_9x8: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<Self, InvalidFrame> {
        let frame_hashes = gray_frames_9x8
            .into_iter()
            .map(d_hash)
            .collect::<Result<_, _>>()?;
        Ok(Self { frame_hashes })
    }

    pub fn similarity(a: &Self, b: &Self, frame_tolerance: i32) -> f64 {
        if a.frame_hashes.is_empty() || b.frame_hashes.is_empty() || frame_tolerance < 0 {
            return 0.0;
        }

        let tolerance = i64::from(frame_tolerance);
        let min_overlap = a
            .frame_hashes
            .len()
            .min(b.frame_hashes.len())
            .saturating_sub(frame_tolerance as usize)
            .max(1);
        let mut best = f64::MAX;

        for shift in -tolerance..=tolerance {
            let mut sum = 0_u64;
            let mut n = 0_usize;
            for (i, &hash) in a.frame_hashes.iter().enumerate() {
                let j = i as i64 + shift;
                if j < 0 || j >= b.frame_hashes.len() as i64 {
                    continue;
                }
                sum += u64::from(hamming(hash, b.frame_hashes[j as usize]));
                n += 1;
            }
            if n >= min_overlap {
                best = best.min(sum as f64 / n as f64);
            }
        }

        if best == f64::MAX {
            0.0
        } else {
            1.0 - best / 64.0
        }
    }
}
