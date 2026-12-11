//! Workspace-jailed `fs/read_text_file` and `fs/write_text_file` client methods.
//!
//! The agent may only read and write text files inside the session workspace. Paths
//! must be absolute; symlinks are resolved before the containment check, and new files
//! may only be created below an existing directory inside the workspace.

use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};

use super::wire::{RpcError, codes};

/// Largest file `fs/read_text_file` returns.
const MAX_READ_BYTES: u64 = 8 * 1024 * 1024;

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(codes::INVALID_PARAMS, message)
}

fn io_error(path: &Path, err: &std::io::Error) -> RpcError {
    if err.kind() == std::io::ErrorKind::NotFound {
        RpcError::new(
            codes::RESOURCE_NOT_FOUND,
            format!("file not found: {}", path.display()),
        )
    } else {
        RpcError::new(codes::INTERNAL_ERROR, format!("{}: {err}", path.display()))
    }
}

fn requested_path(params: &Value) -> Result<PathBuf, RpcError> {
    let raw = params
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("missing `path`"))?;
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(invalid(format!("path must be absolute: {raw}")));
    }
    Ok(path)
}

fn canonical_root(workspace: &Path) -> Result<PathBuf, RpcError> {
    workspace
        .canonicalize()
        .map_err(|err| io_error(workspace, &err))
}

fn outside(path: &Path) -> RpcError {
    invalid(format!(
        "access denied: {} is outside the session workspace",
        path.display()
    ))
}

/// Resolves an existing file for reading inside `workspace`.
pub fn resolve_read_path(workspace: &Path, path: &Path) -> Result<PathBuf, RpcError> {
    let root = canonical_root(workspace)?;
    let resolved = path.canonicalize().map_err(|err| io_error(path, &err))?;
    if !resolved.starts_with(&root) {
        return Err(outside(path));
    }
    Ok(resolved)
}

/// Resolves a (possibly new) file for writing inside `workspace`. The deepest existing
/// ancestor is canonicalized and must lie inside the workspace; the remaining components
/// must be plain names that do not exist yet (so no dangling symlink is followed).
pub fn resolve_write_path(workspace: &Path, path: &Path) -> Result<PathBuf, RpcError> {
    let root = canonical_root(workspace)?;
    let mut existing = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match existing.canonicalize() {
            Ok(resolved) => {
                let mut full = resolved;
                for name in tail.iter().rev() {
                    full.push(name);
                    // An entry that exists but did not canonicalize is a dangling (or
                    // unreadable) symlink; writing through it would create its target,
                    // which may lie outside the workspace.
                    if std::fs::symlink_metadata(&full).is_ok() {
                        return Err(outside(path));
                    }
                }
                if !full.starts_with(&root) || full == root {
                    return Err(outside(path));
                }
                if full.is_dir() {
                    return Err(invalid(format!("{} is a directory", path.display())));
                }
                return Ok(full);
            }
            Err(_) => {
                let Some(name) = existing.file_name().map(std::ffi::OsStr::to_os_string) else {
                    return Err(outside(path));
                };
                if !matches!(
                    existing.components().next_back(),
                    Some(Component::Normal(_))
                ) {
                    return Err(outside(path));
                }
                tail.push(name);
                if !existing.pop() {
                    return Err(outside(path));
                }
            }
        }
    }
}

/// Handles `fs/read_text_file` (`path`, optional 1-based `line` and `limit`).
pub async fn read_text_file(workspace: &Path, params: &Value) -> Result<Value, RpcError> {
    let path = requested_path(params)?;
    let resolved = resolve_read_path(workspace, &path)?;
    let meta = tokio::fs::metadata(&resolved)
        .await
        .map_err(|err| io_error(&path, &err))?;
    if !meta.is_file() {
        return Err(invalid(format!("{} is not a file", path.display())));
    }
    if meta.len() > MAX_READ_BYTES {
        return Err(invalid(format!(
            "{} is too large ({} bytes)",
            path.display(),
            meta.len()
        )));
    }
    let bytes = tokio::fs::read(&resolved)
        .await
        .map_err(|err| io_error(&path, &err))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| invalid(format!("{} is not a UTF-8 text file", path.display())))?;
    let line = params.get("line").and_then(Value::as_u64);
    let limit = params.get("limit").and_then(Value::as_u64);
    Ok(json!({ "content": slice_lines(&text, line, limit) }))
}

/// Returns `limit` lines starting at 1-based `line` (whole text when both are absent).
pub fn slice_lines(text: &str, line: Option<u64>, limit: Option<u64>) -> String {
    if line.is_none() && limit.is_none() {
        return text.to_owned();
    }
    let skip = usize::try_from(line.unwrap_or(1).saturating_sub(1)).unwrap_or(usize::MAX);
    let take = limit
        .and_then(|l| usize::try_from(l).ok())
        .unwrap_or(usize::MAX);
    text.split_inclusive('\n')
        .skip(skip)
        .take(take)
        .collect::<String>()
}

/// Handles `fs/write_text_file` (`path`, `content`); creates missing parent directories
/// inside the workspace.
pub async fn write_text_file(workspace: &Path, params: &Value) -> Result<Value, RpcError> {
    let path = requested_path(params)?;
    let content = params
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("missing `content`"))?;
    let resolved = resolve_write_path(workspace, &path)?;
    if let Some(parent) = resolved.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|err| io_error(&path, &err))?;
    }
    // `O_NOFOLLOW` closes the race of the final component being swapped for a symlink
    // between the check above and the open.
    let mut opts = tokio::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    opts.custom_flags(libc::O_NOFOLLOW);
    let mut file = opts
        .open(&resolved)
        .await
        .map_err(|err| io_error(&path, &err))?;
    tokio::io::AsyncWriteExt::write_all(&mut file, content.as_bytes())
        .await
        .map_err(|err| io_error(&path, &err))?;
    tokio::io::AsyncWriteExt::flush(&mut file)
        .await
        .map_err(|err| io_error(&path, &err))?;
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_lines_one_based() {
        let text = "a\nb\nc\n";
        assert_eq!(slice_lines(text, None, None), text);
        assert_eq!(slice_lines(text, Some(2), None), "b\nc\n");
        assert_eq!(slice_lines(text, Some(2), Some(1)), "b\n");
        assert_eq!(slice_lines(text, None, Some(2)), "a\nb\n");
        assert_eq!(slice_lines(text, Some(9), Some(1)), "");
    }

    #[tokio::test]
    async fn reads_and_writes_inside_the_workspace_only() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(ws.join("src/a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(tmp.path().join("secret.txt"), "nope").unwrap();

        let read = read_text_file(&ws, &json!({"path": ws.join("src/a.txt"), "line": 2}))
            .await
            .unwrap();
        assert_eq!(read, json!({"content": "two\n"}));

        let err = read_text_file(&ws, &json!({"path": tmp.path().join("secret.txt")}))
            .await
            .unwrap_err();
        assert_eq!(err.code, codes::INVALID_PARAMS);
        assert!(err.message.contains("outside"));

        let err = read_text_file(&ws, &json!({"path": ws.join("src/../../secret.txt")}))
            .await
            .unwrap_err();
        assert!(err.message.contains("outside"));

        let err = read_text_file(&ws, &json!({"path": "relative.txt"}))
            .await
            .unwrap_err();
        assert!(err.message.contains("absolute"));

        let err = read_text_file(&ws, &json!({"path": ws.join("missing.txt")}))
            .await
            .unwrap_err();
        assert_eq!(err.code, codes::RESOURCE_NOT_FOUND);

        write_text_file(
            &ws,
            &json!({"path": ws.join("new/dir/b.txt"), "content": "hi"}),
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(ws.join("new/dir/b.txt")).unwrap(),
            "hi"
        );

        let err = write_text_file(
            &ws,
            &json!({"path": ws.join("../escape.txt"), "content": "x"}),
        )
        .await
        .unwrap_err();
        assert!(err.message.contains("outside"));
        assert!(!tmp.path().join("escape.txt").exists());

        let err = write_text_file(&ws, &json!({"path": ws.join("src"), "content": "x"}))
            .await
            .unwrap_err();
        assert!(err.message.contains("directory"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_symlinks_that_escape_the_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let outside_dir = tmp.path().join("outside");
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(outside_dir.join("x.txt"), "x").unwrap();
        std::os::unix::fs::symlink(&outside_dir, ws.join("link")).unwrap();

        let err = read_text_file(&ws, &json!({"path": ws.join("link/x.txt")}))
            .await
            .unwrap_err();
        assert!(err.message.contains("outside"));
        let err = write_text_file(&ws, &json!({"path": ws.join("link/y.txt"), "content": "y"}))
            .await
            .unwrap_err();
        assert!(err.message.contains("outside"));
        assert!(!outside_dir.join("y.txt").exists());
    }
}
