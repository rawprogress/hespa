//! Embeds the Web PWA's lazily loaded chunks (`assets/chunks/*.js`, content-hashed names
//! written by `vite build`) into the binary: generates `$OUT_DIR/chunks.rs` with one
//! `include_str!` per file, so the set of chunks can change with every frontend build.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let chunks_dir = manifest_dir.join("assets").join("chunks");
    println!("cargo:rerun-if-changed={}", chunks_dir.display());

    let mut names: Vec<String> = Vec::new();
    if chunks_dir.is_dir() {
        for entry in std::fs::read_dir(&chunks_dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type()?.is_file() && is_chunk_name(&name) {
                names.push(name);
            }
        }
    }
    names.sort();

    let mut out = String::from(
        "/// Lazily loaded Web PWA chunks: `(file name, contents)`, served at `/chunks/<name>`.\n\
         pub const CHUNKS: &[(&str, &str)] = &[\n",
    );
    for name in &names {
        let path = chunks_dir.join(name);
        writeln!(
            out,
            "    ({name:?}, include_str!({:?})),",
            path_str(&path)
        )?;
    }
    out.push_str("];\n");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR")?);
    std::fs::write(out_dir.join("chunks.rs"), out)?;
    Ok(())
}

/// Only plain `name-hash.js` files (no paths, no hidden files).
fn is_chunk_name(name: &str) -> bool {
    name.ends_with(".js")
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
