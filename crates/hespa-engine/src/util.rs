//! Shared internal utilities for native CLI engine adapters (`claude`, `codex`, `gemini`).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hespa_proto::{Attachment, AuthMode, EngineKind, EventPayload, TurnUsage};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, Command};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use uuid::Uuid;

use crate::EngineError;
use crate::env::EnvProfile;

/// Maximum bytes retained from a subprocess stderr stream to avoid unbounded growth.
const MAX_STDERR_BYTES: usize = 8_192;

/// Maximum byte size for base64-inlining raster images or PDF documents into Claude frames (20 MiB).
pub(crate) const MAX_INLINE_BINARY_BYTES: u64 = 20 * 1024 * 1024;

/// Maximum byte size for inlining UTF-8 text/code/structured file contents directly into prompts (32 KiB).
pub(crate) const MAX_INLINE_TEXT_BYTES: usize = 32 * 1024;

/// Formats a byte count concisely for attachment notes (`512 B`, `14.2 KB`, `2.5 MB`).
pub(crate) fn format_human_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", (bytes as f64) / KB)
    } else {
        format!("{:.1} MB", (bytes as f64) / MB)
    }
}

/// Returns `true` when `media_type` is one of Claude's natively supported raster image MIME types.
pub(crate) fn is_inline_raster_image_mime(media_type: &str) -> bool {
    matches!(
        media_type.trim().to_ascii_lowercase().as_str(),
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    )
}

/// Returns `true` when an attachment's MIME type or filename extension indicates UTF-8 text/code.
pub(crate) fn is_text_like_file(media_type: &str, filename: &str) -> bool {
    let mime = media_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if mime.starts_with("text/")
        || matches!(
            mime.as_str(),
            "application/json"
                | "application/xml"
                | "application/yaml"
                | "application/x-yaml"
                | "application/toml"
                | "application/sql"
                | "application/javascript"
                | "image/svg+xml"
        )
    {
        return true;
    }

    let ext = filename
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "txt"
            | "log"
            | "md"
            | "markdown"
            | "csv"
            | "tsv"
            | "json"
            | "jsonl"
            | "yaml"
            | "yml"
            | "toml"
            | "xml"
            | "html"
            | "htm"
            | "css"
            | "svg"
            | "rs"
            | "py"
            | "js"
            | "mjs"
            | "cjs"
            | "ts"
            | "mts"
            | "cts"
            | "jsx"
            | "tsx"
            | "sh"
            | "bash"
            | "zsh"
            | "sql"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "cxx"
            | "hpp"
            | "go"
            | "java"
            | "rb"
            | "php"
            | "swift"
            | "kt"
            | "ini"
            | "cfg"
            | "conf"
    )
}

fn code_fence_lang(filename: &str) -> &str {
    let ext = filename.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    if !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        ext
    } else {
        ""
    }
}

/// Formats a structured text description for a non-image file attachment, inlining
/// valid UTF-8 text-based files up to `MAX_INLINE_TEXT_BYTES` inside a fenced block.
pub(crate) async fn format_file_attachment_text(
    path: &str,
    filename: &str,
    media_type: &str,
    declared_size: u64,
) -> String {
    let actual_size = tokio::fs::metadata(path)
        .await
        .map(|m| m.len())
        .unwrap_or(declared_size);
    let size_label = format_human_bytes(actual_size);
    let header = format!("[Attached file: {filename} ({media_type}, {size_label}) at {path}]");

    if !is_text_like_file(media_type, filename) || actual_size > MAX_INLINE_TEXT_BYTES as u64 {
        return header;
    }

    let Ok(bytes) = tokio::fs::read(path).await else {
        return header;
    };
    if bytes.is_empty() || bytes.len() > MAX_INLINE_TEXT_BYTES || bytes.contains(&0) {
        return header;
    }
    let Ok(utf8) = std::str::from_utf8(&bytes) else {
        return header;
    };

    let fence = if utf8.contains("```") { "~~~~" } else { "```" };
    let lang = code_fence_lang(filename);
    let trimmed_end = utf8.trim_end_matches('\n');
    format!("{header}\n{fence}{lang}\n{trimmed_end}\n{fence}")
}

/// Builds a prompt string with attachment metadata / inline UTF-8 previews appended
/// for stdin-prompt CLI engines (`codex` and `gemini`).
pub(crate) async fn build_prompt_with_attachments(
    text: &str,
    attachments: &[Attachment],
    emit_at_path_for_images: bool,
    emit_at_path_for_files: bool,
) -> String {
    let mut sections: Vec<String> = Vec::new();
    if !text.trim().is_empty() {
        sections.push(text.to_owned());
    }

    for attachment in attachments {
        match attachment {
            Attachment::Image { path, .. } => {
                if emit_at_path_for_images {
                    sections.push(format!("@{path}"));
                }
            }
            Attachment::File {
                path,
                filename,
                media_type,
                size_bytes,
            } => {
                if media_type.eq_ignore_ascii_case("application/pdf") {
                    let actual_size = tokio::fs::metadata(path)
                        .await
                        .map(|m| m.len())
                        .unwrap_or(*size_bytes);
                    let mut note = format!(
                        "[Attached PDF: {filename} ({}) at {path}]",
                        format_human_bytes(actual_size)
                    );
                    if emit_at_path_for_files {
                        note.push_str(&format!("\n@{path}"));
                    }
                    sections.push(note);
                } else {
                    let mut note =
                        format_file_attachment_text(path, filename, media_type, *size_bytes).await;
                    if emit_at_path_for_files {
                        note.push_str(&format!("\n@{path}"));
                    }
                    sections.push(note);
                }
            }
        }
    }

    if sections.is_empty() && !attachments.is_empty() {
        // Ensure attachment-only turns (e.g. image passed via `-i` to Codex) never send empty stdin.
        return "Please inspect the attached file(s).".to_owned();
    }

    sections.join("\n\n")
}

/// Shared cancellation slot for per-turn subprocess engines (`codex`, `gemini`).
pub(crate) type CancelSlot = Arc<Mutex<Option<(Uuid, oneshot::Sender<()>)>>>;

/// Extracts an owned `String` field from a JSON object when present and string-typed.
pub(crate) fn str_field(val: &Value, key: &str) -> Option<String> {
    val.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Returns `true` when `binary` resolves to an executable file on disk or on `PATH`.
///
/// Designed to resolve missing CLIs in microseconds without spawning a subprocess.
pub fn binary_exists_on_path(binary: &str) -> bool {
    let trimmed = binary.trim();
    if trimmed.is_empty() {
        return false;
    }

    let candidate = Path::new(trimmed);
    if trimmed.contains('/') || trimmed.contains(std::path::MAIN_SEPARATOR) {
        return is_executable_file(candidate);
    }

    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };

    for dir in std::env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let full = dir.join(trimmed);
        if is_executable_file(&full) {
            return true;
        }
        #[cfg(windows)]
        if let Some(pathext) = std::env::var_os("PATHEXT") {
            for ext in pathext.to_string_lossy().split(';') {
                let ext = ext.trim();
                if !ext.is_empty() && is_executable_file(&dir.join(format!("{trimmed}{ext}"))) {
                    return true;
                }
            }
        }
    }

    false
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Reads `<binary> --version`, returning a clean error with stderr or exit status on failure.
pub(crate) async fn read_binary_version(
    binary: &str,
    engine: EngineKind,
) -> Result<String, EngineError> {
    let mut cmd = Command::new(binary);
    cmd.arg("--version");
    crate::env::apply_filtered_env(&mut cmd, EnvProfile::Engine(engine));
    if engine == EngineKind::ClaudeCode {
        cmd.env("DISABLE_AUTOUPDATER", "1");
    }
    let output = output_with_busy_retry(&mut cmd)
        .await
        .map_err(|source| EngineError::Spawn {
            binary: binary.to_owned(),
            source,
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            stderr
        };
        return Err(EngineError::HealthCheck(format!(
            "`{binary} --version` failed: {detail}"
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Collects only the explicitly required authentication environment variables
/// for a bot's `AuthMode`, suitable for scoped container forwarding.
///
/// Never reads keychains or forwards ambient host keys in `Subscription` mode.
pub(crate) fn collect_auth_env(
    auth_mode: &AuthMode,
    api_key_var: &str,
    base_url_var: &str,
) -> Result<Vec<(String, String)>, EngineError> {
    match auth_mode {
        AuthMode::Subscription => Ok(Vec::new()),
        AuthMode::ApiKey { env_var } => {
            let key = crate::secrets::resolve_env_secret(env_var)
                .ok_or_else(|| EngineError::MissingEnvVar(env_var.clone()))?;
            Ok(vec![(api_key_var.to_owned(), key)])
        }
        AuthMode::CustomEndpoint {
            base_url,
            api_key_env,
        } => {
            let mut out = Vec::with_capacity(2);
            // An empty `api_key_env` means the endpoint needs no key (local servers).
            if !api_key_env.trim().is_empty() {
                let key = crate::secrets::resolve_env_secret(api_key_env)
                    .ok_or_else(|| EngineError::MissingEnvVar(api_key_env.clone()))?;
                out.push((api_key_var.to_owned(), key));
            }
            out.push((base_url_var.to_owned(), base_url.clone()));
            Ok(out)
        }
    }
}

/// Applies strict authentication environment variable hygiene to a child `Command`.
///
/// Never reads keychains or silently falls back across providers: removes ambient
/// keys in `Subscription` mode and injects only the explicitly referenced secret
/// (environment variable or `secrets.env` entry) in `ApiKey` and `CustomEndpoint` modes.
pub(crate) fn configure_auth_env(
    cmd: &mut Command,
    auth_mode: &AuthMode,
    api_key_var: &str,
    extra_remove_keys: &[&str],
    base_url_var: &str,
) -> Result<(), EngineError> {
    for extra in extra_remove_keys {
        cmd.env_remove(extra);
    }
    cmd.env_remove(api_key_var);
    cmd.env_remove(base_url_var);
    for (key, value) in collect_auth_env(auth_mode, api_key_var, base_url_var)? {
        cmd.env(key, value);
    }
    Ok(())
}

/// Spawns a background drain task for `stderr` so the child never blocks on a full pipe.
/// Spawns `cmd`, retrying briefly when the executable is busy (`ETXTBSY`).
///
/// On Linux, `execve` fails with `ETXTBSY` while any process still holds the binary open for
/// writing. That happens when the engine CLI is being updated in place, and when another thread
/// forked while the file was still open for writing (an inherited descriptor lives until that
/// child execs). The condition clears within milliseconds, so a few short retries are enough.
/// The short blocking sleeps only happen on that rare error path.
pub(crate) fn spawn_with_busy_retry(
    cmd: &mut tokio::process::Command,
) -> std::io::Result<tokio::process::Child> {
    let mut attempt = 0;
    loop {
        match cmd.spawn() {
            Err(err) => match busy_retry_delay(&err, attempt) {
                Some(delay) => {
                    attempt += 1;
                    std::thread::sleep(delay);
                }
                None => return Err(err),
            },
            ok => return ok,
        }
    }
}

/// Maximum spawn attempts when the executable is busy (`ETXTBSY`).
const BUSY_RETRY_ATTEMPTS: u64 = 6;

/// Delay before retry number `attempt + 1`, or `None` when `err` is not `ETXTBSY` or the
/// attempts are used up.
fn busy_retry_delay(err: &std::io::Error, attempt: u64) -> Option<std::time::Duration> {
    (err.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt + 1 < BUSY_RETRY_ATTEMPTS)
        .then(|| std::time::Duration::from_millis(25 * (attempt + 1)))
}

/// Async sibling of [`spawn_with_busy_retry`] for one-shot probes (`--version`, `--help`,
/// auth status, model lists): runs `cmd` to completion, retrying briefly on `ETXTBSY`.
pub async fn output_with_busy_retry(
    cmd: &mut tokio::process::Command,
) -> std::io::Result<std::process::Output> {
    let mut attempt = 0;
    loop {
        match cmd.output().await {
            Err(err) => match busy_retry_delay(&err, attempt) {
                Some(delay) => {
                    attempt += 1;
                    tokio::time::sleep(delay).await;
                }
                None => return Err(err),
            },
            ok => return ok,
        }
    }
}

pub(crate) fn spawn_stderr_drain(stderr: Option<ChildStderr>) -> Arc<Mutex<String>> {
    spawn_stderr_drain_tracked(stderr).0
}

/// Like [`spawn_stderr_drain`], but also returns a receiver that flips to `true` once the
/// child's stderr reached EOF, so an exit report can wait for the last lines (a crashing
/// process often writes its reason right before exiting, after stdout already closed).
pub(crate) fn spawn_stderr_drain_tracked(
    stderr: Option<ChildStderr>,
) -> (Arc<Mutex<String>>, tokio::sync::watch::Receiver<bool>) {
    let stderr_buf = Arc::new(Mutex::new(String::new()));
    let (done_tx, done_rx) = tokio::sync::watch::channel(stderr.is_none());
    if let Some(err_pipe) = stderr {
        let buf_clone = Arc::clone(&stderr_buf);
        tokio::spawn(async move {
            let mut reader = BufReader::new(err_pipe).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                let mut guard = buf_clone.lock().await;
                if guard.len() < MAX_STDERR_BYTES {
                    guard.push_str(&line);
                    guard.push('\n');
                }
            }
            let _ = done_tx.send(true);
        });
    }
    (stderr_buf, done_rx)
}

/// Derives the `0o600` sidecar file path used to persist a native engine thread/session ID
/// (`native-session-<engine_session_id>.txt`) for the session of `config`.
///
/// The file lives in `LaunchConfig::state_dir`, so resume works whether or not the
/// session has an MCP config; without a state dir it falls back to the directory of
/// `mcp_config_path` (the daemon writes both into `<data_dir>/run`).
pub(crate) fn native_session_sidecar_path(config: &crate::LaunchConfig) -> Option<PathBuf> {
    native_session_sidecar_path_for(config, config.engine_session_id)
}

/// Like [`native_session_sidecar_path`], for another engine session id of the same daemon
/// (e.g. the parent session of a fork).
pub(crate) fn native_session_sidecar_path_for(
    config: &crate::LaunchConfig,
    engine_session_id: Uuid,
) -> Option<PathBuf> {
    let dir = config
        .state_dir
        .as_deref()
        .filter(|d| !d.as_os_str().is_empty())
        .or_else(|| config.mcp_config_path.as_deref().and_then(Path::parent))
        .filter(|d| !d.as_os_str().is_empty())?;
    Some(dir.join(format!("native-session-{engine_session_id}.txt")))
}

/// Loads a previously persisted native engine thread/session ID from the sidecar file, if present.
pub(crate) fn load_native_session_id(path: Option<&Path>) -> Option<String> {
    let p = path?;
    let raw = std::fs::read_to_string(p).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Persists a native engine thread/session ID to a `0o600` sidecar file so daemon restarts
/// resume the exact native conversation.
pub(crate) fn persist_native_session_id(path: Option<&Path>, native_id: &str) {
    let Some(p) = path else {
        return;
    };
    let trimmed = native_id.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(p)
        {
            let _ = file.write_all(trimmed.as_bytes());
            let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    {
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(p)
        {
            let _ = file.write_all(trimmed.as_bytes());
        }
    }
}

/// Parsed loopback Hespa MCP server entry read from `LaunchConfig::mcp_config_path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HespaMcpConfig {
    pub url: String,
    pub bearer_token: Option<String>,
}

/// Reads Hespa's loopback MCP URL and optional Bearer token from `mcp_config_path`.
pub(crate) fn read_hespa_mcp_config(mcp_config_path: Option<&Path>) -> Option<HespaMcpConfig> {
    let path = mcp_config_path?;
    let raw = std::fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let hespa = val.get("mcpServers")?.get("hespa")?;
    let url = hespa.get("url")?.as_str()?.trim();
    if url.is_empty() {
        return None;
    }
    let bearer_token = hespa
        .get("headers")
        .and_then(|h| h.get("Authorization").or_else(|| h.get("authorization")))
        .and_then(Value::as_str)
        .and_then(|auth| {
            let trimmed = auth.trim();
            trimmed
                .strip_prefix("Bearer ")
                .or_else(|| trimmed.strip_prefix("bearer "))
                .map(str::trim)
        })
        .filter(|t| !t.is_empty())
        .map(str::to_owned);

    Some(HespaMcpConfig {
        url: url.to_owned(),
        bearer_token,
    })
}

/// Computes a `NO_PROXY` list guaranteeing loopback MCP endpoints bypass any HTTP proxy.
pub(crate) fn compute_loopback_no_proxy(include_docker_host: bool) -> String {
    let mut no_proxy = std::env::var("NO_PROXY")
        .or_else(|_| std::env::var("no_proxy"))
        .unwrap_or_default();
    let mut hosts = vec!["127.0.0.1", "localhost", "::1"];
    if include_docker_host {
        hosts.push("host.docker.internal");
    }
    for host in hosts {
        if !no_proxy.split(',').any(|entry| entry.trim() == host) {
            if !no_proxy.is_empty() {
                no_proxy.push(',');
            }
            no_proxy.push_str(host);
        }
    }
    no_proxy
}

/// Ensures `NO_PROXY` / `no_proxy` bypass any system HTTP proxy for loopback MCP traffic.
pub(crate) fn configure_loopback_no_proxy(cmd: &mut Command) {
    let no_proxy = compute_loopback_no_proxy(false);
    cmd.env("NO_PROXY", &no_proxy);
    cmd.env("no_proxy", &no_proxy);
}

/// Prepends Hespa's optional workspace/persona harness note as a framed context block on the
/// first turn of engines without an `--append-system-prompt` CLI flag (`codex`, `gemini`).
/// Never replaces the engine's native system prompt.
pub(crate) fn prepend_first_turn_context(
    prompt: String,
    append_system_prompt: Option<&str>,
) -> String {
    let Some(note) = append_system_prompt
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return prompt;
    };
    format!("<hespa_context>\n{note}\n</hespa_context>\n\n{prompt}")
}

/// Triggers cancellation on an active per-turn subprocess slot if one is running.
pub(crate) async fn interrupt_cancel_slot(slot: &CancelSlot) {
    let cancel = { slot.lock().await.take() };
    if let Some((_, tx)) = cancel {
        let _ = tx.send(());
    }
}

/// Drives a per-turn JSONL subprocess (`codex exec` or `gemini -p`): writes `prompt_bytes`
/// to stdin and closes EOF, drains stderr, streams parsed stdout events, captures the
/// native thread/session ID, supports explicit cancellation and drop-triggered shutdown
/// (preventing leaked subprocesses on short-lived/ephemeral turns), and guarantees a
/// terminal `TurnComplete`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_turn_subprocess(
    mut child: Child,
    prompt_bytes: Vec<u8>,
    tx: mpsc::Sender<EventPayload>,
    native_id_slot: Arc<Mutex<Option<String>>>,
    native_id_sidecar: Option<PathBuf>,
    cancel_slot: CancelSlot,
    mut shutdown_rx: watch::Receiver<bool>,
    engine_label: &'static str,
    parse_line: fn(&str) -> (Option<String>, Vec<EventPayload>),
) -> Result<(), EngineError> {
    let mut stdin = child.stdin.take().ok_or(EngineError::StdinClosed)?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| EngineError::HealthCheck("missing stdout pipe".to_owned()))?;
    let stderr_buf = spawn_stderr_drain(child.stderr.take());

    tokio::spawn(async move {
        let _ = stdin.write_all(&prompt_bytes).await;
        let _ = stdin.shutdown().await;
    });

    let turn_id = Uuid::new_v4();
    let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
    {
        let mut guard = cancel_slot.lock().await;
        if let Some((_, prev)) = guard.replace((turn_id, cancel_tx)) {
            let _ = prev.send(());
        }
    }

    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout).lines();
        let mut saw_turn_complete = false;
        let mut saw_error = false;
        let mut cancelled = false;

        if *shutdown_rx.borrow() {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return;
        }

        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        let mut guard = cancel_slot.lock().await;
                        if guard.as_ref().is_some_and(|(id, _)| *id == turn_id) {
                            let _ = guard.take();
                        }
                        return;
                    }
                }
                res = &mut cancel_rx => {
                    if res.is_ok() && !saw_turn_complete {
                        cancelled = true;
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        break;
                    }
                    break;
                }
                line_res = reader.next_line() => {
                    match line_res {
                        Ok(Some(line)) => {
                            let (captured_id, events) = parse_line(&line);
                            if let Some(id) = captured_id {
                                persist_native_session_id(native_id_sidecar.as_deref(), &id);
                                *native_id_slot.lock().await = Some(id);
                            }
                            for ev in events {
                                if matches!(ev, EventPayload::TurnComplete { .. }) {
                                    saw_turn_complete = true;
                                }
                                if matches!(ev, EventPayload::Error { .. }) {
                                    saw_error = true;
                                }
                                if tx.send(ev).await.is_err() {
                                    let _ = child.kill().await;
                                    let _ = child.wait().await;
                                    return;
                                }
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
            }
        }

        let exit_ok = if cancelled {
            false
        } else {
            child.wait().await.is_ok_and(|s| s.success())
        };

        let err_text = { stderr_buf.lock().await.trim().to_owned() };
        if !exit_ok && !cancelled && !err_text.is_empty() && !saw_error {
            let _ = tx
                .send(EventPayload::Error {
                    message: format!("{engine_label} stderr: {err_text}"),
                })
                .await;
        }

        if !saw_turn_complete {
            let is_error = cancelled || !exit_ok || saw_error;
            let result_text = if cancelled {
                Some("Interrupted".to_owned())
            } else if !exit_ok && !err_text.is_empty() {
                Some(err_text)
            } else {
                None
            };
            let _ = tx
                .send(EventPayload::TurnComplete {
                    usage: TurnUsage::default(),
                    is_error,
                    result_text,
                })
                .await;
        }

        let mut guard = cancel_slot.lock().await;
        if guard.as_ref().is_some_and(|(id, _)| *id == turn_id) {
            let _ = guard.take();
        }
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_exists_on_path_handles_missing_non_exec_and_executable_files() {
        assert!(!binary_exists_on_path(""));
        assert!(!binary_exists_on_path("   "));
        assert!(!binary_exists_on_path(
            "definitely-nonexistent-hespa-cli-binary-xyz"
        ));
        assert!(!binary_exists_on_path(
            "/nonexistent-hespa-dir/missing-binary"
        ));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            assert!(binary_exists_on_path("sh"));

            let tmp = tempfile::tempdir().unwrap();
            let non_exec = tmp.path().join("not-exec");
            std::fs::write(&non_exec, "#!/bin/sh\necho hi\n").unwrap();
            std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(!binary_exists_on_path(&non_exec.to_string_lossy()));

            let exec = tmp.path().join("is-exec");
            std::fs::write(&exec, "#!/bin/sh\necho hi\n").unwrap();
            std::fs::set_permissions(&exec, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(binary_exists_on_path(&exec.to_string_lossy()));

            // Symlink pointing to an executable also resolves cleanly.
            let link = tmp.path().join("exec-link");
            std::os::unix::fs::symlink(&exec, &link).unwrap();
            assert!(binary_exists_on_path(&link.to_string_lossy()));

            // Directory is never considered an executable binary.
            assert!(!binary_exists_on_path(&tmp.path().to_string_lossy()));
        }
    }

    #[tokio::test]
    async fn build_prompt_with_attachments_handles_files_and_empty_text_for_codex_and_gemini() {
        let tmp = tempfile::tempdir().unwrap();
        let json_path = tmp.path().join("config.json");
        std::fs::write(&json_path, r#"{"env":"prod"}"#).unwrap();
        let img_path = tmp.path().join("shot.png");
        std::fs::write(&img_path, [0x89u8, b'P', b'N', b'G']).unwrap();

        let file_att = Attachment::from_path(json_path.to_string_lossy(), 14);
        let img_att = Attachment::from_path(img_path.to_string_lossy(), 4);

        // Codex: image passed via `-i`, empty text produces non-empty fallback prompt.
        let codex_img_only =
            build_prompt_with_attachments("", std::slice::from_ref(&img_att), false, false).await;
        assert!(!codex_img_only.trim().is_empty());

        // Codex: file attachment inlines small JSON content cleanly.
        let codex_file =
            build_prompt_with_attachments("", std::slice::from_ref(&file_att), false, false).await;
        assert!(codex_file.contains("[Attached file: config.json (application/json,"));
        assert!(codex_file.contains(r#"{"env":"prod"}"#));

        // Gemini: emits `@path` references alongside structured metadata.
        let gemini_both =
            build_prompt_with_attachments("analyze", &[img_att, file_att], true, true).await;
        assert!(gemini_both.contains("analyze"));
        assert!(gemini_both.contains(&format!("@{}", img_path.display())));
        assert!(gemini_both.contains(&format!("@{}", json_path.display())));
    }

    fn sidecar_test_config(
        state_dir: Option<&Path>,
        mcp_config_path: Option<&Path>,
        sid: Uuid,
    ) -> crate::LaunchConfig {
        crate::LaunchConfig {
            engine: EngineKind::Codex,
            engine_session_id: sid,
            resume: false,
            fork_from_session_id: None,
            workspace_path: PathBuf::from("/tmp/hespa-sidecar-ws"),
            model: None,
            effort: hespa_proto::ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: hespa_proto::PermissionMode::Manual,
            mcp_config_path: mcp_config_path.map(Path::to_path_buf),
            append_system_prompt: None,
            sandbox: hespa_proto::SandboxMode::Off,
            sandbox_image: None,
            sandbox_network_none: false,
            session_name: None,
            state_dir: state_dir.map(Path::to_path_buf),
            acp: None,
            extra_env: Vec::new(),
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        }
    }

    #[test]
    fn native_session_sidecar_persists_with_0600_and_reloads() {
        let tmp = tempfile::tempdir().unwrap();
        let mcp_path = tmp.path().join("mcp-test.json");
        let sid = Uuid::new_v4();

        let sidecar =
            native_session_sidecar_path(&sidecar_test_config(None, Some(&mcp_path), sid)).unwrap();
        assert_eq!(
            sidecar,
            tmp.path().join(format!("native-session-{sid}.txt"))
        );
        assert!(load_native_session_id(Some(&sidecar)).is_none());

        persist_native_session_id(Some(&sidecar), "thread_xyz_123");
        assert_eq!(
            load_native_session_id(Some(&sidecar)).as_deref(),
            Some("thread_xyz_123")
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Neither a state dir nor an MCP config: nothing to persist into.
        assert!(native_session_sidecar_path(&sidecar_test_config(None, None, sid)).is_none());
    }

    #[test]
    fn native_session_sidecar_lives_in_state_dir_without_mcp_config() {
        let tmp = tempfile::tempdir().unwrap();
        let state_dir = tmp.path().join("run");
        let sid = Uuid::new_v4();
        let parent = Uuid::new_v4();

        // Resume no longer depends on an MCP config existing.
        let cfg = sidecar_test_config(Some(&state_dir), None, sid);
        let sidecar = native_session_sidecar_path(&cfg).unwrap();
        assert_eq!(sidecar, state_dir.join(format!("native-session-{sid}.txt")));
        persist_native_session_id(Some(&sidecar), "thread_without_mcp");
        assert_eq!(
            load_native_session_id(Some(&sidecar)).as_deref(),
            Some("thread_without_mcp")
        );

        // The state dir wins over the MCP config directory.
        let other = tmp.path().join("elsewhere").join("mcp.json");
        let both = sidecar_test_config(Some(&state_dir), Some(&other), sid);
        assert_eq!(native_session_sidecar_path(&both).unwrap(), sidecar);

        // Other sessions of the same daemon (fork parents) resolve in the same directory.
        assert_eq!(
            native_session_sidecar_path_for(&cfg, parent).unwrap(),
            state_dir.join(format!("native-session-{parent}.txt"))
        );
    }

    #[test]
    fn read_hespa_mcp_config_extracts_url_and_bearer_token() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("mcp-session.json");
        std::fs::write(
            &path,
            r#"{
  "mcpServers": {
    "hespa": {
      "type": "http",
      "url": "http://127.0.0.1:7420/mcp",
      "headers": {
        "Authorization": "Bearer secret-token-42"
      }
    }
  }
}"#,
        )
        .unwrap();

        let parsed = read_hespa_mcp_config(Some(&path)).unwrap();
        assert_eq!(parsed.url, "http://127.0.0.1:7420/mcp");
        assert_eq!(parsed.bearer_token.as_deref(), Some("secret-token-42"));
    }

    #[test]
    fn prepend_first_turn_context_frames_note_without_dropping_prompt() {
        let with_note = prepend_first_turn_context(
            "Review PR #12".to_owned(),
            Some("You are running inside Hespa as bot `reviewer`."),
        );
        assert!(with_note.starts_with("<hespa_context>\nYou are running inside Hespa"));
        assert!(with_note.ends_with("</hespa_context>\n\nReview PR #12"));

        let without_note = prepend_first_turn_context("Review PR #12".to_owned(), None);
        assert_eq!(without_note, "Review PR #12");
    }

    #[test]
    fn busy_retry_delay_only_retries_etxtbsy_with_growing_backoff() {
        let busy = std::io::Error::from(std::io::ErrorKind::ExecutableFileBusy);
        let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert_eq!(
            busy_retry_delay(&busy, 0),
            Some(std::time::Duration::from_millis(25))
        );
        assert_eq!(
            busy_retry_delay(&busy, 4),
            Some(std::time::Duration::from_millis(125))
        );
        // Six attempts in total: the fifth retry is the last one.
        assert_eq!(busy_retry_delay(&busy, 5), None);
        assert_eq!(busy_retry_delay(&missing, 0), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_with_busy_retry_runs_command_and_fails_fast_on_other_errors() {
        let mut ok = Command::new("sh");
        ok.arg("-c").arg("printf probe");
        let out = output_with_busy_retry(&mut ok).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "probe");

        let started = std::time::Instant::now();
        let mut missing = Command::new("definitely-missing-hespa-probe-binary-xyz");
        let err = output_with_busy_retry(&mut missing).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert!(started.elapsed() < std::time::Duration::from_millis(100));
    }
}
