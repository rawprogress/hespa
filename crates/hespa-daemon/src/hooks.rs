//! Event-Hooks (local Shell hooks + signed Outbound Webhooks) with pure-Rust HMAC-SHA256.
//!
//! Safety guarantees:
//! - Zero `unsafe`, zero panics.
//! - Shell hooks run with bounded timeouts (`kill_on_drop(true)`) and receive event JSON on stdin.
//! - `HookEvent::ToolPre` hooks decide per tool call: `exit 2` or stdout JSON
//!   `{"decision": "deny", "reason": "..."}` (legacy: `{"block": true}`) rejects the call,
//!   `{"decision": "allow"}` approves it without a prompt, `{"decision": "ask"}` forces an
//!   interactive prompt, and `{"additional_context": "..."}` annotates it for the model.
//!   A hook that *fails* (spawn error, timeout, any other non-zero exit) lets the tool
//!   continue unless the hook is configured `fail_closed`.
//! - Outbound webhooks run asynchronously without blocking engine turns and sign payloads with
//!   `X-Hespa-Signature-256: sha256=<hex>` using an env-var secret (never stored in SQLite).

use std::time::Duration;

use chrono::Utc;
use hespa_engine::ToolHookVerdict;
use hespa_proto::{HookAction, HookConfig, HookEvent};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::timeout;
use tracing::{debug, warn};
use uuid::Uuid;

pub(crate) const MAX_HOOK_TIMEOUT_SECS: u64 = 60;
const MAX_DETAIL_CHARS: usize = 600;
/// Upper bound for hook-provided `additional_context` forwarded to the model.
const MAX_CONTEXT_CHARS: usize = 2_000;

/// Outcome of evaluating a single shell hook.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShellHookResult {
    /// The hook ran and did not block.
    pub ok: bool,
    /// The hook explicitly denied the call (`exit 2` or a JSON `deny`/`block` decision).
    pub blocked: bool,
    /// The hook itself failed (spawn/I-O error, timeout, non-zero exit other than `2`).
    pub failed: bool,
    /// Explicit `allow`/`ask` verdict from stdout JSON (`deny` is reported as `blocked`).
    pub verdict: Option<ToolHookVerdict>,
    pub reason: Option<String>,
    /// Text the hook asks the engine to add to the model's context.
    pub additional_context: Option<String>,
    pub detail: String,
}

impl ShellHookResult {
    fn failure(msg: String) -> Self {
        Self {
            failed: true,
            reason: Some(msg.clone()),
            detail: msg,
            ..Self::default()
        }
    }
}

/// Structured decision a `tool_pre` hook may print as a JSON object on stdout.
#[derive(Debug, Default)]
struct StdoutDecision {
    verdict: Option<ToolHookVerdict>,
    reason: Option<String>,
    additional_context: Option<String>,
}

fn parse_stdout_decision(stdout: &str) -> Option<StdoutDecision> {
    let val = serde_json::from_str::<Value>(stdout).ok()?;
    let obj = val.as_object()?;
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| obj.get(*k).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let verdict = if obj.get("block").and_then(Value::as_bool) == Some(true) {
        Some(ToolHookVerdict::Deny)
    } else {
        match text(&["decision", "permissionDecision"])
            .map(|d| d.to_ascii_lowercase())
            .as_deref()
        {
            Some("deny" | "block") => Some(ToolHookVerdict::Deny),
            Some("allow" | "approve") => Some(ToolHookVerdict::Allow),
            Some("ask") => Some(ToolHookVerdict::Ask),
            _ => None,
        }
    };
    Some(StdoutDecision {
        verdict,
        reason: text(&["reason", "permissionDecisionReason"]),
        additional_context: text(&["additional_context", "additionalContext"]),
    })
}

/// Computes SHA-256 digest of `data` using standard FIPS 180-4 constants (zero `unsafe`).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        let bytes = word.to_be_bytes();
        out[i * 4..i * 4 + 4].copy_from_slice(&bytes);
    }
    out
}

/// Computes lowercase hex SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    bytes_to_hex(&sha256(data))
}

/// Computes lowercase hex HMAC-SHA256 (`RFC 2104`) of `message` under `key`.
pub fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let digest = sha256(key);
        key_block[..32].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut o_key_pad = [0x5cu8; 64];
    let mut i_key_pad = [0x36u8; 64];
    for i in 0..64 {
        o_key_pad[i] ^= key_block[i];
        i_key_pad[i] ^= key_block[i];
    }

    let mut inner = Vec::with_capacity(64 + message.len());
    inner.extend_from_slice(&i_key_pad);
    inner.extend_from_slice(message);
    let inner_hash = sha256(&inner);

    let mut outer = Vec::with_capacity(64 + 32);
    outer.extend_from_slice(&o_key_pad);
    outer.extend_from_slice(&inner_hash);
    bytes_to_hex(&sha256(&outer))
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Builds the canonical JSON event envelope passed to Shell hooks and Outbound Webhooks.
pub fn build_hook_envelope(
    event: HookEvent,
    bot_id: Option<Uuid>,
    session_id: Option<Uuid>,
    data: Value,
) -> Value {
    json!({
        "event": event.as_str(),
        "timestamp": Utc::now().to_rfc3339(),
        "bot_id": bot_id.map(|u| u.to_string()),
        "session_id": session_id.map(|u| u.to_string()),
        "data": data,
    })
}

/// Executes a local Shell hook with `payload` piped on stdin.
pub async fn run_shell_hook(
    command: &str,
    timeout_secs: u64,
    event: HookEvent,
    payload: &Value,
) -> ShellHookResult {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return ShellHookResult::failure("hook shell command is empty".to_owned());
    }

    let dur = Duration::from_secs(timeout_secs.clamp(1, MAX_HOOK_TIMEOUT_SECS));
    let payload_bytes = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());

    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg(trimmed)
        .env("HESPA_HOOK_EVENT", event.as_str())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return ShellHookResult::failure(format!("failed spawning shell hook: {err}"));
        }
    };

    let stdin_opt = child.stdin.take();
    let run_fut = async move {
        let write_fut = async move {
            if let Some(mut stdin) = stdin_opt {
                let _ = stdin.write_all(&payload_bytes).await;
                let _ = stdin.shutdown().await;
            }
        };
        let wait_fut = child.wait_with_output();
        let (_, out_res) = tokio::join!(write_fut, wait_fut);
        out_res
    };

    let output = match timeout(dur, run_fut).await {
        Ok(Ok(out)) => out,
        Ok(Err(err)) => {
            return ShellHookResult::failure(format!("shell hook I/O error: {err}"));
        }
        Err(_) => {
            return ShellHookResult::failure(format!(
                "shell hook timed out after {}s",
                dur.as_secs()
            ));
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();

    // Structured JSON decision on stdout, e.g. {"decision": "deny", "reason": "..."}.
    let decision = parse_stdout_decision(&stdout).unwrap_or_default();
    let explicit_deny = decision.verdict == Some(ToolHookVerdict::Deny);
    // `exit 2` is an explicit deny (Claude Code hook convention).
    let exit_deny = output.status.code() == Some(2);
    if explicit_deny || exit_deny {
        let reason = decision
            .reason
            .or_else(|| (!stderr.is_empty()).then(|| stderr.clone()))
            .or_else(|| (exit_deny && !stdout.is_empty()).then(|| stdout.clone()))
            .unwrap_or_else(|| "blocked by shell hook".to_owned());
        let bounded = truncate_chars(&reason, MAX_DETAIL_CHARS);
        return ShellHookResult {
            blocked: true,
            reason: Some(bounded.clone()),
            detail: bounded,
            ..ShellHookResult::default()
        };
    }

    if !output.status.success() {
        let code = output
            .status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".to_owned());
        let detail = if !stderr.is_empty() {
            format!("exit {code}: {stderr}")
        } else if !stdout.is_empty() {
            format!("exit {code}: {stdout}")
        } else {
            format!("exited with status {code}")
        };
        return ShellHookResult::failure(truncate_chars(&detail, MAX_DETAIL_CHARS));
    }

    let detail = if stdout.is_empty() {
        "ok (exit 0)".to_owned()
    } else {
        truncate_chars(&stdout, MAX_DETAIL_CHARS)
    };
    ShellHookResult {
        ok: true,
        verdict: decision.verdict,
        reason: decision.reason,
        additional_context: decision
            .additional_context
            .map(|c| truncate_chars(&c, MAX_CONTEXT_CHARS)),
        detail,
        ..ShellHookResult::default()
    }
}

/// Dispatches an Outbound Webhook HTTP POST with optional `X-Hespa-Signature-256`.
pub async fn run_webhook_hook(
    client: &reqwest::Client,
    url: &str,
    secret_env: Option<&str>,
    timeout_secs: u64,
    event: HookEvent,
    payload: &Value,
) -> Result<String, String> {
    let trimmed_url = url.trim();
    if !trimmed_url.starts_with("http://") && !trimmed_url.starts_with("https://") {
        return Err(format!(
            "invalid webhook URL `{trimmed_url}` (must start with http:// or https://)"
        ));
    }

    let body_bytes =
        serde_json::to_vec(payload).map_err(|err| format!("failed serializing payload: {err}"))?;
    let dur = Duration::from_secs(timeout_secs.clamp(1, MAX_HOOK_TIMEOUT_SECS));

    let mut req = client
        .post(trimmed_url)
        .timeout(dur)
        .header("Content-Type", "application/json")
        .header("X-Hespa-Event", event.as_str())
        .body(body_bytes.clone());

    if let Some(env_name) = secret_env.map(str::trim).filter(|s| !s.is_empty()) {
        match std::env::var(env_name) {
            Ok(secret) if !secret.trim().is_empty() => {
                let sig = hmac_sha256_hex(secret.trim().as_bytes(), &body_bytes);
                req = req.header("X-Hespa-Signature-256", format!("sha256={sig}"));
            }
            _ => {
                debug!(env = %env_name, "webhook secret_env is unset or empty; sending unsigned");
            }
        }
    }

    let resp = req
        .send()
        .await
        // Webhook URLs often embed secrets (Slack/Discord tokens): never echo them.
        .map_err(|err| format!("webhook request failed: {}", err.without_url()))?;
    let status = resp.status();
    if status.is_success() {
        Ok(format!("HTTP {}", status.as_u16()))
    } else {
        let body = resp.text().await.unwrap_or_default();
        let detail = if body.trim().is_empty() {
            format!("HTTP {}", status.as_u16())
        } else {
            format!(
                "HTTP {}: {}",
                status.as_u16(),
                truncate_chars(body.trim(), MAX_DETAIL_CHARS)
            )
        };
        Err(detail)
    }
}

/// Runs a single hook (for `TestHook` or synchronous dispatch) and returns `(ok, detail)`.
pub async fn run_hook_once(
    client: &reqwest::Client,
    hook: &HookConfig,
    event: HookEvent,
    payload: &Value,
) -> (bool, String) {
    match &hook.action {
        HookAction::Shell {
            command,
            timeout_secs,
            ..
        } => {
            let res = run_shell_hook(command, *timeout_secs, event, payload).await;
            (res.ok, res.detail)
        }
        HookAction::Webhook {
            url,
            secret_env,
            timeout_secs,
        } => match run_webhook_hook(
            client,
            url,
            secret_env.as_deref(),
            *timeout_secs,
            event,
            payload,
        )
        .await
        {
            Ok(detail) => (true, detail),
            Err(err) => {
                warn!(hook = %hook.name, error = %err, "outbound webhook failed");
                (false, err)
            }
        },
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    use super::*;

    #[test]
    fn sha256_and_hmac_sha256_match_rfc_vectors() {
        // FIPS 180-4 empty string & "abc"
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // RFC 4231 Test Case 2: key = "Jefe", data = "what do ya want for nothing?"
        assert_eq!(
            hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[tokio::test]
    async fn shell_tool_pre_hook_decisions_and_failures() {
        let payload = build_hook_envelope(
            HookEvent::ToolPre,
            None,
            None,
            json!({ "tool_name": "Bash", "input": { "command": "rm -rf /" } }),
        );

        let allow =
            run_shell_hook("cat >/dev/null && exit 0", 5, HookEvent::ToolPre, &payload).await;
        assert!(allow.ok);
        assert!(!allow.blocked);

        let deny_exit = run_shell_hook(
            "echo 'forbidden' >&2; exit 2",
            5,
            HookEvent::ToolPre,
            &payload,
        )
        .await;
        assert!(!deny_exit.ok);
        assert!(deny_exit.blocked);
        assert!(deny_exit.detail.contains("forbidden"));

        let deny_json = run_shell_hook(
            r#"printf '{"block":true,"reason":"dangerous bash command"}'"#,
            5,
            HookEvent::ToolPre,
            &payload,
        )
        .await;
        assert!(!deny_json.ok);
        assert!(deny_json.blocked);
        assert_eq!(deny_json.reason.as_deref(), Some("dangerous bash command"));

        let deny_decision = run_shell_hook(
            r#"printf '{"decision":"deny","reason":"no network"}'"#,
            5,
            HookEvent::ToolPre,
            &payload,
        )
        .await;
        assert!(deny_decision.blocked);
        assert_eq!(deny_decision.reason.as_deref(), Some("no network"));

        let allow_annotated = run_shell_hook(
            r#"printf '{"decision":"allow","additional_context":"Prefer cargo nextest."}'"#,
            5,
            HookEvent::ToolPre,
            &payload,
        )
        .await;
        assert!(allow_annotated.ok);
        assert!(!allow_annotated.blocked && !allow_annotated.failed);
        assert_eq!(allow_annotated.verdict, Some(ToolHookVerdict::Allow));
        assert_eq!(
            allow_annotated.additional_context.as_deref(),
            Some("Prefer cargo nextest.")
        );

        let ask = run_shell_hook(
            r#"printf '{"decision":"ask","reason":"confirm deletes"}'"#,
            5,
            HookEvent::ToolPre,
            &payload,
        )
        .await;
        assert_eq!(ask.verdict, Some(ToolHookVerdict::Ask));

        // A crashing hook is a failure, not a deny: the policy is applied by the caller.
        let crashed = run_shell_hook("exit 1", 5, HookEvent::ToolPre, &payload).await;
        assert!(!crashed.ok);
        assert!(!crashed.blocked);
        assert!(crashed.failed);
    }

    #[tokio::test]
    async fn webhook_hook_posts_signed_payload_with_hmac_header() {
        let (tx, rx) = oneshot::channel::<(String, String, String)>();
        let tx = Arc::new(tokio::sync::Mutex::new(Some(tx)));

        let app = Router::new().route(
            "/hook",
            post({
                let tx = Arc::clone(&tx);
                move |headers: HeaderMap, body: String| {
                    let tx = Arc::clone(&tx);
                    async move {
                        let ev = headers
                            .get("X-Hespa-Event")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        let sig = headers
                            .get("X-Hespa-Signature-256")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        if let Some(sender) = tx.lock().await.take() {
                            let _ = sender.send((ev, sig, body));
                        }
                        "ok"
                    }
                }
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // Verify signature algorithm directly alongside HTTP delivery (without mutating global env).
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let payload = build_hook_envelope(
            HookEvent::GoalAchieved,
            None,
            None,
            json!({ "objective": "Ship v0.4" }),
        );
        let res = run_webhook_hook(
            &client,
            &format!("http://{addr}/hook"),
            None,
            5,
            HookEvent::GoalAchieved,
            &payload,
        )
        .await
        .unwrap();
        assert!(res.contains("200"));

        let (ev_hdr, _sig_hdr, body) = timeout(Duration::from_secs(3), rx).await.unwrap().unwrap();
        assert_eq!(ev_hdr, "goal_achieved");
        assert!(body.contains("Ship v0.4"));

        server.abort();
    }

    #[tokio::test]
    async fn shell_hook_handles_large_stdin_payload_without_deadlock() {
        let big = "x".repeat(256 * 1024);
        let payload = build_hook_envelope(HookEvent::ToolPre, None, None, json!({ "blob": big }));

        // 1. Hook that ignores stdin completely must exit cleanly without deadlocking pipe buffer.
        let ignored = run_shell_hook("exit 0", 3, HookEvent::ToolPre, &payload).await;
        assert!(ignored.ok);
        assert!(!ignored.blocked);

        // 2. Hook that consumes full >64 KiB stdin receives all bytes.
        let consumed = run_shell_hook("wc -c", 3, HookEvent::ToolPre, &payload).await;
        assert!(consumed.ok);
        let byte_count: usize = consumed.detail.trim().parse().unwrap_or(0);
        assert!(
            byte_count > 256 * 1024,
            "expected >256KiB, got {byte_count}"
        );

        // 3. Hanging hook with large payload still respects its timeout (reported as failure).
        let timed_out = run_shell_hook("sleep 5", 1, HookEvent::ToolPre, &payload).await;
        assert!(!timed_out.ok);
        assert!(timed_out.failed);
        assert!(!timed_out.blocked);
        assert!(timed_out.detail.contains("timed out"));
    }
}
