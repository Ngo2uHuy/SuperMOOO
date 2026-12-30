use super::{MuseTalk, SOURCE_FILES, WEIGHTS};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_core::{AppResult, platform};
use supermooo_infrastructure::{
    cancellation::{Cancellation, Cancelled},
    network::router::NetworkRouter,
    process::{self, LineSink, ProcessSpec},
};
use supermooo_media::{ffmpeg::Progress, overlay::TemporaryDirectory};
use tokio::{fs, io::AsyncWriteExt};

const SOURCE_ZIP: &str =
    "https://codeload.github.com/TMElyralab/MuseTalk/zip/0a89dec45a0192b824e3cf4daf96c239440c5ed8";
const PYTHON_PACKAGE: &str =
    "https://api.nuget.org/v3-flatcontainer/python/3.10.11/python.3.10.11.nupkg";
const PYTHON_HASH: &str = "7c6f99b160a36a7e09492dfcff2b0a3a60bb5229ca44cdcc3ecb32871a6144d0";
const REQUIREMENTS: &str = "numpy==1.23.5
setuptools==79.0.1
diffusers==0.30.2
accelerate==0.28.0
opencv-python==4.9.0.80
soundfile==0.12.1
transformers==4.39.2
huggingface_hub==0.30.2
hf-xet==1.7.0
librosa==0.11.0
einops==0.8.1
omegaconf==2.3.0
mmengine==0.10.7
mmpose==1.3.2
mmdet==3.2.0
gdown>=5,<6
imageio-ffmpeg==0.6.0
";
const DOWNLOAD_WEIGHTS: &str = r#"
from pathlib import Path
import sys
import urllib.request
import gdown
from huggingface_hub import hf_hub_download

models = Path(sys.argv[1]).resolve()
for repo, destination, files in [
    ('TMElyralab/MuseTalk', models, ['musetalkV15/musetalk.json', 'musetalkV15/unet.pth']),
    ('stabilityai/sd-vae-ft-mse', models / 'sd-vae', ['config.json', 'diffusion_pytorch_model.bin']),
    ('openai/whisper-tiny', models / 'whisper', ['config.json', 'pytorch_model.bin', 'preprocessor_config.json']),
    ('yzd-v/DWPose', models / 'dwpose', ['dw-ll_ucoco_384.pth']),
]:
    for filename in files:
        print(f'Downloading {repo}/{filename}', flush=True)
        hf_hub_download(repo, filename, local_dir=str(destination))
face = models / 'face-parse-bisent'
face.mkdir(parents=True, exist_ok=True)
target = face / '79999_iter.pth'
if not target.exists():
    part = target.with_suffix('.part')
    if not gdown.download(id='154JgKpzCPW82qINcVieuPH3fZ2e0P812', output=str(part), quiet=False):
        raise RuntimeError('Face parsing weights could not be downloaded.')
    part.replace(target)
resnet = face / 'resnet18-5c106cde.pth'
if not resnet.exists():
    part = resnet.with_suffix('.part')
    urllib.request.urlretrieve('https://download.pytorch.org/models/resnet18-5c106cde.pth', part)
    part.replace(resnet)
"#;

impl MuseTalk {
    pub async fn install(
        &self,
        chosen: Option<&Path>,
        network: &NetworkRouter,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let _guard = tokio::select! { guard = self.gate.lock() => guard, _ = cancel.cancelled() => return Err(Cancelled.into()) };
        let root = self.paths.data_root.join("lipsync/musetalk");
        let staged = TemporaryDirectory::new_in(&root, "musetalk-install")?;
        let python = self.python();
        if let Some(path) = chosen
            && !self.python_310(path, cancel).await?
        {
            return Err("Đường dẫn đã chọn phải là Python 3.10.".into());
        }
        if !python.is_file() {
            let base = match chosen {
                Some(path) => path.into(),
                None => {
                    self.find_python(network, staged.path(), &root, &progress, cancel)
                        .await?
                }
            };
            let venv = root.join("venv");
            progress(-1.0, "Tạo venv Python 3.10 cho MuseTalk");
            self.setup_process(
                base,
                [OsString::from("-m"), "venv".into(), venv.into()],
                None,
                &progress,
                cancel,
            )
            .await?;
        }
        if !self.python_310(&python, cancel).await? {
            return Err("Venv MuseTalk không chạy được Python 3.10.".into());
        }
        if !self.python_packages(&python, cancel).await? {
            let route = network.acquire(cancel).await?;
            let proxy = route.route.proxy_uri.as_deref();
            progress(-1.0, "Cài PyTorch CPU 2.0.1");
            route
                .run(
                    self.setup_process(
                        python.clone(),
                        [
                            "-m",
                            "pip",
                            "install",
                            "--disable-pip-version-check",
                            "--no-cache-dir",
                            "torch==2.0.1",
                            "torchvision==0.15.2",
                            "torchaudio==2.0.2",
                            "--index-url",
                            "https://download.pytorch.org/whl/cpu",
                        ],
                        proxy,
                        &progress,
                        cancel,
                    ),
                    cancel,
                )
                .await?;
            let requirements = staged.path().join("requirements-musetalk-cpu.txt");
            fs::write(&requirements, REQUIREMENTS).await?;
            let mut arguments = [
                "-m",
                "pip",
                "install",
                "--disable-pip-version-check",
                "--no-cache-dir",
                "-r",
            ]
            .map(OsString::from)
            .to_vec();
            arguments.push(requirements.into());
            arguments.push("https://download.openmmlab.com/mmcv/dist/cpu/torch2.0.0/mmcv-2.0.1-cp310-cp310-win_amd64.whl".into());
            progress(-1.0, "Cài thư viện MuseTalk");
            route
                .run(
                    self.setup_process(python.clone(), arguments, proxy, &progress, cancel),
                    cancel,
                )
                .await?;
            if !self.python_packages(&python, cancel).await? {
                return Err("Venv thiếu thư viện MuseTalk sau khi cài.".into());
            }
        }
        if SOURCE_FILES
            .iter()
            .any(|file| !self.source().join(file).is_file())
        {
            progress(-1.0, "Tải mã MuseTalk");
            let archive = staged.path().join("musetalk.zip");
            download(network, SOURCE_ZIP, &archive, 150_000_000, cancel).await?;
            let unpacked = staged.path().join("source");
            let target = self.source();
            let cancel_copy = cancel.clone();
            tokio::task::spawn_blocking(move || {
                extract(&archive, &unpacked, None, &cancel_copy)?;
                let inner = std::fs::read_dir(unpacked)?
                    .next()
                    .ok_or("Gói MuseTalk không có mã nguồn.")??
                    .path();
                if SOURCE_FILES.iter().any(|file| !inner.join(file).is_file()) {
                    return Err("Gói MuseTalk thiếu mã suy luận.".into());
                }
                copy_missing(
                    &inner,
                    &target,
                    &["models", "data", "results", "work"],
                    &cancel_copy,
                )
            })
            .await??;
        }
        if WEIGHTS
            .iter()
            .any(|name| !self.weights().join(name).is_file())
        {
            progress(-1.0, "Tải weights MuseTalk (~4 GB)");
            let script = staged.path().join("download_weights.py");
            fs::write(&script, DOWNLOAD_WEIGHTS).await?;
            let route = network.acquire(cancel).await?;
            route
                .run(
                    self.setup_process(
                        python,
                        [
                            OsString::from("-X"),
                            "utf8".into(),
                            script.into(),
                            self.weights().into(),
                        ],
                        route.route.proxy_uri.as_deref(),
                        &progress,
                        cancel,
                    ),
                    cancel,
                )
                .await?;
        }
        self.status()
    }

    pub async fn import_ailive(
        &self,
        folder: &Path,
        progress: Progress,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let _guard = tokio::select! { guard = self.gate.lock() => guard, _ = cancel.cancelled() => return Err(Cancelled.into()) };
        let vendor = folder.join("vendor/MuseTalk");
        if SOURCE_FILES.iter().any(|file| !vendor.join(file).is_file()) {
            return Err("Thư mục AILive thiếu mã MuseTalk trong vendor/MuseTalk.".into());
        }
        let source = self.source();
        let weights = self.weights();
        let sink = progress.clone();
        let copy_cancel = cancel.clone();
        tokio::task::spawn_blocking(move || {
            sink(-1.0, "Chép mã MuseTalk");
            copy_missing(
                &vendor,
                &source,
                &["models", "data", "results", "work", ".git"],
                &copy_cancel,
            )?;
            let models = vendor.join("models");
            if models.is_dir() && WEIGHTS.iter().any(|file| !weights.join(file).is_file()) {
                sink(-1.0, "Chép weights MuseTalk");
                copy_missing(&models, &weights, &[], &copy_cancel)?;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .await??;
        let venv = folder.join(".venv-musetalk");
        let python = self.python();
        if !python.is_file() && venv.join("Scripts/python.exe").is_file() {
            progress(-1.0, "Chép venv MuseTalk");
            let target = python
                .parent()
                .and_then(Path::parent)
                .ok_or("Thiếu đường dẫn venv.")?;
            let staged = TemporaryDirectory::new_in(
                target.parent().ok_or("Thiếu thư mục MuseTalk.")?,
                "musetalk-venv",
            )?;
            let copy = staged.path().join("venv");
            let path = copy.clone();
            let copy_cancel = cancel.clone();
            tokio::task::spawn_blocking(move || copy_missing(&venv, &path, &[], &copy_cancel))
                .await??;
            if !self
                .python_packages(&copy.join("Scripts/python.exe"), cancel)
                .await?
            {
                return Err("Đã nhập phần có sẵn. Venv AILive không chạy được sau khi chép, hãy chọn Cài MuseTalk.".into());
            }
            cancel.check()?;
            fs::rename(copy, target).await?;
        }
        self.status()
    }

    async fn find_python(
        &self,
        network: &NetworkRouter,
        stage: &Path,
        root: &Path,
        progress: &Progress,
        cancel: &Cancellation,
    ) -> AppResult<PathBuf> {
        let target = root.join("python");
        let bundled = target.join("python.exe");
        if self.python_310(&bundled, cancel).await? {
            return Ok(bundled);
        }
        let discover = ProcessSpec::new(
            "py.exe".into(),
            ["-3.10", "-c", "import sys;print(sys.executable)"],
        );
        if let Ok(result) = process::run(discover, None, cancel, None).await
            && result.exit_code == 0
            && let Some(file) = result
                .output_tail
                .iter()
                .rev()
                .map(|line| PathBuf::from(line.trim()))
                .find(|path| path.is_file())
            && self.python_310(&file, cancel).await?
        {
            return Ok(file);
        }
        cancel.check()?;
        let installed = platform::local_app_data()?.join("Programs/Python/Python310/python.exe");
        if self.python_310(&installed, cancel).await? {
            return Ok(installed);
        }
        if target.exists() {
            return Err(
                "Python MuseTalk đã có nhưng chưa hợp lệ. Hãy chọn đường dẫn Python 3.10 hợp lệ."
                    .into(),
            );
        }
        progress(-1.0, "Tải Python 3.10.11");
        let archive = stage.join("python.nupkg");
        download(network, PYTHON_PACKAGE, &archive, 100_000_000, cancel).await?;
        let unpacked = stage.join("python-package");
        let copy = unpacked.clone();
        let copy_cancel = cancel.clone();
        tokio::task::spawn_blocking(move || {
            extract(&archive, &copy, Some(PYTHON_HASH), &copy_cancel)
        })
        .await??;
        let tools = unpacked.join("tools");
        if !tools.join("python.exe").is_file()
            || !tools.join("Lib/venv/__init__.py").is_file()
            || !tools.join("Lib/ensurepip/__init__.py").is_file()
        {
            return Err("Gói Python thiếu python.exe, venv hoặc ensurepip.".into());
        }
        cancel.check()?;
        fs::rename(tools, target).await?;
        if !self.python_310(&bundled, cancel).await? {
            return Err("Python đã nhập không chạy đúng phiên bản 3.10.".into());
        }
        Ok(bundled)
    }

    async fn python_310(&self, python: &Path, cancel: &Cancellation) -> AppResult<bool> {
        self.check_python(
            python,
            "import sys; assert sys.version_info[:2] == (3, 10)",
            cancel,
        )
        .await
    }

    async fn python_packages(&self, python: &Path, cancel: &Cancellation) -> AppResult<bool> {
        self.check_python(python, "import sys; assert sys.version_info[:2] == (3, 10); import torch, mmpose, diffusers, mmcv, mmdet, transformers, gdown", cancel).await
    }

    async fn check_python(
        &self,
        python: &Path,
        command: &str,
        cancel: &Cancellation,
    ) -> AppResult<bool> {
        if !python.is_file() {
            return Ok(false);
        }
        let mut spec = ProcessSpec::new(python.into(), ["-B", "-c", command]);
        spec.environment = self.paths.child_environment();
        let result = process::run(spec, None, cancel, Some(&self.resources)).await;
        cancel.check()?;
        Ok(result.is_ok_and(|result| result.exit_code == 0))
    }

    async fn setup_process(
        &self,
        executable: PathBuf,
        args: impl IntoIterator<Item = impl Into<OsString>>,
        proxy: Option<&str>,
        progress: &Progress,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        let mut spec = ProcessSpec::new(executable, args);
        spec.environment = self.paths.child_environment();
        let proxy = proxy.unwrap_or_default();
        for (key, value) in [
            ("PYTHONUTF8", "1"),
            ("PYTHONUNBUFFERED", "1"),
            ("HTTP_PROXY", proxy),
            ("HTTPS_PROXY", proxy),
            ("http_proxy", proxy),
            ("https_proxy", proxy),
            ("ALL_PROXY", ""),
            ("all_proxy", ""),
        ] {
            spec.environment.insert(key.into(), value.into());
        }
        spec.heavy = true;
        let sink = progress.clone();
        let lines: LineSink = Arc::new(move |line| sink(-1.0, line));
        let result = process::run(spec, Some(lines), cancel, Some(&self.resources)).await?;
        if result.exit_code != 0 {
            let tail = &result.output_tail[result.output_tail.len().saturating_sub(3)..];
            return Err(format!(
                "Không cài được MuseTalk (mã {}): {}",
                result.exit_code,
                tail.join(" | ")
            )
            .into());
        }
        Ok(())
    }
}

async fn download(
    network: &NetworkRouter,
    url: &str,
    file: &Path,
    limit: usize,
    cancel: &Cancellation,
) -> AppResult<()> {
    let route = network.acquire(cancel).await?;
    route
        .run(
            async {
                let mut response = route.client.get(url).send().await?;
                if !response.status().is_success() {
                    return Err(format!(
                        "Không tải được gói MuseTalk (HTTP {}).",
                        response.status()
                    )
                    .into());
                }
                let mut output = fs::File::create_new(file).await?;
                let mut written = 0;
                while let Some(chunk) = response.chunk().await? {
                    written += chunk.len();
                    if written > limit {
                        return Err("Gói MuseTalk vượt giới hạn dung lượng tải.".into());
                    }
                    output.write_all(&chunk).await?;
                }
                output.flush().await?;
                Ok(())
            },
            cancel,
        )
        .await
}

fn extract(file: &Path, output: &Path, hash: Option<&str>, cancel: &Cancellation) -> AppResult<()> {
    if let Some(hash) = hash {
        let mut source = std::fs::File::open(file)?;
        let mut digest = Sha256::new();
        let mut buffer = [0u8; 65536];
        loop {
            cancel.check()?;
            let size = source.read(&mut buffer)?;
            if size == 0 {
                break;
            }
            digest.update(&buffer[..size]);
        }
        if format!("{:x}", digest.finalize()) != hash {
            return Err("Gói Python tải về không khớp SHA-256 đã ghim.".into());
        }
    }
    let mut archive = zip::ZipArchive::new(std::fs::File::open(file)?)?;
    if archive.len() > 30_000 || archive.decompressed_size().unwrap_or(u128::MAX) > 400_000_000 {
        return Err("Gói cài MuseTalk vượt giới hạn giải nén.".into());
    }
    let mut buffer = [0u8; 65536];
    for index in 0..archive.len() {
        cancel.check()?;
        let mut entry = archive.by_index(index)?;
        let name = entry
            .enclosed_name()
            .ok_or("Gói MuseTalk có đường dẫn không hợp lệ.")?;
        let destination = output.join(name);
        if entry.is_dir() {
            std::fs::create_dir_all(destination)?;
        } else {
            std::fs::create_dir_all(destination.parent().ok_or("Thiếu thư mục giải nén.")?)?;
            let mut file = std::fs::File::create_new(destination)?;
            loop {
                cancel.check()?;
                let size = entry.read(&mut buffer)?;
                if size == 0 {
                    break;
                }
                file.write_all(&buffer[..size])?;
            }
        }
    }
    Ok(())
}

fn copy_missing(
    source: &Path,
    target: &Path,
    skip_at_root: &[&str],
    cancel: &Cancellation,
) -> AppResult<()> {
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source)? {
        cancel.check()?;
        let entry = entry?;
        let name = entry.file_name();
        if name == "__pycache__"
            || skip_at_root
                .iter()
                .any(|skip| name.eq_ignore_ascii_case(skip))
        {
            continue;
        }
        let source = entry.path();
        let target = target.join(name);
        let kind = entry.file_type()?;
        if kind.is_dir() && !kind.is_symlink() {
            if target.exists() && !target.symlink_metadata()?.file_type().is_dir() {
                return Err("Thư mục đích MuseTalk không hợp lệ.".into());
            }
            copy_missing(&source, &target, &[], cancel)?;
        } else if kind.is_file() && !target.exists() {
            let work = TemporaryDirectory::new_in(
                target.parent().ok_or("Thiếu thư mục chép MuseTalk.")?,
                "musetalk-copy",
            )?;
            let partial = work.path().join("file");
            std::fs::copy(source, &partial)?;
            cancel.check()?;
            supermooo_core::platform::publish_new(&partial, &target)?;
        }
    }
    Ok(())
}
