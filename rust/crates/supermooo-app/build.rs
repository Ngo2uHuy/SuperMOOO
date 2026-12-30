use std::{env, fs, path::PathBuf};
fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest"));
    let directory = manifest.join("../../../src/SuperMOOO.App/Help");
    let native_help = manifest.join("help");
    println!("cargo:rerun-if-changed={}", directory.display());
    println!("cargo:rerun-if-changed={}", native_help.display());
    let mut files: Vec<_> = fs::read_dir(directory)
        .expect("Thư mục Help")
        .map(|entry| entry.expect("Help").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "txt"))
        .collect();
    files.sort();
    let mut output = String::from("pub const HELP: &[(&str, &str)] = &[\n");
    for path in files {
        let id = path.file_stem().expect("Mã màn").to_string_lossy();
        let native = native_help.join(path.file_name().expect("Tên hướng dẫn"));
        let path = if native.is_file() { &native } else { &path };
        output.push_str(&format!(
            "({id:?}, include_str!({:?})),\n",
            path.canonicalize().expect("Help path").to_string_lossy()
        ));
    }
    output.push_str("];\n");
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output")).join("help.rs"),
        output,
    )
    .expect("Nhúng Help");
}
