//! Recurring Session Loops (`/loop`) with fixed intervals OR self-paced
//! exponential backoff (`60s -> 120s -> 240s -> 480s -> 900s`).

use std::sync::{Arc, Weak};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hespa_proto::{EventPayload, LoopStatus, SessionLoop};
use tracing::{debug, warn};

use crate::hooks::sha256_hex;
use crate::manager::{DaemonBroadcast, SessionManager};

const LOOP_TICK_POLL_SECS: u64 = 5;

/// Self-paced exponential backoff schedule when reply hash is unchanged.
pub const BACKOFF_STEPS_SECS: &[u64] = &[60, 120, 240, 480, 900];

/// Computes the next delay in seconds for self-paced adaptive backoff.
/// - If the reply changed, snaps immediately back to `60s`.
/// - If unchanged, advances to the next tier in `60 -> 120 -> 240 -> 480 -> 900`.
pub fn next_adaptive_delay(current_delay_secs: u64, reply_changed: bool) -> u64 {
    if reply_changed {
        return BACKOFF_STEPS_SECS[0];
    }
    for &step in BACKOFF_STEPS_SECS {
        if step > current_delay_secs {
            return step;
        }
    }
    *BACKOFF_STEPS_SECS.last().unwrap_or(&900)
}

/// Computes a deterministic hash over whitespace-normalized reply text for change detection.
pub fn hash_loop_reply(reply_text: &str) -> String {
    let normalized = reply_text.split_whitespace().collect::<Vec<_>>().join(" ");
    sha256_hex(normalized.as_bytes())
}

/// Returns `true` when the reply ends with or contains a standalone `LOOP_COMPLETE` marker.
pub fn has_loop_complete_marker(reply_text: &str) -> bool {
    let trimmed = reply_text.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.lines().any(|line| {
        let cleaned = line
            .trim()
            .trim_matches(|c: char| matches!(c, '`' | '*' | '_' | '.' | '!'));
        cleaned == "LOOP_COMPLETE" || cleaned.ends_with("LOOP_COMPLETE")
    })
}

/// Builds the prompt delivered on a loop tick.
pub fn build_loop_tick_prompt(lp: &SessionLoop) -> String {
    let cap_str = if lp.max_ticks == 0 {
        "∞".to_owned()
    } else {
        lp.max_ticks.to_string()
    };
    format!(
        "[Session Loop — tick {}/{cap_str}]\n{}\n\n\
         If the loop condition is finished and should stop, include `LOOP_COMPLETE` on its own line.",
        lp.ticks_fired, lp.prompt
    )
}

/// Spawns the background 5-second ticker for due `Active` session loops.
pub fn spawn_loop_ticker(weak_mgr: Weak<SessionManager>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(LOOP_TICK_POLL_SECS));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let Some(mgr) = weak_mgr.upgrade() else {
                break;
            };
            tick_due_loops(&mgr, Utc::now()).await;
        }
    });
}

/// Evaluates and dispatches all due `Active` session loops at `now`.
pub async fn tick_due_loops(mgr: &Arc<SessionManager>, now: DateTime<Utc>) {
    let due = match mgr.list_due_loops(now) {
        Ok(list) => list,
        Err(err) => {
            warn!(error = %err, "loop ticker failed querying due loops");
            return;
        }
    };

    for mut lp in due {
        if mgr.is_session_running(lp.session_id).await {
            debug!(session_id = %lp.session_id, "deferring loop tick while session is busy");
            continue;
        }

        if lp.max_ticks > 0 && lp.ticks_fired >= lp.max_ticks {
            lp.status = LoopStatus::Completed;
            lp.updated_at = now;
            if let Ok(saved) = mgr.update_session_loop_record(&lp) {
                mgr.broadcast(DaemonBroadcast::LoopUpdated(saved.session_id, Some(saved)));
            }
            continue;
        }

        lp.ticks_fired = lp.ticks_fired.saturating_add(1);
        let delay = i64::try_from(lp.current_delay_secs.max(5)).unwrap_or(60);
        lp.next_run_at = now + chrono::Duration::seconds(delay);
        lp.updated_at = now;

        let saved = match mgr.update_session_loop_record(&lp) {
            Ok(s) => s,
            Err(err) => {
                warn!(session_id = %lp.session_id, error = %err, "failed persisting loop tick");
                continue;
            }
        };

        if let Ok(sess) = mgr.get_session(saved.session_id) {
            let _ = mgr.record_event_quiet(
                saved.session_id,
                sess.bot_id,
                EventPayload::LoopTick {
                    tick: saved.ticks_fired,
                    max_ticks: saved.max_ticks,
                    detail: format!(
                        "Loop tick {} fired (next in {}s)",
                        saved.ticks_fired, saved.current_delay_secs
                    ),
                },
            );
        }
        mgr.broadcast(DaemonBroadcast::LoopUpdated(
            saved.session_id,
            Some(saved.clone()),
        ));

        let prompt = build_loop_tick_prompt(&saved);
        if let Err(err) = mgr.dispatch_loop_turn(saved.session_id, prompt).await {
            warn!(session_id = %saved.session_id, error = %err, "failed dispatching loop tick");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_backoff_escalates_and_resets_on_change() {
        assert_eq!(next_adaptive_delay(60, false), 120);
        assert_eq!(next_adaptive_delay(120, false), 240);
        assert_eq!(next_adaptive_delay(240, false), 480);
        assert_eq!(next_adaptive_delay(480, false), 900);
        assert_eq!(next_adaptive_delay(900, false), 900);
        // Any change snaps straight back to 60s.
        assert_eq!(next_adaptive_delay(900, true), 60);
        assert_eq!(next_adaptive_delay(240, true), 60);
    }

    #[test]
    fn loop_complete_marker_and_hash_normalization() {
        assert!(has_loop_complete_marker("Build is green.\nLOOP_COMPLETE"));
        assert!(!has_loop_complete_marker("Still building..."));
        assert_eq!(
            hash_loop_reply("Status:   green\n  0 errors"),
            hash_loop_reply("Status: green 0 errors")
        );
        assert_ne!(hash_loop_reply("0 errors"), hash_loop_reply("1 error"));
    }
}
