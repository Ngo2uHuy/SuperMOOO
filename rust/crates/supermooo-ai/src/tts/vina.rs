use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use super::{
    native::{TtsRequest, TtsResult, cleanup, last_write_ticks},
    runtime::NativeTtsRuntime,
    tags, wav,
};
use supermooo_core::{AppResult, paths::AppPaths, platform};
use supermooo_infrastructure::{
    cancellation::{Cancellation, Cancelled},
    process::{self, ProcessSpec, StdinWriter},
};
use tokio::io::AsyncWriteExt;

const MODEL_FOLDER: &str = "native_tts/VinaTts";
const MODEL_FILES: [(&str, u64); 2] = [("speech.vina", 96_272_512), ("clone.vina", 33_695_104)];

// Giữ ID trong dự án cũ. Vina đổi tên ba giọng và giữ tên cũ làm alias.
pub(super) const PRESETS: &[(&str, &str, &str)] = &[
    ("adam_bua", "Adam bựa", "male"),
    ("truc_ly", "Trúc Ly", "female"),
    ("anh_khoi", "Thiện Minh", "male"),
    ("mai_anh", "Mai Anh", "female"),
    ("minh_quan_pro", "Hải Đăng", "male"),
    ("thuy_dung", "Thùy Dung", "female"),
    ("thien_tam_duc", "Thiền Tâm Đức", "male"),
    ("ngoc_huyen", "Ngọc Huyền", "female"),
    ("quang_son", "Quang Sơn", "male"),
    ("ngoc_tran", "Ngọc Trân", "female"),
    ("minh_duc", "Minh Đức", "male"),
    ("pham_tuyen", "Phạm Tuyên", "male"),
    ("thai_son", "Thái Sơn", "male"),
    ("xuan_vinh", "Xuân Vĩnh", "male"),
    ("thanh_binh", "Thanh Bình", "male"),
    ("ngoc_linh", "Ngọc Linh", "female"),
    ("doan_trang", "Đoan Trang", "female"),
    ("thuc_doan", "Thục Đoan", "female"),
    ("minh_triet", "Minh Triết", "male"),
    ("my_duyen", "Mỹ Duyên", "female"),
    ("quynh_anh", "Quỳnh Anh", "female"),
    ("duc_tri", "Đức Trí", "male"),
    ("kim_thanh", "Kim Thanh", "female"),
    ("adam", "Adam", "male"),
    ("manh_dung", "Quốc Tuấn", "male"),
];

pub fn executable(paths: &AppPaths) -> PathBuf {
    paths.tool("vina_tts/vina-tts.exe")
}

pub fn model_dir(paths: &AppPaths) -> PathBuf {
    paths.models.join(MODEL_FOLDER)
}

pub fn ready(paths: &AppPaths) -> bool {
    let directory = model_dir(paths);
    executable(paths).is_file()
        && MODEL_FILES.iter().all(|(name, size)| {
            directory
                .join(name)
                .metadata()
                .is_ok_and(|file| file.is_file() && file.len() == *size)
        })
}

pub(super) fn preset(id: &str) -> Option<&'static str> {
    let id = id.strip_prefix("cpp_vieneu_")?;
    PRESETS
        .iter()
        .find_map(|(key, name, _)| (*key == id).then_some(*name))
}

fn spec(paths: &AppPaths, args: impl IntoIterator<Item = OsString>) -> AppResult<ProcessSpec> {
    let exe = executable(paths);
    if !exe.is_file() {
        return Err("Thiếu vina-tts.exe trong bộ công cụ của SuperMOOO.".into());
    }
    let mut spec = ProcessSpec::new(exe, args);
    spec.environment = paths.child_environment();
    let home = model_dir(paths)
        .into_os_string()
        .into_string()
        .map_err(|_| "Đường dẫn model Vina-TTS không hợp lệ.")?;
    spec.environment.insert("VINA_HOME".into(), home);
    spec.heavy = true;
    Ok(spec)
}

pub async fn install(runtime: &NativeTtsRuntime, cancel: &Cancellation) -> AppResult<()> {
    let _guard = lock(runtime, cancel).await?;
    let result = process::run(
        spec(&runtime.paths, ["pull".into()])?,
        None,
        cancel,
        Some(&runtime.resources),
    )
    .await?;
    if result.exit_code != 0 || !ready(&runtime.paths) {
        return Err("Tải model Vina-TTS thất bại. Kiểm tra kết nối và chạy lại.".into());
    }
    Ok(())
}

async fn lock<'a>(
    runtime: &'a NativeTtsRuntime,
    cancel: &Cancellation,
) -> AppResult<tokio::sync::MutexGuard<'a, ()>> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Cancelled.into()),
        guard = runtime.vina_gate.lock() => Ok(guard),
    }
}

fn custom_name(id: &str) -> AppResult<String> {
    let suffix = id
        .strip_prefix("cpp_vieneu_")
        .or_else(|| id.strip_prefix("cpp_omni_"))
        .ok_or("ID giọng Vina không hợp lệ.")?;
    if suffix.is_empty()
        || suffix.len() > 80
        || !suffix.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
    {
        return Err("ID giọng Vina không hợp lệ.".into());
    }
    Ok(format!("supermooo-{}", suffix.replace('_', "-")))
}

async fn ensure_voice(
    runtime: &NativeTtsRuntime,
    name: &str,
    reference: &Path,
    cancel: &Cancellation,
) -> AppResult<()> {
    let output = model_dir(&runtime.paths)
        .join("voices")
        .join(format!("{name}.json"));
    if output.is_file() {
        return Ok(());
    }
    let args = [
        "clone".into(),
        name.into(),
        reference.as_os_str().to_owned(),
        "--no-denoise".into(),
        "--threads".into(),
        runtime.effective_settings()?.threads.to_string().into(),
    ];
    let result = process::run(
        spec(&runtime.paths, args)?,
        None,
        cancel,
        Some(&runtime.resources),
    )
    .await?;
    if result.exit_code != 0 || !output.is_file() {
        return Err(
            "Vina-TTS không tạo được giọng từ audio mẫu. Kiểm tra mẫu 3–30 giây và bộ model."
                .into(),
        );
    }
    Ok(())
}

pub(super) async fn remove_voice(
    runtime: &NativeTtsRuntime,
    id: &str,
    cancel: &Cancellation,
) -> AppResult<()> {
    let _guard = lock(runtime, cancel).await?;
    let output = model_dir(&runtime.paths)
        .join("voices")
        .join(custom_name(id)?);
    for path in [output.with_extension("json"), output.with_extension("part")] {
        match tokio::fs::remove_file(path).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

pub(super) async fn prepare_clone(
    runtime: &NativeTtsRuntime,
    id: &str,
    reference: &Path,
    cancel: &Cancellation,
) -> AppResult<()> {
    if !runtime.vina_ready() {
        return Err(
            "Chưa có Vina-TTS Micro. Cài model trong S16 rồi khởi động lại SuperMOOO.".into(),
        );
    }
    let _guard = lock(runtime, cancel).await?;
    ensure_voice(runtime, &custom_name(id)?, reference, cancel).await
}

pub(super) async fn synthesize(
    runtime: &NativeTtsRuntime,
    request: &TtsRequest,
    reference: Option<&Path>,
    cancel: &Cancellation,
) -> AppResult<TtsResult> {
    cancel.check()?;
    let spoken = tags::strip(&request.text)?;
    if spoken.is_empty() {
        return Err("Câu chỉ có thẻ cảm xúc, không có chữ để đọc.".into());
    }
    let _guard = lock(runtime, cancel).await?;
    let voice = if let Some(reference) = reference {
        let name = custom_name(&request.voice_id)?;
        ensure_voice(runtime, &name, reference, cancel).await?;
        name
    } else {
        preset(&request.voice_id)
            .ok_or("Giọng Vina-TTS không có trong danh sách.")?
            .into()
    };
    let output = std::path::absolute(&request.output_path)?;
    let parent = output.parent().ok_or("Thiếu thư mục xuất WAV.")?;
    tokio::fs::create_dir_all(parent).await?;
    let temporary = output.with_extension(format!("{}.vina.wav", platform::new_id()?));
    let text = request.text.trim().as_bytes().to_vec();
    let result = async {
        let args = [
            "speak".into(),
            "-o".into(),
            temporary.as_os_str().to_owned(),
            "--voice".into(),
            voice.into(),
            "--no-lufs".into(),
            "--threads".into(),
            runtime.effective_settings()?.threads.to_string().into(),
        ];
        let writer: StdinWriter = Box::new(move |mut pipe| {
            Box::pin(async move {
                pipe.write_all(&text).await?;
                pipe.shutdown().await?;
                Ok(())
            })
        });
        let run = process::run_with_stdin(
            spec(&runtime.paths, args)?,
            None,
            cancel,
            Some(&runtime.resources),
            Some(writer),
        )
        .await?;
        if run.exit_code != 0 {
            return Err(format!(
                "Vina-TTS kết thúc với mã {}. Kiểm tra bộ model đã cài.",
                run.exit_code
            )
            .into());
        }
        cancel.check()?;
        let path = temporary.clone();
        let (duration_seconds, sample_rate) =
            tokio::task::spawn_blocking(move || wav::describe_file(&path)).await??;
        if duration_seconds < tags::minimum_duration(&spoken) {
            return Err(
                format!("Vina-TTS trả audio quá ngắn ({duration_seconds:.2} giây).").into(),
            );
        }
        cancel.check()?;
        tokio::fs::rename(&temporary, &output).await?;
        Ok(TtsResult {
            path: output,
            duration_seconds,
            sample_rate,
        })
    }
    .await;
    cleanup(&temporary).await;
    result
}

pub(super) fn cache_stamp(paths: &AppPaths) -> AppResult<String> {
    let mut bytes = b"vina-tts-micro-v0.2.0".to_vec();
    for path in [
        executable(paths),
        model_dir(paths).join("speech.vina"),
        model_dir(paths).join("clone.vina"),
    ] {
        let metadata = std::fs::metadata(&path)?;
        bytes.extend(path.to_string_lossy().as_bytes());
        bytes.extend(metadata.len().to_le_bytes());
        bytes.extend(last_write_ticks(&path).to_le_bytes());
    }
    platform::sha256(&bytes)
}
