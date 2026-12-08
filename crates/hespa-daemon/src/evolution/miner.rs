//! Deterministic Trace Friction Miner (Layer A — 0 LLM tokens).
//!
//! Scans durable session event logs in `hespa.db` to extract concrete,
//! high-precision friction episodes with recovery context:
//! - Tool errors followed by recovery (`ToolErrorRecovery` / `RepeatedToolError`)
//! - Quality gate failures followed by recovery (`GateFailureRecovery`)
//! - Explicit user corrections immediately following an `AssistantText` (`UserCorrection`)

use std::collections::HashMap;

use chrono::Utc;
use hespa_proto::{EventPayload, FrictionEpisode, FrictionKind, GoalStatus, SessionEvent};
use uuid::Uuid;

use super::{compact_whitespace, stable_hash_hex, truncate_chars};
use crate::manager::{ManagerError, SessionManager};

const MAX_SNIPPET_CHARS: usize = 320;

/// Conservative, high-precision user correction cues (English & German).
const USER_CORRECTION_CUES: &[&str] = &[
    "no, use ",
    "don't use ",
    "do not use ",
    "instead use ",
    "use instead",
    "stop using ",
    "never use ",
    "wrong, ",
    "nein, nutz",
    "nein, benutz",
    "bitte nicht ",
    "nicht benutzen",
];

fn matches_user_correction(text: &str) -> bool {
    let lower = compact_whitespace(text).to_ascii_lowercase();
    USER_CORRECTION_CUES.iter().any(|cue| lower.contains(cue))
}

fn is_gate_failure_detail(status: GoalStatus, detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    let mentions_gate = lower.contains("gate");
    let mentions_failure = lower.contains("fail")
        || lower.contains("error")
        || lower.contains("rejected")
        || lower.contains("exit");
    (mentions_gate && mentions_failure)
        || (status == GoalStatus::Failed && !detail.trim().is_empty())
}

fn is_gate_recovery_detail(status: GoalStatus, detail: &str) -> bool {
    if status == GoalStatus::Achieved {
        return true;
    }
    let lower = detail.to_ascii_lowercase();
    (lower.contains("gate") && (lower.contains("pass") || lower.contains("ok")))
        || lower.contains("auto-continuing")
}

/// Pure deterministic trace miner over a single session's chronological durable events.
pub fn mine_session_events(
    bot_id: Uuid,
    session_id: Uuid,
    events: &[SessionEvent],
) -> Vec<FrictionEpisode> {
    let mut tool_names: HashMap<String, String> = HashMap::new();
    let mut tool_error_counts: HashMap<String, u32> = HashMap::new();

    // Pre-pass: map tool_use_id -> tool_name and count errors per tool across the session
    // so tools with >= 2 errors in the session are classified as RepeatedToolError.
    for ev in events {
        match &ev.payload {
            EventPayload::ToolCall {
                tool_use_id,
                tool_name,
                ..
            } => {
                tool_names.insert(tool_use_id.clone(), tool_name.clone());
            }
            EventPayload::ToolResult {
                tool_use_id,
                is_error: true,
                ..
            } => {
                let name = tool_names
                    .get(tool_use_id)
                    .cloned()
                    .unwrap_or_else(|| "unknown_tool".to_owned());
                *tool_error_counts.entry(name).or_insert(0) += 1;
            }
            _ => {}
        }
    }

    let now = Utc::now();
    // Dedup within this session by fingerprint -> index in `out`.
    let mut out: Vec<FrictionEpisode> = Vec::new();
    let mut seen_idx: HashMap<String, usize> = HashMap::new();

    let mut push_episode = |kind: FrictionKind,
                            fingerprint: String,
                            tool_name: Option<String>,
                            error_summary: String,
                            recovery_summary: String| {
        if let Some(&idx) = seen_idx.get(&fingerprint) {
            if let Some(existing) = out.get_mut(idx) {
                existing.occurrences = existing.occurrences.saturating_add(1);
                if existing.recovery_summary.is_empty() && !recovery_summary.is_empty() {
                    existing.recovery_summary = recovery_summary;
                }
            }
        } else {
            let idx = out.len();
            seen_idx.insert(fingerprint.clone(), idx);
            out.push(FrictionEpisode {
                id: Uuid::new_v4(),
                bot_id,
                session_id,
                kind,
                fingerprint,
                tool_name,
                error_summary,
                recovery_summary,
                occurrences: 1,
                mined_at: now,
                consumed: false,
            });
        }
    };

    // Pending tool errors waiting for recovery: tool_name -> error_summary.
    let mut pending_tool_errors: HashMap<String, String> = HashMap::new();
    // Pending gate failure waiting for recovery.
    let mut pending_gate_error: Option<String> = None;
    // Last assistant text seen (cleared after user message).
    let mut last_assistant_text: Option<String> = None;

    for ev in events {
        match &ev.payload {
            EventPayload::ToolCall {
                tool_use_id,
                tool_name,
                ..
            } => {
                tool_names.insert(tool_use_id.clone(), tool_name.clone());
            }
            EventPayload::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => {
                let name = tool_names
                    .get(tool_use_id)
                    .cloned()
                    .unwrap_or_else(|| "unknown_tool".to_owned());
                if *is_error {
                    let snippet = truncate_chars(&compact_whitespace(content), MAX_SNIPPET_CHARS);
                    let err_text = if snippet.is_empty() {
                        format!("Tool `{name}` returned an error")
                    } else {
                        snippet
                    };
                    pending_tool_errors.insert(name, err_text);
                } else if let Some(err_summary) = pending_tool_errors.remove(&name) {
                    let count = tool_error_counts.get(&name).copied().unwrap_or(1);
                    let kind = if count >= 2 {
                        FrictionKind::RepeatedToolError
                    } else {
                        FrictionKind::ToolErrorRecovery
                    };
                    let norm = format!(
                        "{}|{}",
                        name.to_ascii_lowercase(),
                        err_summary.to_ascii_lowercase()
                    );
                    let fp = format!(
                        "tool:{}:{}",
                        name.to_ascii_lowercase(),
                        stable_hash_hex(&norm)
                    );
                    let rec = truncate_chars(&compact_whitespace(content), MAX_SNIPPET_CHARS);
                    let recovery_summary = if rec.is_empty() {
                        format!("Tool `{name}` succeeded on subsequent call")
                    } else {
                        rec
                    };
                    push_episode(kind, fp, Some(name), err_summary, recovery_summary);
                }
            }
            EventPayload::GoalStatusChanged { status, detail, .. } => {
                if is_gate_failure_detail(*status, detail) {
                    pending_gate_error = Some(truncate_chars(
                        &compact_whitespace(detail),
                        MAX_SNIPPET_CHARS,
                    ));
                } else if is_gate_recovery_detail(*status, detail)
                    && let Some(err_summary) = pending_gate_error.take()
                {
                    let fp = format!(
                        "gate:{}",
                        stable_hash_hex(&err_summary.to_ascii_lowercase())
                    );
                    let recovery_summary =
                        truncate_chars(&compact_whitespace(detail), MAX_SNIPPET_CHARS);
                    push_episode(
                        FrictionKind::GateFailureRecovery,
                        fp,
                        None,
                        err_summary,
                        recovery_summary,
                    );
                }
            }
            EventPayload::AssistantText { text, .. } => {
                let compact = compact_whitespace(text);
                if !compact.is_empty() {
                    last_assistant_text = Some(truncate_chars(&compact, MAX_SNIPPET_CHARS));
                }
            }
            EventPayload::UserMessage { text, .. } => {
                if let Some(prev_assistant) = last_assistant_text.take()
                    && matches_user_correction(text)
                {
                    let correction = truncate_chars(&compact_whitespace(text), MAX_SNIPPET_CHARS);
                    let fp = format!(
                        "user_corr:{}",
                        stable_hash_hex(&correction.to_ascii_lowercase())
                    );
                    push_episode(
                        FrictionKind::UserCorrection,
                        fp,
                        None,
                        format!("Prior assistant response: {prev_assistant}"),
                        correction,
                    );
                }
            }
            EventPayload::TurnComplete {
                is_error: false,
                result_text,
                ..
            } => {
                let turn_recovery = result_text
                    .as_deref()
                    .map(compact_whitespace)
                    .filter(|s| !s.is_empty())
                    .map(|s| truncate_chars(&s, MAX_SNIPPET_CHARS))
                    .unwrap_or_else(|| "Recovered and completed turn cleanly".to_owned());

                let drained: Vec<(String, String)> = pending_tool_errors.drain().collect();
                for (name, err_summary) in drained {
                    let count = tool_error_counts.get(&name).copied().unwrap_or(1);
                    let kind = if count >= 2 {
                        FrictionKind::RepeatedToolError
                    } else {
                        FrictionKind::ToolErrorRecovery
                    };
                    let norm = format!(
                        "{}|{}",
                        name.to_ascii_lowercase(),
                        err_summary.to_ascii_lowercase()
                    );
                    let fp = format!(
                        "tool:{}:{}",
                        name.to_ascii_lowercase(),
                        stable_hash_hex(&norm)
                    );
                    push_episode(kind, fp, Some(name), err_summary, turn_recovery.clone());
                }

                if let Some(err_summary) = pending_gate_error.take() {
                    let fp = format!(
                        "gate:{}",
                        stable_hash_hex(&err_summary.to_ascii_lowercase())
                    );
                    push_episode(
                        FrictionKind::GateFailureRecovery,
                        fp,
                        None,
                        err_summary,
                        turn_recovery,
                    );
                }
            }
            _ => {}
        }
    }

    out
}

impl SessionManager {
    /// Deterministically mines persisted session events (0 LLM tokens) for `bot_id`
    /// (or all bots if `None`), upserting deduplicated episodes into `evolution_episodes`.
    pub fn mine_friction(
        &self,
        bot_id: Option<Uuid>,
    ) -> Result<Vec<FrictionEpisode>, ManagerError> {
        let bots = match bot_id {
            Some(bid) => vec![self.store.get_bot(bid)?],
            None => self.store.list_bots()?,
        };

        let mut upserted = Vec::new();
        for bot in bots {
            let sessions = self.store.list_sessions(bot.id)?;
            for session in sessions {
                let events = self.store.replay_events(session.id, 0)?;
                if events.is_empty() {
                    continue;
                }
                let episodes = mine_session_events(bot.id, session.id, &events);
                for ep in episodes {
                    let saved = self.store.upsert_evolution_episode(&ep)?;
                    upserted.push(saved);
                }
            }
        }

        self.broadcast_evolution_summary();
        Ok(upserted)
    }
}
