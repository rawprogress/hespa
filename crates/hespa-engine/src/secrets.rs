//! `<data_dir>/secrets.env`: Hespa's private `KEY=VALUE` secret store (mode `0600`).
//!
//! It holds channel tokens copied by `hespa import --include-secrets` and API keys entered
//! for a bot in the TUI, Web PWA or CLI. Secrets referenced by name (a bot's
//! `api_key_env`, a channel's `bot_token_env`) resolve from the process environment first
//! and fall back to this file. A file readable by group or others is ignored.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, PoisonError, RwLock};

use crate::secure_file::write_private_file_atomic;

const HEADER: &str = "# Hespa secrets (KEY=VALUE). Read by the daemon for channel tokens and bot API\n# keys when the environment variable is not set. Keep this file private (mode 0600).\n";

fn slot() -> &'static RwLock<Option<PathBuf>> {
    static SLOT: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
    SLOT.get_or_init(|| RwLock::new(None))
}

/// Registers the `secrets.env` file of this process (the daemon sets
/// `<data_dir>/secrets.env` at startup).
pub fn set_secrets_file(path: Option<PathBuf>) {
    *slot().write().unwrap_or_else(PoisonError::into_inner) = path;
}

/// The registered `secrets.env` file, if any.
pub fn secrets_file() -> Option<PathBuf> {
    slot()
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// `<data_dir>/secrets.env`.
pub fn secrets_env_path(data_dir: &Path) -> PathBuf {
    data_dir.join("secrets.env")
}

/// Resolves the secret named `name`: the environment variable when set and non-empty,
/// else the entry in the registered `secrets.env`.
pub fn resolve_env_secret(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    if let Some(value) = std::env::var(name)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    {
        return Some(value);
    }
    secrets_file().and_then(|path| lookup_secrets_env(&path, name))
}

fn private_enough(path: &Path) -> Option<()> {
    let meta = fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            tracing::warn!(
                path = %path.display(),
                "ignoring secrets.env: it must not be readable by group/others (chmod 600)"
            );
            return None;
        }
    }
    #[cfg(not(unix))]
    let _ = meta;
    Some(())
}

/// Reads `key` from a `secrets.env` file. Files readable by group/others are ignored.
pub fn lookup_secrets_env(path: &Path, key: &str) -> Option<String> {
    private_enough(path)?;
    let content = fs::read_to_string(path).ok()?;
    content.lines().find_map(|line| {
        let line = line.trim();
        if line.starts_with('#') {
            return None;
        }
        let (k, v) = line.split_once('=')?;
        (k.trim() == key)
            .then(|| v.trim().trim_matches('"').to_owned())
            .filter(|v| !v.is_empty())
    })
}

fn is_key_line(line: &str, key: &str) -> bool {
    !line.trim_start().starts_with('#')
        && line.split_once('=').is_some_and(|(k, _)| k.trim() == key)
}

fn write_lines(path: &Path, lines: &[String]) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let mut body = String::from(HEADER);
    for line in lines {
        body.push_str(line);
        body.push('\n');
    }
    write_private_file_atomic(path, body.as_bytes())
}

fn existing_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| {
            !l.starts_with("# Hespa secrets")
                && !l.starts_with("# keys when")
                && !l.starts_with("# environment variable")
        })
        .map(str::to_owned)
        .collect()
}

/// Merges `values` into `secrets.env` (written atomically with mode 0600). Existing keys
/// with the same value are left alone; returns how many keys were added or changed.
pub fn merge_secrets_env(path: &Path, values: &BTreeMap<String, String>) -> io::Result<usize> {
    let mut lines = existing_lines(path);
    let mut changed = 0usize;
    for (key, value) in values {
        if key.trim().is_empty() || key.contains(['=', '\n']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid secret name `{key}`"),
            ));
        }
        if value.contains(['\n', '\r']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("secret for {key} contains a newline"),
            ));
        }
        let entry = format!("{key}={value}");
        match lines.iter().position(|l| is_key_line(l, key)) {
            Some(i) if lines[i] == entry => {}
            Some(i) => {
                lines[i] = entry;
                changed += 1;
            }
            None => {
                lines.push(entry);
                changed += 1;
            }
        }
    }
    if changed > 0 {
        write_lines(path, &lines)?;
    }
    Ok(changed)
}

/// Removes `keys` from `secrets.env`; returns how many entries were removed.
pub fn remove_secrets_env(path: &Path, keys: &[&str]) -> io::Result<usize> {
    if !path.exists() {
        return Ok(0);
    }
    let lines = existing_lines(path);
    let kept: Vec<String> = lines
        .iter()
        .filter(|l| !keys.iter().any(|k| is_key_line(l, k)))
        .cloned()
        .collect();
    let removed = lines.len() - kept.len();
    if removed > 0 {
        write_lines(path, &kept)?;
    }
    Ok(removed)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn merges_looks_up_and_removes_private_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let path = secrets_env_path(tmp.path());
        let mut values = BTreeMap::new();
        values.insert("A".to_owned(), "1".to_owned());
        values.insert("B".to_owned(), "two".to_owned());
        assert_eq!(merge_secrets_env(&path, &values).unwrap(), 2);
        assert_eq!(merge_secrets_env(&path, &values).unwrap(), 0);
        assert_eq!(lookup_secrets_env(&path, "B").as_deref(), Some("two"));
        values.insert("A".to_owned(), "3".to_owned());
        assert_eq!(merge_secrets_env(&path, &values).unwrap(), 1);
        assert_eq!(lookup_secrets_env(&path, "A").as_deref(), Some("3"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert_eq!(remove_secrets_env(&path, &["A"]).unwrap(), 1);
        assert_eq!(lookup_secrets_env(&path, "A"), None);
        assert_eq!(lookup_secrets_env(&path, "B").as_deref(), Some("two"));
        // The header is written once, not duplicated by rewrites.
        let body = fs::read_to_string(&path).unwrap();
        assert_eq!(body.matches("# Hespa secrets").count(), 1);

        let mut bad = BTreeMap::new();
        bad.insert("C".to_owned(), "x\ny".to_owned());
        assert!(merge_secrets_env(&path, &bad).is_err());
    }

    #[test]
    fn resolves_from_env_then_registered_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = secrets_env_path(tmp.path());
        let mut values = BTreeMap::new();
        values.insert(
            "HESPA_TEST_SECRET_FALLBACK_Q7".to_owned(),
            "from-file".to_owned(),
        );
        merge_secrets_env(&path, &values).unwrap();
        set_secrets_file(Some(path));
        assert_eq!(
            resolve_env_secret("HESPA_TEST_SECRET_FALLBACK_Q7").as_deref(),
            Some("from-file")
        );
        assert_eq!(resolve_env_secret("HESPA_TEST_SECRET_MISSING_Q7"), None);
        assert_eq!(resolve_env_secret(" "), None);
        set_secrets_file(None);
    }
}
