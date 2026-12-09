//! Exposes the compilation target triple so the self-updater can pick the
//! matching release archive (`hespa-v<version>-<target>.tar.gz`).

fn main() {
    let target = std::env::var("TARGET").unwrap_or_else(|_| "unknown".to_owned());
    println!("cargo:rustc-env=HESPA_BUILD_TARGET={target}");
    println!("cargo:rerun-if-changed=build.rs");
}
