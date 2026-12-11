//! Signal bridge through [`signal-cli`](https://github.com/AsamK/signal-cli) JSON-RPC, built on
//! the platform-neutral [`crate::chat_core`].
//!
//! # Setup
//!
//! 1. Install `signal-cli` (it needs a Java runtime, or use the native build) and register a
//!    dedicated number (`signal-cli -a +15550001111 register` + `verify <code>`) or link it as a
//!    secondary device of an existing account (`signal-cli link -n Hespa`, then scan the
//!    printed `sgnl://` URI in the Signal app).
//! 2. Configure `[signal]` in `config.toml` with `account = "+15550001111"`, the chats that may
//!    talk to Hespa (`allowed_chat_ids`: sender numbers or ACI UUIDs for direct messages,
//!    `group.<base64 group id>` for groups) and `default_bot`.
//! 3. Pick a transport:
//!    - **stdio (default)**: Hespa runs `signal-cli -a <account> -o json jsonRpc` itself (found
//!      on `PATH`, or `cli_path`), talks JSON-RPC 2.0 over its stdin/stdout and restarts it with
//!      a backoff when it exits. Do not run another `signal-cli` receiver for the same account
//!      at the same time.
//!    - **HTTP**: set `http_url` to a running `signal-cli daemon --http 127.0.0.1:8080`
//!      (single- or multi-account). Calls go to `POST {http_url}/api/v1/rpc` (with the
//!      `account` parameter), inbound messages arrive as Server-Sent Events from
//!      `GET {http_url}/api/v1/events`; both reconnect with a backoff.
//!
//! # Supported
//!
//! - Direct messages (chat id: the sender's number, or the ACI UUID when only that is known or
//!   when the allowlist names the UUID) and groups (`group.<id>`), with `allowed_user_ids` for
//!   group members, fail-closed pairing codes for unknown direct chats and remote control
//!   (commands, text answers to permission prompts / questions / plan reviews).
//! - Quotes: every inbound message gets the reference `<author>:<timestamp>`, so quoting a
//!   permission prompt answers exactly that prompt; replies with a reference are sent as quotes.
//! - Mentions: a mention of the bridge's own account is removed, other mentions become
//!   `@<name>` (so `@bot` routing still works in groups).
//! - Attachments are fetched with the `getAttachment` RPC (recent signal-cli versions) after
//!   the sender passed authorization; voice notes (`audio/*`) are transcribed with the
//!   shared `[voice]` settings. When a download fails the text still
//!   reaches the bot, with a short note in the chat.
//! - Deliverables are sent as attachments: in stdio mode as a temporary file below
//!   `<data_dir>/media/signal-outbound/` (removed after the send), in HTTP mode as a `data:` URI
//!   so the daemon may run on another host or in a container (this needs a signal-cli version
//!   that accepts `data:` attachment URIs; older versions only read local file paths).
//! - Typing indicators (`sendTyping`), rate limits mapped to [`ChannelError::RateLimited`]
//!   (with signal-cli's retry-after hint) so the durable outbound queue retries later.
//!
//! # Limitations
//!
//! - Plain text only (no buttons, no message edits, no formatting); long replies are split
//!   into messages of about 2,000 characters.
//! - Sync messages (your own messages from other linked devices), receipts, typing
//!   notifications, reactions, stickers, edits and stories are ignored.
//! - In HTTP mode the event stream resumes with `Last-Event-ID` after a reconnect: signal-cli
//!   keeps the last 1000 events and replays the ones the bridge missed. Versions without the
//!   event buffer ignore the header; messages sent during a reconnect can then be missed.
//! - Older signal-cli versions without `getAttachment` cannot forward attachments (the text
//!   still arrives, with a note).

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hespa_proto::{ChannelKind, ChannelState, SignalConfig};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::chat_core::{
    self, ChatTransport, CoreConfig, CoreHandle, InboundMedia, InboundMessage, MediaKind,
    OutboundFile, OutboundMessage, TextStyle, TransportCaps, media_dir, write_private_file,
};
use crate::common::MAX_INBOUND_ATTACHMENT_BYTES;
use crate::{BridgeOptions, ChannelError};

/// Maximum characters per outbound Signal message.
const CHUNK_LIMIT: usize = 2_000;

/// Maximum deliverable size (Signal's attachment limit is about 100 MiB).
const MAX_UPLOAD_BYTES: u64 = 95 * 1024 * 1024;

/// JSON-RPC error code signal-cli uses for rate limits.
const RATE_LIMIT_CODE: i64 = -5;

/// Name used in [`ChannelError::RateLimited`].
const SERVICE: &str = "Signal";

/// Longest stderr line logged (signal-cli log lines, never message content).
const MAX_LOG_LINE: usize = 300;

/// Largest pending Server-Sent Events buffer before the stream is considered broken.
const MAX_SSE_BUFFER: usize = 16 * 1024 * 1024;

/// Timeouts and backoff of the bridge (shortened in tests).
#[derive(Debug, Clone)]
pub(crate) struct Timing {
    /// Restart / reconnect delays; the last value repeats.
    pub(crate) backoff: Vec<Duration>,
    /// Maximum time to wait for one JSON-RPC answer.
    pub(crate) call_timeout: Duration,
    /// A `signal-cli` process or event stream that lived this long resets the backoff.
    pub(crate) stable_after: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            backoff: [1, 2, 5, 10, 30, 60]
                .into_iter()
                .map(Duration::from_secs)
                .collect(),
            call_timeout: Duration::from_secs(120),
            stable_after: Duration::from_secs(60),
        }
    }
}

impl Timing {
    fn delay(&self, attempt: &mut usize) -> Duration {
        let last = self.backoff.len().saturating_sub(1);
        let delay = self
            .backoff
            .get((*attempt).min(last))
            .copied()
            .unwrap_or(Duration::from_secs(5));
        *attempt = (*attempt + 1).min(last);
        delay
    }
}

// ============================================================================
// Entry point
// ============================================================================

/// Runs the bridge until a fatal error.
pub(crate) async fn run(options: BridgeOptions, config: SignalConfig) -> Result<(), ChannelError> {
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);
    run_with(
        options,
        config,
        shutdown_rx,
        std::env::var_os("PATH"),
        Timing::default(),
    )
    .await
}

/// [`run`] with a shutdown signal, an explicit `PATH` for tool detection and timings.
pub(crate) async fn run_with(
    options: BridgeOptions,
    config: SignalConfig,
    shutdown_rx: watch::Receiver<bool>,
    path_env: Option<OsString>,
    timing: Timing,
) -> Result<(), ChannelError> {
    let account = config.account.trim().to_owned();
    if account.is_empty() {
        return Err(ChannelError::Config(
            "[signal] account is empty: set the registered number (e.g. +15550001111)".to_owned(),
        ));
    }
    let http = match config
        .http_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        Some(url) => Some(HttpEndpoints::new(url, &account)?),
        None => None,
    };

    let mut core = CoreConfig::new(ChannelKind::Signal, &options, config.default_bot.clone());
    core.allowed_chats = config
        .allowed_chat_ids
        .iter()
        .map(|c| normalize_chat_id(c))
        .filter(|c| !c.is_empty())
        .collect();
    core.allowed_user_ids = config
        .allowed_user_ids
        .iter()
        .map(|c| normalize_chat_id(c))
        .filter(|c| !c.is_empty())
        .collect();
    core.push_postfach = config.push_postfach;
    if core.allowed_user_ids.is_empty() && core.allowed_chats.iter().any(|c| is_group_chat(c)) {
        info!(
            "signal allowed_user_ids is empty: every member of an allowlisted group can prompt bots"
        );
    }
    let number_ids: HashSet<String> = core
        .allowed_chats
        .iter()
        .chain(core.allowed_user_ids.iter())
        .filter(|c| !is_group_chat(c) && looks_like_number(c))
        .cloned()
        .collect();
    if !number_ids.is_empty() {
        warn!(
            count = number_ids.len(),
            "signal allowlist names phone numbers: whoever holds such a number passes, even after \
             it is reassigned. Pair the contact instead (`hespa pairing approve signal <code>`) to \
             pin their Signal account (ACI)"
        );
    }
    let ctx = ParseCtx {
        account: normalize_number(&account),
        uuid_chats: core
            .allowed_chats
            .iter()
            .chain(core.allowed_user_ids.iter())
            .filter(|c| !is_group_chat(c) && !looks_like_number(c))
            .cloned()
            .collect(),
        number_ids,
    };

    let (handle, events) = chat_core::channel();
    let (inbound_tx, inbound_rx) = mpsc::unbounded_channel::<Value>();
    let mut tasks = vec![tokio::spawn(forward_inbound(
        inbound_rx,
        handle.clone(),
        ctx,
    ))];
    let _ = handle.account(account.clone()).await;

    let rpc = match http {
        Some(endpoints) => {
            let rpc = HttpRpc::new(endpoints.rpc.clone(), timing.call_timeout)?;
            tasks.push(tokio::spawn(supervise_http(
                rpc.clone(),
                endpoints,
                account.clone(),
                inbound_tx,
                handle,
                timing,
                shutdown_rx.clone(),
            )));
            Rpc::Http(rpc)
        }
        None => {
            let (rpc, out_rx) = StdioRpc::new(timing.call_timeout);
            match resolve_cli(config.cli_path.as_deref(), path_env.as_deref()) {
                Ok(program) => {
                    let sup = StdioSupervisor {
                        program,
                        account: account.clone(),
                        rpc: Arc::clone(&rpc),
                        inbound: inbound_tx,
                        handle,
                        timing,
                    };
                    tasks.push(tokio::spawn(sup.run(out_rx, shutdown_rx.clone())));
                }
                Err(err) => {
                    tasks.push(tokio::spawn(async move {
                        fail_config(&handle, err).await;
                    }));
                }
            }
            Rpc::Stdio(rpc)
        }
    };

    let transport = Arc::new(SignalTransport {
        rpc,
        account,
        outbound_dir: media_dir(&options.data_dir).join("signal-outbound"),
    });
    let result = chat_core::run_until(core, transport, events, shutdown_rx).await;
    for task in tasks {
        task.abort();
    }
    result
}

/// Stops the bridge with a configuration error. The core reports `failed` to the daemon
/// before it stops, also when the daemon connection was not up yet.
async fn fail_config(handle: &CoreHandle, err: ChannelError) {
    warn!(error = %err, "signal bridge cannot start");
    let _ = handle.fatal(err).await;
}

async fn sleep_or_shutdown(delay: Duration, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    if *shutdown_rx.borrow() {
        return true;
    }
    tokio::select! {
        () = tokio::time::sleep(delay) => *shutdown_rx.borrow(),
        res = shutdown_rx.changed() => res.is_err() || *shutdown_rx.borrow(),
    }
}

async fn wait_shutdown(shutdown_rx: &mut watch::Receiver<bool>) {
    loop {
        if *shutdown_rx.borrow() {
            return;
        }
        if shutdown_rx.changed().await.is_err() {
            // The sender is gone: no shutdown will ever be signalled.
            std::future::pending::<()>().await;
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

// ============================================================================
// Ids, numbers and allowlists
// ============================================================================

fn is_group_chat(chat: &str) -> bool {
    chat.trim().starts_with("group.")
}

/// Whether `s` is written like a phone number (digits with optional `+`, spaces, dashes,
/// dots and parentheses).
fn looks_like_number(s: &str) -> bool {
    let s = s.trim();
    !is_uuid_like(s)
        && s.chars().any(|c| c.is_ascii_digit())
        && s.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '.' | '(' | ')'))
        && !s.chars().skip(1).any(|c| c == '+')
}

/// `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` (hex): an ACI / PNI UUID, never a number.
fn is_uuid_like(s: &str) -> bool {
    let s = s.strip_prefix("PNI:").unwrap_or(s);
    s.len() == 36
        && s.char_indices().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

/// Strips separators from a phone number (`+49 151 123-45` → `+4915112345`); other strings
/// are only trimmed.
fn normalize_number(s: &str) -> String {
    let s = s.trim();
    if !looks_like_number(s) {
        return s.to_owned();
    }
    s.chars()
        .filter(|c| c.is_ascii_digit() || *c == '+')
        .collect()
}

/// Canonical chat / user id: `group.` ids and UUIDs exact (trimmed), numbers normalized.
fn normalize_chat_id(s: &str) -> String {
    let s = s.trim();
    if is_group_chat(s) {
        s.to_owned()
    } else {
        normalize_number(s)
    }
}

/// Splits a message reference `<author>:<timestamp>`.
fn parse_message_ref(r: &str) -> Option<(&str, i64)> {
    let (author, ts) = r.trim().rsplit_once(':')?;
    let ts = ts.parse::<i64>().ok()?;
    (!author.is_empty() && ts > 0).then_some((author, ts))
}

/// `recipient` / `groupId` parameters addressing `chat`.
fn target_params(chat: &str) -> Result<Map<String, Value>, ChannelError> {
    let chat = chat.trim();
    let mut params = Map::new();
    if let Some(group) = chat.strip_prefix("group.") {
        if group.is_empty() {
            return Err(ChannelError::Signal("empty group id".to_owned()));
        }
        params.insert("groupId".to_owned(), json!(group));
    } else {
        let recipient = normalize_number(chat);
        if recipient.is_empty() {
            return Err(ChannelError::Signal("empty recipient".to_owned()));
        }
        params.insert("recipient".to_owned(), json!([recipient]));
    }
    Ok(params)
}

/// Resolves the `signal-cli` executable: `cli_path` (absolute / relative path, or a name
/// looked up on `PATH`) or `signal-cli` on `PATH`.
fn resolve_cli(
    cli_path: Option<&str>,
    path_env: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, ChannelError> {
    let configured = cli_path.map(str::trim).filter(|p| !p.is_empty());
    let name = configured.unwrap_or("signal-cli");
    if name.contains(std::path::MAIN_SEPARATOR) || name.contains('/') {
        let path = PathBuf::from(name);
        if is_executable(&path) {
            return Ok(path);
        }
        return Err(ChannelError::Config(format!(
            "[signal] cli_path `{name}` is not an executable file"
        )));
    }
    if let Some(path_env) = path_env {
        for dir in std::env::split_paths(path_env) {
            let candidate = dir.join(name);
            if is_executable(&candidate) {
                return Ok(candidate);
            }
        }
    }
    Err(ChannelError::Config(format!(
        "`{name}` was not found on PATH: install signal-cli, set [signal] cli_path, or set [signal] http_url to use a running `signal-cli daemon --http`"
    )))
}

fn is_executable(path: &Path) -> bool {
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

/// A file name safe for local paths and `data:` URIs.
fn sanitize_filename(name: Option<&str>) -> String {
    let base = name
        .map(|n| n.rsplit(['/', '\\']).next().unwrap_or(n))
        .unwrap_or_default();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(120)
        .collect();
    let cleaned = cleaned.trim_start_matches('.').to_owned();
    if cleaned.is_empty() {
        "attachment".to_owned()
    } else {
        cleaned
    }
}

fn sanitize_mime(mime: &str) -> String {
    let mime = mime.trim();
    let valid = mime.contains('/')
        && mime
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '+' | '-'));
    if valid {
        mime.to_owned()
    } else {
        "application/octet-stream".to_owned()
    }
}

// ============================================================================
// Base64 (attachment transfer)
// ============================================================================

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk.first().copied().unwrap_or(0),
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                let idx = ((n >> (18 - 6 * i)) & 0x3f) as usize;
                out.push(char::from(B64_ALPHABET[idx]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Decodes standard or URL-safe base64 (padding optional, whitespace ignored).
fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3 + 3);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    let mut padding = false;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                padding = true;
                continue;
            }
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        if padding {
            return None;
        }
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

// ============================================================================
// JSON-RPC framing
// ============================================================================

/// A JSON-RPC error object returned by signal-cli.
#[derive(Debug, Clone, PartialEq)]
struct RpcError {
    code: i64,
    message: String,
    data: Option<Value>,
}

/// One line / event received from signal-cli.
#[derive(Debug, Clone, PartialEq)]
enum Incoming {
    Response {
        id: u64,
        result: Result<Value, RpcError>,
    },
    Notification {
        method: String,
        params: Value,
    },
    Other,
}

fn request_value(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn parse_rpc_error(v: &Value) -> RpcError {
    RpcError {
        code: v.get("code").and_then(Value::as_i64).unwrap_or(0),
        message: v
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown signal-cli error")
            .to_owned(),
        data: v.get("data").filter(|d| !d.is_null()).cloned(),
    }
}

fn classify(v: Value) -> Incoming {
    let Value::Object(mut obj) = v else {
        return Incoming::Other;
    };
    if let Some(method) = obj.get("method").and_then(Value::as_str) {
        let method = method.to_owned();
        let params = obj.remove("params").unwrap_or(Value::Null);
        return Incoming::Notification { method, params };
    }
    let id = match obj.get("id") {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.parse().ok(),
        _ => None,
    };
    let Some(id) = id else {
        return Incoming::Other;
    };
    if let Some(err) = obj.get("error").filter(|e| !e.is_null()) {
        return Incoming::Response {
            id,
            result: Err(parse_rpc_error(err)),
        };
    }
    Incoming::Response {
        id,
        result: Ok(obj.remove("result").unwrap_or(Value::Null)),
    }
}

fn classify_line(line: &str) -> Incoming {
    match serde_json::from_str::<Value>(line.trim()) {
        Ok(v) => classify(v),
        Err(_) => Incoming::Other,
    }
}

/// The `receive` payload (`{envelope, account}`) of a stdio notification or SSE event.
fn receive_params(v: Value) -> Option<Value> {
    if v.get("method").is_some() {
        return match classify(v) {
            Incoming::Notification { method, params } if method == "receive" => Some(params),
            _ => None,
        };
    }
    v.get("envelope").is_some().then_some(v)
}

fn is_rate_limit_type(t: &str) -> bool {
    matches!(t, "RATE_LIMIT_FAILURE" | "PROOF_REQUIRED_FAILURE")
}

fn mentions_rate_limit(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("rate limit")
        || lower.contains("ratelimit")
        || lower.contains("rate-limit")
        || lower.contains("too many requests")
}

/// Retry hint (seconds) in signal-cli error data or message text.
fn retry_after_hint(message: &str, data: Option<&Value>) -> Option<f64> {
    fn find(v: &Value, depth: usize) -> Option<f64> {
        if depth > 6 {
            return None;
        }
        match v {
            Value::Object(obj) => {
                for key in ["retryAfterSeconds", "retryAfter", "retry_after"] {
                    if let Some(val) = obj.get(key) {
                        let secs = val
                            .as_f64()
                            .or_else(|| val.as_str().and_then(|s| s.trim().parse().ok()));
                        if let Some(secs) = secs.filter(|s| s.is_finite() && *s > 0.0) {
                            return Some(secs);
                        }
                    }
                }
                obj.values().find_map(|v| find(v, depth + 1))
            }
            Value::Array(items) => items.iter().find_map(|v| find(v, depth + 1)),
            _ => None,
        }
    }
    if let Some(secs) = data.and_then(|d| find(d, 0)) {
        return Some(secs);
    }
    let lower = message.to_ascii_lowercase();
    let start = ["retry after", "retry-after", "retry in", "try again in"]
        .iter()
        .find_map(|k| lower.find(k).map(|i| i + k.len()))?;
    let rest: String = lower[start..]
        .chars()
        .take(24)
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    rest.parse::<f64>()
        .ok()
        .filter(|s| s.is_finite() && *s > 0.0)
}

fn result_types(results: &[Value]) -> Vec<String> {
    results
        .iter()
        .filter_map(|r| r.get("type").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

fn rpc_error_to_channel(err: &RpcError) -> ChannelError {
    let results: Vec<Value> = err
        .data
        .as_ref()
        .and_then(|d| d.get("response").unwrap_or(d).get("results"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rate_limited = err.code == RATE_LIMIT_CODE
        || mentions_rate_limit(&err.message)
        || result_types(&results).iter().any(|t| is_rate_limit_type(t));
    if rate_limited {
        return ChannelError::RateLimited {
            service: SERVICE,
            description: err.message.clone(),
            retry_after_secs: retry_after_hint(&err.message, err.data.as_ref()),
        };
    }
    ChannelError::Signal(format!("{} (code {})", err.message, err.code))
}

/// Checks a `send` result; returns its timestamp. Fails when no recipient succeeded.
fn send_outcome(result: &Value) -> Result<Option<i64>, ChannelError> {
    let timestamp = result.get("timestamp").and_then(Value::as_i64);
    let results = result
        .get("results")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let success = |r: &Value| {
        r.get("type").and_then(Value::as_str) == Some("SUCCESS")
            || r.get("success").and_then(Value::as_bool) == Some(true)
    };
    if results.is_empty() || results.iter().any(success) {
        return Ok(timestamp);
    }
    let types = result_types(results);
    if types.iter().any(|t| is_rate_limit_type(t)) {
        return Err(ChannelError::RateLimited {
            service: SERVICE,
            description: format!("send failed: {}", types.join(", ")),
            retry_after_secs: retry_after_hint("", Some(result)),
        });
    }
    let detail = if types.is_empty() {
        "no recipient accepted the message".to_owned()
    } else {
        types.join(", ")
    };
    Err(ChannelError::Signal(format!("send failed: {detail}")))
}

// ============================================================================
// Envelope parsing
// ============================================================================

/// What inbound parsing needs to know about the bridge.
#[derive(Debug, Clone, Default)]
struct ParseCtx {
    /// The bridge's own account (normalized number).
    account: String,
    /// UUIDs named in the allowlists: a sender with such a UUID is identified by it.
    uuid_chats: HashSet<String>,
    /// Phone numbers the operator put in the allowlists by hand: a sender with such a
    /// number (and no allowlisted UUID) keeps being identified by the number.
    number_ids: HashSet<String>,
}

fn non_empty_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Replaces mention placeholders (U+FFFC) by `@name`; mentions of the own account vanish.
/// `start` / `length` count UTF-16 code units.
fn apply_mentions(text: &str, mentions: &[Value], account: &str) -> String {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let mut spans: Vec<(usize, usize, String)> = mentions
        .iter()
        .filter_map(|m| {
            let start = usize::try_from(m.get("start")?.as_u64()?).ok()?;
            let length = usize::try_from(m.get("length")?.as_u64()?).ok()?;
            let number = non_empty_str(m, "number").map(normalize_number);
            let replacement = if number.as_deref() == Some(account) {
                String::new()
            } else {
                let name = non_empty_str(m, "name")
                    .or_else(|| non_empty_str(m, "number"))
                    .or_else(|| non_empty_str(m, "uuid"))?;
                format!("@{name}")
            };
            Some((start, length, replacement))
        })
        .collect();
    spans.sort_by_key(|s| std::cmp::Reverse(s.0));
    let mut last_start = usize::MAX;
    for (start, length, replacement) in spans {
        let end = start.saturating_add(length);
        if end > units.len() || end > last_start {
            continue;
        }
        units.splice(start..end, replacement.encode_utf16());
        last_start = start;
    }
    String::from_utf16_lossy(&units)
}

fn media_kind(content_type: &str, voice_note: bool) -> MediaKind {
    let ct = content_type.trim().to_ascii_lowercase();
    if voice_note || ct.starts_with("audio/") {
        MediaKind::Audio
    } else if ct.starts_with("image/") {
        MediaKind::Image
    } else {
        MediaKind::File
    }
}

/// Converts a `receive` payload into an inbound message; `None` for everything that is not
/// a user message to the bridge (sync messages, receipts, typing, reactions, own messages,
/// group updates, empty messages).
fn parse_receive(params: &Value, ctx: &ParseCtx) -> Option<InboundMessage> {
    if let Some(account) = non_empty_str(params, "account")
        && !ctx.account.is_empty()
        && normalize_number(account) != ctx.account
    {
        return None;
    }
    let env = params.get("envelope")?;
    let data = env.get("dataMessage").filter(|d| d.is_object())?;

    let number = non_empty_str(env, "sourceNumber")
        .or_else(|| non_empty_str(env, "source").filter(|s| looks_like_number(s)))
        .map(normalize_number);
    let uuid = non_empty_str(env, "sourceUuid")
        .or_else(|| non_empty_str(env, "source").filter(|s| !looks_like_number(s)))
        .map(str::to_owned);
    if number.as_deref() == Some(ctx.account.as_str()) {
        return None;
    }
    // The account (ACI) is the identity, so a pairing pins the account rather than a
    // phone number that can be reassigned. Numbers the operator allowlisted by hand still
    // identify their sender.
    let sender = match (&number, &uuid) {
        (Some(n), Some(u)) if ctx.number_ids.contains(n) && !ctx.uuid_chats.contains(u) => {
            n.clone()
        }
        (_, Some(u)) => u.clone(),
        (Some(n), None) => n.clone(),
        (None, None) => return None,
    };

    let group = data.get("groupInfo").filter(|g| g.is_object());
    if let Some(g) = group
        && let Some(kind) = non_empty_str(g, "type")
        && kind != "DELIVER"
    {
        return None;
    }
    let group_id = match group {
        Some(g) => Some(non_empty_str(g, "groupId")?.to_owned()),
        None => None,
    };
    let is_dm = group_id.is_none();
    let chat = match &group_id {
        Some(id) => format!("group.{id}"),
        None => sender.clone(),
    };

    let raw = data.get("message").and_then(Value::as_str).unwrap_or("");
    let mentions = data
        .get("mentions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let text = if mentions.is_empty() {
        raw.to_owned()
    } else {
        apply_mentions(raw, mentions, &ctx.account)
    };
    let mentions_account = mentions.iter().any(|m| {
        non_empty_str(m, "number").map(normalize_number).as_deref() == Some(ctx.account.as_str())
    });

    let media: Vec<InboundMedia> = data
        .get("attachments")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|a| {
            let id = non_empty_str(a, "id")?;
            let content_type = non_empty_str(a, "contentType").unwrap_or("");
            let voice_note = a.get("voiceNote").and_then(Value::as_bool) == Some(true);
            let mut source = Map::new();
            source.insert("id".to_owned(), json!(id));
            match &group_id {
                Some(gid) => source.insert("groupId".to_owned(), json!(gid)),
                None => source.insert(
                    "recipient".to_owned(),
                    json!(number.clone().unwrap_or_else(|| sender.clone())),
                ),
            };
            let kind = media_kind(content_type, voice_note);
            let filename = non_empty_str(a, "filename").map(str::to_owned).or_else(|| {
                (kind == MediaKind::Audio).then(|| format!("voice-{}", sanitize_filename(Some(id))))
            });
            Some(InboundMedia {
                kind,
                source: Value::Object(source).to_string(),
                filename,
                mime_type: (!content_type.is_empty()).then(|| content_type.to_owned()),
                size: a.get("size").and_then(Value::as_u64),
            })
        })
        .collect();

    if text.trim().is_empty() && media.is_empty() {
        return None;
    }

    let timestamp = env
        .get("timestamp")
        .and_then(Value::as_i64)
        .or_else(|| data.get("timestamp").and_then(Value::as_i64));
    let author_ref = number.clone().or_else(|| uuid.clone()).unwrap_or_default();
    let message_ref = timestamp.map(|ts| format!("{author_ref}:{ts}"));
    let reply_to_ref = data.get("quote").filter(|q| q.is_object()).and_then(|q| {
        let id = q.get("id").and_then(Value::as_i64)?;
        let author = non_empty_str(q, "authorNumber")
            .map(normalize_number)
            .or_else(|| non_empty_str(q, "authorUuid").map(str::to_owned))
            .or_else(|| non_empty_str(q, "author").map(normalize_number))?;
        Some(format!("{author}:{id}"))
    });

    Some(InboundMessage {
        chat,
        sender: Some(sender),
        // Shown in pairing requests: the profile name, else the number (never the bare ACI).
        sender_name: non_empty_str(env, "sourceName")
            .map(str::to_owned)
            .or_else(|| number.clone()),
        is_dm,
        text,
        media,
        // A mention of the bridge's account or a quote of one of its messages.
        addressed: mentions_account
            || reply_to_ref
                .as_deref()
                .is_some_and(|r| r.starts_with(&format!("{}:", ctx.account))),
        message_ref,
        reply_to_ref,
        ..InboundMessage::default()
    })
}

async fn forward_inbound(
    mut rx: mpsc::UnboundedReceiver<Value>,
    handle: CoreHandle,
    ctx: ParseCtx,
) {
    while let Some(params) = rx.recv().await {
        let Some(msg) = parse_receive(&params, &ctx) else {
            continue;
        };
        if !handle.message(msg).await {
            break;
        }
    }
}

// ============================================================================
// JSON-RPC clients
// ============================================================================

type Pending = Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>;

/// JSON-RPC over the stdin / stdout of a supervised `signal-cli jsonRpc` process.
#[derive(Debug)]
struct StdioRpc {
    next_id: AtomicU64,
    pending: Pending,
    out_tx: mpsc::Sender<String>,
    up: AtomicBool,
    call_timeout: Duration,
}

impl StdioRpc {
    fn new(call_timeout: Duration) -> (Arc<Self>, mpsc::Receiver<String>) {
        let (out_tx, out_rx) = mpsc::channel(64);
        (
            Arc::new(Self {
                next_id: AtomicU64::new(1),
                pending: Mutex::new(HashMap::new()),
                out_tx,
                up: AtomicBool::new(false),
                call_timeout,
            }),
            out_rx,
        )
    }

    async fn call_raw(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Result<Value, RpcError>, ChannelError> {
        if !self.up.load(Ordering::SeqCst) {
            return Err(ChannelError::Signal(
                "signal-cli is not running (restarting)".to_owned(),
            ));
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let line = request_value(id, method, params).to_string();
        let (tx, rx) = oneshot::channel();
        lock(&self.pending).insert(id, tx);
        if self.out_tx.send(line).await.is_err() {
            lock(&self.pending).remove(&id);
            return Err(ChannelError::Signal("signal-cli bridge stopped".to_owned()));
        }
        match tokio::time::timeout(self.call_timeout, rx).await {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(_)) => Err(ChannelError::Signal(format!(
                "signal-cli exited before answering `{method}`"
            ))),
            Err(_) => {
                lock(&self.pending).remove(&id);
                Err(ChannelError::Signal(format!(
                    "signal-cli did not answer `{method}` within {}s",
                    self.call_timeout.as_secs()
                )))
            }
        }
    }

    fn resolve(&self, id: u64, result: Result<Value, RpcError>) {
        if let Some(tx) = lock(&self.pending).remove(&id) {
            let _ = tx.send(result);
        } else {
            debug!(id, "signal-cli answered an unknown or expired request");
        }
    }

    /// Fails every waiting call (the process is gone).
    fn fail_all(&self) {
        lock(&self.pending).clear();
    }
}

/// How a stdio session ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SessionEnd {
    Eof,
    ReadError(String),
    WriteError(String),
    Closed,
}

/// Pumps one connected stdio session: requests from `out_rx` to `writer`, responses and
/// notifications from `reader`. Returns when either side closes.
async fn run_session<R, W>(
    reader: R,
    mut writer: W,
    out_rx: &mut mpsc::Receiver<String>,
    rpc: &StdioRpc,
    inbound: &mpsc::UnboundedSender<Value>,
) -> SessionEnd
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut lines = BufReader::new(reader).lines();
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(line)) => {
                    if line.trim().is_empty() {
                        continue;
                    }
                    match classify_line(&line) {
                        Incoming::Response { id, result } => rpc.resolve(id, result),
                        Incoming::Notification { method, params } if method == "receive" => {
                            let _ = inbound.send(params);
                        }
                        Incoming::Notification { method, .. } => {
                            debug!(%method, "ignoring signal-cli notification");
                        }
                        Incoming::Other => debug!("ignoring a non JSON-RPC line from signal-cli"),
                    }
                }
                Ok(None) => return SessionEnd::Eof,
                Err(err) => return SessionEnd::ReadError(err.to_string()),
            },
            out = out_rx.recv() => {
                let Some(mut line) = out else {
                    return SessionEnd::Closed;
                };
                line.push('\n');
                let written = async {
                    writer.write_all(line.as_bytes()).await?;
                    writer.flush().await
                }
                .await;
                if let Err(err) = written {
                    return SessionEnd::WriteError(err.to_string());
                }
            }
        }
    }
}

/// Spawns, watches and restarts `signal-cli jsonRpc`.
#[derive(Debug)]
struct StdioSupervisor {
    program: PathBuf,
    account: String,
    rpc: Arc<StdioRpc>,
    inbound: mpsc::UnboundedSender<Value>,
    handle: CoreHandle,
    timing: Timing,
}

/// A `signal-cli` stderr line that makes restarting pointless.
fn fatal_stderr_hint(line: &str, account: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let unregistered = lower.contains("not registered")
        || (lower.contains("account") && lower.contains("does not exist"))
        || lower.contains("no local data");
    unregistered.then(|| {
        format!(
            "signal-cli account {account} is not registered or linked: run `signal-cli -a {account} register` (then `verify`) or `signal-cli link`"
        )
    })
}

fn log_stderr_line(line: &str) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    let shown: String = line.chars().take(MAX_LOG_LINE).collect();
    if line.contains("ERROR") || line.starts_with("Error") {
        warn!(target: "hespa_channels::signal::cli", "{shown}");
    } else {
        debug!(target: "hespa_channels::signal::cli", "{shown}");
    }
}

async fn watch_stderr<R: AsyncRead + Unpin>(stderr: R, account: String) -> Option<String> {
    let mut lines = BufReader::new(stderr).lines();
    let mut hint = None;
    while let Ok(Some(line)) = lines.next_line().await {
        log_stderr_line(&line);
        if hint.is_none() {
            hint = fatal_stderr_hint(&line, &account);
        }
    }
    hint
}

fn cli_command(program: &Path, account: &str) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(["-a", account, "-o", "json", "jsonRpc"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("HESPA_") {
            cmd.env_remove(key);
        }
    }
    cmd
}

/// Reports `Connected` once signal-cli answers (an RPC error still proves it is up).
async fn probe_ready(rpc: Arc<StdioRpc>, handle: CoreHandle, ready: Arc<AtomicBool>) {
    match rpc.call_raw("version", json!({})).await {
        Ok(result) => {
            ready.store(true, Ordering::SeqCst);
            if let Ok(v) = &result
                && let Some(version) = v.get("version").and_then(Value::as_str)
            {
                info!(version, "signal-cli is ready");
            }
            let _ = handle.status(ChannelState::Connected, None).await;
        }
        Err(err) => debug!(error = %err, "signal-cli readiness probe failed"),
    }
}

impl StdioSupervisor {
    async fn run(self, mut out_rx: mpsc::Receiver<String>, mut shutdown_rx: watch::Receiver<bool>) {
        let mut attempt = 0usize;
        loop {
            if self.handle.is_closed() || *shutdown_rx.borrow() {
                return;
            }
            let started = Instant::now();
            let mut child = match cli_command(&self.program, &self.account).spawn() {
                Ok(child) => child,
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                    ) =>
                {
                    let err = ChannelError::Config(format!(
                        "cannot start signal-cli at {}: {err}",
                        self.program.display()
                    ));
                    fail_config(&self.handle, err).await;
                    return;
                }
                Err(err) => {
                    let delay = self.timing.delay(&mut attempt);
                    warn!(error = %err, "failed to start signal-cli; retrying");
                    let _ = self
                        .handle
                        .status(
                            ChannelState::Degraded,
                            Some(format!("failed to start signal-cli: {err}")),
                        )
                        .await;
                    if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                        return;
                    }
                    continue;
                }
            };
            let stderr_task = child
                .stderr
                .take()
                .map(|s| tokio::spawn(watch_stderr(s, self.account.clone())));
            let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
                let _ = child.kill().await;
                return;
            };
            debug!(pid = child.id(), "signal-cli started");
            self.rpc.up.store(true, Ordering::SeqCst);
            let ready = Arc::new(AtomicBool::new(false));
            let probe = tokio::spawn(probe_ready(
                Arc::clone(&self.rpc),
                self.handle.clone(),
                Arc::clone(&ready),
            ));
            let end = tokio::select! {
                end = run_session(stdout, stdin, &mut out_rx, &self.rpc, &self.inbound) => Some(end),
                () = wait_shutdown(&mut shutdown_rx) => None,
            };
            self.rpc.up.store(false, Ordering::SeqCst);
            self.rpc.fail_all();
            probe.abort();
            let Some(end) = end else {
                let _ = child.kill().await;
                return;
            };
            if end == SessionEnd::Closed {
                let _ = child.kill().await;
                return;
            }
            let status = match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
                Ok(Ok(status)) => status.to_string(),
                Ok(Err(err)) => err.to_string(),
                Err(_) => {
                    let _ = child.kill().await;
                    "killed after closing its output".to_owned()
                }
            };
            let hint = match stderr_task {
                Some(task) => tokio::time::timeout(Duration::from_secs(2), task)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten(),
                None => None,
            };
            // Only a process that never became ready failed because of its account (a running
            // one may log "not registered" about a recipient).
            if let Some(reason) = hint.filter(|_| !ready.load(Ordering::SeqCst)) {
                fail_config(&self.handle, ChannelError::Config(reason)).await;
                return;
            }
            if started.elapsed() >= self.timing.stable_after {
                attempt = 0;
            }
            let delay = self.timing.delay(&mut attempt);
            warn!(%status, ?end, delay_ms = delay.as_millis(), "signal-cli exited; restarting");
            let _ = self
                .handle
                .status(
                    ChannelState::Degraded,
                    Some(format!(
                        "signal-cli exited ({status}); restarting in {}s",
                        delay.as_secs_f32().ceil()
                    )),
                )
                .await;
            if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                return;
            }
        }
    }
}

/// URLs of a `signal-cli daemon --http`.
#[derive(Debug, Clone)]
struct HttpEndpoints {
    rpc: reqwest::Url,
    events: reqwest::Url,
    /// Base URL for messages (credentials removed).
    base: String,
}

impl HttpEndpoints {
    fn new(base: &str, account: &str) -> Result<Self, ChannelError> {
        let base = base.trim().trim_end_matches('/');
        let parse = |path: &str| {
            reqwest::Url::parse(&format!("{base}{path}"))
                .map_err(|e| ChannelError::Config(format!("[signal] http_url is invalid: {e}")))
        };
        let rpc = parse("/api/v1/rpc")?;
        if !matches!(rpc.scheme(), "http" | "https") {
            return Err(ChannelError::Config(
                "[signal] http_url must start with http:// or https://".to_owned(),
            ));
        }
        let mut events = parse("/api/v1/events")?;
        events.query_pairs_mut().append_pair("account", account);
        let mut shown = rpc.clone();
        let _ = shown.set_username("");
        let _ = shown.set_password(None);
        shown.set_path("");
        Ok(Self {
            rpc,
            events,
            base: shown.as_str().trim_end_matches('/').to_owned(),
        })
    }
}

/// JSON-RPC over HTTP (`signal-cli daemon --http`).
#[derive(Debug, Clone)]
struct HttpRpc {
    client: reqwest::Client,
    url: reqwest::Url,
    next_id: Arc<AtomicU64>,
    call_timeout: Duration,
}

fn retry_after_header(headers: &reqwest::header::HeaderMap) -> Option<f64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
}

impl HttpRpc {
    fn new(url: reqwest::Url, call_timeout: Duration) -> Result<Self, ChannelError> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .map_err(|e| ChannelError::Http(e.to_string()))?;
        Ok(Self {
            client,
            url,
            next_id: Arc::new(AtomicU64::new(1)),
            call_timeout,
        })
    }

    async fn call_raw(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Result<Value, RpcError>, ChannelError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let resp = self
            .client
            .post(self.url.clone())
            .timeout(self.call_timeout)
            .json(&request_value(id, method, params))
            .send()
            .await
            .map_err(|e| ChannelError::Http(format!("signal-cli daemon: {}", e.without_url())))?;
        let status = resp.status();
        let retry_after = retry_after_header(resp.headers());
        let body = resp.text().await.unwrap_or_default();
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err(ChannelError::RateLimited {
                service: SERVICE,
                description: format!("signal-cli daemon returned {status}"),
                retry_after_secs: retry_after,
            });
        }
        match serde_json::from_str::<Value>(&body).map(classify) {
            Ok(Incoming::Response { result, .. }) => Ok(result),
            _ if status.is_success() && body.trim().is_empty() => Ok(Ok(Value::Null)),
            _ => Err(ChannelError::Http(format!(
                "signal-cli daemon returned {status} without a JSON-RPC response"
            ))),
        }
    }
}

/// Server-Sent Events parser (`event:` / `data:` lines, blank line dispatches).
#[derive(Debug, Default)]
struct SseParser {
    buf: Vec<u8>,
    event: Option<String>,
    data: Vec<String>,
    /// Last `id:` seen (SSE "last event ID": it persists across events until changed).
    last_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SseEvent {
    event: Option<String>,
    data: String,
    /// The stream's last event id when this event was dispatched.
    id: Option<String>,
}

impl SseParser {
    fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>, ChannelError> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8_lossy(&line);
            if line.is_empty() {
                if !self.data.is_empty() {
                    out.push(SseEvent {
                        event: self.event.take(),
                        data: self.data.join("\n"),
                        id: self.last_id.clone(),
                    });
                    self.data.clear();
                }
                self.event = None;
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = match line.split_once(':') {
                Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
                None => (line.as_ref(), ""),
            };
            match field {
                "data" => self.data.push(value.to_owned()),
                "event" => self.event = Some(value.to_owned()),
                // Per the SSE spec an id containing NUL is ignored.
                "id" if !value.contains('\0') => self.last_id = Some(value.to_owned()),
                _ => {}
            }
        }
        let pending: usize = self.buf.len() + self.data.iter().map(String::len).sum::<usize>();
        if pending > MAX_SSE_BUFFER {
            self.buf.clear();
            self.data.clear();
            return Err(ChannelError::Signal(
                "signal-cli event too large".to_owned(),
            ));
        }
        Ok(out)
    }
}

/// Reads one event stream until it ends; forwards `receive` payloads.
/// `last_event_id` is updated as events arrive, so a reconnect can resume with
/// `Last-Event-ID` (signal-cli keeps the last 1000 events and replays the ones after it).
async fn read_events(
    mut resp: reqwest::Response,
    inbound: &mpsc::UnboundedSender<Value>,
    last_event_id: &mut Option<String>,
) -> Result<(), ChannelError> {
    let mut parser = SseParser::default();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| ChannelError::Http(format!("event stream: {}", e.without_url())))?
    {
        for event in parser.push(&chunk)? {
            if event.id.is_some() {
                last_event_id.clone_from(&event.id);
            }
            if event.event.as_deref().is_some_and(|e| e != "receive") {
                continue;
            }
            match serde_json::from_str::<Value>(&event.data) {
                Ok(v) => {
                    if let Some(params) = receive_params(v) {
                        let _ = inbound.send(params);
                    }
                }
                Err(_) => debug!("ignoring a non-JSON signal-cli event"),
            }
        }
    }
    Ok(())
}

/// Whether `listAccounts` proves that `account` is unknown to the daemon. An empty list
/// only counts when `empty_is_proof` (the daemon also refused the account's event stream):
/// a multi-account daemon without accounts answers `[]`.
fn account_missing(list: &Value, account: &str, empty_is_proof: bool) -> bool {
    let Some(items) = list.as_array() else {
        return false;
    };
    let account = normalize_number(account);
    (empty_is_proof || !items.is_empty())
        && !items.iter().any(|item| {
            item.as_str()
                .or_else(|| item.get("number").and_then(Value::as_str))
                .is_some_and(|n| normalize_number(n) == account)
        })
}

async fn supervise_http(
    rpc: HttpRpc,
    endpoints: HttpEndpoints,
    account: String,
    inbound: mpsc::UnboundedSender<Value>,
    handle: CoreHandle,
    timing: Timing,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut attempt = 0usize;
    loop {
        match rpc.call_raw("version", json!({})).await {
            Ok(_) => break,
            Err(err) => {
                let delay = timing.delay(&mut attempt);
                warn!(error = %err, "signal-cli daemon unreachable; retrying");
                let _ = handle
                    .status(
                        ChannelState::Degraded,
                        Some(format!(
                            "signal-cli daemon at {} unreachable: {err}",
                            endpoints.base
                        )),
                    )
                    .await;
                if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                    return;
                }
            }
        }
    }
    if let Ok(Ok(list)) = rpc.call_raw("listAccounts", json!({})).await
        && account_missing(&list, &account, false)
    {
        let err = ChannelError::Config(format!(
            "account {account} is not registered with the signal-cli daemon at {}",
            endpoints.base
        ));
        fail_config(&handle, err).await;
        return;
    }

    attempt = 0;
    // Resume point: after a reconnect signal-cli replays the events that arrived meanwhile.
    let mut last_event_id: Option<String> = None;
    loop {
        let started = Instant::now();
        let mut request = rpc
            .client
            .get(endpoints.events.clone())
            .header(reqwest::header::ACCEPT, "text/event-stream");
        if let Some(id) = last_event_id.as_deref() {
            request = request.header("Last-Event-ID", id);
        }
        let opened = request.send().await;
        let detail = match opened {
            Ok(resp) if resp.status().is_success() => {
                info!("signal-cli event stream connected");
                let _ = handle.status(ChannelState::Connected, None).await;
                let result = tokio::select! {
                    r = read_events(resp, &inbound, &mut last_event_id) => r,
                    () = wait_shutdown(&mut shutdown_rx) => return,
                };
                match result {
                    Ok(()) => "event stream ended".to_owned(),
                    Err(err) => err.to_string(),
                }
            }
            Ok(resp) => {
                // signal-cli answers 400 for an account it does not know.
                if resp.status() == reqwest::StatusCode::BAD_REQUEST
                    && let Ok(Ok(list)) = rpc.call_raw("listAccounts", json!({})).await
                    && account_missing(&list, &account, true)
                {
                    let err = ChannelError::Config(format!(
                        "account {account} is not registered with the signal-cli daemon at {}",
                        endpoints.base
                    ));
                    fail_config(&handle, err).await;
                    return;
                }
                format!("event stream returned {}", resp.status())
            }
            Err(err) => format!("event stream failed: {}", err.without_url()),
        };
        if handle.is_closed() {
            return;
        }
        if started.elapsed() >= timing.stable_after {
            attempt = 0;
        }
        let delay = timing.delay(&mut attempt);
        warn!(%detail, delay_ms = delay.as_millis(), "signal-cli events disconnected; reconnecting");
        let _ = handle
            .status(
                ChannelState::Degraded,
                Some(format!("{detail}; reconnecting")),
            )
            .await;
        if sleep_or_shutdown(delay, &mut shutdown_rx).await {
            return;
        }
    }
}

#[derive(Debug)]
enum Rpc {
    Stdio(Arc<StdioRpc>),
    Http(HttpRpc),
}

impl Rpc {
    async fn call(&self, method: &str, params: Value) -> Result<Value, ChannelError> {
        let result = match self {
            Self::Stdio(rpc) => rpc.call_raw(method, params).await?,
            Self::Http(rpc) => rpc.call_raw(method, params).await?,
        };
        result.map_err(|e| rpc_error_to_channel(&e))
    }
}

// ============================================================================
// Transport
// ============================================================================

/// The Signal side of the bridge.
#[derive(Debug)]
pub(crate) struct SignalTransport {
    rpc: Rpc,
    account: String,
    /// Temporary deliverable files in stdio mode.
    outbound_dir: PathBuf,
}

impl SignalTransport {
    /// Adds the `account` parameter for (multi-account) HTTP daemons.
    fn with_account(&self, mut params: Map<String, Value>) -> Value {
        if matches!(self.rpc, Rpc::Http(_)) {
            params.insert("account".to_owned(), json!(self.account));
        }
        Value::Object(params)
    }

    fn quote(params: &mut Map<String, Value>, reply_to: Option<&str>) {
        if let Some((author, ts)) = reply_to.and_then(parse_message_ref) {
            params.insert("quoteTimestamp".to_owned(), json!(ts));
            params.insert("quoteAuthor".to_owned(), json!(author));
        }
    }

    async fn send_params(
        &self,
        params: Map<String, Value>,
    ) -> Result<Option<String>, ChannelError> {
        let result = self.rpc.call("send", self.with_account(params)).await?;
        let timestamp = send_outcome(&result)?;
        Ok(timestamp.map(|ts| format!("{}:{ts}", normalize_number(&self.account))))
    }
}

impl ChatTransport for SignalTransport {
    fn kind(&self) -> ChannelKind {
        ChannelKind::Signal
    }

    fn caps(&self) -> TransportCaps {
        TransportCaps {
            style: TextStyle::Plain,
            chunk_limit: CHUNK_LIMIT,
            max_upload_bytes: MAX_UPLOAD_BYTES,
            pairing: true,
            remote_control: true,
            reply_per_turn: false,
            quote_replies: true,
        }
    }

    fn is_direct_chat(&self, chat: &str) -> bool {
        let chat = chat.trim();
        !chat.is_empty() && !is_group_chat(chat)
    }

    fn chat_allowed(&self, chat: &str, allowlist: &[String]) -> bool {
        let chat = normalize_chat_id(chat);
        !chat.is_empty() && allowlist.iter().any(|c| normalize_chat_id(c) == chat)
    }

    async fn send(&self, message: OutboundMessage) -> Result<Option<String>, ChannelError> {
        let mut params = target_params(&message.chat)?;
        params.insert("message".to_owned(), json!(message.text));
        Self::quote(&mut params, message.reply_to.as_deref());
        self.send_params(params).await
    }

    async fn send_file(
        &self,
        chat: String,
        reply_to: Option<String>,
        file: OutboundFile,
    ) -> Result<Option<String>, ChannelError> {
        let mut params = target_params(&chat)?;
        let name = sanitize_filename(Some(&file.filename));
        let mut cleanup = None;
        let attachment = match self.rpc {
            Rpc::Http(_) => format!(
                "data:{};filename={name};base64,{}",
                sanitize_mime(&file.mime_type),
                base64_encode(&file.bytes)
            ),
            Rpc::Stdio(_) => {
                let dir = self.outbound_dir.join(Uuid::new_v4().simple().to_string());
                let path = dir.join(&name);
                write_private_file(&path, &file.bytes)?;
                cleanup = Some(dir);
                path.to_string_lossy().into_owned()
            }
        };
        params.insert(
            "message".to_owned(),
            json!(file.caption.unwrap_or_default()),
        );
        params.insert("attachments".to_owned(), json!([attachment]));
        Self::quote(&mut params, reply_to.as_deref());
        let result = self.send_params(params).await;
        if let Some(dir) = cleanup {
            let _ = tokio::fs::remove_dir_all(&dir).await;
        }
        result
    }

    async fn typing(&self, chat: String) {
        let Ok(params) = target_params(&chat) else {
            return;
        };
        if let Err(err) = self.rpc.call("sendTyping", self.with_account(params)).await {
            debug!(error = %err, "signal typing indicator failed");
        }
    }

    async fn download(
        &self,
        media: InboundMedia,
        dest_dir: PathBuf,
    ) -> Result<(PathBuf, u64), ChannelError> {
        let Ok(Value::Object(params)) = serde_json::from_str::<Value>(&media.source) else {
            return Err(ChannelError::Signal(
                "invalid attachment reference".to_owned(),
            ));
        };
        let result = self
            .rpc
            .call("getAttachment", self.with_account(params))
            .await?;
        let data = result
            .as_str()
            .or_else(|| result.get("data").and_then(Value::as_str))
            .ok_or_else(|| ChannelError::Signal("getAttachment returned no data".to_owned()))?;
        if data.len() as u64 / 4 * 3 > MAX_INBOUND_ATTACHMENT_BYTES + 3 {
            return Err(ChannelError::Signal("attachment is too large".to_owned()));
        }
        let bytes = base64_decode(data)
            .ok_or_else(|| ChannelError::Signal("attachment data is not base64".to_owned()))?;
        let size = bytes.len() as u64;
        if size > MAX_INBOUND_ATTACHMENT_BYTES {
            return Err(ChannelError::Signal("attachment is too large".to_owned()));
        }
        let dir = dest_dir.join(format!("signal-{}", Uuid::new_v4().simple()));
        tokio::fs::create_dir_all(&dir).await?;
        let path = dir.join(sanitize_filename(media.filename.as_deref()));
        tokio::fs::write(&path, &bytes).await?;
        Ok((path, size))
    }
}

#[cfg(test)]
#[path = "signal_tests.rs"]
mod tests;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "signal_proptests.rs"]
mod proptests;
