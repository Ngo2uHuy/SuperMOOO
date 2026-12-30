use std::{env, path::PathBuf};

fn main() {
    for name in ["PROTOC", "NUGET_PACKAGES", "USERPROFILE", "PATH"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    println!("cargo:rerun-if-changed=../../../proto/aivs_worker.proto");
    let mut config = tonic_prost_build::Config::new();
    if let Some(protoc) = find_protoc() {
        config.protoc_executable(protoc);
    }
    tonic_prost_build::configure()
        .build_client(true)
        .build_server(false)
        .compile_with_config(
            config,
            &["../../../proto/aivs_worker.proto"],
            &["../../../proto"],
        )
        .expect(
            "Không biên dịch được aivs_worker.proto. Cài protoc trong PATH hoặc đặt biến PROTOC.",
        );
}

fn find_protoc() -> Option<PathBuf> {
    if let Some(path) = env::var_os("PROTOC") {
        return Some(path.into());
    }
    let executable = if cfg!(windows) {
        "protoc.exe"
    } else {
        "protoc"
    };
    if let Some(path) = env::var_os("PATH").and_then(|paths| {
        env::split_paths(&paths)
            .map(|path| path.join(executable))
            .find(|path| path.is_file())
    }) {
        return Some(path);
    }
    // Dùng lại protoc của bản .NET khi máy chưa có protoc riêng; không buộc tên tài khoản hay phiên bản NuGet.
    let packages = env::var_os("NUGET_PACKAGES")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join(".nuget/packages"))
        })?;
    let mut versions: Vec<_> = std::fs::read_dir(packages.join("grpc.tools"))
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    versions.sort_by_cached_key(|path| {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .split('.')
            .map(|part| part.parse::<u32>().unwrap_or(0))
            .collect::<Vec<_>>()
    });
    let platform = if cfg!(windows) {
        if cfg!(target_arch = "aarch64") {
            "windows_arm64"
        } else {
            "windows_x64"
        }
    } else if cfg!(target_os = "macos") {
        "macosx_x64"
    } else if cfg!(target_arch = "aarch64") {
        "linux_arm64"
    } else {
        "linux_x64"
    };
    versions
        .into_iter()
        .rev()
        .map(|version| version.join("tools").join(platform).join(executable))
        .find(|path| path.is_file())
}
