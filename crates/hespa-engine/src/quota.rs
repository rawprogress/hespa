//! Engine account usage limits ("quota") through official CLI surfaces only.
//!
//! | Engine | Surface | When |
//! |---|---|---|
//! | Claude Code | `rate_limit_event` in `stream-json` (`unifiedWindows`) | during turns |
//! | Codex CLI | app-server `account/rateLimits/updated` notifications | during turns |
//! | Codex CLI | app-server `account/rateLimits/read` request | on demand |
//! | Antigravity CLI | `agy usage --json` | on demand |
//! | Gemini CLI, ACP agents | nothing official | — |
//!
//! Hespa never reads an engine's credential files and never calls a provider endpoint
//! itself: on-demand reads run the engine's own CLI, which authenticates as usual.

use std::process::Stdio;
use std::time::Duration;

use hespa_proto::{EngineKind, EngineQuota, QuotaSource, QuotaWindow};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::EngineError;
use crate::env::EnvProfile;

/// Upper bound for one on-demand quota read (process start, handshake and reply).
pub const QUOTA_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Human label for a window of `minutes` (`300` → `5-hour`, `10080` → `weekly`).
pub fn window_label_for_minutes(minutes: i64) -> String {
    match minutes {
        300 => "5-hour".to_owned(),
        1_440 => "daily".to_owned(),
        10_080 => "weekly".to_owned(),
        m if m > 0 && m % 1_440 == 0 => format!("{}-day", m / 1_440),
        m if m > 0 && m % 60 == 0 => format!("{}-hour", m / 60),
        m => format!("{m}-minute"),
    }
}

/// Human label for a Claude Code window key (`five_hour` → `5-hour`, `seven_day` →
/// `weekly`, `seven_day_opus` → `Opus weekly`).
pub fn claude_window_label(key: &str) -> String {
    match key {
        "five_hour" => return "5-hour".to_owned(),
        "seven_day" => return "weekly".to_owned(),
        _ => {}
    }
    if let Some(model) = key.strip_prefix("seven_day_") {
        return format!("{} weekly", title_words(model));
    }
    if let Some(model) = key.strip_prefix("five_hour_") {
        return format!("{} 5-hour", title_words(model));
    }
    key.replace('_', " ")
}

fn title_words(s: &str) -> String {
    s.split(['_', '-'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Normalizes a utilization reading to percent: fractions `0..=1` are scaled, larger
/// values are taken as percent already.
fn fraction_or_pct(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 {
        0.0
    } else if raw <= 1.0 {
        raw * 100.0
    } else {
        raw.min(100.0)
    }
}

fn is_rejected(status: Option<&str>) -> bool {
    status.is_some_and(|s| s.eq_ignore_ascii_case("rejected"))
}

/// Windows of a Claude Code `rate_limit_info` object. Claude Code 2.1.336+ reports each
/// window under `unifiedWindows`; older versions report one window via `rateLimitType`.
pub fn claude_windows(info: &Value) -> Vec<QuotaWindow> {
    let mut windows: Vec<QuotaWindow> = info
        .get("unifiedWindows")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(key, w)| QuotaWindow {
                    key: key.clone(),
                    label: claude_window_label(key),
                    used_pct: w
                        .get("utilization")
                        .and_then(Value::as_f64)
                        .map(fraction_or_pct),
                    resets_at: w.get("resetsAt").and_then(Value::as_i64),
                    limited: is_rejected(w.get("status").and_then(Value::as_str)),
                    source: QuotaSource::Stream,
                    ..QuotaWindow::default()
                })
                .collect()
        })
        .unwrap_or_default();
    if windows.is_empty()
        && let Some(key) = info.get("rateLimitType").and_then(Value::as_str)
    {
        windows.push(QuotaWindow {
            key: key.to_owned(),
            label: claude_window_label(key),
            used_pct: info
                .get("utilization")
                .and_then(Value::as_f64)
                .map(fraction_or_pct),
            resets_at: info.get("resetsAt").and_then(Value::as_i64),
            limited: is_rejected(info.get("status").and_then(Value::as_str)),
            source: QuotaSource::Stream,
            ..QuotaWindow::default()
        });
    } else if is_rejected(info.get("status").and_then(Value::as_str))
        && let Some(key) = info.get("rateLimitType").and_then(Value::as_str)
        && let Some(w) = windows.iter_mut().find(|w| w.key == key)
    {
        w.limited = true;
    }
    windows.sort_by(|a, b| a.key.cmp(&b.key));
    windows
}

/// Windows, plan and "limit reached" flag of one Codex `RateLimitSnapshot`.
pub fn codex_snapshot_windows(
    snapshot: &Value,
    source: QuotaSource,
) -> (Vec<QuotaWindow>, Option<String>, bool) {
    let limit_id = snapshot
        .get("limitId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("codex");
    let prefix = if limit_id == "codex" {
        None
    } else {
        Some(
            snapshot
                .get("limitName")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(limit_id)
                .to_owned(),
        )
    };
    let reached = snapshot
        .get("rateLimitReachedType")
        .is_some_and(|r| !r.is_null());
    let mut windows = Vec::new();
    for slot in ["primary", "secondary"] {
        let Some(w) = snapshot.get(slot).filter(|w| !w.is_null()) else {
            continue;
        };
        let used = w.get("usedPercent").and_then(Value::as_f64);
        let duration = w
            .get("windowDurationMins")
            .and_then(Value::as_i64)
            .map_or_else(|| slot.to_owned(), window_label_for_minutes);
        let label = match &prefix {
            Some(p) => format!("{p} {duration}"),
            None => duration,
        };
        windows.push(QuotaWindow {
            key: format!("{limit_id}:{slot}"),
            label,
            used_pct: used.map(|u| u.clamp(0.0, 100.0)),
            resets_at: w.get("resetsAt").and_then(Value::as_i64),
            limited: used.is_some_and(|u| u >= 100.0),
            source,
            ..QuotaWindow::default()
        });
    }
    if reached && !windows.iter().any(|w| w.limited) {
        mark_fullest_limited(&mut windows);
    }
    let plan = snapshot
        .get("planType")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty() && *p != "unknown")
        .map(str::to_owned);
    (windows, plan, reached)
}

fn mark_fullest_limited(windows: &mut [QuotaWindow]) {
    if let Some(w) = windows.iter_mut().max_by(|a, b| {
        a.used_pct
            .unwrap_or(0.0)
            .total_cmp(&b.used_pct.unwrap_or(0.0))
    }) {
        w.limited = true;
    }
}

/// Codex app-server `account/rateLimits/read` result → the full Codex quota snapshot.
pub fn parse_codex_rate_limits_read(result: &Value) -> EngineQuota {
    let mut snapshots: Vec<&Value> = result
        .get("rateLimitsByLimitId")
        .and_then(Value::as_object)
        .map(|m| m.values().collect())
        .unwrap_or_default();
    if snapshots.is_empty()
        && let Some(single) = result.get("rateLimits").filter(|v| !v.is_null())
    {
        snapshots.push(single);
    }
    let mut windows = Vec::new();
    let mut account = None;
    for snapshot in snapshots {
        let (w, plan, _) = codex_snapshot_windows(snapshot, QuotaSource::Read);
        windows.extend(w);
        account = account.or(plan);
    }
    if result.get("ordinaryUsageAllowed").and_then(Value::as_bool) == Some(false)
        && !windows.iter().any(|w| w.limited)
    {
        mark_fullest_limited(&mut windows);
    }
    windows.sort_by(|a, b| a.key.cmp(&b.key));
    EngineQuota {
        engine: EngineKind::Codex,
        account,
        windows,
        reported: true,
        can_refresh: true,
        ..EngineQuota::default()
    }
}

/// `agy usage --json` output → the Antigravity quota snapshot. Each group (models that
/// share limits) has buckets with a `window` and the `remaining_fraction` of it.
pub fn parse_agy_usage(stdout: &str) -> Result<EngineQuota, String> {
    let val: Value = stdout
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .ok_or_else(|| "`agy usage --json` printed no JSON".to_owned())?;
    if let Some(status) = val.get("status").and_then(Value::as_str)
        && !status.eq_ignore_ascii_case("success")
    {
        let detail = val
            .get("error")
            .and_then(|e| {
                e.as_str()
                    .map(str::to_owned)
                    .or_else(|| Some(e.to_string()))
            })
            .unwrap_or_else(|| status.to_owned());
        return Err(format!("`agy usage` failed: {detail}"));
    }
    let groups = val
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
        .ok_or_else(|| "`agy usage --json` reported no quota groups".to_owned())?;
    let mut windows = Vec::new();
    for group in groups {
        let group_name = group
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Models");
        for bucket in group
            .get("buckets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let window = bucket.get("window").and_then(Value::as_str).unwrap_or("");
            let window_label = match window {
                "5h" => "5-hour".to_owned(),
                "weekly" => "weekly".to_owned(),
                "daily" => "daily".to_owned(),
                "" => bucket
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("limit")
                    .to_owned(),
                other => other.to_owned(),
            };
            let remaining = bucket.get("remaining_fraction").and_then(Value::as_f64);
            let used_pct = remaining.map(|r| ((1.0 - r) * 100.0).clamp(0.0, 100.0));
            let key = bucket
                .get("id")
                .and_then(Value::as_str)
                .map_or_else(|| format!("{group_name}:{window}"), str::to_owned);
            windows.push(QuotaWindow {
                key,
                label: format!("{group_name} {window_label}"),
                used_pct,
                resets_at: bucket
                    .get("reset_time")
                    .and_then(Value::as_str)
                    .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                    .map(|t| t.timestamp()),
                limited: remaining.is_some_and(|r| r <= 0.0),
                source: QuotaSource::Read,
                ..QuotaWindow::default()
            });
        }
    }
    Ok(EngineQuota {
        engine: EngineKind::Antigravity,
        windows,
        reported: true,
        can_refresh: true,
        ..EngineQuota::default()
    })
}

/// A neutral working directory for one-off reads (never a bot workspace).
fn neutral_cwd() -> std::path::PathBuf {
    std::env::temp_dir()
}

/// Runs `agy usage --json` and parses its quota groups.
pub async fn read_agy_quota(binary: &str) -> Result<EngineQuota, EngineError> {
    let mut cmd = Command::new(binary);
    cmd.args(["usage", "--json"])
        .current_dir(neutral_cwd())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    crate::env::apply_filtered_env(&mut cmd, EnvProfile::Engine(EngineKind::Antigravity));
    let out = tokio::time::timeout(
        QUOTA_READ_TIMEOUT,
        crate::util::output_with_busy_retry(&mut cmd),
    )
    .await
    .map_err(|_| EngineError::Quota("`agy usage` timed out".to_owned()))?
    .map_err(|source| EngineError::Spawn {
        binary: binary.to_owned(),
        source,
    })?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    match parse_agy_usage(&stdout) {
        Ok(quota) => Ok(quota),
        Err(err) if !out.status.success() => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let detail = stderr.trim();
            Err(EngineError::Quota(if detail.is_empty() {
                err
            } else {
                truncate(detail, 300)
            }))
        }
        Err(err) => Err(EngineError::Quota(err)),
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

/// Starts `codex app-server`, performs the `initialize` handshake and sends
/// `account/rateLimits/read`. The process is killed afterwards; no thread is opened.
pub async fn read_codex_quota(binary: &str) -> Result<EngineQuota, EngineError> {
    tokio::time::timeout(QUOTA_READ_TIMEOUT, read_codex_quota_inner(binary))
        .await
        .map_err(|_| {
            EngineError::Quota("`codex app-server` rate-limit read timed out".to_owned())
        })?
}

async fn read_codex_quota_inner(binary: &str) -> Result<EngineQuota, EngineError> {
    let mut cmd = Command::new(binary);
    cmd.arg("app-server")
        .current_dir(neutral_cwd())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    crate::env::apply_filtered_env(&mut cmd, EnvProfile::Engine(EngineKind::Codex));
    let mut child =
        crate::util::spawn_with_busy_retry(&mut cmd).map_err(|source| EngineError::Spawn {
            binary: binary.to_owned(),
            source,
        })?;
    let mut stdin = child.stdin.take().ok_or(EngineError::StdinClosed)?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| EngineError::Quota("missing stdout pipe".to_owned()))?;
    let mut lines = BufReader::new(stdout).lines();

    let result = async {
        write_line(
            &mut stdin,
            &json!({
                "id": 1,
                "method": "initialize",
                "params": {"clientInfo": {
                    "name": "hespa",
                    "title": "Hespa",
                    "version": env!("CARGO_PKG_VERSION"),
                }},
            }),
        )
        .await?;
        await_response(&mut lines, 1).await?;
        write_line(&mut stdin, &json!({"method": "initialized"})).await?;
        write_line(
            &mut stdin,
            &json!({
                "id": 2,
                "method": "account/rateLimits/read",
                "params": {"excludeResetCreditDetails": true},
            }),
        )
        .await?;
        let result = await_response(&mut lines, 2).await?;
        Ok::<_, EngineError>(parse_codex_rate_limits_read(&result))
    }
    .await;
    let _ = child.start_kill();
    let _ = child.wait().await;
    result
}

async fn write_line(
    stdin: &mut tokio::process::ChildStdin,
    msg: &Value,
) -> Result<(), EngineError> {
    let mut line = serde_json::to_string(msg)?;
    line.push('\n');
    stdin.write_all(line.as_bytes()).await?;
    stdin.flush().await?;
    Ok(())
}

async fn await_response<R>(
    lines: &mut tokio::io::Lines<BufReader<R>>,
    id: i64,
) -> Result<Value, EngineError>
where
    R: tokio::io::AsyncRead + Unpin,
{
    while let Some(line) = lines.next_line().await? {
        let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if msg.get("id").and_then(Value::as_i64) != Some(id) || msg.get("method").is_some() {
            continue;
        }
        if let Some(err) = msg.get("error") {
            let message = err
                .get("message")
                .and_then(Value::as_str)
                .map_or_else(|| err.to_string(), str::to_owned);
            return Err(EngineError::Quota(message));
        }
        return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
    }
    Err(EngineError::Quota(
        "`codex app-server` exited before answering".to_owned(),
    ))
}

#[cfg(test)]
#[path = "quota_tests.rs"]
mod tests;
