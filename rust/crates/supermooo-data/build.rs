use std::{env, fs, path::PathBuf};

fn main() {
    let directory = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest"))
        .join("../../../src/SuperMOOO.Data/Migrations");
    println!("cargo:rerun-if-changed={}", directory.display());
    let mut scripts = Vec::new();
    for entry in fs::read_dir(&directory).expect("Thư mục migration C#") {
        let path = entry.expect("Migration").path();
        let name = path.file_name().expect("Tên migration").to_string_lossy();
        if !name.starts_with('V') || !name.ends_with(".sql") {
            continue;
        }
        let Some((version, _)) = name[1..].split_once("__") else {
            continue;
        };
        let version: i32 = version.parse().expect("Phiên bản migration");
        scripts.push((version, path.canonicalize().expect("Đường dẫn migration")));
    }
    scripts.sort_by_key(|(version, _)| *version);
    assert!(!scripts.is_empty(), "Không có migration");
    assert!(
        scripts.windows(2).all(|pair| pair[0].0 < pair[1].0),
        "Trùng phiên bản migration"
    );
    let mut output = String::from("pub const MIGRATIONS: &[(i32, &str)] = &[\n");
    for (version, path) in scripts {
        output.push_str(&format!(
            "({version}, include_str!({:?})),\n",
            path.to_string_lossy()
        ));
    }
    output.push_str("];\n");
    let target = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output")).join("migrations.rs");
    fs::write(target, output).expect("Ghi migration nhúng");
}
