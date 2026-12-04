//! Embeds the built web UI (01-FRONTEND section 7.1, 05 section 5.4: no crate). Every file under
//! `frontend/dist` (or `MAILADMIN_UI_DIR`) becomes an `include_bytes!` entry of `UI_ASSETS` in
//! `OUT_DIR/ui_assets.rs`. Without a built UI the list is empty and client routes answer
//! `503 frontend_unavailable`; the release build (`musl-build.sh`) refuses that.

use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-env-changed=MAILADMIN_UI_DIR");
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let directory = env::var_os("MAILADMIN_UI_DIR")
        .map_or_else(|| manifest.join("../../../frontend/dist"), PathBuf::from);
    println!("cargo:rerun-if-changed={}", directory.display());
    let mut files = Vec::new();
    if directory.is_dir() {
        collect(&directory, &mut files)?;
    } else {
        println!(
            "cargo:warning=no built UI in {}; the binary serves none",
            directory.display()
        );
    }
    files.sort();
    let mut table = String::from("/// The embedded web UI: path below the UI root and content.\n");
    table.push_str("pub(crate) const UI_ASSETS: &[(&str, &[u8])] = &[\n");
    for file in &files {
        let relative = file
            .strip_prefix(&directory)?
            .to_str()
            .ok_or("UI path is not UTF-8")?;
        let absolute = fs::canonicalize(file)?;
        let absolute = absolute.to_str().ok_or("UI path is not UTF-8")?;
        writeln!(table, "    ({relative:?}, include_bytes!({absolute:?})),")?;
    }
    table.push_str("];\n");
    fs::write(
        PathBuf::from(env::var("OUT_DIR")?).join("ui_assets.rs"),
        table,
    )?;
    Ok(())
}

fn collect(directory: &Path, files: &mut Vec<PathBuf>) -> Result<(), Box<dyn Error>> {
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(&path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}
