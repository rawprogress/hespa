//! Shared pure helpers for Hespa chat channel bridges (Telegram, Discord & Slack).

use std::collections::HashMap;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hespa_proto::{
    Attachment, Bot, ChannelKind, ChannelRoute, ClientFrame, DEFAULT_GOAL_MAX_TURNS,
    DEFAULT_LOOP_MAX_TICKS, DeliverableFile, EventPayload, ExportFormat, GoalActionKind,
    GoalContract, GoalStatus, HandoffTarget, KanbanStatus, KanbanTask, LoopActionKind,
    PermissionMode, ReasoningEffort, RecalledFact, Session, SessionGoal, SessionKind, SessionLoop,
    inbox_route_chats, mention_required, resolve_route, route_mirrors,
};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use uuid::Uuid;

/// Default maximum number of recalled memory facts displayed per `/memory` query.
pub(crate) const MEMORY_RECALL_LIMIT: u32 = 8;

/// Maximum byte size accepted when downloading inbound attachments from Telegram/Discord (50 MiB).
pub const MAX_INBOUND_ATTACHMENT_BYTES: u64 = 50 * 1024 * 1024;

/// Telegram Bot API maximum upload size (50 MiB).
pub const TELEGRAM_MAX_UPLOAD_BYTES: u64 = 50 * 1024 * 1024;

/// Telegram `sendPhoto` maximum image size (10 MiB); larger images fall back to `sendDocument`.
pub const TELEGRAM_MAX_PHOTO_BYTES: u64 = 10 * 1024 * 1024;

/// Discord REST API v10 default maximum upload size (10 MiB).
pub const DISCORD_MAX_UPLOAD_BYTES: u64 = 10 * 1024 * 1024;

/// Maximum files attached to a single Discord message (API v10 cap).
pub(crate) const DISCORD_MAX_FILES_PER_MESSAGE: usize = 10;

/// Maximum attempts for HTTP 429 rate-limit retries on channel REST APIs.
pub(crate) const MAX_RATE_LIMIT_ATTEMPTS: usize = 4;

/// Upper bound in seconds for honoring server-provided `retry_after` values.
pub(crate) const MAX_RATE_LIMIT_WAIT_SECS: f64 = 60.0;

/// Expiry duration for pending command waiters before they are pruned.
pub(crate) const PENDING_WAITER_TTL: Duration = Duration::from_secs(120);

/// Clamps a server-provided `retry_after` duration (in seconds) to `[0.25s, 60.0s]`,
/// defaulting to `1.0s` when absent, non-finite, or non-positive.
#[must_use]
pub(crate) fn clamp_retry_after_secs(retry_after: Option<f64>) -> Duration {
    let secs = match retry_after {
        Some(v) if v.is_finite() && v > 0.0 => v.clamp(0.25, MAX_RATE_LIMIT_WAIT_SECS),
        _ => 1.0,
    };
    Duration::from_secs_f64(secs)
}

/// Returns `true` when an image deliverable can be uploaded via Telegram `sendPhoto`.
///
/// SVGs and images larger than 10 MiB must fall back to `sendDocument`.
#[must_use]
pub(crate) fn should_send_telegram_as_photo(
    filename: &str,
    mime_type: &str,
    size_bytes: u64,
) -> bool {
    if size_bytes > TELEGRAM_MAX_PHOTO_BYTES {
        return false;
    }
    if mime_type.eq_ignore_ascii_case("image/svg+xml") {
        return false;
    }
    if filename
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("svg"))
    {
        return false;
    }
    true
}

/// Resolves the optional Hespa daemon Bearer auth token from `HESPA_AUTH_TOKEN`
/// or `<data_dir>/auth.token`.
#[must_use]
pub(crate) fn resolve_daemon_auth_token(data_dir: Option<&Path>) -> Option<String> {
    if let Ok(tok) = std::env::var("HESPA_AUTH_TOKEN") {
        let trimmed = tok.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let dir = data_dir?;
    let token_path = dir.join("auth.token");
    std::fs::read_to_string(token_path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Connects to the Hespa daemon WebSocket endpoint, attaching `Authorization: Bearer`
/// when `auth_token` is present.
pub(crate) async fn connect_daemon_ws(
    ws_url: &str,
    auth_token: Option<&str>,
) -> Result<
    (
        WebSocketStream<MaybeTlsStream<TcpStream>>,
        tokio_tungstenite::tungstenite::handshake::client::Response,
    ),
    tokio_tungstenite::tungstenite::Error,
> {
    let mut req = ws_url.into_client_request()?;
    if let Some(tok) = auth_token.map(str::trim).filter(|s| !s.is_empty())
        && let Ok(val) = HeaderValue::from_str(&format!("Bearer {tok}"))
    {
        req.headers_mut().insert(
            tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
            val,
        );
    }
    tokio_tungstenite::connect_async(req).await
}

/// Closes a daemon WebSocket with a full close handshake (see [`hespa_proto::ws_close`]): sends
/// `Close`, then reads and discards whatever the daemon still sends until its `Close` reply or
/// EOF, so the frames written last (such as the final `failed` channel status) reach the daemon
/// instead of being discarded by a TCP reset.
pub(crate) async fn close_daemon_ws(ws: &mut WebSocketStream<MaybeTlsStream<TcpStream>>) {
    if ws.close(None).await.is_err() {
        return;
    }
    hespa_proto::ws_close::drain_until_closed(ws, hespa_proto::ws_close::CLOSE_WAIT).await;
}

/// Removes timestamped waiter entries older than `PENDING_WAITER_TTL`.
pub(crate) fn prune_waiter_vec<T>(vec: &mut Vec<(Instant, T)>, now: Instant) {
    vec.retain(|(ts, _)| now.saturating_duration_since(*ts) <= PENDING_WAITER_TTL);
}

/// Removes timestamped waiter entries older than `PENDING_WAITER_TTL` from a keyed map.
pub(crate) fn prune_waiter_map<K, T>(map: &mut HashMap<K, Vec<(Instant, T)>>, now: Instant) {
    map.retain(|_, list| {
        list.retain(|(ts, _)| now.saturating_duration_since(*ts) <= PENDING_WAITER_TTL);
        !list.is_empty()
    });
}

/// Truncates a string safely on a char boundary to at most `max_chars` characters.
#[must_use]
pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    if let Some((idx, _)) = text.char_indices().nth(max_chars) {
        format!("{}...", &text[..idx])
    } else {
        text.to_owned()
    }
}

/// Builds a concise permission prompt message for chat bridges.
#[must_use]
pub(crate) fn format_permission_prompt(
    tool_name: &str,
    description: Option<&str>,
    input: &Value,
    markdown: bool,
) -> String {
    let title = if markdown {
        format!("**Permission requested:** `{tool_name}`")
    } else {
        format!("Permission requested: {tool_name}")
    };
    let mut lines = vec![title];
    if let Some(desc) = description.map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(desc.to_owned());
    }
    if !input.is_null() {
        let rendered = serde_json::to_string_pretty(input).unwrap_or_else(|_| input.to_string());
        let preview = truncate_chars(&rendered, 600);
        if !preview.is_empty() && preview != "{}" {
            if markdown {
                lines.push(format!("```json\n{preview}\n```"));
            } else {
                lines.push(preview);
            }
        }
    }
    lines.join("\n\n")
}

/// Tracks which bot setting a user updated so `BotUpdated` replies concisely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BotUpdateKind {
    Model,
    Effort,
    Mode,
}

// ============================================================================
// Pure Routing & Chunking
// ============================================================================

/// Parses an optional `@botname` prefix from an incoming chat message.
///
/// If the trimmed message begins with `@<name>`, returns `(<name>, <rest>)`;
/// otherwise routes the full trimmed message to `default_bot`.
#[must_use]
pub(crate) fn parse_bot_routing<'a>(text: &'a str, default_bot: &'a str) -> (&'a str, &'a str) {
    let trimmed = text.trim();
    if let Some(after_at) = trimmed.strip_prefix('@') {
        let split_idx = after_at.find(char::is_whitespace).unwrap_or(after_at.len());
        let raw_bot = &after_at[..split_idx];
        let bot_name = raw_bot.trim_end_matches([':', ',']);
        if !bot_name.is_empty() {
            let rest = after_at[split_idx..].trim();
            return (bot_name, rest);
        }
    }
    (default_bot, trimmed)
}

/// Whether `text` starts with an `@name` prefix naming one of `bots` (or a hub
/// `@bot@host` target): such a message addresses Hespa explicitly (mention gating).
#[must_use]
pub(crate) fn addresses_hespa_bot(text: &str, bots: &[Bot]) -> bool {
    let trimmed = text.trim();
    if !trimmed.starts_with('@') {
        return false;
    }
    let (name, _) = parse_bot_routing(trimmed, "");
    !name.is_empty()
        && (hub_target(name).is_some() || bots.iter().any(|b| b.name.eq_ignore_ascii_case(name)))
}

/// Removes a leading platform mention of the bot (`@hespa_bot`, `<@U123>`, …) and the
/// separator after it, so the rest routes like a plain message. Returns `text` unchanged
/// when it does not start with `mention` (compared case-insensitively).
#[must_use]
pub(crate) fn strip_leading_mention<'a>(text: &'a str, mention: &str) -> &'a str {
    let trimmed = text.trim_start();
    let Some(head) = trimmed.get(..mention.len()) else {
        return text;
    };
    if mention.is_empty() || !head.eq_ignore_ascii_case(mention) {
        return text;
    }
    let rest = &trimmed[mention.len()..];
    // `@hespa_bot` must not match the start of `@hespa_bot2`.
    if rest
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
    {
        return text;
    }
    rest.trim_start_matches([':', ',']).trim_start()
}

/// Whether `text` contains `mention` (case-insensitive) as a whole token.
#[must_use]
pub(crate) fn contains_mention(text: &str, mention: &str) -> bool {
    if mention.is_empty() {
        return false;
    }
    let hay = text.to_lowercase();
    let needle = mention.to_lowercase();
    hay.match_indices(&needle).any(|(i, _)| {
        hay[i + needle.len()..]
            .chars()
            .next()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
    })
}

/// `@bot@host` routing: when the bot name from [`parse_bot_routing`] carries a host, the
/// message goes through the hub to that peer and the reply comes back to this chat.
#[must_use]
pub(crate) fn hub_target(bot: &str) -> Option<hespa_proto::HubTarget> {
    if bot.contains('@') {
        hespa_proto::HubTarget::parse(bot)
    } else {
        None
    }
}

/// The `hub_send` frame for an `@bot@host` message from `chat` on `channel`.
#[must_use]
pub(crate) fn hub_send_frame(
    target: &hespa_proto::HubTarget,
    text: &str,
    channel: ChannelKind,
    chat: &str,
) -> hespa_proto::ClientFrame {
    hespa_proto::ClientFrame::HubSend {
        target: target.to_string(),
        text: text.trim().to_owned(),
        origin: Some(hespa_proto::DeliveryTarget::channel(channel, chat)),
    }
}

/// Acknowledgement for an `@bot@host` message (`Err`: it cannot go through the hub).
pub(crate) fn hub_ack(
    target: &hespa_proto::HubTarget,
    has_attachments: bool,
) -> Result<String, String> {
    if has_attachments {
        Err(format!(
            "Attachments can't be sent to @{target} through the hub; send the text only."
        ))
    } else {
        Ok(format!("Sent to @{target}. The reply will follow here."))
    }
}

/// State of an active Markdown fenced code block while scanning text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenFence {
    marker_char: char,
    marker_len: usize,
    opener_line: String,
}

impl OpenFence {
    fn close_marker(&self) -> String {
        std::iter::repeat_n(self.marker_char, self.marker_len).collect()
    }
}

/// Scans `text` line-by-line starting from `initial` fence state and returns the
/// fence state at the end of `text`.
fn scan_fence_state(text: &str, mut state: Option<OpenFence>) -> Option<OpenFence> {
    for raw_line in text.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        let leading_spaces = line.chars().take_while(|&c| c == ' ').count();
        if leading_spaces > 3 {
            continue;
        }
        let rest = &line[leading_spaces..];
        let mut chars = rest.chars();
        let Some(first) = chars.next() else {
            continue;
        };
        if first != '`' && first != '~' {
            continue;
        }
        let run_len = 1 + chars.take_while(|&c| c == first).count();
        if run_len < 3 {
            continue;
        }
        let after = &rest[run_len..];
        match &state {
            None => {
                // Backtick info strings cannot contain backticks per CommonMark.
                if first == '`' && after.contains('`') {
                    continue;
                }
                let info = after.trim();
                let marker: String = std::iter::repeat_n(first, run_len).collect();
                let opener_line = if info.is_empty() {
                    marker
                } else {
                    format!("{marker}{info}")
                };
                state = Some(OpenFence {
                    marker_char: first,
                    marker_len: run_len,
                    opener_line,
                });
            }
            Some(open) => {
                if first == open.marker_char
                    && run_len >= open.marker_len
                    && after.trim().is_empty()
                {
                    state = None;
                }
            }
        }
    }
    state
}

fn find_split_byte(remaining: &str, max_chars: usize) -> usize {
    let Some((end_byte, _)) = remaining.char_indices().nth(max_chars) else {
        return remaining.len();
    };
    let window = &remaining[..end_byte];
    let half = end_byte / 2;
    window
        .rfind('\n')
        .filter(|&pos| pos >= half)
        .map(|pos| pos + 1)
        .or_else(|| {
            window
                .rfind(' ')
                .filter(|&pos| pos >= half)
                .map(|pos| pos + 1)
        })
        .unwrap_or(end_byte)
}

/// Splits `text` into UTF-8 safe chunks each containing at most `max_chars`
/// Unicode scalar values (defaulting to at least 1 if `max_chars == 0`).
///
/// Prefers breaking after a newline or space in the second half of a chunk for
/// cleaner readability. Plain text without open Markdown code fences across
/// boundaries remains completely lossless (`chunks.concat() == text`). When a
/// split occurs inside a fenced code block (```` ``` ```` / `~~~`), the fence
/// is cleanly closed at the end of the chunk and reopened with its original
/// info string at the start of the next chunk.
#[must_use]
pub(crate) fn split_message(text: &str, max_chars: usize) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }

    let limit = max_chars.max(1);
    let mut chunks = Vec::new();
    let mut remaining = text;
    let mut open_fence: Option<OpenFence> = None;

    while !remaining.is_empty() {
        let prefix = match &open_fence {
            Some(fence) => format!("{}\n", fence.opener_line),
            None => String::new(),
        };
        let prefix_chars = prefix.chars().count();

        // If the prefix itself leaves no room, disable fence reopening for tiny limits.
        let (effective_prefix, effective_prefix_chars, initial_state) = if prefix_chars >= limit {
            (String::new(), 0, None)
        } else {
            (prefix, prefix_chars, open_fence.clone())
        };

        let avail = limit - effective_prefix_chars;
        if remaining.chars().count() <= avail {
            chunks.push(format!("{effective_prefix}{remaining}"));
            break;
        }

        let tentative_split = find_split_byte(remaining, avail);
        let tentative_slice = &remaining[..tentative_split];
        let state_after = scan_fence_state(tentative_slice, initial_state.clone());

        if let Some(ref open_at_end) = state_after {
            let close_marker = open_at_end.close_marker();
            // Reserve space for optional `\n` + closing fence marker.
            let close_overhead = close_marker.chars().count() + 1;
            if avail > close_overhead {
                let adj_avail = avail - close_overhead;
                let adj_split = find_split_byte(remaining, adj_avail);
                let adj_slice = &remaining[..adj_split];
                let adj_state = scan_fence_state(adj_slice, initial_state);
                if let Some(active_fence) = adj_state {
                    let closing = active_fence.close_marker();
                    let sep = if adj_slice.ends_with('\n') { "" } else { "\n" };
                    let chunk = format!("{effective_prefix}{adj_slice}{sep}{closing}");
                    chunks.push(chunk);
                    open_fence = Some(active_fence);
                    remaining = &remaining[adj_split..];
                    continue;
                }
                chunks.push(format!("{effective_prefix}{adj_slice}"));
                open_fence = None;
                remaining = &remaining[adj_split..];
                continue;
            }
        }

        chunks.push(format!("{effective_prefix}{tentative_slice}"));
        open_fence = None;
        remaining = &remaining[tentative_split..];
    }

    chunks
}

// ============================================================================
// Bot Settings Command Parsers (`/model`, `/effort`, `/mode`)
// ============================================================================

/// Parses the value argument for `/model <name|default>`.
#[must_use]
pub(crate) fn parse_model_arg(raw: &str) -> Option<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "default" | "reset" | "none" => Some(None),
        _ => Some(Some(trimmed.to_owned())),
    }
}

/// Strictly parses the value argument for `/effort <default|low|medium|high|xhigh|max>`.
#[must_use]
pub(crate) fn parse_effort_arg(raw: &str) -> Option<ReasoningEffort> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "default" => Some(ReasoningEffort::Default),
        "low" => Some(ReasoningEffort::Low),
        "medium" | "med" => Some(ReasoningEffort::Medium),
        "high" => Some(ReasoningEffort::High),
        "xhigh" | "extra" => Some(ReasoningEffort::XHigh),
        "max" => Some(ReasoningEffort::Max),
        _ => None,
    }
}

/// Strictly parses the value argument for `/mode <bypass|acceptEdits|plan|manual>`.
#[must_use]
pub(crate) fn parse_permission_mode_arg(raw: &str) -> Option<PermissionMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "bypass" | "bypasspermissions" | "bypass_permissions" | "bypass-permissions" => {
            Some(PermissionMode::BypassPermissions)
        }
        "acceptedits" | "accept_edits" | "accept-edits" => Some(PermissionMode::AcceptEdits),
        "plan" => Some(PermissionMode::Plan),
        "manual" => Some(PermissionMode::Manual),
        "dontask" | "dont_ask" | "dont-ask" => Some(PermissionMode::DontAsk),
        "auto" => Some(PermissionMode::Auto),
        _ => None,
    }
}

// ============================================================================
// Protocol v5 Power Command Parsers (`/goal`, `/loop`, `/kanban`, `/save`)
// ============================================================================

/// Usage strings for power commands.
pub(crate) const GOAL_USAGE: &str = "Usage: /goal <objective> [verify: ...] [constraints: ...] [boundaries: ...] [stop when: ...]\n\
     Or: /goal status|pause|resume|clear|gate add <cmd>|gate clear";
pub(crate) const LOOP_USAGE: &str =
    "Usage: /loop [interval] <prompt> [--times N] [--forever]\nOr: /loop status|pause|resume|stop";
pub(crate) const KANBAN_USAGE: &str = "Usage: /kanban [list|create <title>|dispatch]";
pub(crate) const SAVE_USAGE: &str = "Usage: /save [md|json|html]";

/// Parsed `/goal` command payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedGoalCmd {
    Action(GoalActionKind),
    Set {
        objective: String,
        contract: GoalContract,
        max_turns: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClauseKind {
    Verification,
    Constraints,
    Boundaries,
    StopWhen,
}

const GOAL_MARKERS: &[(&str, ClauseKind)] = &[
    ("verification:", ClauseKind::Verification),
    ("verify:", ClauseKind::Verification),
    ("constraints:", ClauseKind::Constraints),
    ("boundaries:", ClauseKind::Boundaries),
    ("stop when:", ClauseKind::StopWhen),
    ("stop_when:", ClauseKind::StopWhen),
];

/// Parses `/goal` arguments into either a `GoalActionKind` or a structured `Set`
/// payload with inline `verify:`, `constraints:`, `boundaries:`, and `stop when:` clauses.
pub fn parse_goal_arg(raw: &str) -> Result<ParsedGoalCmd, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(ParsedGoalCmd::Action(GoalActionKind::Status));
    }

    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "status" => return Ok(ParsedGoalCmd::Action(GoalActionKind::Status)),
        "pause" => return Ok(ParsedGoalCmd::Action(GoalActionKind::Pause)),
        "resume" => return Ok(ParsedGoalCmd::Action(GoalActionKind::Resume)),
        "clear" => return Ok(ParsedGoalCmd::Action(GoalActionKind::Clear)),
        _ => {}
    }

    if let Some(rest) = strip_prefix_word_ci(trimmed, "gate") {
        let rest_trimmed = rest.trim();
        if rest_trimmed.eq_ignore_ascii_case("clear") {
            return Ok(ParsedGoalCmd::Action(GoalActionKind::ClearGates));
        }
        if let Some(cmd_rest) = strip_prefix_word_ci(rest_trimmed, "add") {
            let cmd = cmd_rest.trim();
            if cmd.is_empty() {
                return Err(GOAL_USAGE);
            }
            return Ok(ParsedGoalCmd::Action(GoalActionKind::AddGate {
                command: cmd.to_owned(),
            }));
        }
        return Err(GOAL_USAGE);
    }

    let (objective, contract) = parse_goal_clauses(trimmed);
    if objective.is_empty() {
        return Err(GOAL_USAGE);
    }

    Ok(ParsedGoalCmd::Set {
        objective,
        contract,
        max_turns: DEFAULT_GOAL_MAX_TURNS,
    })
}

fn strip_prefix_word_ci<'a>(input: &'a str, word: &str) -> Option<&'a str> {
    let prefix = input.get(..word.len())?;
    if !prefix.eq_ignore_ascii_case(word) {
        return None;
    }
    let rest = &input[word.len()..];
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        Some(rest)
    } else {
        None
    }
}

fn parse_goal_clauses(input: &str) -> (String, GoalContract) {
    let mut hits: Vec<(usize, usize, ClauseKind)> = Vec::new();
    let mut prev_char: Option<char> = None;

    for (idx, ch) in input.char_indices() {
        let boundary_ok = match prev_char {
            None => true,
            Some(c) => c.is_whitespace() || c == ';' || c == '|',
        };
        if boundary_ok {
            for &(marker, kind) in GOAL_MARKERS {
                if let Some(slice) = input.get(idx..idx + marker.len())
                    && slice.eq_ignore_ascii_case(marker)
                {
                    let overlaps_prev = hits.last().is_some_and(|&(_, end, _)| idx < end);
                    if !overlaps_prev {
                        hits.push((idx, idx + marker.len(), kind));
                    }
                    break;
                }
            }
        }
        prev_char = Some(ch);
    }

    if hits.is_empty() {
        return (clean_clause_text(input), GoalContract::default());
    }

    let objective = clean_clause_text(&input[..hits[0].0]);
    let mut contract = GoalContract::default();

    for i in 0..hits.len() {
        let (_, val_start, kind) = hits[i];
        let val_end = hits.get(i + 1).map_or(input.len(), |&(s, _, _)| s);
        let value = clean_clause_text(&input[val_start..val_end]);
        if value.is_empty() {
            continue;
        }
        match kind {
            ClauseKind::Verification => contract.verification = Some(value),
            ClauseKind::Constraints => contract.constraints = Some(value),
            ClauseKind::Boundaries => contract.boundaries = Some(value),
            ClauseKind::StopWhen => contract.stop_when = Some(value),
        }
    }

    (objective, contract)
}

fn clean_clause_text(raw: &str) -> String {
    raw.trim()
        .trim_end_matches([';', '|'])
        .trim_start_matches([';', '|'])
        .trim()
        .to_owned()
}

/// Parsed `/loop` command payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedLoopCmd {
    Action(LoopActionKind),
    Set {
        prompt: String,
        interval_secs: Option<u64>,
        max_ticks: u32,
    },
}

/// Parses a compact duration token like `30s`, `5m`, `2h`, or `1d` into seconds.
#[must_use]
pub fn parse_duration_token(raw: &str) -> Option<u64> {
    let trimmed = raw.trim().to_ascii_lowercase();
    // Split off the last character, not the last byte: `/loop é …` must not panic.
    let (cut, _) = trimmed.char_indices().next_back()?;
    let (num_str, unit) = trimmed.split_at(cut);
    if num_str.is_empty() {
        return None;
    }
    let value: u64 = num_str.parse().ok()?;
    if value == 0 {
        return None;
    }
    let multiplier = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3_600,
        "d" => 86_400,
        _ => return None,
    };
    value.checked_mul(multiplier)
}

/// Parses `/loop [interval] <prompt> [--times N] [--forever]` or `/loop status|pause|resume|stop`.
pub fn parse_loop_arg(raw: &str) -> Result<ParsedLoopCmd, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(ParsedLoopCmd::Action(LoopActionKind::Status));
    }

    match trimmed.to_ascii_lowercase().as_str() {
        "status" => return Ok(ParsedLoopCmd::Action(LoopActionKind::Status)),
        "pause" => return Ok(ParsedLoopCmd::Action(LoopActionKind::Pause)),
        "resume" => return Ok(ParsedLoopCmd::Action(LoopActionKind::Resume)),
        "stop" => return Ok(ParsedLoopCmd::Action(LoopActionKind::Stop)),
        _ => {}
    }

    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let mut idx = 0usize;
    let mut interval_secs: Option<u64> = None;

    if tokens
        .first()
        .is_some_and(|t| t.eq_ignore_ascii_case("every"))
        && let Some(dur) = tokens.get(1).and_then(|t| parse_duration_token(t))
    {
        interval_secs = Some(dur);
        idx = 2;
    } else if let Some(dur) = tokens.first().and_then(|t| parse_duration_token(t)) {
        interval_secs = Some(dur);
        idx = 1;
    }

    let mut max_ticks: u32 = DEFAULT_LOOP_MAX_TICKS;
    let mut prompt_parts: Vec<&str> = Vec::new();

    while idx < tokens.len() {
        let tok = tokens[idx];
        if tok.eq_ignore_ascii_case("--forever") {
            max_ticks = 0;
            idx += 1;
            continue;
        }
        if tok.eq_ignore_ascii_case("--times") {
            let Some(val) = tokens.get(idx + 1) else {
                return Err(LOOP_USAGE);
            };
            let parsed: u32 = val.parse().map_err(|_| LOOP_USAGE)?;
            if parsed == 0 {
                return Err(LOOP_USAGE);
            }
            max_ticks = parsed;
            idx += 2;
            continue;
        }
        if let Some(val) = tok
            .strip_prefix("--times=")
            .or_else(|| tok.strip_prefix("--TIMES="))
        {
            let parsed: u32 = val.parse().map_err(|_| LOOP_USAGE)?;
            if parsed == 0 {
                return Err(LOOP_USAGE);
            }
            max_ticks = parsed;
            idx += 1;
            continue;
        }
        prompt_parts.push(tok);
        idx += 1;
    }

    let prompt = prompt_parts.join(" ");
    if prompt.is_empty() {
        return Err(LOOP_USAGE);
    }

    Ok(ParsedLoopCmd::Set {
        prompt,
        interval_secs,
        max_ticks,
    })
}

/// Parsed `/kanban` subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedKanbanCmd {
    List {
        board: Option<String>,
    },
    Create {
        target_bot: Option<String>,
        title: String,
        body: String,
    },
    Dispatch {
        board: Option<String>,
    },
}

/// Parses `/kanban [list [board]|create [@bot] <title>|dispatch [board]]`.
pub fn parse_kanban_arg(raw: &str) -> Result<ParsedKanbanCmd, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(ParsedKanbanCmd::List { board: None });
    }

    if let Some(rest) = strip_prefix_word_ci(trimmed, "list") {
        let board = rest.trim();
        return Ok(ParsedKanbanCmd::List {
            board: (!board.is_empty()).then(|| board.to_owned()),
        });
    }

    if let Some(rest) = strip_prefix_word_ci(trimmed, "dispatch") {
        let board = rest.trim();
        return Ok(ParsedKanbanCmd::Dispatch {
            board: (!board.is_empty()).then(|| board.to_owned()),
        });
    }

    if let Some(rest) = strip_prefix_word_ci(trimmed, "create") {
        let rest_trimmed = rest.trim();
        if rest_trimmed.is_empty() {
            return Err(KANBAN_USAGE);
        }
        let (target_bot, content) = if rest_trimmed.starts_with('@') {
            let (bot, after) = parse_bot_routing(rest_trimmed, "");
            if !bot.is_empty() && !after.is_empty() {
                (Some(bot.to_owned()), after)
            } else {
                (None, rest_trimmed)
            }
        } else {
            (None, rest_trimmed)
        };

        let (title, body) = if let Some((t, b)) = content.split_once('\n') {
            (t.trim().to_owned(), b.trim().to_owned())
        } else if let Some((t, b)) = content.split_once(" -- ") {
            (t.trim().to_owned(), b.trim().to_owned())
        } else {
            (content.trim().to_owned(), String::new())
        };

        if title.is_empty() {
            return Err(KANBAN_USAGE);
        }

        return Ok(ParsedKanbanCmd::Create {
            target_bot,
            title,
            body,
        });
    }

    Err(KANBAN_USAGE)
}

/// Strictly parses `/save [md|json|html]` (empty defaults to `Markdown`).
#[must_use]
pub fn parse_export_format_arg(raw: &str) -> Option<ExportFormat> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "md" | "markdown" => Some(ExportFormat::Markdown),
        "json" => Some(ExportFormat::Json),
        "html" | "htm" => Some(ExportFormat::Html),
        _ => None,
    }
}

/// Returns the MIME type for a session export format.
#[must_use]
pub(crate) const fn export_mime_type(format: ExportFormat) -> &'static str {
    match format {
        ExportFormat::Markdown => "text/markdown; charset=utf-8",
        ExportFormat::Json => "application/json; charset=utf-8",
        ExportFormat::Html => "text/html; charset=utf-8",
    }
}

// ============================================================================
// RFC 7578 Multipart Form Builder & Deliverable Upload Helpers
// ============================================================================

/// Zero-dependency RFC 7578 `multipart/form-data` request body builder for
/// Telegram `sendPhoto`/`sendDocument` and Discord `files[n]` + `payload_json`.
#[derive(Debug, Clone)]
pub struct MultipartBuilder {
    boundary: String,
    body: Vec<u8>,
}

impl Default for MultipartBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl MultipartBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::with_boundary(format!("----HespaBoundary{}", Uuid::new_v4().simple()))
    }

    #[must_use]
    pub fn with_boundary(boundary: impl Into<String>) -> Self {
        Self {
            boundary: boundary.into(),
            body: Vec::new(),
        }
    }

    /// Appends a plain UTF-8 text form field.
    pub fn field(&mut self, name: &str, value: &str) -> &mut Self {
        self.body.extend_from_slice(b"--");
        self.body.extend_from_slice(self.boundary.as_bytes());
        self.body
            .extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        self.body.extend_from_slice(name.as_bytes());
        self.body.extend_from_slice(b"\"\r\n\r\n");
        self.body.extend_from_slice(value.as_bytes());
        self.body.extend_from_slice(b"\r\n");
        self
    }

    /// Appends a binary file form part with sanitized filename and MIME type.
    pub fn file(
        &mut self,
        field_name: &str,
        filename: &str,
        content_type: &str,
        bytes: &[u8],
    ) -> &mut Self {
        let safe_name = sanitize_filename(filename);
        let safe_mime = sanitize_header_value(content_type, "application/octet-stream");
        self.body.extend_from_slice(b"--");
        self.body.extend_from_slice(self.boundary.as_bytes());
        self.body
            .extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        self.body.extend_from_slice(field_name.as_bytes());
        self.body.extend_from_slice(b"\"; filename=\"");
        self.body.extend_from_slice(safe_name.as_bytes());
        self.body.extend_from_slice(b"\"\r\nContent-Type: ");
        self.body.extend_from_slice(safe_mime.as_bytes());
        self.body.extend_from_slice(b"\r\n\r\n");
        self.body.extend_from_slice(bytes);
        self.body.extend_from_slice(b"\r\n");
        self
    }

    /// Finalizes the multipart body and returns `(Content-Type header value, body bytes)`.
    #[must_use]
    pub fn finish(mut self) -> (String, Vec<u8>) {
        self.body.extend_from_slice(b"--");
        self.body.extend_from_slice(self.boundary.as_bytes());
        self.body.extend_from_slice(b"--\r\n");
        let content_type = format!("multipart/form-data; boundary={}", self.boundary);
        (content_type, self.body)
    }
}

/// Sanitizes a filename for safe inclusion in a `Content-Disposition` header.
#[must_use]
pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|&c| !c.is_control())
        .map(|c| match c {
            '"' | '/' | '\\' => '_',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "file.bin".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn sanitize_header_value(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw.chars().filter(|&c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Formats a byte count into a concise human-readable string (`512 B`, `14.2 KB`, `3.1 MB`).
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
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

/// Builds a collision-free local destination path for a downloaded inbound attachment
/// while preserving its sanitized original filename (and extension for MIME detection).
#[must_use]
pub(crate) fn inbound_attachment_dest(
    media_dir: &Path,
    prefix: &str,
    original_name: Option<&str>,
    fallback_name: &str,
) -> PathBuf {
    let raw_name = original_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_name);
    let safe_name = sanitize_filename(raw_name);
    media_dir
        .join(format!("{prefix}-{}", Uuid::new_v4()))
        .join(safe_name)
}

/// Outcome of transcribing the audio attachments of an inbound chat message.
#[derive(Debug, Default)]
pub(crate) struct InboundVoice {
    /// Message text with the transcripts appended (caption first).
    pub text: String,
    /// Attachments that remain (transcribed audio is dropped, failed audio is kept).
    pub attachments: Vec<Attachment>,
    /// Chat notices to send before dispatching ("Heard: …", failures, setup hints).
    pub notices: Vec<String>,
    /// Number of audio attachments that were transcribed.
    pub transcribed: usize,
    /// Number of audio attachments found.
    pub audio: usize,
}

/// Transcribes the audio attachments of an inbound message with `voice`. Non-audio
/// attachments pass through unchanged. When transcription is off, audio is forwarded as a
/// plain file; when no backend is installed, the user gets a setup hint once.
pub(crate) async fn transcribe_inbound_audio(
    voice: &hespa_voice::Transcriber,
    text: &str,
    attachments: Vec<Attachment>,
) -> InboundVoice {
    let mut out = InboundVoice {
        text: text.trim().to_owned(),
        ..InboundVoice::default()
    };
    let is_audio_attachment = |a: &Attachment| match a {
        Attachment::File {
            path, media_type, ..
        } => hespa_voice::is_audio(path, Some(media_type)),
        Attachment::Image { .. } => false,
    };
    out.audio = attachments
        .iter()
        .filter(|a| is_audio_attachment(a))
        .count();
    if out.audio == 0 || !voice.status().enabled {
        out.attachments = attachments;
        return out;
    }
    if !voice.available() {
        out.notices.push(voice.unavailable_message());
        out.attachments = attachments;
        return out;
    }
    let mut transcripts = Vec::new();
    for attachment in attachments {
        if !is_audio_attachment(&attachment) {
            out.attachments.push(attachment);
            continue;
        }
        let path = PathBuf::from(attachment.path());
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("audio")
            .to_owned();
        match voice.transcribe(&path).await {
            Ok(t) => {
                if voice.echo_transcript() {
                    out.notices.push(hespa_voice::heard_line(&t.text));
                }
                transcripts.push(t.text);
                out.transcribed += 1;
            }
            Err(err) => {
                tracing::warn!(file = %name, error = %err, "voice transcription failed");
                out.notices
                    .push(format!("Could not transcribe `{name}`: {err}"));
                out.attachments.push(attachment);
            }
        }
    }
    if !transcripts.is_empty() {
        let joined = transcripts.join("\n");
        out.text = if out.text.is_empty() {
            joined
        } else {
            format!("{}\n{joined}", out.text)
        };
    }
    out
}

/// Constructs an [`Attachment`] from a downloaded local file, refining unknown MIME
/// types with the platform-reported `declared_mime` when available.
#[must_use]
pub(crate) fn build_attachment_from_download(
    saved_path: &Path,
    size_bytes: u64,
    declared_mime: Option<&str>,
) -> Attachment {
    let mut attachment =
        Attachment::from_path(saved_path.to_string_lossy().into_owned(), size_bytes);
    if let Attachment::File {
        ref mut media_type, ..
    } = attachment
        && media_type == "application/octet-stream"
        && let Some(raw_mime) = declared_mime
    {
        let base_mime = raw_mime
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .chars()
            .filter(|&c| !c.is_control())
            .collect::<String>();
        if !base_mime.is_empty() && base_mime.contains('/') {
            *media_type = base_mime;
        }
    }
    attachment
}

/// Validates that an upload fits within the platform byte ceiling.
pub fn check_upload_size(size_bytes: u64, limit_bytes: u64) -> Result<(), String> {
    if size_bytes > limit_bytes {
        Err(format!(
            "file is {} (limit {})",
            format_bytes(size_bytes),
            format_bytes(limit_bytes)
        ))
    } else {
        Ok(())
    }
}

/// Opens a registered deliverable for reading and re-validates it at use time.
///
/// Deliverables are registered with their canonical path, which was verified to lie
/// inside the bot's workspace. Between registration and use, a bot could replace the
/// file (or a parent directory) with a symlink to a file outside the workspace. This
/// therefore requires that:
///
/// - the path still canonicalizes to exactly the registered path (no symlink in any
///   component, so it is still inside the original root),
/// - the final component is opened with `O_NOFOLLOW` (and `O_NONBLOCK`, so a FIFO
///   cannot stall the reader) and is a regular file, and
/// - the opened file is the same inode the registered path resolves to *after* the
///   open, closing the check-then-use race.
pub fn open_registered_deliverable(registered: &Path) -> std::io::Result<std::fs::File> {
    use std::io::{Error, ErrorKind};

    let changed = || {
        Error::new(
            ErrorKind::PermissionDenied,
            "deliverable path changed since registration (symlink or replaced file)",
        )
    };
    if !registered.is_absolute() || std::fs::canonicalize(registered)? != registered {
        return Err(changed());
    }

    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(registered)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "deliverable is not a regular file",
        ));
    }

    let current = std::fs::symlink_metadata(registered)?;
    if std::fs::canonicalize(registered)? != registered || !same_file(&opened, &current) {
        return Err(changed());
    }
    Ok(file)
}

#[cfg(unix)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.is_file() && b.is_file() && a.len() == b.len()
}

/// Reads a registered deliverable after [`open_registered_deliverable`] re-validation.
pub async fn read_registered_deliverable(path: &str) -> std::io::Result<Vec<u8>> {
    let registered = std::path::PathBuf::from(path);
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut file = open_registered_deliverable(&registered)?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        Ok(buf)
    })
    .await
    .map_err(std::io::Error::other)?
}

/// Error reported when a delivery without a chat finds no Inbox chat.
pub(crate) const NO_INBOX_TARGET: &str =
    "no Inbox chat: no direct-message chat in the allowlist and no route with inbox = true";

/// Tells a delivery which of its files could not be uploaded to one chat (`name: reason`).
pub(crate) type UploadReport = tokio::sync::oneshot::Sender<Vec<String>>;

/// Reports a delivery with files to the daemon once every chat's uploads finished: a file
/// that could not be uploaded (too large, unreadable, rejected) fails the delivery.
/// Without files the result goes out right away.
pub(crate) async fn report_delivery_after_uploads(
    ws_out_tx: tokio::sync::mpsc::Sender<ClientFrame>,
    delivery_id: Uuid,
    chats: Vec<String>,
    uploads: Vec<tokio::sync::oneshot::Receiver<Vec<String>>>,
) {
    if uploads.is_empty() {
        let _ = ws_out_tx
            .send(channel_delivery_result(delivery_id, Ok(chats)))
            .await;
        return;
    }
    tokio::spawn(async move {
        let mut failed: Vec<String> = Vec::new();
        for upload in uploads {
            let report = upload
                .await
                .unwrap_or_else(|_| vec!["the upload queue closed".to_owned()]);
            for item in report {
                if !failed.contains(&item) {
                    failed.push(item);
                }
            }
        }
        let result = if failed.is_empty() {
            Ok(chats)
        } else {
            Err(format!(
                "the text was sent, but {} file(s) could not be uploaded: {}",
                failed.len(),
                failed.join("; ")
            ))
        };
        let _ = ws_out_tx
            .send(channel_delivery_result(delivery_id, result))
            .await;
    });
}

/// The `channel_delivery_result` frame for a handled delivery.
pub(crate) fn channel_delivery_result(
    id: Uuid,
    result: Result<Vec<String>, String>,
) -> ClientFrame {
    match result {
        Ok(chats) => ClientFrame::ChannelDeliveryResult {
            id,
            chats,
            error: None,
        },
        Err(error) => ClientFrame::ChannelDeliveryResult {
            id,
            chats: Vec::new(),
            error: Some(error),
        },
    }
}

/// Formats a graceful text fallback message when a deliverable cannot be uploaded.
#[must_use]
pub fn format_deliverable_fallback(file: &DeliverableFile, reason: &str) -> String {
    format!(
        "Deliverable `{}` ({}, {}) could not be uploaded: {reason}\nPath: {}",
        file.filename,
        file.kind.as_str(),
        format_bytes(file.size_bytes),
        file.path
    )
}

// ============================================================================
// Chat Reply Formatters (Plain for Telegram, Markdown for Discord)
// ============================================================================

/// Formats a concise confirmation line after a `BotUpdated` frame completes.
#[must_use]
pub(crate) fn format_bot_updated(bot: &Bot, kind: BotUpdateKind) -> String {
    match kind {
        BotUpdateKind::Model => format!(
            "Updated @{}: model = {}",
            bot.name,
            bot.model.as_deref().unwrap_or("default")
        ),
        BotUpdateKind::Effort => {
            format!("Updated @{}: effort = {}", bot.name, bot.effort.as_str())
        }
        BotUpdateKind::Mode => format!(
            "Updated @{}: mode = {}",
            bot.name,
            bot.permissions.as_cli_arg()
        ),
    }
}

/// Formats active recalled memory facts cleanly for chat replies.
///
/// Filters to currently active facts (`valid_until.is_none()`).
#[must_use]
pub(crate) fn format_recalled_memory(query: &str, hits: &[RecalledFact], markdown: bool) -> String {
    let active: Vec<&RecalledFact> = hits
        .iter()
        .filter(|hit| hit.fact.valid_until.is_none())
        .collect();

    if active.is_empty() {
        return format!("No active memory facts matched \"{query}\".");
    }

    let mut lines = Vec::with_capacity(active.len() + 1);
    if markdown {
        lines.push(format!("**Memory ({}) for `{query}`:**", active.len()));
    } else {
        lines.push(format!("Memory ({}) for \"{query}\":", active.len()));
    }

    for hit in active {
        let f = &hit.fact;
        let hop = if hit.hop_distance > 0 {
            format!(" · {}-hop", hit.hop_distance)
        } else {
            String::new()
        };
        let tag = format!("{}{hop}", f.epistemic.as_str());
        if markdown {
            lines.push(format!(
                "• **{}** {} {} *({tag})*",
                f.subject, f.predicate, f.object
            ));
        } else {
            lines.push(format!(
                "• {} {} {} [{tag}]",
                f.subject, f.predicate, f.object
            ));
        }
    }

    lines.join("\n")
}

/// Formats a `ServerFrame::GoalUpdated` reply concisely.
#[must_use]
pub(crate) fn format_goal_updated(goal: Option<&SessionGoal>, markdown: bool) -> String {
    let Some(g) = goal else {
        return "No active goal on this session.".to_owned();
    };
    let header = if markdown {
        format!(
            "**Goal [{}]** ({}/{} turns): {}",
            g.status.as_str(),
            g.turns_used,
            g.max_turns,
            g.objective
        )
    } else {
        format!(
            "Goal [{}] ({}/{} turns): {}",
            g.status.as_str(),
            g.turns_used,
            g.max_turns,
            g.objective
        )
    };
    let mut lines = vec![header];
    if let Some(v) = g.contract.verification.as_deref() {
        lines.push(format!("Verify: {v}"));
    }
    if let Some(c) = g.contract.constraints.as_deref() {
        lines.push(format!("Constraints: {c}"));
    }
    if let Some(b) = g.contract.boundaries.as_deref() {
        lines.push(format!("Boundaries: {b}"));
    }
    if let Some(s) = g.contract.stop_when.as_deref() {
        lines.push(format!("Stop when: {s}"));
    }
    if !g.quality_gates.is_empty() {
        lines.push(format!(
            "Gates ({}): {}",
            g.quality_gates.len(),
            g.quality_gates.join(" · ")
        ));
    }
    if let Some(summary) = g
        .last_gate_summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(format!("Last gate: {summary}"));
    }
    lines.join("\n")
}

/// Formats a `ServerFrame::LoopUpdated` reply concisely.
#[must_use]
pub(crate) fn format_loop_updated(session_loop: Option<&SessionLoop>, markdown: bool) -> String {
    let Some(lp) = session_loop else {
        return "No active loop on this session.".to_owned();
    };
    let cadence = match lp.interval_secs {
        Some(secs) => format!("every {}", format_duration_compact(secs)),
        None => format!(
            "self-paced ({})",
            format_duration_compact(lp.current_delay_secs.max(60))
        ),
    };
    let ticks = if lp.max_ticks == 0 {
        format!("{}/∞", lp.ticks_fired)
    } else {
        format!("{}/{}", lp.ticks_fired, lp.max_ticks)
    };
    if markdown {
        format!(
            "**Loop [{}]** ({cadence} · ticks {ticks}): {}",
            lp.status.as_str(),
            lp.prompt
        )
    } else {
        format!(
            "Loop [{}] ({cadence} · ticks {ticks}): {}",
            lp.status.as_str(),
            lp.prompt
        )
    }
}

/// Formats an `EventPayload::GoalStatusChanged` notification concisely.
#[must_use]
pub(crate) fn format_goal_status_changed(
    status: GoalStatus,
    turns_used: u32,
    max_turns: u32,
    detail: &str,
    markdown: bool,
) -> String {
    let detail_clean = detail.trim();
    let prefix = if markdown {
        format!("**Goal [{}]** ({turns_used}/{max_turns})", status.as_str())
    } else {
        format!("Goal [{}] ({turns_used}/{max_turns})", status.as_str())
    };
    if detail_clean.is_empty() {
        prefix
    } else {
        format!("{prefix}: {detail_clean}")
    }
}

/// Formats an `EventPayload::LoopTick` notification concisely.
#[must_use]
pub(crate) fn format_loop_tick(tick: u32, max_ticks: u32, detail: &str, markdown: bool) -> String {
    let count = if max_ticks == 0 {
        format!("#{tick}")
    } else {
        format!("#{tick}/{max_ticks}")
    };
    let detail_clean = detail.trim();
    let prefix = if markdown {
        format!("**Loop tick {count}**")
    } else {
        format!("Loop tick {count}")
    };
    if detail_clean.is_empty() {
        prefix
    } else {
        format!("{prefix}: {detail_clean}")
    }
}

/// Maximum characters of a task summary shown in a chat notice.
const TASK_SUMMARY_MAX_CHARS: usize = 200;

/// Formats an engine task lifecycle event (`TaskStarted` / `TaskFinished`) as one compact
/// chat line. Returns `None` for every other event: subagent steps (`SubagentActivity`) and
/// live progress (`TaskProgress`) are never sent to chats.
#[must_use]
pub(crate) fn format_task_event(payload: &EventPayload, markdown: bool) -> Option<String> {
    let code = |s: &str| {
        if markdown {
            format!("`{s}`")
        } else {
            s.to_owned()
        }
    };
    let with_detail = |prefix: String, detail: &str| {
        let detail = compact_task_text(detail);
        if detail.is_empty() {
            prefix
        } else {
            format!("{prefix}: {detail}")
        }
    };
    match payload {
        EventPayload::TaskStarted {
            task_type,
            description,
            subagent_type,
            is_backgrounded,
            ..
        } => {
            let prefix = match (subagent_type, task_type.as_str()) {
                (Some(sub), _) if *is_backgrounded => {
                    format!("Subagent {} started in background", code(sub))
                }
                (Some(sub), _) => format!("Subagent {} started", code(sub)),
                (None, "local_agent") => "Subagent started".to_owned(),
                (None, _) if *is_backgrounded => "Background task started".to_owned(),
                (None, _) => "Task started".to_owned(),
            };
            Some(with_detail(prefix, description))
        }
        EventPayload::TaskFinished {
            status, summary, ..
        } => Some(with_detail(format!("Task finished ({status})"), summary)),
        _ => None,
    }
}

/// Live session events for one subagent run (nested steps, progress, start, finish and a
/// background task snapshot), shared by the bridge tests.
#[cfg(test)]
pub(crate) fn subagent_task_test_events(session_id: Uuid) -> Vec<hespa_proto::SessionEvent> {
    let payloads = [
        EventPayload::TaskStarted {
            task_id: "a1".to_owned(),
            tool_use_id: Some("toolu_agent".to_owned()),
            task_type: "local_agent".to_owned(),
            description: "List and read txt files".to_owned(),
            subagent_type: Some("Explore".to_owned()),
            is_backgrounded: false,
        },
        EventPayload::SubagentActivity {
            parent_tool_use_id: "toolu_agent".to_owned(),
            event: Box::new(EventPayload::ToolCall {
                tool_use_id: "toolu_sub".to_owned(),
                tool_name: "Bash".to_owned(),
                input: Value::Null,
            }),
        },
        EventPayload::TaskProgress {
            task_id: "a1".to_owned(),
            tool_use_id: Some("toolu_agent".to_owned()),
            description: "Running ls".to_owned(),
            last_tool_name: Some("Bash".to_owned()),
            usage: hespa_proto::TaskUsage::default(),
        },
        EventPayload::SubagentActivity {
            parent_tool_use_id: "toolu_agent".to_owned(),
            event: Box::new(EventPayload::AssistantText {
                text: "subagent private answer".to_owned(),
                thinking_duration_ms: None,
            }),
        },
        EventPayload::BackgroundTasksChanged {
            active_count: 0,
            tasks: Vec::new(),
        },
        EventPayload::TaskFinished {
            task_id: "a1".to_owned(),
            tool_use_id: Some("toolu_agent".to_owned()),
            status: "completed".to_owned(),
            summary: "Found a.txt".to_owned(),
            output_file: None,
            usage: hespa_proto::TaskUsage::default(),
        },
    ];
    payloads
        .into_iter()
        .enumerate()
        .filter_map(|(i, payload)| {
            let durable = payload.is_durable();
            serde_json::from_value(serde_json::json!({
                "seq": if durable { i + 1 } else { 0 },
                "session_id": session_id,
                "ts": "2026-12-09T00:00:00Z",
                "payload": payload,
            }))
            .ok()
        })
        .collect()
}

/// Chat lines the bridges must send for [`subagent_task_test_events`].
#[cfg(test)]
pub(crate) const SUBAGENT_TASK_TEST_LINES: [&str; 2] = [
    "Subagent `Explore` started: List and read txt files",
    "Task finished (completed): Found a.txt",
];

/// First non-empty line of `text`, truncated for a single chat notice line.
fn compact_task_text(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.chars().count() > TASK_SUMMARY_MAX_CHARS {
        let short: String = line.chars().take(TASK_SUMMARY_MAX_CHARS).collect();
        format!("{short}…")
    } else {
        line.to_owned()
    }
}

/// Formats a `ServerFrame::BtwReply` side answer cleanly.
#[must_use]
pub(crate) fn format_btw_reply(
    question: &str,
    answer: &str,
    error: Option<&str>,
    markdown: bool,
) -> String {
    if let Some(err) = error.map(str::trim).filter(|s| !s.is_empty()) {
        return format!("BTW error: {err}");
    }
    let body = answer.trim();
    if markdown {
        format!("**BTW:** *{question}*\n\n{body}")
    } else {
        format!("BTW: {question}\n\n{body}")
    }
}

/// Formats a `ServerFrame::KanbanBoard` list concisely.
#[must_use]
pub(crate) fn format_kanban_board(
    board: &str,
    tasks: &[KanbanTask],
    bots: &[Bot],
    markdown: bool,
) -> String {
    if tasks.is_empty() {
        return format!(
            "Kanban board `{board}` is empty. Use /kanban create <title> to add a card."
        );
    }

    let mut lines = Vec::new();
    let open = tasks.iter().filter(|t| t.status.is_open()).count();
    if markdown {
        lines.push(format!(
            "**Kanban `{board}`** ({open} open / {} total):",
            tasks.len()
        ));
    } else {
        lines.push(format!(
            "Kanban {board} ({open} open / {} total):",
            tasks.len()
        ));
    }

    for status in KanbanStatus::ALL {
        let matching: Vec<&KanbanTask> = tasks.iter().filter(|t| t.status == *status).collect();
        if matching.is_empty() {
            continue;
        }
        for task in matching {
            let short_id: String = task.id.simple().to_string().chars().take(6).collect();
            let assignee = task
                .assignee_bot_id
                .and_then(|id| bots.iter().find(|b| b.id == id))
                .map(|b| format!(" @{}", b.name))
                .unwrap_or_default();
            if markdown {
                lines.push(format!(
                    "• `[{}]` **{}** (`{short_id}`{assignee})",
                    status.as_str(),
                    task.title
                ));
            } else {
                lines.push(format!(
                    "• [{}] {} ({short_id}{assignee})",
                    status.as_str(),
                    task.title
                ));
            }
        }
    }

    lines.join("\n")
}

/// Formats a `ServerFrame::KanbanTaskUpdated` confirmation concisely.
#[must_use]
pub(crate) fn format_kanban_task_updated(task: &KanbanTask, markdown: bool) -> String {
    let short_id: String = task.id.simple().to_string().chars().take(6).collect();
    if markdown {
        format!(
            "Kanban card `{short_id}` **[{}]**: {}",
            task.status.as_str(),
            task.title
        )
    } else {
        format!(
            "Kanban card {short_id} [{}]: {}",
            task.status.as_str(),
            task.title
        )
    }
}

/// Formats a `ServerFrame::HandoffResult` status message concisely.
#[must_use]
pub(crate) fn format_handoff_result(target: HandoffTarget, ok: bool, detail: &str) -> String {
    let state = if ok { "succeeded" } else { "failed" };
    let clean = detail.trim();
    if clean.is_empty() {
        format!("Handoff to {} {state}.", target.as_str())
    } else {
        format!("Handoff to {} {state}: {clean}", target.as_str())
    }
}

/// Formats the caption accompanying an uploaded `/save` transcript attachment.
#[must_use]
pub fn format_export_caption(format: ExportFormat, redacted_count: usize) -> String {
    let noun = if redacted_count == 1 {
        "secret"
    } else {
        "secrets"
    };
    format!(
        "Session export ({}) · {redacted_count} {noun} redacted",
        format.as_str()
    )
}

fn format_duration_compact(secs: u64) -> String {
    if secs.is_multiple_of(86_400) && secs >= 86_400 {
        format!("{}d", secs / 86_400)
    } else if secs.is_multiple_of(3_600) && secs >= 3_600 {
        format!("{}h", secs / 3_600)
    } else if secs.is_multiple_of(60) && secs >= 60 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

/// Formats the polite DM pairing reply instructing the user how to approve on the host.
#[must_use]
pub fn format_pairing_reply(channel: ChannelKind, code: &str) -> String {
    format!(
        "Pairing required. Approve on host: hespa pairing approve {} {code}",
        channel.as_str()
    )
}

/// Current Unix timestamp in whole seconds.
#[must_use]
pub(crate) fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Cooldown before emitting another `CreatePairingCode` request for the same unauthorized DM.
pub(crate) const PAIRING_REQUEST_COOLDOWN: Duration = Duration::from_secs(60);

// ============================================================================
// Chat Routing (`[[routes]]`) & Inbox Push Targets
// ============================================================================

/// One bridge's view of the `[[routes]]` table: which bot (and session) answers a chat,
/// and which chats receive Inbox pushes.
///
/// The bridge records the sender of each authorized inbound message so user-specific
/// routes also apply to work resolved later for the same chat (debounced flushes,
/// downloaded attachments).
#[derive(Debug, Clone)]
pub(crate) struct ChatRouter {
    kind: ChannelKind,
    routes: Vec<ChannelRoute>,
    last_sender: HashMap<String, String>,
}

impl ChatRouter {
    /// Keeps only the routes of `kind`.
    #[must_use]
    pub(crate) fn new(kind: ChannelKind, routes: Vec<ChannelRoute>) -> Self {
        Self {
            kind,
            routes: routes.into_iter().filter(|r| r.channel == kind).collect(),
            last_sender: HashMap::new(),
        }
    }

    /// Records (or clears) the sender of the latest authorized message in `chat`.
    pub(crate) fn note_sender(&mut self, chat: &str, sender: Option<&str>) {
        if self.routes.is_empty() {
            return;
        }
        match sender.map(str::trim).filter(|s| !s.is_empty()) {
            Some(sender) => {
                self.last_sender.insert(chat.to_owned(), sender.to_owned());
            }
            None => {
                self.last_sender.remove(chat);
            }
        }
    }

    fn route(&self, chat: &str) -> Option<&ChannelRoute> {
        let user = self.last_sender.get(chat).map(String::as_str);
        resolve_route(&self.routes, self.kind, chat, user)
    }

    /// Bot answering un-prefixed messages in `chat`: the route's bot, else `fallback`.
    #[must_use]
    pub(crate) fn default_bot(&self, chat: &str, fallback: &str) -> String {
        self.route(chat)
            .and_then(|r| r.bot.as_deref())
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .unwrap_or(fallback)
            .to_owned()
    }

    /// Session pin of the route for `chat`, when it applies to `bot_name` (a route
    /// without a bot pins the session of whichever bot answers).
    #[must_use]
    pub(crate) fn session_pin(&self, chat: &str, bot_name: &str) -> Option<String> {
        let route = self.route(chat)?;
        let pin = route
            .session
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let applies = route
            .bot
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .is_none_or(|b| b.eq_ignore_ascii_case(bot_name));
        applies.then(|| pin.to_owned())
    }

    /// Whether a group-chat message from `sender` in `chat` must address the bot to reach it
    /// (`[[routes]] require_mention`, default on).
    #[must_use]
    pub(crate) fn requires_mention(&self, chat: &str, sender: Option<&str>) -> bool {
        mention_required(&self.routes, self.kind, chat, sender)
    }

    /// Mention gating: whether a message in `chat` must be dropped because it is in a
    /// shared chat, does not address the bot and no route opts the chat out. Direct
    /// messages are never gated.
    #[must_use]
    pub(crate) fn mention_gate_blocks(
        &self,
        chat: &str,
        sender: Option<&str>,
        is_dm: bool,
        addressed: bool,
    ) -> bool {
        !is_dm && !addressed && self.requires_mention(chat, sender)
    }

    /// Whether `chat` mirrors every reply of its session (`[[routes]] mirror = true`), not
    /// only replies to messages it sent.
    #[must_use]
    pub(crate) fn mirrors(&self, chat: &str) -> bool {
        route_mirrors(&self.routes, self.kind, chat)
    }

    /// Inbox push targets when routes opt chats in (`inbox = true`): those chats that are
    /// also allowlisted, in config order. `None` = no inbox routes, so the bridge pushes
    /// to its direct-message chats instead.
    #[must_use]
    pub(crate) fn inbox_targets<T: Clone + ToString>(&self, allowlist: &[T]) -> Option<Vec<T>> {
        let chats = inbox_route_chats(&self.routes, self.kind);
        if chats.is_empty() {
            return None;
        }
        let mut targets = Vec::with_capacity(chats.len());
        for chat in chats {
            match allowlist.iter().find(|id| id.to_string().trim() == chat) {
                Some(id) => targets.push(id.clone()),
                None => tracing::warn!(
                    channel = self.kind.as_str(),
                    %chat,
                    "route sets inbox = true for a chat that is not in the allowlist; skipping"
                ),
            }
        }
        Some(targets)
    }
}

/// Session a chat message goes to: the chat's explicitly selected thread, then the route's
/// session pin, then the bot's Main session, then its first session.
#[must_use]
pub(crate) fn pick_session<'a>(
    sessions: &'a [Session],
    active: Option<Uuid>,
    pin: Option<&str>,
) -> Option<&'a Session> {
    active
        .and_then(|sid| sessions.iter().find(|s| s.id == sid))
        .or_else(|| pin.and_then(|p| find_pinned_session(sessions, p)))
        .or_else(|| sessions.iter().find(|s| s.kind == SessionKind::Main))
        .or_else(|| sessions.first())
}

/// Resolves a route `session` pin: `main`, a session id, or a thread title (case-insensitive,
/// non-archived threads first).
#[must_use]
pub(crate) fn find_pinned_session<'a>(sessions: &'a [Session], pin: &str) -> Option<&'a Session> {
    let pin = pin.trim();
    if pin.is_empty() {
        return None;
    }
    if pin.eq_ignore_ascii_case("main") {
        return sessions.iter().find(|s| s.kind == SessionKind::Main);
    }
    if let Ok(id) = Uuid::parse_str(pin)
        && let Some(found) = sessions.iter().find(|s| s.id == id)
    {
        return Some(found);
    }
    let by_title = |s: &&Session| s.title.trim().eq_ignore_ascii_case(pin);
    sessions
        .iter()
        .filter(|s| !s.archived)
        .find(by_title)
        .or_else(|| sessions.iter().find(by_title))
}

// ============================================================================
// Burst Collect Debouncer (`collect_debounce_ms`)
// ============================================================================

#[derive(Debug, Clone)]
struct PendingCollectBatch {
    messages: Vec<String>,
    attachments: Vec<Attachment>,
    last_received: Instant,
}

/// Merges rapid consecutive user messages from the same chat/channel within
/// `collect_debounce_ms` into a single combined prompt before dispatching a turn.
#[derive(Debug)]
pub struct CollectDebouncer<K: Eq + Hash + Clone> {
    window: Duration,
    pending: HashMap<K, PendingCollectBatch>,
}

impl<K: Eq + Hash + Clone> CollectDebouncer<K> {
    #[must_use]
    pub fn new(debounce_ms: u64) -> Self {
        Self {
            window: Duration::from_millis(debounce_ms),
            pending: HashMap::new(),
        }
    }

    /// Returns `true` when burst debouncing is active (`collect_debounce_ms > 0`).
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        !self.window.is_zero()
    }

    /// Appends a message (and optional attachments) for `key`, resetting its debounce deadline.
    pub fn push(&mut self, key: K, text: String, attachments: Vec<Attachment>, now: Instant) {
        let entry = self
            .pending
            .entry(key)
            .or_insert_with(|| PendingCollectBatch {
                messages: Vec::new(),
                attachments: Vec::new(),
                last_received: now,
            });
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            entry.messages.push(trimmed.to_owned());
        }
        entry.attachments.extend(attachments);
        entry.last_received = now;
    }

    /// Earliest instant at which any buffered batch becomes eligible to flush.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending
            .values()
            .map(|batch| batch.last_received + self.window)
            .min()
    }

    /// Drains all batches whose quiet window has elapsed by `now`.
    pub fn drain_ready(&mut self, now: Instant) -> Vec<(K, String, Vec<Attachment>)> {
        let ready_keys: Vec<K> = self
            .pending
            .iter()
            .filter(|(_, batch)| now.saturating_duration_since(batch.last_received) >= self.window)
            .map(|(k, _)| k.clone())
            .collect();
        let mut drained = Vec::with_capacity(ready_keys.len());
        for key in ready_keys {
            if let Some(batch) = self.pending.remove(&key) {
                let merged = batch.messages.join("\n\n");
                if !merged.is_empty() || !batch.attachments.is_empty() {
                    drained.push((key, merged, batch.attachments));
                }
            }
        }
        drained
    }

    /// Immediately flushes any buffered messages for `key` (e.g. before running a slash command).
    pub fn flush_key(&mut self, key: &K) -> Option<(String, Vec<Attachment>)> {
        let batch = self.pending.remove(key)?;
        let merged = batch.messages.join("\n\n");
        if merged.is_empty() && batch.attachments.is_empty() {
            None
        } else {
            Some((merged, batch.attachments))
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

/// Test fixtures shared by the bridge tests for `[[routes]]` and channel delivery.
#[cfg(test)]
pub(crate) mod route_fixtures {
    use hespa_proto::{Bot, ChannelDelivery, ChannelKind, ChannelRoute, Session};
    use serde_json::json;
    use uuid::Uuid;

    pub(crate) fn bot(name: &str) -> Bot {
        serde_json::from_value(json!({
            "id": Uuid::new_v4(),
            "name": name,
            "engine": "claude_code",
            "model": null,
            "effort": "default",
            "auth_mode": { "kind": "subscription" },
            "workspace_path": "/tmp/hespa-route-test-ws",
            "persona": "",
            "permissions": "manual",
            "created_at": "2026-12-06T00:00:00Z"
        }))
        .expect("bot json")
    }

    pub(crate) fn session(bot_id: Uuid, kind: &str, title: &str) -> Session {
        serde_json::from_value(json!({
            "id": Uuid::new_v4(),
            "bot_id": bot_id,
            "kind": kind,
            "engine_session_id": Uuid::new_v4(),
            "title": title,
            "status": "idle",
            "parent_id": null,
            "worktree_path": null,
            "unread_count": 0,
            "last_seq": 0,
            "created_at": "2026-12-06T00:00:00Z",
            "updated_at": "2026-12-06T00:00:00Z"
        }))
        .expect("session json")
    }

    pub(crate) fn route(
        channel: ChannelKind,
        chat: &str,
        user: Option<&str>,
        bot: Option<&str>,
        session: Option<&str>,
        inbox: bool,
    ) -> ChannelRoute {
        ChannelRoute {
            channel,
            chat: chat.to_owned(),
            user: user.map(str::to_owned),
            bot: bot.map(str::to_owned),
            session: session.map(str::to_owned),
            inbox,
            mirror: false,
            require_mention: None,
        }
    }

    pub(crate) fn delivery(
        channel: ChannelKind,
        chat: Option<&str>,
        bot_id: Uuid,
    ) -> ChannelDelivery {
        ChannelDelivery {
            id: Uuid::new_v4(),
            channel,
            chat: chat.map(str::to_owned),
            bot_id,
            session_id: None,
            title: "Morning briefing".to_owned(),
            text: "3 PRs need review.".to_owned(),
            created_at: chrono::Utc::now(),
            files: Vec::new(),
        }
    }

    pub(crate) fn postfach_item(bot_id: Uuid) -> hespa_proto::PostfachItem {
        serde_json::from_value(json!({
            "id": Uuid::new_v4(),
            "bot_id": bot_id,
            "session_id": null,
            "title": "Nightly build green",
            "summary": "All 48 checks passed.",
            "read": false,
            "created_at": "2026-12-06T00:00:00Z"
        }))
        .expect("postfach item json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hespa_proto::DeliverableKind;
    use serde_json::json;

    #[test]
    fn mention_helpers_match_whole_tokens_and_bot_prefixes() {
        assert_eq!(
            strip_leading_mention("@Hespa_Bot: run it", "@hespa_bot"),
            "run it"
        );
        assert_eq!(strip_leading_mention("  <@U1>, go", "<@U1>"), "go");
        assert_eq!(
            strip_leading_mention("@hespa_bot2 hi", "@hespa_bot"),
            "@hespa_bot2 hi"
        );
        assert_eq!(
            strip_leading_mention("hi @hespa_bot", "@hespa_bot"),
            "hi @hespa_bot"
        );
        assert_eq!(strip_leading_mention("@hespa_bot", ""), "@hespa_bot");
        assert!(contains_mention("ping @Hespa_Bot please", "@hespa_bot"));
        assert!(contains_mention(
            "@hespa:example.org: status",
            "@hespa:example.org"
        ));
        assert!(!contains_mention("@hespa_bot2 hi", "@hespa_bot"));
        assert!(!contains_mention("anything", ""));
        let bots = vec![route_fixtures::bot("coder")];
        assert!(addresses_hespa_bot("@Coder deploy", &bots));
        assert!(addresses_hespa_bot("@coder@laptop deploy", &bots));
        assert!(!addresses_hespa_bot("@someone else", &bots));
        assert!(!addresses_hespa_bot("coder deploy", &bots));
    }

    #[test]
    fn mention_gate_applies_to_shared_chats_unless_a_route_opts_out() {
        let open = ChannelRoute {
            require_mention: Some(false),
            ..route_fixtures::route(ChannelKind::Telegram, "-1", None, None, None, false)
        };
        let router = ChatRouter::new(ChannelKind::Telegram, vec![open]);
        assert!(router.mention_gate_blocks("-2", Some("7"), false, false));
        assert!(!router.mention_gate_blocks("-2", Some("7"), false, true));
        assert!(!router.mention_gate_blocks("-2", Some("7"), true, false));
        assert!(!router.mention_gate_blocks("-1", Some("7"), false, false));
    }

    #[test]
    fn model_effort_and_mode_parsers_validate_inputs_strictly() {
        assert_eq!(parse_model_arg(""), None);
        assert_eq!(parse_model_arg("   "), None);
        assert_eq!(parse_model_arg("default"), Some(None));
        assert_eq!(parse_model_arg("DEFAULT"), Some(None));
        assert_eq!(parse_model_arg("reset"), Some(None));
        assert_eq!(parse_model_arg("opus"), Some(Some("opus".to_owned())));
        assert_eq!(
            parse_model_arg("  claude-sonnet-4-6  "),
            Some(Some("claude-sonnet-4-6".to_owned()))
        );

        assert_eq!(parse_effort_arg("default"), Some(ReasoningEffort::Default));
        assert_eq!(parse_effort_arg("low"), Some(ReasoningEffort::Low));
        assert_eq!(parse_effort_arg("medium"), Some(ReasoningEffort::Medium));
        assert_eq!(parse_effort_arg("med"), Some(ReasoningEffort::Medium));
        assert_eq!(parse_effort_arg("HIGH"), Some(ReasoningEffort::High));
        assert_eq!(parse_effort_arg("xhigh"), Some(ReasoningEffort::XHigh));
        assert_eq!(parse_effort_arg("max"), Some(ReasoningEffort::Max));
        assert_eq!(parse_effort_arg(""), None);
        assert_eq!(parse_effort_arg("turbo"), None);

        assert_eq!(
            parse_permission_mode_arg("bypass"),
            Some(PermissionMode::BypassPermissions)
        );
        assert_eq!(
            parse_permission_mode_arg("bypassPermissions"),
            Some(PermissionMode::BypassPermissions)
        );
        assert_eq!(
            parse_permission_mode_arg("acceptEdits"),
            Some(PermissionMode::AcceptEdits)
        );
        assert_eq!(
            parse_permission_mode_arg("accept_edits"),
            Some(PermissionMode::AcceptEdits)
        );
        assert_eq!(
            parse_permission_mode_arg("plan"),
            Some(PermissionMode::Plan)
        );
        assert_eq!(
            parse_permission_mode_arg("manual"),
            Some(PermissionMode::Manual)
        );
        assert_eq!(
            parse_permission_mode_arg("dontAsk"),
            Some(PermissionMode::DontAsk)
        );
        assert_eq!(parse_permission_mode_arg(""), None);
        assert_eq!(parse_permission_mode_arg("yolo"), None);
    }

    #[test]
    fn goal_parser_handles_actions_gates_and_inline_clauses() {
        assert_eq!(
            parse_goal_arg(""),
            Ok(ParsedGoalCmd::Action(GoalActionKind::Status))
        );
        assert_eq!(
            parse_goal_arg("status"),
            Ok(ParsedGoalCmd::Action(GoalActionKind::Status))
        );
        assert_eq!(
            parse_goal_arg("PAUSE"),
            Ok(ParsedGoalCmd::Action(GoalActionKind::Pause))
        );
        assert_eq!(
            parse_goal_arg("resume"),
            Ok(ParsedGoalCmd::Action(GoalActionKind::Resume))
        );
        assert_eq!(
            parse_goal_arg("clear"),
            Ok(ParsedGoalCmd::Action(GoalActionKind::Clear))
        );
        assert_eq!(
            parse_goal_arg("gate add cargo test --workspace"),
            Ok(ParsedGoalCmd::Action(GoalActionKind::AddGate {
                command: "cargo test --workspace".to_owned()
            }))
        );
        assert_eq!(
            parse_goal_arg("gate clear"),
            Ok(ParsedGoalCmd::Action(GoalActionKind::ClearGates))
        );
        assert!(parse_goal_arg("gate add   ").is_err());
        assert!(parse_goal_arg("gate unknown").is_err());

        let parsed = parse_goal_arg(
            "Ship v0.4 auth verify: cargo test constraints: no unsafe boundaries: keep proto intact stop when: all green",
        )
        .expect("inline goal should parse");
        assert_eq!(
            parsed,
            ParsedGoalCmd::Set {
                objective: "Ship v0.4 auth".to_owned(),
                contract: GoalContract {
                    verification: Some("cargo test".to_owned()),
                    constraints: Some("no unsafe".to_owned()),
                    boundaries: Some("keep proto intact".to_owned()),
                    stop_when: Some("all green".to_owned()),
                },
                max_turns: DEFAULT_GOAL_MAX_TURNS,
            }
        );

        // UTF-8 safety with emojis and multiline clauses.
        let utf8 = parse_goal_arg("Fix 🚀 parser\nverify: cargo test\nstop when: 0 warnings")
            .expect("utf8 goal should parse");
        assert!(matches!(
            utf8,
            ParsedGoalCmd::Set { ref objective, ref contract, .. }
                if objective == "Fix 🚀 parser"
                    && contract.verification.as_deref() == Some("cargo test")
                    && contract.stop_when.as_deref() == Some("0 warnings")
        ));

        // Missing objective before marker is rejected.
        assert!(parse_goal_arg("verify: cargo test").is_err());
    }

    #[test]
    fn loop_parser_handles_intervals_flags_and_actions() {
        assert_eq!(
            parse_loop_arg(""),
            Ok(ParsedLoopCmd::Action(LoopActionKind::Status))
        );
        assert_eq!(
            parse_loop_arg("pause"),
            Ok(ParsedLoopCmd::Action(LoopActionKind::Pause))
        );
        assert_eq!(
            parse_loop_arg("resume"),
            Ok(ParsedLoopCmd::Action(LoopActionKind::Resume))
        );
        assert_eq!(
            parse_loop_arg("stop"),
            Ok(ParsedLoopCmd::Action(LoopActionKind::Stop))
        );

        assert_eq!(
            parse_loop_arg("5m Check CI build --times 12"),
            Ok(ParsedLoopCmd::Set {
                prompt: "Check CI build".to_owned(),
                interval_secs: Some(300),
                max_ticks: 12,
            })
        );
        assert_eq!(
            parse_loop_arg("every 2h Summarize inbox --forever"),
            Ok(ParsedLoopCmd::Set {
                prompt: "Summarize inbox".to_owned(),
                interval_secs: Some(7_200),
                max_ticks: 0,
            })
        );
        assert_eq!(
            parse_loop_arg("Monitor deploy status --times=5"),
            Ok(ParsedLoopCmd::Set {
                prompt: "Monitor deploy status".to_owned(),
                interval_secs: None,
                max_ticks: 5,
            })
        );
        assert!(parse_loop_arg("5m --forever").is_err());
        assert!(parse_loop_arg("check --times 0").is_err());
        assert!(parse_loop_arg("check --times nope").is_err());
        assert_eq!(parse_duration_token("0s"), None);
        // Found by the command-parser property test: a trailing multi-byte character
        // panicked in `split_at`.
        assert_eq!(parse_duration_token("¡"), None);
        assert_eq!(parse_duration_token("5é"), None);
        assert_eq!(
            parse_loop_arg("é check the build").ok().map(|_| ()),
            Some(())
        );
        assert_eq!(parse_duration_token("1d"), Some(86_400));
    }

    #[test]
    fn kanban_and_save_parsers_handle_all_variants() {
        assert_eq!(
            parse_kanban_arg(""),
            Ok(ParsedKanbanCmd::List { board: None })
        );
        assert_eq!(
            parse_kanban_arg("list sprint1"),
            Ok(ParsedKanbanCmd::List {
                board: Some("sprint1".to_owned())
            })
        );
        assert_eq!(
            parse_kanban_arg("create @coder Fix retry bug -- include unit test"),
            Ok(ParsedKanbanCmd::Create {
                target_bot: Some("coder".to_owned()),
                title: "Fix retry bug".to_owned(),
                body: "include unit test".to_owned(),
            })
        );
        assert_eq!(
            parse_kanban_arg("dispatch"),
            Ok(ParsedKanbanCmd::Dispatch { board: None })
        );
        assert!(parse_kanban_arg("create").is_err());
        assert!(parse_kanban_arg("unknown").is_err());

        assert_eq!(parse_export_format_arg(""), Some(ExportFormat::Markdown));
        assert_eq!(parse_export_format_arg("md"), Some(ExportFormat::Markdown));
        assert_eq!(parse_export_format_arg("JSON"), Some(ExportFormat::Json));
        assert_eq!(parse_export_format_arg("html"), Some(ExportFormat::Html));
        assert_eq!(parse_export_format_arg("pdf"), None);
    }

    #[test]
    fn multipart_builder_and_size_guards_format_valid_rfc7578_payloads() {
        let mut mp = MultipartBuilder::with_boundary("TESTBOUNDARY");
        mp.field("chat_id", "42")
            .field("caption", "Export ready")
            .file("document", "../bad\"name\r\n.md", "text/markdown", b"# hi");
        let (ct, body) = mp.finish();

        assert_eq!(ct, "multipart/form-data; boundary=TESTBOUNDARY");
        let text = String::from_utf8(body).expect("body should be UTF-8");
        assert!(text.contains(
            "--TESTBOUNDARY\r\nContent-Disposition: form-data; name=\"chat_id\"\r\n\r\n42\r\n"
        ));
        assert!(text.contains("filename=\".._bad_name.md\""));
        assert!(text.contains("Content-Type: text/markdown\r\n\r\n# hi\r\n"));
        assert!(text.ends_with("--TESTBOUNDARY--\r\n"));

        assert!(check_upload_size(1024, TELEGRAM_MAX_UPLOAD_BYTES).is_ok());
        assert!(
            check_upload_size(TELEGRAM_MAX_UPLOAD_BYTES + 1, TELEGRAM_MAX_UPLOAD_BYTES).is_err()
        );
        assert!(check_upload_size(DISCORD_MAX_UPLOAD_BYTES, DISCORD_MAX_UPLOAD_BYTES).is_ok());
        assert!(check_upload_size(DISCORD_MAX_UPLOAD_BYTES + 1, DISCORD_MAX_UPLOAD_BYTES).is_err());
        assert_eq!(DISCORD_MAX_UPLOAD_BYTES, 10 * 1024 * 1024);

        let file = DeliverableFile {
            id: "deliv_1".to_owned(),
            path: "/tmp/report.pdf".to_owned(),
            filename: "report.pdf".to_owned(),
            kind: DeliverableKind::Document,
            mime_type: "application/pdf".to_owned(),
            size_bytes: 30 * 1024 * 1024,
        };
        let fb = format_deliverable_fallback(&file, "file is 30.0 MB (limit 10.0 MB)");
        assert!(fb.contains("report.pdf"));
        assert!(fb.contains("30.0 MB"));
        assert!(fb.contains("/tmp/report.pdf"));
        assert_eq!(
            format_export_caption(ExportFormat::Markdown, 1),
            "Session export (markdown) · 1 secret redacted"
        );
        assert_eq!(
            format_export_caption(ExportFormat::Json, 3),
            "Session export (json) · 3 secrets redacted"
        );
    }

    #[test]
    fn format_recalled_memory_filters_out_invalidated_facts() {
        let active_hit: RecalledFact = serde_json::from_value(json!({
            "fact": {
                "id": Uuid::new_v4(),
                "bot_id": null,
                "subject": "user",
                "predicate": "prefers",
                "object": "Rust",
                "valid_from": "2026-12-06T00:00:00Z",
                "valid_until": null,
                "observed_at": "2026-12-06T00:00:00Z",
                "source_session_id": null,
                "source_seq": null,
                "epistemic": "confirmed",
                "base_salience": 1.0,
                "access_count": 3,
                "superseded_by": null,
                "invalidation_reason": null
            },
            "score": 0.92,
            "activation": 1.2,
            "hop_distance": 0
        }))
        .expect("active RecalledFact should deserialize");
        let expired_hit: RecalledFact = serde_json::from_value(json!({
            "fact": {
                "id": Uuid::new_v4(),
                "bot_id": null,
                "subject": "user",
                "predicate": "prefers",
                "object": "Python",
                "valid_from": "2026-12-05T00:00:00Z",
                "valid_until": "2026-12-06T00:00:00Z",
                "observed_at": "2026-12-05T00:00:00Z",
                "source_session_id": null,
                "source_seq": null,
                "epistemic": "inferred",
                "base_salience": 1.0,
                "access_count": 1,
                "superseded_by": null,
                "invalidation_reason": "superseded"
            },
            "score": 0.85,
            "activation": 0.8,
            "hop_distance": 1
        }))
        .expect("expired RecalledFact should deserialize");
        let hits = vec![active_hit, expired_hit];

        let plain = format_recalled_memory("language", &hits, false);
        assert!(plain.contains("Memory (1) for \"language\":"));
        assert!(plain.contains("user prefers Rust [confirmed]"));
        assert!(!plain.contains("Python"));

        let md = format_recalled_memory("language", &hits, true);
        assert!(md.contains("**Memory (1) for `language`:**"));
        assert!(md.contains("• **user** prefers Rust *(confirmed)*"));
        assert!(!md.contains("Python"));

        let empty = format_recalled_memory("nothing", &[], false);
        assert!(empty.contains("No active memory facts matched"));
    }

    #[test]
    fn inbound_attachment_helpers_preserve_filenames_and_classify_media_types() {
        let base = Path::new("/tmp/hespa-media-test");
        let dest = inbound_attachment_dest(base, "tg", Some("../Q4 \"report\".pdf"), "doc.bin");
        assert!(dest.starts_with(base));
        assert_eq!(
            dest.file_name().and_then(|s| s.to_str()),
            Some(".._Q4 _report_.pdf")
        );

        let pdf = build_attachment_from_download(&dest, 1024, Some("application/pdf"));
        assert!(matches!(
            pdf,
            Attachment::File { ref filename, ref media_type, size_bytes: 1024, .. }
                if filename == ".._Q4 _report_.pdf" && media_type == "application/pdf"
        ));

        let img_dest = inbound_attachment_dest(base, "dc", Some("screen.png"), "file.bin");
        let img = build_attachment_from_download(&img_dest, 2048, Some("image/png"));
        assert!(matches!(
            img,
            Attachment::Image { ref media_type, .. } if media_type == "image/png"
        ));

        // Unknown extension refines fallback MIME using platform-reported content_type.
        let custom_dest = inbound_attachment_dest(base, "dc", Some("data.custom"), "file.bin");
        let custom = build_attachment_from_download(
            &custom_dest,
            512,
            Some("application/vnd.custom+json; charset=utf-8"),
        );
        assert!(matches!(
            custom,
            Attachment::File { ref media_type, size_bytes: 512, .. }
                if media_type == "application/vnd.custom+json"
        ));
    }

    #[test]
    fn split_message_closes_and_reopens_fenced_code_blocks_safely() {
        let mut code = String::from("Intro paragraph.\n\n```rust\n");
        for i in 0..20 {
            code.push_str(&format!("let value_{i} = compute_something({i});\n"));
        }
        code.push_str("```\n\nTrailing summary.");

        let chunks = split_message(&code, 120);
        assert!(
            chunks.len() >= 3,
            "expected multiple chunks, got {}",
            chunks.len()
        );
        for (idx, chunk) in chunks.iter().enumerate() {
            assert!(
                chunk.chars().count() <= 120,
                "chunk {idx} exceeded max_chars: {}",
                chunk.chars().count()
            );
            assert!(
                scan_fence_state(chunk, None).is_none(),
                "chunk {idx} left an unclosed code fence:\n{chunk}"
            );
        }
        assert!(chunks[0].trim_end().ends_with("```"));
        assert!(chunks[1].starts_with("```rust\n"));
        assert!(
            chunks
                .last()
                .is_some_and(|c| c.contains("Trailing summary."))
        );
    }

    #[test]
    fn telegram_photo_fallback_rejects_svg_and_oversized_images() {
        assert!(should_send_telegram_as_photo(
            "chart.png",
            "image/png",
            1024
        ));
        assert!(should_send_telegram_as_photo(
            "photo.jpg",
            "image/jpeg",
            TELEGRAM_MAX_PHOTO_BYTES
        ));
        assert!(!should_send_telegram_as_photo(
            "huge.png",
            "image/png",
            TELEGRAM_MAX_PHOTO_BYTES + 1
        ));
        assert!(!should_send_telegram_as_photo(
            "diagram.svg",
            "image/svg+xml",
            512
        ));
        assert!(!should_send_telegram_as_photo(
            "vector.SVG",
            "application/octet-stream",
            512
        ));
    }

    #[test]
    fn clamp_retry_after_bounds_values_within_60s() {
        assert_eq!(clamp_retry_after_secs(None), Duration::from_secs(1));
        assert_eq!(clamp_retry_after_secs(Some(0.0)), Duration::from_secs(1));
        assert_eq!(clamp_retry_after_secs(Some(-5.0)), Duration::from_secs(1));
        assert_eq!(
            clamp_retry_after_secs(Some(f64::NAN)),
            Duration::from_secs(1)
        );
        assert_eq!(
            clamp_retry_after_secs(Some(0.05)),
            Duration::from_millis(250)
        );
        assert_eq!(
            clamp_retry_after_secs(Some(4.5)),
            Duration::from_millis(4500)
        );
        assert_eq!(clamp_retry_after_secs(Some(120.0)), Duration::from_secs(60));
    }

    #[test]
    fn collect_debouncer_merges_burst_messages_per_key_and_respects_window() {
        let mut debouncer: CollectDebouncer<String> = CollectDebouncer::new(500);
        assert!(debouncer.is_enabled());
        assert!(debouncer.is_empty());

        let t0 = Instant::now();
        debouncer.push("chan-1".to_owned(), "First part".to_owned(), vec![], t0);
        debouncer.push(
            "chan-1".to_owned(),
            "Second part".to_owned(),
            vec![Attachment::from_path("/tmp/a.png".to_owned(), 100)],
            t0 + Duration::from_millis(200),
        );
        debouncer.push(
            "chan-2".to_owned(),
            "Other channel".to_owned(),
            vec![],
            t0 + Duration::from_millis(100),
        );

        // At t0 + 620ms: chan-2 (last=100ms, +500ms=600ms) is ready; chan-1 (last=200ms, +500ms=700ms) is not.
        let ready1 = debouncer.drain_ready(t0 + Duration::from_millis(620));
        assert_eq!(ready1.len(), 1);
        assert_eq!(ready1[0].0, "chan-2");
        assert_eq!(ready1[0].1, "Other channel");

        // At t0 + 750ms: chan-1 flushes merged text + attachment.
        let ready2 = debouncer.drain_ready(t0 + Duration::from_millis(750));
        assert_eq!(ready2.len(), 1);
        assert_eq!(ready2[0].0, "chan-1");
        assert_eq!(ready2[0].1, "First part\n\nSecond part");
        assert_eq!(ready2[0].2.len(), 1);
        assert!(debouncer.is_empty());
    }

    #[test]
    fn format_pairing_reply_matches_host_cli_syntax() {
        assert_eq!(
            format_pairing_reply(ChannelKind::Slack, "ABCD2345"),
            "Pairing required. Approve on host: hespa pairing approve slack ABCD2345"
        );
        assert_eq!(
            format_pairing_reply(ChannelKind::Telegram, "WXYZ6789"),
            "Pairing required. Approve on host: hespa pairing approve telegram WXYZ6789"
        );
    }

    #[test]
    fn format_task_event_renders_compact_lines_and_skips_subagent_steps() {
        let started =
            |subagent_type: Option<&str>, task_type: &str, bg: bool| EventPayload::TaskStarted {
                task_id: "t1".to_owned(),
                tool_use_id: None,
                task_type: task_type.to_owned(),
                description: "List and read txt files".to_owned(),
                subagent_type: subagent_type.map(str::to_owned),
                is_backgrounded: bg,
            };
        assert_eq!(
            format_task_event(&started(Some("Explore"), "local_agent", false), true).as_deref(),
            Some("Subagent `Explore` started: List and read txt files")
        );
        assert_eq!(
            format_task_event(&started(Some("Explore"), "local_agent", true), false).as_deref(),
            Some("Subagent Explore started in background: List and read txt files")
        );
        assert_eq!(
            format_task_event(&started(None, "local_bash", true), true).as_deref(),
            Some("Background task started: List and read txt files")
        );
        assert_eq!(
            format_task_event(&started(None, "local_agent", false), true).as_deref(),
            Some("Subagent started: List and read txt files")
        );

        let long = "x".repeat(500);
        let finished = EventPayload::TaskFinished {
            task_id: "t1".to_owned(),
            tool_use_id: None,
            status: "completed".to_owned(),
            summary: format!("\n{long}\nsecond line"),
            output_file: None,
            usage: Default::default(),
        };
        let line = format_task_event(&finished, true).unwrap();
        assert!(line.starts_with("Task finished (completed): xxx"));
        assert!(line.ends_with('…'));
        assert!(!line.contains('\n'));
        assert_eq!(
            line.chars().count(),
            "Task finished (completed): ".len() + 201
        );

        let bare = EventPayload::TaskFinished {
            task_id: "t2".to_owned(),
            tool_use_id: None,
            status: "killed".to_owned(),
            summary: String::new(),
            output_file: None,
            usage: Default::default(),
        };
        assert_eq!(
            format_task_event(&bare, false).as_deref(),
            Some("Task finished (killed)")
        );

        // Subagent steps and live progress are never sent.
        for silent in [
            EventPayload::SubagentActivity {
                parent_tool_use_id: "toolu_agent".to_owned(),
                event: Box::new(EventPayload::AssistantText {
                    text: "subagent answer".to_owned(),
                    thinking_duration_ms: None,
                }),
            },
            EventPayload::TaskProgress {
                task_id: "t1".to_owned(),
                tool_use_id: None,
                description: "Running".to_owned(),
                last_tool_name: None,
                usage: Default::default(),
            },
            EventPayload::BackgroundTasksChanged {
                active_count: 1,
                tasks: Vec::new(),
            },
        ] {
            assert!(format_task_event(&silent, true).is_none());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn deliverable_upload_refuses_symlink_swapped_after_registration() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let report = root.join("report.pdf");
        std::fs::write(&report, b"%PDF ok").unwrap();
        let registered = report.to_string_lossy().into_owned();
        assert_eq!(
            read_registered_deliverable(&registered).await.unwrap(),
            b"%PDF ok"
        );

        let secret = root.join("secret.key");
        std::fs::write(&secret, b"top-secret").unwrap();
        std::fs::remove_file(&report).unwrap();
        std::os::unix::fs::symlink(&secret, &report).unwrap();
        let err = read_registered_deliverable(&registered).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn chat_router_resolves_bot_session_pin_and_inbox_targets() {
        use route_fixtures::route;
        let tg = ChannelKind::Telegram;
        let mut router = ChatRouter::new(
            tg,
            vec![
                route(tg, "-500", None, Some("research"), Some("Weekly"), false),
                route(tg, "-500", Some("7"), Some("ops"), Some("main"), false),
                route(tg, "-600", None, None, Some("main"), true),
                route(tg, "999", None, None, None, true),
                route(
                    ChannelKind::Slack,
                    "-500",
                    None,
                    Some("slackbot"),
                    None,
                    true,
                ),
            ],
        );
        assert_eq!(router.default_bot("-500", "coder"), "research");
        assert_eq!(
            router.session_pin("-500", "research").as_deref(),
            Some("Weekly")
        );
        // The pin belongs to the routed bot; an explicit `@other` keeps its own default.
        assert_eq!(router.session_pin("-500", "coder"), None);
        router.note_sender("-500", Some("7"));
        assert_eq!(router.default_bot("-500", "coder"), "ops");
        assert_eq!(router.session_pin("-500", "ops").as_deref(), Some("main"));
        router.note_sender("-500", Some("8"));
        assert_eq!(router.default_bot("-500", "coder"), "research");
        // Route without a bot: default bot stays, pin applies to whichever bot answers.
        assert_eq!(router.default_bot("-600", "coder"), "coder");
        assert_eq!(router.session_pin("-600", "coder").as_deref(), Some("main"));
        assert_eq!(router.default_bot("42", "coder"), "coder");
        // Inbox routes: only allowlisted chats, Slack routes ignored.
        assert_eq!(
            router.inbox_targets(&[42_i64, -600, -500]),
            Some(vec![-600])
        );
        let none = ChatRouter::new(tg, Vec::new());
        assert_eq!(none.inbox_targets(&[42_i64]), None);
    }

    #[test]
    fn pick_session_prefers_selection_then_pin_then_main() {
        use route_fixtures::session;
        let bot_id = Uuid::new_v4();
        let main = session(bot_id, "main", "Main");
        let weekly = session(bot_id, "thread", "Weekly Report");
        let mut archived = session(bot_id, "thread", "Old");
        archived.archived = true;
        let other = session(bot_id, "thread", "Other");
        let sessions = vec![
            weekly.clone(),
            main.clone(),
            archived.clone(),
            other.clone(),
        ];
        let pick = |active: Option<Uuid>, pin: Option<&str>| {
            pick_session(&sessions, active, pin).map(|s| s.id)
        };
        assert_eq!(pick(None, None), Some(main.id));
        assert_eq!(pick(None, Some("main")), Some(main.id));
        assert_eq!(pick(None, Some("weekly report")), Some(weekly.id));
        assert_eq!(pick(None, Some(&other.id.to_string())), Some(other.id));
        assert_eq!(pick(None, Some("old")), Some(archived.id));
        assert_eq!(pick(None, Some("missing")), Some(main.id));
        assert_eq!(pick(Some(other.id), Some("weekly report")), Some(other.id));
        // A stale selection falls through to the pin.
        assert_eq!(
            pick(Some(Uuid::new_v4()), Some("weekly report")),
            Some(weekly.id)
        );
    }

    #[test]
    fn hub_targets_need_a_host_part() {
        assert_eq!(
            hub_target("coder@mini").map(|t| t.to_string()),
            Some("coder@mini".to_owned())
        );
        assert!(hub_target("coder").is_none());
        let target = hub_target("coder@mini").unwrap_or_else(|| unreachable!());
        assert!(
            hub_ack(&target, false)
                .unwrap_or_default()
                .contains("@coder@mini")
        );
        assert!(hub_ack(&target, true).is_err());
        match hub_send_frame(&target, " hi ", ChannelKind::Telegram, "42") {
            hespa_proto::ClientFrame::HubSend {
                target,
                text,
                origin,
            } => {
                assert_eq!(target, "coder@mini");
                assert_eq!(text, "hi");
                assert_eq!(
                    origin.map(|o| o.to_string()).as_deref(),
                    Some("telegram:42")
                );
            }
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod voice_tests {
    use super::*;
    use hespa_proto::{VoiceBackend, VoiceConfig};

    fn file(path: &Path, media_type: &str) -> Attachment {
        Attachment::File {
            path: path.display().to_string(),
            filename: path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("f")
                .to_owned(),
            media_type: media_type.to_owned(),
            size_bytes: 4,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn inbound_audio_is_transcribed_echoed_and_dropped() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let stt = tmp.path().join("stt");
        std::fs::write(&stt, "#!/bin/sh\necho 'deploy the staging branch'\n").unwrap();
        std::fs::set_permissions(&stt, std::fs::Permissions::from_mode(0o755)).unwrap();
        let audio = tmp.path().join("voice.ogg");
        let doc = tmp.path().join("notes.pdf");
        std::fs::write(&audio, b"OggS").unwrap();
        std::fs::write(&doc, b"%PDF").unwrap();
        let voice = hespa_voice::Transcriber::new(VoiceConfig {
            command: Some(stt.display().to_string()),
            ..VoiceConfig::default()
        })
        .with_search_path("");

        let out = transcribe_inbound_audio(
            &voice,
            "@ops",
            vec![file(&audio, "audio/ogg"), file(&doc, "application/pdf")],
        )
        .await;
        assert_eq!(out.text, "@ops\ndeploy the staging branch");
        assert_eq!(out.notices, vec!["Heard: deploy the staging branch"]);
        assert_eq!((out.audio, out.transcribed), (1, 1));
        assert_eq!(
            out.attachments.len(),
            1,
            "the PDF stays, the audio is replaced"
        );

        // Echo off: no notice.
        let quiet = hespa_voice::Transcriber::new(VoiceConfig {
            command: Some(stt.display().to_string()),
            echo_transcript: false,
            ..VoiceConfig::default()
        });
        let out = transcribe_inbound_audio(&quiet, "", vec![file(&audio, "audio/ogg")]).await;
        assert!(out.notices.is_empty());
        assert_eq!(out.text, "deploy the staging branch");
    }

    #[tokio::test]
    async fn inbound_audio_without_backend_is_forwarded_with_a_hint() {
        let tmp = tempfile::tempdir().unwrap();
        let audio = tmp.path().join("memo.m4a");
        std::fs::write(&audio, b"m4a").unwrap();
        let none = hespa_voice::Transcriber::default().with_search_path("");
        let out = transcribe_inbound_audio(&none, "hi", vec![file(&audio, "audio/mp4")]).await;
        assert_eq!(out.attachments.len(), 1);
        assert_eq!(out.text, "hi");
        assert_eq!(out.notices.len(), 1);
        assert!(
            out.notices[0].contains("not available"),
            "{:?}",
            out.notices
        );

        let off = hespa_voice::Transcriber::new(VoiceConfig {
            backend: VoiceBackend::Off,
            ..VoiceConfig::default()
        });
        let out = transcribe_inbound_audio(&off, "hi", vec![file(&audio, "audio/mp4")]).await;
        assert!(out.notices.is_empty());
        assert_eq!(out.attachments.len(), 1);
    }
}

// ── Platform status for the channel status view (Telegram / Discord / Slack) ─────────────

/// How often [`spawn_status_reporter`] checks for a changed platform status.
pub(crate) const STATUS_REPORT_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug)]
struct PlatformStatusInner {
    channel: hespa_proto::ChannelKind,
    state: hespa_proto::ChannelState,
    account: Option<String>,
    detail: Option<String>,
    outbound_pending: usize,
    last_inbound_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Daemon WebSocket up (reports are only sent then).
    ws_connected: bool,
    last_sent: Option<hespa_proto::ChannelStatusReport>,
}

/// Shared, cheaply clonable platform status of a bridge: the platform connection (polling,
/// Gateway, Socket Mode), the last platform error, the last inbound message and the outbound
/// queue size. Bridge tasks update it; [`spawn_status_reporter`] sends changes to the daemon
/// (`report_channel_status`), so `hespa channels` shows every channel the same way.
#[derive(Debug, Clone)]
pub(crate) struct PlatformStatus {
    inner: std::sync::Arc<std::sync::Mutex<PlatformStatusInner>>,
}

impl PlatformStatus {
    pub(crate) fn new(channel: hespa_proto::ChannelKind) -> Self {
        Self {
            inner: std::sync::Arc::new(std::sync::Mutex::new(PlatformStatusInner {
                channel,
                state: hespa_proto::ChannelState::Starting,
                account: None,
                detail: None,
                outbound_pending: 0,
                last_inbound_at: None,
                ws_connected: false,
                last_sent: None,
            })),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut PlatformStatusInner) -> R) -> R {
        let mut guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        f(&mut guard)
    }

    /// The platform connection is up.
    pub(crate) fn connected(&self) {
        self.with(|s| {
            s.state = hespa_proto::ChannelState::Connected;
            s.detail = None;
        });
    }

    /// The platform connection failed and is being retried (`detail` = last error).
    pub(crate) fn degraded(&self, detail: impl Into<String>) {
        let detail = truncate_chars(&detail.into(), 300);
        self.with(|s| {
            s.state = hespa_proto::ChannelState::Degraded;
            s.detail = Some(detail);
        });
    }

    /// The bridge gave up (e.g. a fatal Gateway close code).
    pub(crate) fn failed(&self, detail: impl Into<String>) {
        let detail = truncate_chars(&detail.into(), 300);
        self.with(|s| {
            s.state = hespa_proto::ChannelState::Failed;
            s.detail = Some(detail);
        });
    }

    /// The platform account the bridge runs as (bot name / id).
    pub(crate) fn set_account(&self, account: impl Into<String>) {
        let account = account.into();
        self.with(|s| s.account = Some(account).filter(|a| !a.trim().is_empty()));
    }

    /// An authorized inbound message arrived now.
    pub(crate) fn note_inbound(&self) {
        self.with(|s| s.last_inbound_at = Some(chrono::Utc::now()));
    }

    /// Messages waiting in the durable outbound queue.
    pub(crate) fn set_outbound_pending(&self, pending: usize) {
        self.with(|s| s.outbound_pending = pending);
    }

    /// The daemon WebSocket connected or dropped. A new connection re-sends the full status.
    pub(crate) fn set_ws_connected(&self, connected: bool) {
        self.with(|s| {
            s.ws_connected = connected;
            s.last_sent = None;
        });
    }

    /// The `report_channel_status` frame to send, if the daemon is connected and the status
    /// changed since the last report.
    pub(crate) fn take_report(&self) -> Option<ClientFrame> {
        self.with(|s| {
            if !s.ws_connected {
                return None;
            }
            let report = hespa_proto::ChannelStatusReport {
                channel: s.channel,
                state: s.state,
                account: s.account.clone(),
                detail: s.detail.clone(),
                outbound_pending: s.outbound_pending,
                last_inbound_at: s.last_inbound_at,
            };
            if s.last_sent.as_ref() == Some(&report) {
                return None;
            }
            s.last_sent = Some(report.clone());
            Some(ClientFrame::ReportChannelStatus { report })
        })
    }
}

/// Sends [`PlatformStatus`] changes to the daemon every [`STATUS_REPORT_INTERVAL`].
pub(crate) fn spawn_status_reporter(
    status: PlatformStatus,
    ws_out_tx: tokio::sync::mpsc::Sender<ClientFrame>,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(STATUS_REPORT_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = tick.tick() => {
                    if let Some(frame) = status.take_report()
                        && ws_out_tx.send(frame).await.is_err()
                    {
                        break;
                    }
                }
            }
        }
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod platform_status_tests {
    use super::*;
    use hespa_proto::{ChannelKind, ChannelState};

    fn report(frame: Option<ClientFrame>) -> hespa_proto::ChannelStatusReport {
        match frame {
            Some(ClientFrame::ReportChannelStatus { report }) => report,
            other => panic!("expected a status report, got {other:?}"),
        }
    }

    #[test]
    fn reports_only_changes_and_only_while_the_daemon_is_connected() {
        let status = PlatformStatus::new(ChannelKind::Telegram);
        status.connected();
        assert!(status.take_report().is_none(), "daemon not connected yet");

        status.set_ws_connected(true);
        let first = report(status.take_report());
        assert_eq!(first.channel, ChannelKind::Telegram);
        assert_eq!(first.state, ChannelState::Connected);
        assert!(status.take_report().is_none(), "unchanged");

        status.set_account("@hespa_bot");
        status.degraded("getUpdates: 502 Bad Gateway");
        status.set_outbound_pending(3);
        status.note_inbound();
        let changed = report(status.take_report());
        assert_eq!(changed.state, ChannelState::Degraded);
        assert_eq!(changed.account.as_deref(), Some("@hespa_bot"));
        assert_eq!(
            changed.detail.as_deref(),
            Some("getUpdates: 502 Bad Gateway")
        );
        assert_eq!(changed.outbound_pending, 3);
        assert!(changed.last_inbound_at.is_some());

        // A daemon reconnect re-sends the full status once.
        status.set_ws_connected(false);
        assert!(status.take_report().is_none());
        status.set_ws_connected(true);
        assert_eq!(report(status.take_report()).state, ChannelState::Degraded);
        status.connected();
        let ok = report(status.take_report());
        assert_eq!((ok.state, ok.detail), (ChannelState::Connected, None));
    }
}

#[cfg(test)]
pub(crate) mod daemon_ws_tests {
    use super::*;

    /// A fake daemon for supervisor shutdown tests: records the `type` of every client frame
    /// (and `close` for a close frame) until the connection ends. Returns `(ws_url, records)`.
    pub(crate) async fn recording_daemon() -> (String, tokio::task::JoinHandle<Vec<String>>) {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let mut seen = Vec::new();
            while let Some(Ok(msg)) = ws.next().await {
                match msg {
                    Message::Text(txt) => {
                        let value: Value = serde_json::from_str(txt.as_str()).unwrap();
                        seen.push(value["type"].as_str().unwrap_or_default().to_owned());
                    }
                    Message::Close(_) => seen.push("close".to_owned()),
                    _ => {}
                }
            }
            seen
        });
        (url, task)
    }

    /// The last two records of a supervisor shutdown test: the frame queued right before
    /// shutdown must arrive, followed by the close handshake.
    pub(crate) fn tail(seen: &[String]) -> Vec<&str> {
        let mut tail: Vec<&str> = seen.iter().rev().take(2).map(String::as_str).collect();
        tail.reverse();
        tail
    }

    /// A daemon answer the bridge never read must not turn the bridge's close into a TCP reset
    /// that discards the bridge's last frames before the daemon read them.
    #[tokio::test]
    async fn closing_the_daemon_socket_delivers_frames_the_daemon_has_not_read_yet() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let (answered_tx, answered) = tokio::sync::oneshot::channel();
        let daemon = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let mut texts = Vec::new();
            if let Some(Ok(Message::Text(txt))) = ws.next().await {
                texts.push(txt.to_string());
            }
            // The answer reaches the bridge, which never reads it; the daemon is slow and only
            // reads on once the bridge sent its last frame and closed.
            let _ = ws.send(Message::Text("hello_ack".into())).await;
            let _ = answered_tx.send(());
            tokio::time::sleep(Duration::from_millis(200)).await;
            while let Some(Ok(msg)) = ws.next().await {
                if let Message::Text(txt) = msg {
                    texts.push(txt.to_string());
                }
            }
            texts
        });

        let (mut ws, _) = connect_daemon_ws(&url, None).await.unwrap();
        ws.send(Message::Text("hello".into())).await.unwrap();
        answered.await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        // A frame the daemon does not answer (its ACK is delayed), then the last frame right after.
        ws.send(Message::Text("ping".into())).await.unwrap();
        ws.send(Message::Text("failed".into())).await.unwrap();
        close_daemon_ws(&mut ws).await;
        drop(ws);

        let texts = tokio::time::timeout(Duration::from_secs(5), daemon)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(texts, ["hello", "ping", "failed"]);
    }
}
