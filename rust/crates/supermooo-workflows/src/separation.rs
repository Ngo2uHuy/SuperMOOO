use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_ai::audio::AudioCleanup;
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    overlay::TemporaryDirectory,
    probe::MediaProbe,
};

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeparationResult {
    pub background_path: Option<PathBuf>,
    pub model: Option<String>,
    pub cached: bool,
    pub warnings: Vec<String>,
}
#[allow(clippy::too_many_arguments)]
pub async fn execute(
    paths: &AppPaths,
    cleanup: &AudioCleanup,
    ffmpeg: &Arc<FfmpegRunner>,
    probe: &MediaProbe,
    source: &Path,
    quality: &str,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<SeparationResult> {
    if !["roformer", "mdx"].contains(&quality) {
        return Err("Chất lượng tách giọng phải là roformer hoặc mdx.".into());
    }
    cancel.check()?;
    let info = probe.probe(source, cancel).await?;
    let mut result = SeparationResult::default();
    if info.audio.is_none() {
        return Ok(result);
    }
    let models = cleanup.separation_models(quality);
    if quality == "roformer"
        && !models.first().is_some_and(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ckpt"))
        })
    {
        result.warnings.push(
            "Không dùng được RoFormer (thiếu PyTorch/model): dùng MDX Voc_FT nếu đã cài.".into(),
        );
    }
    if models.is_empty() {
        result.warnings.push("Không tách được giọng gốc (thiếu model hoặc Python worker; cài ở S16): dùng tiếng gốc + ducking như cũ.".into());
        return Ok(result);
    }
    if let Some(progress) = &progress {
        progress(0.0, "Kiểm tra cache tách giọng…");
    }
    let (file, token) = (source.to_owned(), cancel.clone());
    let hash = tokio::task::spawn_blocking(move || -> AppResult<String> {
        let mut file = std::fs::File::open(file)?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0_u8; 1024 * 1024];
        loop {
            token.check()?;
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        Ok(hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect())
    })
    .await??;
    let work = TemporaryDirectory::new(paths, "aivs-separation")?;
    let input = work.path().join("input.wav");
    for (index, model) in models.iter().enumerate() {
        let name = model
            .file_stem()
            .ok_or("Thiếu tên model tách giọng.")?
            .to_string_lossy()
            .into_owned();
        let cache = paths.cache("separation").join(format!("{hash}_{name}.wav"));
        if cache.is_file()
            && cleanup
                .validate_background(&cache, info.duration_seconds, cancel)
                .await
                .is_ok()
        {
            cancel.check()?;
            result.background_path = Some(cache);
            result.model = Some(name);
            result.cached = true;
            if let Some(progress) = &progress {
                progress(1.0, "Đã lấy nền tách giọng từ cache.");
            }
            return Ok(result);
        }
        if !input.is_file() {
            ffmpeg
                .run(
                    FfmpegJob::new(
                        vec![
                            "-i".into(),
                            source.as_os_str().to_owned(),
                            "-vn".into(),
                            "-map".into(),
                            "0:a:0".into(),
                            "-ac".into(),
                            "2".into(),
                            "-ar".into(),
                            "44100".into(),
                            "-c:a".into(),
                            "pcm_s16le".into(),
                        ],
                        Some(input.clone()),
                        Some(info.duration_seconds),
                        "Chuẩn bị audio tách giọng",
                    ),
                    None,
                    cancel,
                )
                .await?;
        }
        match cleanup
            .separate_vocals(&input, &cache, model, progress.clone(), cancel)
            .await
        {
            Ok(()) => {
                result.background_path = Some(cache);
                result.model = Some(name);
                return Ok(result);
            }
            Err(error) => {
                cancel.check()?;
                if index + 1 < models.len()
                    && AudioCleanup::missing_separation_runtime(error.as_ref())
                {
                    result.warnings.push(format!(
                        "Không dùng được RoFormer ({error}): dùng MDX Voc_FT."
                    ));
                } else {
                    result.warnings.push(format!(
                        "Không tách được giọng gốc ({error}): dùng tiếng gốc + ducking như cũ."
                    ));
                    return Ok(result);
                }
            }
        }
    }
    Ok(result)
}
