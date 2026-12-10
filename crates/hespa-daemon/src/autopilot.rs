//! Resilience of unattended runs (Kanban tasks, goals, jobs) across the things that
//! interrupt them overnight. Nothing here limits how much work runs; every mechanism
//! only decides how an interruption is recovered.
//!
//! - **Restart resume** (`[autopilot] resume_after_restart`): Kanban tasks still running
//!   and active goals get a continuation prompt after a daemon restart instead of being
//!   blocked. Idempotent (a queued continuation is never duplicated) and bounded by
//!   `max_restart_resumes` consecutive resumes per session.
//! - **Rate-limit sit-out** (`sit_out_rate_limits`): a turn that fails on an engine
//!   rate/usage limit parks its session until the reported reset (plus jitter) without
//!   consuming Kanban retries or goal turns, then continues automatically.
//! - **Turn watchdog** (`turn_stall_minutes`): an autonomous turn without engine events
//!   for N minutes is interrupted and continued; repeated stalls escalate to the inbox.
//! - **Worktree resources**: a port block, `COMPOSE_PROJECT_NAME` and a DB-name suffix per
//!   worktree, exported to the engine, gates, `worktree_setup` and `preview_cmd`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, NaiveTime, TimeZone, Utc};
use hespa_proto::{
    AutopilotConfig, AutopilotStop, AutopilotStopKind, EventPayload, GoalActionKind, GoalStatus,
    InboxMode, JobRunOutcome, KanbanStatus, ParkAction, ParkKind, RateLimitStatus, SessionGoal,
    SessionPark, SessionStatus,
};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::manager::{ActiveJobRun, DaemonBroadcast, ManagerError, SessionManager};
use crate::shell_exec::CommandOrigin;

/// How often parked sessions and stalled turns are checked.
const AUTOPILOT_TICK: Duration = Duration::from_secs(15);
/// Minimum wait after a reported reset time, so a resume never races the reset itself.
const MIN_PARK_SECS: i64 = 30;

/// In-memory autopilot state of the [`SessionManager`].
#[derive(Default)]
pub(crate) struct AutopilotState {
    config: RwLock<AutopilotConfig>,
    /// Latest `rejected` rate-limit report of the running turn, per session.
    turn_limits: Mutex<HashMap<Uuid, RateLimitStatus>>,
    /// Latest engine error message of the running turn, per session.
    turn_errors: Mutex<HashMap<Uuid, String>>,
    /// Sessions whose running turn the watchdog interrupted.
    watchdog_fired: Mutex<HashSet<Uuid>>,
    /// Consecutive watchdog stalls per session.
    stall_counts: Mutex<HashMap<Uuid, u32>>,
    /// Job runs whose turn was parked on a rate limit; they finish with the resumed turn.
    parked_job_runs: Mutex<HashMap<Uuid, ActiveJobRun>>,
    /// Boot recovery waiting for the config (`complete_startup`).
    boot: Mutex<Option<BootRecovery>>,
    /// Running `.hespa.toml` `preview_cmd` processes, by worktree path.
    previews: Mutex<HashMap<String, PreviewProcess>>,
}

/// What `recover_interrupted_on_boot` found.
#[derive(Debug, Default, Clone)]
pub(crate) struct BootRecovery {
    pub interrupted: Vec<(Uuid, Uuid)>,
    pub running_kanban: Vec<Uuid>,
}

/// Flags passed from turn completion to the goal/Kanban post-processing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TurnEndFlags {
    /// The session was parked on a rate limit: no goal turn, no Kanban retry consumed.
    pub parked: bool,
    /// The watchdog interrupted the turn and queued its own continuation.
    pub watchdog: bool,
}

impl TurnEndFlags {
    /// The turn's failure is already handled by the autopilot.
    pub const fn handled(self) -> bool {
        self.parked || self.watchdog
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

// =============================================================================
// Rate-limit classification (pure)
// =============================================================================

/// An engine turn that failed on a rate/usage limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitHit {
    /// When the engine said the limit resets, if it said so.
    pub resets_at: Option<DateTime<Utc>>,
    /// Short reason for notices.
    pub reason: String,
}

const RATE_LIMIT_NEEDLES: &[&str] = &[
    "usage limit",
    "rate limit",
    "rate_limit",
    "ratelimit",
    "too many requests",
    "quota exceeded",
    "exceeded your current quota",
    "resource_exhausted",
    "resource exhausted",
    "hit your limit",
    "session limit reached",
    "weekly limit",
];

/// Whether an engine error text reports a rate/usage limit.
pub fn looks_rate_limited(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    RATE_LIMIT_NEEDLES.iter().any(|n| t.contains(n)) || has_http_429(&t)
}

fn has_http_429(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut start = 0;
    while let Some(pos) = lower[start..].find("429") {
        let idx = start + pos;
        let before = idx.checked_sub(1).and_then(|i| bytes.get(i));
        let after = bytes.get(idx + 3);
        let bounded =
            !before.is_some_and(u8::is_ascii_digit) && !after.is_some_and(u8::is_ascii_digit);
        // Only a status code next to HTTP wording counts ("status 429", "API Error: 429",
        // "429 Too Many Requests"), never e.g. a line number.
        let window_before = lower.get(idx.saturating_sub(14)..idx).unwrap_or_default();
        let window_after = lower
            .get(idx + 3..(idx + 20).min(lower.len()))
            .unwrap_or_default();
        let near = |w: &str| {
            ["status", "http", "code", "error:", "error ", "too many"]
                .iter()
                .any(|k| w.contains(k))
        };
        if bounded && (near(window_before) || near(window_after)) {
            return true;
        }
        start = idx + 3;
    }
    false
}

/// Converts an engine epoch timestamp (seconds, or milliseconds) into UTC.
fn epoch_to_utc(raw: i64) -> Option<DateTime<Utc>> {
    let secs = if raw > 100_000_000_000 {
        raw / 1000
    } else {
        raw
    };
    Utc.timestamp_opt(secs, 0).single()
}

/// Extracts a reset time from engine limit messages:
/// `usage limit reached|1700000000`, `try again in 2 hours 13 minutes`,
/// `Please retry in 41.2s`, `resets 3pm`, `try again at 3:45 PM`.
pub fn parse_reset_from_text(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let lower = text.to_ascii_lowercase();
    // `…limit reached|<epoch>` (Claude Code).
    if let Some(pos) = lower.find('|') {
        let digits: String = lower[pos + 1..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if digits.len() >= 9
            && let Ok(raw) = digits.parse::<i64>()
            && let Some(t) = epoch_to_utc(raw)
        {
            return Some(t);
        }
    }
    for phrase in [
        "try again in",
        "retry in",
        "retry after",
        "resets in",
        "reset in",
        "available in",
        "wait",
    ] {
        if let Some(pos) = lower.find(phrase)
            && let Some(secs) = parse_duration_secs(&lower[pos + phrase.len()..])
        {
            return Some(now + chrono::Duration::seconds(secs));
        }
    }
    for phrase in [
        "try again at",
        "resets at",
        "reset at",
        "resets",
        "available at",
    ] {
        if let Some(pos) = lower.find(phrase)
            && let Some(t) = parse_clock_time(&lower[pos + phrase.len()..], now)
        {
            return Some(t);
        }
    }
    None
}

/// Parses a leading duration such as ` 2 hours 13 minutes`, ` 41.2s`, ` 1h30m`.
fn parse_duration_secs(rest: &str) -> Option<i64> {
    let mut total = 0f64;
    let mut seen = false;
    let mut chars = rest.trim_start().chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace() || *c == ',') {
            chars.next();
        }
        let mut num = String::new();
        while let Some(c) = chars.peek().copied() {
            if c.is_ascii_digit() || c == '.' {
                num.push(c);
                chars.next();
            } else {
                break;
            }
        }
        if num.is_empty() {
            // Allow "and" between components.
            let word: String = chars
                .clone()
                .take_while(char::is_ascii_alphabetic)
                .collect();
            if word == "and" && seen {
                for _ in 0..3 {
                    chars.next();
                }
                continue;
            }
            break;
        }
        let Ok(value) = num.parse::<f64>() else {
            break;
        };
        while chars.peek().is_some_and(|c| *c == ' ') {
            chars.next();
        }
        let unit: String = chars
            .clone()
            .take_while(char::is_ascii_alphabetic)
            .collect();
        let factor = match unit.as_str() {
            "d" | "day" | "days" => 86_400.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600.0,
            "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            "ms" => 0.001,
            _ => break,
        };
        for _ in 0..unit.len() {
            chars.next();
        }
        total += value * factor;
        seen = true;
    }
    #[allow(clippy::cast_possible_truncation)]
    (seen && total.is_finite() && total >= 0.0).then(|| total.ceil() as i64)
}

/// Parses a leading local clock time (`3pm`, `3:45 PM`, `15:00`) and returns its next
/// occurrence at or after `now` in the daemon's local timezone.
fn parse_clock_time(rest: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let s = rest.trim_start();
    let mut idx = 0;
    let bytes = s.as_bytes();
    let read_num = |from: usize| -> (Option<u32>, usize) {
        let mut end = from;
        while end < bytes.len() && bytes[end].is_ascii_digit() && end - from < 2 {
            end += 1;
        }
        (s.get(from..end).and_then(|d| d.parse().ok()), end)
    };
    let (hour, next) = read_num(idx);
    let mut hour = hour?;
    idx = next;
    let mut minute = 0;
    if bytes.get(idx) == Some(&b':') {
        let (m, next) = read_num(idx + 1);
        minute = m?;
        idx = next;
    }
    let tail = s.get(idx..).unwrap_or_default().trim_start();
    if tail.starts_with("pm") || tail.starts_with("p.m") {
        if hour < 12 {
            hour += 12;
        }
    } else if tail.starts_with("am") || tail.starts_with("a.m") {
        if hour == 12 {
            hour = 0;
        }
    } else if bytes.get(idx) != Some(&b':') && minute == 0 && !s[..idx].contains(':') {
        // A bare number ("resets 3") is too ambiguous.
        return None;
    }
    let time = NaiveTime::from_hms_opt(hour, minute, 0)?;
    let local_now = now.with_timezone(&Local);
    let mut day = local_now.date_naive();
    for _ in 0..2 {
        if let Some(candidate) = Local
            .from_local_datetime(&day.and_time(time))
            .earliest()
            .map(|t| t.with_timezone(&Utc))
            && candidate >= now
        {
            return Some(candidate);
        }
        day = day.succ_opt()?;
    }
    None
}

/// Decides whether a failed turn hit a rate/usage limit. `limit` is the latest
/// `rejected` rate-limit report of the turn; `texts` are its error/result messages.
pub fn classify_rate_limit(
    limit: Option<&RateLimitStatus>,
    texts: &[&str],
    now: DateTime<Utc>,
) -> Option<RateLimitHit> {
    let rejected = limit.filter(|l| l.status.eq_ignore_ascii_case("rejected"));
    let text_hit = texts.iter().copied().find(|t| looks_rate_limited(t));
    if rejected.is_none() && text_hit.is_none() {
        return None;
    }
    let resets_at = rejected
        .and_then(|l| l.resets_at)
        .and_then(epoch_to_utc)
        .or_else(|| texts.iter().find_map(|t| parse_reset_from_text(t, now)));
    let reason = text_hit
        .and_then(|t| t.lines().map(str::trim).find(|l| !l.is_empty()))
        .map(|l| truncate(l, 200))
        .unwrap_or_else(|| {
            let kind = rejected
                .and_then(|l| l.rate_limit_type.clone())
                .unwrap_or_else(|| "usage".to_owned());
            format!("engine reported its {kind} limit as reached")
        });
    Some(RateLimitHit { resets_at, reason })
}

/// When a session parked on `hit` continues: the reported reset (at least
/// [`MIN_PARK_SECS`] ahead) or `rate_limit_fallback_minutes`, plus `jitter_seed`-derived
/// jitter in `0..=rate_limit_jitter_secs` seconds.
pub fn park_until(
    hit: &RateLimitHit,
    cfg: &AutopilotConfig,
    now: DateTime<Utc>,
    jitter_seed: u128,
) -> DateTime<Utc> {
    let min = now + chrono::Duration::seconds(MIN_PARK_SECS);
    let base = match hit.resets_at {
        Some(reset) => reset.max(min),
        None => now + chrono::Duration::minutes(i64::from(cfg.rate_limit_fallback_minutes.max(1))),
    };
    let jitter = jitter_seed % (u128::from(cfg.rate_limit_jitter_secs) + 1);
    base + chrono::Duration::seconds(i64::try_from(jitter).unwrap_or(0))
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

// =============================================================================
// Prompts
// =============================================================================

fn goal_reminder(goal: Option<&SessionGoal>) -> String {
    match goal {
        Some(goal) if goal.status == GoalStatus::Active => format!(
            "\nGoal objective: {}\nWhen verified complete, call `goal_complete` or end your final message with `GOAL_COMPLETE`.",
            goal.objective
        ),
        _ => String::new(),
    }
}

/// Continuation prompt after a parked rate limit reset.
pub fn rate_limit_resume_prompt(reason: &str, goal: Option<&SessionGoal>) -> String {
    format!(
        "[Hespa Autopilot — resumed after rate limit]\n\
         Your previous turn stopped because the engine hit a rate/usage limit ({reason}). \
         The limit has reset. Continue exactly where you left off: re-check the current \
         state of the workspace (for example `git status` and the last command output) and \
         finish the task without redoing completed work.{}",
        goal_reminder(goal)
    )
}

/// Continuation prompt after a daemon restart interrupted the run.
pub fn restart_resume_prompt(task: Option<(&str, Uuid)>, goal: Option<&SessionGoal>) -> String {
    let task_line = task
        .map(|(title, id)| format!("\nKanban task: `{title}` (id={id})"))
        .unwrap_or_default();
    format!(
        "[Hespa Autopilot — resumed after restart]\n\
         You were interrupted by a restart of the Hespa daemon; your previous turn may have \
         stopped mid-step. Inspect the worktree state (`git status`, `git diff`, recently \
         changed files, background processes) and continue the task without redoing work \
         that is already complete.{task_line}{}",
        goal_reminder(goal)
    )
}

/// Continuation prompt after the watchdog interrupted a stalled turn.
pub fn watchdog_resume_prompt(
    minutes: u32,
    stall: u32,
    max: u32,
    goal: Option<&SessionGoal>,
) -> String {
    format!(
        "[Hespa Autopilot — turn watchdog ({stall}/{max})]\n\
         Your previous turn produced no activity for {minutes} minutes and was interrupted. \
         A command probably hung (a dev server, a watch mode, an interactive prompt, a \
         network call). Inspect the current state, run long-lived processes in the \
         background with a timeout, and continue the task.{}",
        goal_reminder(goal)
    )
}

/// Inbox title prefix of a watchdog escalation (Needs-You folds it into the stall item).
pub const STALLED_INBOX_PREFIX: &str = "Autonomous run stalled: ";

/// Continuation sent when a person resumes a run the autopilot had stopped.
pub fn manual_resume_prompt(goal: Option<&SessionGoal>) -> String {
    format!(
        "[Hespa Autopilot — resumed by a person]\n\
         The autopilot had stopped this run (repeated stalls or restarts). A person asked \
         you to continue: check the current state of the work, avoid commands that hang, \
         and carry on with the task.{}",
        goal_reminder(goal)
    )
}

// =============================================================================
// Worktree resources
// =============================================================================

/// Variables exported for a worktree: port block, Compose project and DB suffix.
pub fn worktree_env_vars(
    worktree: &Path,
    slot: Option<u32>,
    cfg: &AutopilotConfig,
) -> Vec<(String, String)> {
    let leaf = worktree
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "worktree".to_owned());
    let ident: String = leaf
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let ident = ident.trim_matches('_').to_owned();
    let ident = if ident.is_empty() {
        "worktree".to_owned()
    } else {
        ident
    };
    let mut env = vec![
        (
            "HESPA_WORKTREE".to_owned(),
            worktree.to_string_lossy().into_owned(),
        ),
        ("HESPA_WORKTREE_ID".to_owned(), leaf),
        ("COMPOSE_PROJECT_NAME".to_owned(), format!("hespa_{ident}")),
        ("HESPA_DB_SUFFIX".to_owned(), format!("_{ident}")),
    ];
    if let Some(slot) = slot {
        let block = u32::from(cfg.worktree_port_block.max(1));
        let port = u32::from(cfg.worktree_port_base) + slot * block;
        if port + block - 1 <= u32::from(u16::MAX) {
            let port = port.to_string();
            env.push(("HESPA_PORT".to_owned(), port.clone()));
            env.push(("PORT_BASE".to_owned(), port.clone()));
            env.push(("PORT".to_owned(), port));
            env.push(("HESPA_PORT_COUNT".to_owned(), block.to_string()));
        }
    }
    env
}

/// Number of port blocks that fit above `worktree_port_base`.
pub fn max_port_slots(cfg: &AutopilotConfig) -> u32 {
    let block = u32::from(cfg.worktree_port_block.max(1));
    (u32::from(u16::MAX) - u32::from(cfg.worktree_port_base)) / block
}

/// A running `.hespa.toml` `preview_cmd` (its own process group on Unix).
pub(crate) struct PreviewProcess {
    child: tokio::process::Child,
    log_path: PathBuf,
}

impl PreviewProcess {
    fn stop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            // The preview runs in its own process group: stop the whole dev-server tree.
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &format!("-{pid}")])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        let _ = self.child.start_kill();
    }
}

impl Drop for PreviewProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

// =============================================================================
// SessionManager integration
// =============================================================================

/// Spawns the background worker resuming parked sessions and watching stalled turns.
pub fn spawn_autopilot_worker(weak: Weak<SessionManager>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(AUTOPILOT_TICK);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let Some(mgr) = weak.upgrade() else {
                break;
            };
            if !mgr.startup_completed() {
                continue;
            }
            mgr.resume_due_parks(Utc::now()).await;
            mgr.watchdog_tick(Instant::now()).await;
        }
    });
}

impl SessionManager {
    /// Applies the `[autopilot]` section of `config.toml`.
    pub fn set_autopilot_config(&self, cfg: AutopilotConfig) {
        *self
            .autopilot
            .config
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = cfg;
    }

    /// The active `[autopilot]` settings.
    pub fn autopilot_config(&self) -> AutopilotConfig {
        self.autopilot
            .config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    // ---------------------------------------------------------------- turn hooks

    /// A new turn starts in `session_id`: forget the previous turn's limit/error reports
    /// and watchdog mark, and lift a park (the session is working again).
    ///
    /// A turn started on a parked session lifts the park; the parked job run (if any)
    /// is returned so the caller attaches it to this turn.
    pub(crate) fn autopilot_on_turn_start(&self, session_id: Uuid) -> Option<ActiveJobRun> {
        lock(&self.autopilot.turn_limits).remove(&session_id);
        lock(&self.autopilot.turn_errors).remove(&session_id);
        lock(&self.autopilot.watchdog_fired).remove(&session_id);
        if self
            .store
            .get_session(session_id)
            .is_ok_and(|s| s.parked.is_some())
            && let Ok(updated) = self.store.set_session_park(session_id, None)
        {
            let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
        }
        // The run continues, so it no longer needs a person.
        if self
            .store
            .autopilot_stop(session_id)
            .is_ok_and(|s| s.is_some())
        {
            let _ = self.store.set_autopilot_stop(session_id, None);
        }
        self.take_parked_job_run(session_id)
    }

    /// Name of the job whose run waits in `session_id`, if any.
    pub(crate) fn parked_job_name(&self, session_id: Uuid) -> Option<String> {
        lock(&self.autopilot.parked_job_runs)
            .get(&session_id)
            .map(|run| run.job_name().to_owned())
    }

    /// Removes the parked job run of `session_id` from memory and the database.
    fn take_parked_job_run(&self, session_id: Uuid) -> Option<ActiveJobRun> {
        let run = lock(&self.autopilot.parked_job_runs).remove(&session_id)?;
        if let Err(err) = self.store.delete_parked_job_run(session_id) {
            warn!(%session_id, error = %err, "failed forgetting parked job run");
        }
        Some(run)
    }

    /// Boot: reloads job runs parked on a rate limit whose session is still parked and
    /// returns their run ids (kept out of the orphaned-run cleanup). Stale rows are dropped.
    pub(crate) fn autopilot_restore_parked_job_runs(&self) -> Vec<Uuid> {
        let rows = match self.store.list_parked_job_runs() {
            Ok(rows) => rows,
            Err(err) => {
                warn!(error = %err, "failed loading parked job runs");
                return Vec::new();
            }
        };
        let mut kept = Vec::new();
        for row in rows {
            let session_id = row.session_id;
            let still_parked = self
                .store
                .get_session(session_id)
                .is_ok_and(|s| s.parked.is_some());
            if !still_parked {
                let _ = self.store.delete_parked_job_run(session_id);
                continue;
            }
            kept.push(row.run_id);
            lock(&self.autopilot.parked_job_runs)
                .insert(session_id, ActiveJobRun::from_parked_row(row));
        }
        if !kept.is_empty() {
            info!(
                job_runs = kept.len(),
                "restored job runs parked on a rate limit"
            );
        }
        kept
    }

    /// Observes engine events of a running turn (limit reports, error messages).
    pub(crate) fn autopilot_observe_event(&self, session_id: Uuid, payload: &EventPayload) {
        match payload {
            EventPayload::RateLimit { info } if info.status.eq_ignore_ascii_case("rejected") => {
                lock(&self.autopilot.turn_limits).insert(session_id, info.clone());
            }
            EventPayload::Error { message } => {
                lock(&self.autopilot.turn_errors).insert(session_id, message.clone());
            }
            _ => {}
        }
    }

    /// Whether the watchdog interrupted the turn that just ended (consumes the mark).
    /// A turn that ended normally resets the consecutive stall count.
    pub(crate) fn autopilot_take_watchdog_mark(&self, session_id: Uuid, turn_failed: bool) -> bool {
        let fired = lock(&self.autopilot.watchdog_fired).remove(&session_id);
        if !fired {
            lock(&self.autopilot.stall_counts).remove(&session_id);
            if !turn_failed {
                let _ = self.store.set_restart_resumes(session_id, 0);
            }
        }
        fired
    }

    /// Classifies a failed turn of `session_id` and parks the session when it hit a rate
    /// limit while doing unattended work (goal, Kanban task or job run). Returns `true`
    /// when parked; `active_job_run` is then kept until the resumed turn finishes.
    pub(crate) fn autopilot_park_on_rate_limit(
        &self,
        session_id: Uuid,
        bot_id: Uuid,
        result_text: Option<&str>,
        active_job_run: &mut Option<ActiveJobRun>,
        now: DateTime<Utc>,
    ) -> bool {
        let limit = lock(&self.autopilot.turn_limits).remove(&session_id);
        let error = lock(&self.autopilot.turn_errors).remove(&session_id);
        let cfg = self.autopilot_config();
        if !cfg.sit_out_rate_limits {
            return false;
        }
        let texts: Vec<&str> = [result_text, error.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        let Some(hit) = classify_rate_limit(limit.as_ref(), &texts, now) else {
            return false;
        };
        let goal_active = self
            .store
            .get_session_goal(session_id)
            .ok()
            .flatten()
            .is_some_and(|g| g.status == GoalStatus::Active);
        let task = self
            .store
            .get_kanban_task_by_session(session_id)
            .ok()
            .flatten()
            .filter(|t| t.status == KanbanStatus::Running);
        if !goal_active && task.is_none() && active_job_run.is_none() {
            return false;
        }
        let until = park_until(&hit, &cfg, now, Uuid::new_v4().as_u128());
        let park = SessionPark {
            kind: ParkKind::RateLimit,
            until,
            reason: hit.reason.clone(),
        };
        let Ok(updated) = self.store.set_session_park(session_id, Some(&park)) else {
            return false;
        };
        let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
        if let Some(run) = active_job_run.take() {
            if let Err(err) = self
                .store
                .save_parked_job_run(&run.to_parked_row(session_id))
            {
                warn!(%session_id, error = %err, "failed persisting parked job run");
            }
            lock(&self.autopilot.parked_job_runs).insert(session_id, run);
        }
        let line = park.status_line();
        let notice = format!(
            "{line} — {}. Hespa continues automatically; no retry or goal turn is consumed.",
            hit.reason
        );
        let _ = self.record_event_quiet(
            session_id,
            bot_id,
            EventPayload::SystemNotice {
                message: notice.clone(),
            },
        );
        if let Some(task) = task {
            let _ = self.add_kanban_comment(task.id, "daemon", &line);
        }
        self.record_audit(Some(bot_id), Some(session_id), "rate_limit_park", &notice);
        info!(%session_id, until = %until, reason = %hit.reason, "parked session until rate limit reset");
        true
    }

    /// Continues every parked session whose reset time has passed.
    pub async fn resume_due_parks(self: &Arc<Self>, now: DateTime<Utc>) -> usize {
        let Ok(due) = self.store.list_due_parked_sessions(now) else {
            return 0;
        };
        let mut resumed = 0;
        for session_id in due {
            match self.resume_parked_session(session_id, false).await {
                Ok(true) => resumed += 1,
                Ok(false) => {}
                Err(err) => warn!(%session_id, error = %err, "failed resuming parked session"),
            }
        }
        resumed
    }

    /// Lifts the park of `session_id` and queues the resume turn (if its run is still
    /// wanted). `early` marks a person resuming before the reset time.
    async fn resume_parked_session(
        self: &Arc<Self>,
        session_id: Uuid,
        early: bool,
    ) -> Result<bool, ManagerError> {
        let session = self.store.get_session(session_id)?;
        let Some(park) = session.parked.clone() else {
            return Ok(false);
        };
        let updated = self.store.set_session_park(session_id, None)?;
        let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
        // Work the user stopped meanwhile stays stopped.
        let goal = self.store.get_session_goal(session_id).ok().flatten();
        let goal_active = goal
            .as_ref()
            .is_some_and(|g| g.status == GoalStatus::Active);
        let task_running = self
            .store
            .get_kanban_task_by_session(session_id)
            .ok()
            .flatten()
            .is_some_and(|t| t.status == KanbanStatus::Running);
        let job_run = self.take_parked_job_run(session_id);
        if !goal_active && !task_running && job_run.is_none() {
            return Ok(false);
        }
        let prompt = rate_limit_resume_prompt(&park.reason, goal.as_ref());
        let delivery_id = Uuid::new_v4();
        if let Some(run) = job_run {
            self.register_job_run_delivery(delivery_id, run).await;
        }
        self.enqueue_autopilot_turn(session_id, delivery_id, prompt)?;
        self.record_audit(
            Some(session.bot_id),
            Some(session_id),
            "rate_limit_resume",
            if early {
                "resumed early by a person; continuing the parked run"
            } else {
                "rate limit reset; continuing the parked run"
            },
        );
        Ok(true)
    }

    /// Mission Control: resumes a waiting run now or cancels the wait. Returns a short
    /// human-readable result.
    pub async fn park_act(
        self: &Arc<Self>,
        session_id: Uuid,
        action: ParkAction,
    ) -> Result<String, ManagerError> {
        let session = self.store.get_session(session_id)?;
        if session.parked.is_none() {
            return Err(ManagerError::NeedsYou(format!(
                "`{}` is not waiting for a rate-limit reset",
                session.title
            )));
        }
        let detail = match action {
            ParkAction::ResumeNow => {
                if self.resume_parked_session(session_id, true).await? {
                    "Resumed; the run continues now.".to_owned()
                } else {
                    "Wait lifted; nothing was left to continue.".to_owned()
                }
            }
            ParkAction::Cancel => {
                self.cancel_park(session_id, session.bot_id)?;
                "Wait cancelled.".to_owned()
            }
        };
        self.publish_needs_you_if_changed().await;
        Ok(detail)
    }

    /// Stops waiting: lifts the park, fails the parked job run, blocks the Kanban card
    /// and pauses the goal (so they show up in Needs-You).
    fn cancel_park(&self, session_id: Uuid, bot_id: Uuid) -> Result<(), ManagerError> {
        const REASON: &str = "Rate-limit wait cancelled by a person.";
        let updated = self.store.set_session_park(session_id, None)?;
        let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
        if let Some(run) = self.take_parked_job_run(session_id) {
            let _ = self.finish_job_run(
                run.run_id(),
                JobRunOutcome::Failed,
                Some(session_id),
                REASON,
                run.elapsed_ms(),
            );
        }
        self.on_kanban_task_blocked(session_id, REASON);
        self.pause_goal(session_id, bot_id, REASON);
        let _ = self.record_event_quiet(
            session_id,
            bot_id,
            EventPayload::SystemNotice {
                message: REASON.to_owned(),
            },
        );
        self.record_audit(Some(bot_id), Some(session_id), "rate_limit_cancel", REASON);
        Ok(())
    }

    /// Pauses the active goal of `session_id` with `detail` (no-op otherwise).
    fn pause_goal(&self, session_id: Uuid, bot_id: Uuid, detail: &str) {
        let Some(mut goal) = self
            .store
            .get_session_goal(session_id)
            .ok()
            .flatten()
            .filter(|g| g.status == GoalStatus::Active)
        else {
            return;
        };
        goal.status = GoalStatus::Paused;
        goal.updated_at = Utc::now();
        if let Ok(saved) = self.store.update_session_goal(&goal) {
            let _ = self.record_event_quiet(
                session_id,
                bot_id,
                EventPayload::GoalStatusChanged {
                    status: GoalStatus::Paused,
                    turns_used: saved.turns_used,
                    max_turns: saved.max_turns,
                    detail: detail.to_owned(),
                },
            );
            let _ = self
                .tx
                .send(DaemonBroadcast::GoalUpdated(session_id, Some(saved)));
        }
    }

    /// Records why the autopilot handed `session_id`'s run to a person.
    fn record_autopilot_stop(&self, session_id: Uuid, kind: AutopilotStopKind, detail: &str) {
        let stop = AutopilotStop {
            kind,
            detail: detail.to_owned(),
            at: Utc::now(),
        };
        if let Err(err) = self.store.set_autopilot_stop(session_id, Some(&stop)) {
            warn!(%session_id, error = %err, "failed recording autopilot stop");
        }
    }

    /// Needs-You "Resume" on a stopped run: clears the stop and the retry counters and
    /// continues the Kanban card, the goal or the session.
    pub(crate) async fn resume_stopped_run(
        self: &Arc<Self>,
        session_id: Uuid,
    ) -> Result<String, ManagerError> {
        let session = self.store.get_session(session_id)?;
        self.store.set_autopilot_stop(session_id, None)?;
        self.store.set_restart_resumes(session_id, 0)?;
        lock(&self.autopilot.stall_counts).remove(&session_id);
        if let Some(task) = self
            .store
            .get_kanban_task_by_session(session_id)?
            .filter(|t| t.status == KanbanStatus::Blocked)
        {
            self.reply_kanban_task(
                task.id,
                "Resumed from Needs-You — continue where you left off.",
                true,
            )
            .await?;
            return Ok("Card resumed.".to_owned());
        }
        if self
            .store
            .get_session_goal(session_id)?
            .is_some_and(|g| g.status == GoalStatus::Paused)
        {
            self.goal_action(session_id, GoalActionKind::Resume).await?;
            return Ok("Goal resumed.".to_owned());
        }
        let goal = self.store.get_session_goal(session_id).ok().flatten();
        self.enqueue_autopilot_turn(
            session_id,
            Uuid::new_v4(),
            manual_resume_prompt(goal.as_ref()),
        )?;
        self.record_audit(
            Some(session.bot_id),
            Some(session_id),
            "autopilot_resume",
            "stopped run resumed from Needs-You",
        );
        Ok("Run resumed.".to_owned())
    }

    /// Queues an autopilot continuation turn with a known `delivery_id`.
    pub(crate) fn enqueue_autopilot_turn(
        &self,
        session_id: Uuid,
        delivery_id: Uuid,
        prompt: String,
    ) -> Result<(), ManagerError> {
        let session = self.store.get_session(session_id)?;
        if self
            .store
            .enqueue_inbox(session_id, delivery_id, &prompt, InboxMode::Queue, &[])?
            .is_some()
        {
            let ev = self.store.append_event(
                session_id,
                session.bot_id,
                EventPayload::UserMessage {
                    steered: false,
                    delivery_id,
                    text: prompt,
                    attachments: Vec::new(),
                    origin: None,
                },
            )?;
            let _ = self.tx.send(DaemonBroadcast::Event(ev));
            let _ = self.pump_tx.send(session_id);
        }
        Ok(())
    }

    // ---------------------------------------------------------------- watchdog

    /// Interrupts autonomous turns without engine events for longer than the configured
    /// stall timeout, queueing a continuation or escalating repeated stalls.
    pub async fn watchdog_tick(self: &Arc<Self>, now: Instant) -> usize {
        let cfg = self.autopilot_config();
        let mut fired = 0;
        for turn in self.running_turn_activity(now).await {
            let Ok(session) = self.store.get_session(turn.session_id) else {
                continue;
            };
            let Ok(bot) = self.store.get_bot(session.bot_id) else {
                continue;
            };
            let minutes = cfg.stall_minutes_for(&bot.name);
            if minutes == 0 || turn.awaiting_person {
                continue;
            }
            if !turn.unattended && !cfg.watchdog_interactive_for(&bot.name) {
                continue;
            }
            if turn.idle < Duration::from_secs(u64::from(minutes) * 60) {
                continue;
            }
            if !lock(&self.autopilot.watchdog_fired).insert(turn.session_id) {
                continue;
            }
            let stall = {
                let mut counts = lock(&self.autopilot.stall_counts);
                let n = counts.entry(turn.session_id).or_insert(0);
                *n = n.saturating_add(1);
                *n
            };
            fired += 1;
            self.handle_stall(turn.session_id, session.bot_id, minutes, stall, &cfg)
                .await;
        }
        fired
    }

    async fn handle_stall(
        self: &Arc<Self>,
        session_id: Uuid,
        bot_id: Uuid,
        minutes: u32,
        stall: u32,
        cfg: &AutopilotConfig,
    ) {
        let max = cfg.max_stall_retries;
        let goal = self.store.get_session_goal(session_id).ok().flatten();
        warn!(%session_id, minutes, stall, "turn watchdog: no engine activity; interrupting");
        if stall > max {
            let detail = format!(
                "Turn watchdog: no engine activity for {minutes} minutes, {stall} stalls in a row — \
                 stopped retrying. Inspect the session and continue it manually."
            );
            let _ = self.record_event_quiet(
                session_id,
                bot_id,
                EventPayload::SystemNotice {
                    message: detail.clone(),
                },
            );
            // Recorded first so the Needs-You refresh triggered below already sees it.
            self.record_autopilot_stop(session_id, AutopilotStopKind::Stalled, &detail);
            let title = self
                .store
                .get_session(session_id)
                .map(|s| s.title)
                .unwrap_or_default();
            let _ = self.add_postfach(
                bot_id,
                Some(session_id),
                &format!("{STALLED_INBOX_PREFIX}{title}"),
                &detail,
            );
            self.on_kanban_task_blocked(session_id, &detail);
            self.pause_goal(session_id, bot_id, &detail);
            lock(&self.autopilot.stall_counts).remove(&session_id);
            self.record_audit(
                Some(bot_id),
                Some(session_id),
                "watchdog_escalated",
                &detail,
            );
        } else {
            let _ = self.record_event_quiet(
                session_id,
                bot_id,
                EventPayload::SystemNotice {
                    message: format!(
                        "Turn watchdog: no engine activity for {minutes} minutes — interrupting \
                         and continuing ({stall}/{max})."
                    ),
                },
            );
            let prompt = watchdog_resume_prompt(minutes, stall, max, goal.as_ref());
            if let Err(err) = self.enqueue_autopilot_turn(session_id, Uuid::new_v4(), prompt) {
                warn!(%session_id, error = %err, "watchdog failed queueing continuation");
            }
            self.record_audit(
                Some(bot_id),
                Some(session_id),
                "watchdog_interrupt",
                &format!("no engine activity for {minutes} minutes (stall {stall}/{max})"),
            );
        }
        if let Err(err) = self.interrupt(session_id).await {
            debug!(%session_id, error = %err, "watchdog interrupt failed");
        }
    }

    // ---------------------------------------------------------------- restart resume

    /// Records what boot recovery found; applied once the config is known.
    pub(crate) fn autopilot_set_boot_recovery(&self, boot: BootRecovery) {
        *lock(&self.autopilot.boot) = Some(boot);
    }

    /// Resumes (or blocks) runs a daemon restart interrupted. Idempotent: runs at most
    /// once per boot, never queues a second continuation for a session that already has
    /// one queued, and leaves parked sessions to the park worker.
    pub(crate) fn apply_boot_recovery(&self) {
        let Some(boot) = lock(&self.autopilot.boot).take() else {
            return;
        };
        let cfg = self.autopilot_config();
        let mut handled: HashSet<Uuid> = HashSet::new();
        let mut to_block: Vec<(Uuid, String)> = Vec::new();

        for task_id in &boot.running_kanban {
            let Ok(task) = self.store.get_kanban_task(*task_id) else {
                continue;
            };
            let Some(session_id) = task.session_id else {
                to_block.push((task.id, restart_block_reason(None)));
                continue;
            };
            match self.try_restart_resume(session_id, Some((&task.title, task.id)), &cfg) {
                RestartResume::Queued(attempt) => {
                    let _ = self.add_kanban_comment(
                        task.id,
                        "daemon",
                        &format!(
                            "Daemon restarted while this task was running — sent a continuation prompt (resume {attempt}/{}).",
                            cfg.max_restart_resumes
                        ),
                    );
                    handled.insert(session_id);
                }
                RestartResume::AlreadyQueued | RestartResume::Parked => {
                    handled.insert(session_id);
                }
                RestartResume::Refused(why) => {
                    to_block.push((task.id, restart_block_reason(why.as_deref())));
                    handled.insert(session_id);
                }
                RestartResume::Exhausted(done) => {
                    let reason = restart_block_reason(Some(&exhausted_reason(done)));
                    self.record_autopilot_stop(
                        session_id,
                        AutopilotStopKind::ResumeExhausted,
                        &reason,
                    );
                    to_block.push((task.id, reason));
                    handled.insert(session_id);
                }
            }
        }
        for (task_id, reason) in &to_block {
            if let Ok(n) = self.store.block_kanban_after_restart(&[*task_id], reason)
                && n > 0
                && let Ok(task) = self.store.get_kanban_task(*task_id)
            {
                let _ = self
                    .tx
                    .send(DaemonBroadcast::KanbanTaskUpdated(Box::new(task)));
            }
        }

        // Active goals (not bound to a Kanban task) whose turn chain the restart broke.
        let goals = self.store.list_active_goals().unwrap_or_default();
        for goal in goals.iter().filter(|g| g.status == GoalStatus::Active) {
            if handled.contains(&goal.session_id) {
                continue;
            }
            match self.try_restart_resume(goal.session_id, None, &cfg) {
                RestartResume::Refused(_) => {}
                RestartResume::Exhausted(done) => {
                    // Stop looping and hand the goal to a person instead.
                    let detail = format!(
                        "Daemon restarted while this goal was running and {} — resume to continue.",
                        exhausted_reason(done)
                    );
                    self.record_autopilot_stop(
                        goal.session_id,
                        AutopilotStopKind::ResumeExhausted,
                        &detail,
                    );
                    if let Ok(session) = self.store.get_session(goal.session_id) {
                        self.pause_goal(goal.session_id, session.bot_id, &detail);
                    }
                }
                _ => {
                    handled.insert(goal.session_id);
                }
            }
        }

        for (session_id, bot_id) in &boot.interrupted {
            let message = if handled.contains(session_id) {
                "Daemon restarted while a turn was in progress — Hespa sent a continuation prompt."
            } else {
                "Daemon restarted while a turn was in progress — interrupted cleanly. Send a follow-up message to continue."
            };
            let _ = self.store.append_event(
                *session_id,
                *bot_id,
                EventPayload::SystemNotice {
                    message: message.to_owned(),
                },
            );
        }
        if !boot.interrupted.is_empty() || !boot.running_kanban.is_empty() {
            info!(
                interrupted_sessions = boot.interrupted.len(),
                running_kanban = boot.running_kanban.len(),
                resumed = handled.len(),
                blocked = to_block.len(),
                "applied restart recovery"
            );
        }
    }

    fn try_restart_resume(
        &self,
        session_id: Uuid,
        task: Option<(&str, Uuid)>,
        cfg: &AutopilotConfig,
    ) -> RestartResume {
        let Ok(session) = self.store.get_session(session_id) else {
            return RestartResume::Refused(Some("its session no longer exists".to_owned()));
        };
        if session.parked.is_some() {
            return RestartResume::Parked;
        }
        if !cfg.resume_after_restart {
            return RestartResume::Refused(None);
        }
        if self.store.has_pending_inbox(session_id).unwrap_or(false) {
            return RestartResume::AlreadyQueued;
        }
        let done = self.store.restart_resumes(session_id).unwrap_or(0);
        if done >= cfg.max_restart_resumes {
            return RestartResume::Exhausted(done);
        }
        let goal = self.store.get_session_goal(session_id).ok().flatten();
        let prompt = restart_resume_prompt(task, goal.as_ref());
        if let Err(err) = self.enqueue_autopilot_turn(session_id, Uuid::new_v4(), prompt) {
            warn!(%session_id, error = %err, "failed queueing restart continuation");
            return RestartResume::Refused(Some(format!(
                "queueing the continuation failed: {err}"
            )));
        }
        let _ = self.store.set_restart_resumes(session_id, done + 1);
        if let Ok(s) = self
            .store
            .update_session_status(session_id, SessionStatus::Idle)
        {
            let _ = self.tx.send(DaemonBroadcast::SessionUpdated(s));
        }
        RestartResume::Queued(done + 1)
    }

    // ---------------------------------------------------------------- worktree resources

    /// Environment for commands and engines working in `worktree` (allocates its port
    /// block on first use).
    pub fn worktree_env(&self, worktree: &Path) -> Vec<(String, String)> {
        let cfg = self.autopilot_config();
        let key = worktree.to_string_lossy().into_owned();
        let slot = self
            .store
            .allocate_worktree_port_slot(&key, max_port_slots(&cfg))
            .unwrap_or_else(|err| {
                warn!(worktree = %key, error = %err, "failed allocating worktree port block");
                None
            });
        worktree_env_vars(worktree, slot, &cfg)
    }

    /// Environment for a session's commands: its worktree's resources, if it has one.
    pub fn session_worktree_env(&self, session_id: Uuid) -> Vec<(String, String)> {
        self.store
            .get_session(session_id)
            .ok()
            .and_then(|s| s.worktree_path)
            .filter(|p| !p.trim().is_empty())
            .map(|p| self.worktree_env(Path::new(&p)))
            .unwrap_or_default()
    }

    /// Starts `.hespa.toml` `preview_cmd` in the background for `worktree` (once), with
    /// the worktree's port block. Agent-authored like `worktree_setup`: refused on the
    /// host for tainted sessions. Returns a notice for the session.
    pub async fn start_worktree_preview(
        &self,
        bot_id: Uuid,
        repo_dir: &Path,
        worktree: &Path,
        untrusted: bool,
    ) -> Option<String> {
        let manifest = crate::manifest::RepoManifest::load(repo_dir);
        let cmd = manifest
            .preview_cmd
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())?;
        let key = worktree.to_string_lossy().into_owned();
        if lock(&self.autopilot.previews).contains_key(&key) {
            return None;
        }
        let exec = match self.shell_exec_for_bot(bot_id).await {
            Ok(exec) => exec,
            Err(err) => return Some(format!("Preview not started: {err}")),
        };
        if let Err(reason) = exec.authorize(
            CommandOrigin::Agent,
            untrusted,
            "`.hespa.toml` `preview_cmd`",
        ) {
            return Some(reason);
        }
        let env = self.worktree_env(worktree);
        let port = env
            .iter()
            .find(|(k, _)| k == "HESPA_PORT")
            .map(|(_, v)| v.clone());
        let mut command = match exec.command(worktree, cmd, &env) {
            Ok(c) => c,
            Err(err) => return Some(format!("Preview `{cmd}` not started: {err}")),
        };
        let log_dir = self.store.runtime_dir().join("previews");
        let _ = std::fs::create_dir_all(&log_dir);
        let leaf = worktree
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "worktree".to_owned());
        let log_path = log_dir.join(format!("{leaf}.log"));
        match std::fs::File::create(&log_path).and_then(|f| Ok((f.try_clone()?, f))) {
            Ok((out, err)) => {
                command.stdout(out).stderr(err);
            }
            Err(_) => {
                command
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
            }
        }
        #[cfg(unix)]
        command.process_group(0);
        match command.spawn() {
            Ok(child) => {
                lock(&self.autopilot.previews).insert(
                    key,
                    PreviewProcess {
                        child,
                        log_path: log_path.clone(),
                    },
                );
                let at = port
                    .map(|p| format!(" on port {p} (`$HESPA_PORT`)"))
                    .unwrap_or_default();
                Some(format!(
                    "Preview `{cmd}` started{at}; log: {}",
                    log_path.display()
                ))
            }
            Err(err) => Some(format!("Preview `{cmd}` failed to start: {err}")),
        }
    }

    /// Stops the preview of `worktree` and releases its port block.
    pub fn release_worktree_resources(&self, worktree: &str) {
        if let Some(mut preview) = lock(&self.autopilot.previews).remove(worktree) {
            debug!(worktree, log = %preview.log_path.display(), "stopping worktree preview");
            preview.stop();
        }
        let _ = self.store.release_worktree_port_slot(worktree);
    }

    /// Whether a preview process runs for `worktree`.
    pub fn worktree_preview_running(&self, worktree: &str) -> bool {
        lock(&self.autopilot.previews)
            .get_mut(worktree)
            .is_some_and(|p| matches!(p.child.try_wait(), Ok(None)))
    }
}

enum RestartResume {
    Queued(u32),
    AlreadyQueued,
    Parked,
    Refused(Option<String>),
    /// `max_restart_resumes` consecutive resumes already happened.
    Exhausted(u32),
}

fn exhausted_reason(done: u32) -> String {
    format!("it was already resumed {done} times in a row after restarts")
}

fn restart_block_reason(why: Option<&str>) -> String {
    match why {
        Some(why) => format!(
            "Daemon restarted while task was running and {why} — reply or resume to continue."
        ),
        None => "Daemon restarted while task was running — reply or resume to continue.".to_owned(),
    }
}

/// One running turn as seen by the watchdog.
#[derive(Debug, Clone)]
pub(crate) struct RunningTurn {
    pub session_id: Uuid,
    /// Time since the last engine event.
    pub idle: Duration,
    /// The turn started from an unattended delivery.
    pub unattended: bool,
    /// A permission prompt or question waits for a person.
    pub awaiting_person: bool,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap()
    }

    fn rejected(resets_at: Option<i64>) -> RateLimitStatus {
        RateLimitStatus {
            status: "rejected".to_owned(),
            rate_limit_type: Some("five_hour".to_owned()),
            utilization: Some(1.0),
            resets_at,
            ..Default::default()
        }
    }

    #[test]
    fn classifies_engine_limit_reports() {
        let reset = now().timestamp() + 3_600;
        let hit = classify_rate_limit(Some(&rejected(Some(reset))), &["boom"], now()).unwrap();
        assert_eq!(hit.resets_at.unwrap().timestamp(), reset);

        // Claude Code legacy result text with an epoch.
        let text = format!("Claude AI usage limit reached|{reset}");
        let hit = classify_rate_limit(None, &[&text], now()).unwrap();
        assert_eq!(hit.resets_at.unwrap().timestamp(), reset);

        // Codex message with a relative reset.
        let hit = classify_rate_limit(
            None,
            &["You've hit your usage limit. Upgrade to Pro or try again in 2 hours 13 minutes."],
            now(),
        )
        .unwrap();
        assert_eq!(
            hit.resets_at.unwrap(),
            now() + chrono::Duration::seconds(2 * 3600 + 13 * 60)
        );

        // ACP / Gemini quota error.
        let hit = classify_rate_limit(
            None,
            &["RESOURCE_EXHAUSTED: Quota exceeded. Please retry in 41.2s."],
            now(),
        )
        .unwrap();
        assert_eq!(
            hit.resets_at.unwrap(),
            now() + chrono::Duration::seconds(42)
        );

        // HTTP 429 without a reset time.
        let hit =
            classify_rate_limit(None, &["API Error: 429 status code (no body)"], now()).unwrap();
        assert!(hit.resets_at.is_none());

        // Not a limit.
        assert!(
            classify_rate_limit(None, &["error[E0308]: mismatched types at line 429"], now())
                .is_none()
        );
        assert!(classify_rate_limit(None, &["Prompt is too long"], now()).is_none());
        let allowed = RateLimitStatus {
            status: "allowed_warning".to_owned(),
            ..rejected(Some(reset))
        };
        assert!(classify_rate_limit(Some(&allowed), &["tool failed"], now()).is_none());
    }

    #[test]
    fn parses_clock_resets_in_local_time() {
        let t = parse_reset_from_text("You've hit your limit · resets 3pm (Europe/Berlin)", now())
            .unwrap();
        let local = t.with_timezone(&Local);
        assert_eq!(local.format("%H:%M").to_string(), "15:00");
        assert!(t >= now());
        let t = parse_reset_from_text("try again at 9:30 AM", now()).unwrap();
        assert_eq!(t.with_timezone(&Local).format("%H:%M").to_string(), "09:30");
        assert!(parse_reset_from_text("resets 3", now()).is_none());
        assert_eq!(parse_duration_secs(" 1h30m and more"), Some(5_400));
        assert_eq!(parse_duration_secs(" 5 minutes and 10 seconds"), Some(310));
        assert_eq!(parse_duration_secs(" soon"), None);
    }

    #[test]
    fn park_time_uses_reset_fallback_and_jitter() {
        let cfg = AutopilotConfig {
            rate_limit_fallback_minutes: 15,
            rate_limit_jitter_secs: 60,
            ..AutopilotConfig::default()
        };
        let reset = now() + chrono::Duration::hours(2);
        let hit = RateLimitHit {
            resets_at: Some(reset),
            reason: String::new(),
        };
        assert_eq!(park_until(&hit, &cfg, now(), 0), reset);
        assert_eq!(
            park_until(&hit, &cfg, now(), 61 + 7),
            reset + chrono::Duration::seconds(7)
        );
        let past = RateLimitHit {
            resets_at: Some(now() - chrono::Duration::hours(1)),
            reason: String::new(),
        };
        assert_eq!(
            park_until(&past, &cfg, now(), 0),
            now() + chrono::Duration::seconds(MIN_PARK_SECS)
        );
        let unknown = RateLimitHit {
            resets_at: None,
            reason: String::new(),
        };
        assert_eq!(
            park_until(&unknown, &cfg, now(), 0),
            now() + chrono::Duration::minutes(15)
        );
    }

    #[test]
    fn worktree_env_exports_port_block_compose_and_db_suffix() {
        let cfg = AutopilotConfig::default();
        let env = worktree_env_vars(
            Path::new("/repo/.hespa-worktrees/Fix-Login-1a2b3c4d"),
            Some(3),
            &cfg,
        );
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(get("HESPA_PORT").as_deref(), Some("20030"));
        assert_eq!(get("PORT_BASE").as_deref(), Some("20030"));
        assert_eq!(get("PORT").as_deref(), Some("20030"));
        assert_eq!(get("HESPA_PORT_COUNT").as_deref(), Some("10"));
        assert_eq!(
            get("COMPOSE_PROJECT_NAME").as_deref(),
            Some("hespa_fix_login_1a2b3c4d")
        );
        assert_eq!(
            get("HESPA_DB_SUFFIX").as_deref(),
            Some("_fix_login_1a2b3c4d")
        );
        assert_eq!(
            get("HESPA_WORKTREE_ID").as_deref(),
            Some("Fix-Login-1a2b3c4d")
        );
        let no_ports = worktree_env_vars(Path::new("/x/wt"), None, &cfg);
        assert!(no_ports.iter().all(|(k, _)| k != "HESPA_PORT"));
        assert_eq!(max_port_slots(&cfg), 4_553);
    }

    #[test]
    fn prompts_mention_cause_and_goal() {
        let goal = SessionGoal {
            id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            objective: "Ship the parser".to_owned(),
            contract: hespa_proto::GoalContract::default(),
            subgoals: Vec::new(),
            quality_gates: Vec::new(),
            staged_gates: Vec::new(),
            max_turns: 20,
            turns_used: 3,
            status: GoalStatus::Active,
            last_gate_summary: None,
            created_at: now(),
            updated_at: now(),
        };
        let p = restart_resume_prompt(Some(("Fix login", Uuid::nil())), Some(&goal));
        assert!(p.contains("interrupted by a restart"));
        assert!(p.contains("Fix login"));
        assert!(p.contains("Ship the parser"));
        assert!(rate_limit_resume_prompt("usage limit", None).contains("limit has reset"));
        assert!(watchdog_resume_prompt(20, 1, 2, None).contains("no activity for 20 minutes"));
    }
}
