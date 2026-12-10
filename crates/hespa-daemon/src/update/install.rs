//! Install-method detection: decides whether the running binary may self-replace.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use hespa_proto::InstallMethod;

/// Facts about the running binary used to classify its install method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallProbe {
    /// Canonicalized path of the running executable.
    pub exe: PathBuf,
    /// `$CARGO_HOME`, if set.
    pub cargo_home: Option<PathBuf>,
    /// The user's home directory.
    pub home: Option<PathBuf>,
    /// `$HOMEBREW_PREFIX`, if set.
    pub homebrew_prefix: Option<PathBuf>,
    /// Whether the executable's directory is writable by this process.
    pub dir_writable: bool,
}

impl InstallProbe {
    /// Probes the current process (`current_exe`, environment, directory permissions).
    pub fn current() -> std::io::Result<Self> {
        let raw = std::env::current_exe()?;
        let exe = std::fs::canonicalize(&raw).unwrap_or(raw);
        let dir_writable = exe.parent().is_some_and(dir_is_writable);
        Ok(Self {
            exe,
            cargo_home: env_path("CARGO_HOME"),
            home: directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()),
            homebrew_prefix: env_path("HOMEBREW_PREFIX"),
            dir_writable,
        })
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Checks writability by creating and removing a uniquely named probe file.
#[must_use]
pub fn dir_is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".hespa-write-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Classifies how the running binary was installed.
#[must_use]
pub fn detect_install_method(probe: &InstallProbe) -> InstallMethod {
    let exe = probe.exe.as_path();
    if is_cargo_target_build(exe) {
        return InstallMethod::Dev;
    }
    if is_homebrew_path(exe, probe.homebrew_prefix.as_deref()) {
        return InstallMethod::Homebrew;
    }
    let parent = exe.parent();
    let cargo_bins = [
        probe.cargo_home.as_ref().map(|h| h.join("bin")),
        probe.home.as_ref().map(|h| h.join(".cargo").join("bin")),
    ];
    if cargo_bins
        .iter()
        .flatten()
        .any(|bin| parent.is_some_and(|p| same_dir(p, bin)))
    {
        return InstallMethod::Cargo;
    }
    if !probe.dir_writable {
        return InstallMethod::ReadOnly;
    }
    InstallMethod::Standalone
}

fn same_dir(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// `…/target/(<triple>/)?(debug|release|dist)/hespa` inside a source checkout.
fn is_cargo_target_build(exe: &Path) -> bool {
    let names: Vec<&OsStr> = exe
        .parent()
        .map(|p| {
            p.components()
                .filter_map(|c| match c {
                    Component::Normal(n) => Some(n),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    let Some(last) = names.last() else {
        return false;
    };
    let profile_dir = *last == "debug" || *last == "release" || *last == "dist" || *last == "deps";
    if !profile_dir {
        return false;
    }
    let n = names.len();
    let parent_is_target = n >= 2 && names[n - 2] == "target";
    let grandparent_is_target = n >= 3 && names[n - 3] == "target";
    let in_deps = *last == "deps"
        && n >= 3
        && (names[n - 2] == "debug" || names[n - 2] == "release" || names[n - 2] == "dist")
        && names[..n - 2].contains(&OsStr::new("target"));
    parent_is_target || grandparent_is_target || in_deps
}

fn is_homebrew_path(exe: &Path, prefix: Option<&Path>) -> bool {
    let has_component = |name: &str| {
        exe.components()
            .any(|c| matches!(c, Component::Normal(n) if n == name))
    };
    if has_component("Cellar") || has_component(".linuxbrew") {
        return true;
    }
    prefix.is_some_and(|p| !p.as_os_str().is_empty() && exe.starts_with(p.join("Cellar")))
}

/// Command the user should run to update an install that cannot self-update.
#[must_use]
pub fn manual_command(method: InstallMethod, repo: &str, exe: &Path) -> Option<String> {
    match method {
        InstallMethod::Standalone | InstallMethod::Dev => None,
        InstallMethod::Cargo => Some(format!(
            "cargo install --git https://github.com/{repo} --locked --force hespa-cli"
        )),
        InstallMethod::Homebrew => Some("brew upgrade hespa".to_owned()),
        InstallMethod::ReadOnly => {
            let dir = exe
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            Some(format!(
                "curl -fsSL https://raw.githubusercontent.com/{repo}/main/install.sh | sh -s -- --dir '{dir}'"
            ))
        }
    }
}
