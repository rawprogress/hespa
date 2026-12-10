//! Proactive job scheduler: Cron, fixed-interval, one-shot, Heartbeat,
//! zero-token pre-check jobs, quota guardrails, and local `notify` FileWatch.
//!
//! Safety guarantees:
//! - `next_run_at` is persisted BEFORE dispatching a turn so a daemon crash
//!   mid-turn never double-fires the same occurrence.
//! - Zero-token `pre_check_cmd` runs via `sh -c` with a 15s timeout (inside the
//!   bot's container when it is sandboxed); exit 0 + empty stdout skips waking any
//!   LLM (0 tokens burned). Agent-authored pre-checks never run on the host for a
//!   tainted session.
//! - Quota guardrail skips `QuotaPolicy::SkipWhenHigh` jobs once subscription
//!   rate-limit utilization of the job's bot's engine crosses `quota_throttle_pct`.
//! - Respects optional `active_hours` windows (including overnight wrap-around
//!   like `"22:00-06:00"`) and `idle_only` guards.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use croner::Cron;
use hespa_proto::{Job, JobKind, JobRunOutcome, JobTarget, QuotaPolicy};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::manager::SessionManager;
use crate::shell_exec::ShellExec;
use crate::when::JobZone;

const SCHEDULER_TICK_SECS: u64 = 15;
const PRE_CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const PRE_CHECK_MAX_CHARS: usize = 4000;
const FILE_WATCH_DEBOUNCE: Duration = Duration::from_secs(2);
const FILE_WATCH_SYNC_SECS: u64 = 5;

/// Result of running a job's local zero-token `pre_check_cmd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreCheckOutcome {
    /// Exit code 0 with empty trimmed stdout — skip waking any LLM (0 tokens burned).
    Skip,
    /// Non-zero exit or non-empty stdout — wake bot with bounded diagnostic output.
    Trigger(String),
    /// The command was not run (untrusted origin or unusable sandbox) — skip the job.
    Refused(String),
}

/// Normalizes a rate-limit utilization reading to percentage `0.0..=100.0`.
/// Claude Code reports utilization as a `0.0..=1.0` fraction (e.g. `0.85` = 85%),
/// while values `> 1.0` are already expressed as percentages.
pub fn utilization_to_pct(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 {
        return 0.0;
    }
    if raw <= 1.0 {
        (raw * 100.0).clamp(0.0, 100.0)
    } else {
        raw.clamp(0.0, 100.0)
    }
}

/// Executes a job's `pre_check_cmd` via `sh -c` inside `workspace` with a 15s timeout,
/// on the host or in the bot's sandbox container depending on `exec`.
pub async fn run_pre_check(exec: &ShellExec, workspace: &Path, cmd: &str) -> PreCheckOutcome {
    let mut command = match exec.command(workspace, cmd, &[]) {
        Ok(command) => command,
        Err(err) => return PreCheckOutcome::Refused(format!("pre_check_cmd not run: {err}")),
    };

    let output = match timeout(
        PRE_CHECK_TIMEOUT,
        hespa_engine::output_with_busy_retry(&mut command),
    )
    .await
    {
        Ok(Ok(out)) => out,
        Ok(Err(err)) => {
            return PreCheckOutcome::Trigger(format!("pre_check_cmd failed to launch: {err}"));
        }
        Err(_) => {
            return PreCheckOutcome::Trigger(format!(
                "pre_check_cmd timed out after {}s",
                PRE_CHECK_TIMEOUT.as_secs()
            ));
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();

    if output.status.success() && stdout.is_empty() {
        return PreCheckOutcome::Skip;
    }

    let mut parts = Vec::new();
    if !output.status.success() {
        let code_desc = output
            .status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".to_owned());
        parts.push(format!("exit_code: {code_desc}"));
    }
    if !stdout.is_empty() {
        parts.push(stdout);
    }
    if !stderr.is_empty() {
        parts.push(format!("stderr:\n{stderr}"));
    }

    let combined = if parts.is_empty() {
        "pre_check_cmd exited with non-zero status".to_owned()
    } else {
        parts.join("\n")
    };
    PreCheckOutcome::Trigger(truncate_chars(&combined, PRE_CHECK_MAX_CHARS))
}

/// Computes the next scheduled UTC fire time strictly after `now`.
pub fn compute_next_run(
    kind: JobKind,
    spec: &str,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, String> {
    let trimmed = spec.trim();
    match kind {
        JobKind::Cron => {
            let cron = Cron::from_str(trimmed)
                .map_err(|err| format!("invalid cron expression `{trimmed}`: {err}"))?;
            let next = cron
                .find_next_occurrence(&now, false)
                .map_err(|err| format!("failed to compute next cron run for `{trimmed}`: {err}"))?;
            Ok(Some(next))
        }
        JobKind::Every | JobKind::Heartbeat => {
            let secs: i64 = trimmed.parse().map_err(|_| {
                format!("interval spec `{trimmed}` must be a positive integer number of seconds")
            })?;
            if secs <= 0 {
                return Err(format!(
                    "interval spec `{trimmed}` must be greater than 0 seconds"
                ));
            }
            Ok(Some(now + chrono::Duration::seconds(secs)))
        }
        JobKind::At => {
            let target = DateTime::parse_from_rfc3339(trimmed)
                .map_err(|err| format!("invalid RFC3339 timestamp `{trimmed}`: {err}"))?
                .with_timezone(&Utc);
            if target > now {
                Ok(Some(target))
            } else {
                Ok(None)
            }
        }
        JobKind::Webhook => Ok(None),
        JobKind::FileWatch => {
            if trimmed.is_empty() {
                return Err("file_watch spec must be a non-empty directory or file path".to_owned());
            }
            Ok(None)
        }
        JobKind::FeedWatch | JobKind::CalendarWatch => {
            let spec = crate::watch::parse_spec(kind, trimmed)?;
            Ok(Some(now + chrono::Duration::seconds(spec.every_secs())))
        }
    }
}

/// Computes the next scheduled UTC fire time strictly after `now`, honoring `use_local_tz`
/// for `JobKind::Cron` expressions.
pub fn compute_next_run_for_job(
    kind: JobKind,
    spec: &str,
    use_local_tz: bool,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, String> {
    let zone = if use_local_tz {
        JobZone::Local
    } else {
        JobZone::Utc
    };
    compute_next_run_in_zone(kind, spec, &zone, now)
}

/// Computes the next scheduled UTC fire time strictly after `now`, evaluating Cron
/// expressions on the wall clock of `zone`.
pub fn compute_next_run_in_zone(
    kind: JobKind,
    spec: &str,
    zone: &JobZone,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, String> {
    if kind == JobKind::Cron {
        let trimmed = spec.trim();
        let cron = Cron::from_str(trimmed)
            .map_err(|err| format!("invalid cron expression `{trimmed}`: {err}"))?;
        return match zone {
            JobZone::Utc => compute_next_run(kind, spec, now),
            JobZone::Local => {
                let local_now = now.with_timezone(&Local);
                let next_local = cron
                    .find_next_occurrence(&local_now, false)
                    .map_err(|err| {
                        format!("failed to compute next cron run for `{trimmed}`: {err}")
                    })?;
                Ok(Some(next_local.with_timezone(&Utc)))
            }
            JobZone::Iana(tz) => crate::when::next_cron_in_zone(&cron, tz, now)
                .map(Some)
                .map_err(|err| format!("failed to compute next cron run for `{trimmed}`: {err}")),
        };
    }
    compute_next_run(kind, spec, now)
}

/// Next fire time for `job` (its `timezone` wins over `use_local_tz`).
pub fn next_run_for(job: &Job, now: DateTime<Utc>) -> Result<Option<DateTime<Utc>>, String> {
    let zone = JobZone::for_job(job.timezone.as_deref(), job.use_local_tz)?;
    compute_next_run_in_zone(job.kind, &job.spec, &zone, now)
}

/// Validates an `"HH:MM-HH:MM"` active-hours window, returning `(start_minutes, end_minutes)`.
pub fn parse_active_hours(window: &str) -> Result<(u32, u32), String> {
    let trimmed = window.trim();
    let (start_str, end_str) = trimmed.split_once('-').ok_or_else(|| {
        format!("active_hours `{trimmed}` must use `HH:MM-HH:MM` format (e.g. `08:00-22:00`)")
    })?;
    let start = parse_hh_mm(start_str.trim())?;
    let end = parse_hh_mm(end_str.trim())?;
    Ok((start, end))
}

fn parse_hh_mm(part: &str) -> Result<u32, String> {
    let (h_str, m_str) = part
        .split_once(':')
        .ok_or_else(|| format!("invalid time `{part}`, expected `HH:MM`"))?;
    let hour: u32 = h_str
        .parse()
        .map_err(|_| format!("invalid hour in `{part}`"))?;
    let min: u32 = m_str
        .parse()
        .map_err(|_| format!("invalid minute in `{part}`"))?;
    if hour > 23 || min > 59 {
        return Err(format!("time `{part}` out of valid 24h range 00:00..23:59"));
    }
    Ok(hour * 60 + min)
}

/// Checks whether `now` falls inside an `"HH:MM-HH:MM"` active-hours window,
/// evaluating in the host's local timezone when `use_local_tz == true` or UTC otherwise.
/// Supports overnight wrap-around ranges such as `"22:00-06:00"`.
pub fn is_within_active_hours_tz(window: &str, use_local_tz: bool, now: DateTime<Utc>) -> bool {
    let zone = if use_local_tz {
        JobZone::Local
    } else {
        JobZone::Utc
    };
    is_within_window(window, &zone, now)
}

/// Checks whether `now` falls inside an `"HH:MM-HH:MM"` window on the wall clock of `zone`.
pub fn is_within_window(window: &str, zone: &JobZone, now: DateTime<Utc>) -> bool {
    let trimmed = window.trim();
    if trimmed.is_empty() {
        return true;
    }
    let Ok((start_min, end_min)) = parse_active_hours(trimmed) else {
        warn!(window = trimmed, "ignoring malformed active_hours window");
        return true;
    };
    let now_min = zone.minute_of_day(now);
    if start_min == end_min {
        return true;
    }
    if start_min < end_min {
        now_min >= start_min && now_min < end_min
    } else {
        // Overnight wrap-around, e.g. 22:00-06:00.
        now_min >= start_min || now_min < end_min
    }
}

/// Checks whether `now` falls inside an optional `"HH:MM-HH:MM"` active-hours window
/// using UTC (retained for backward-compatible tests).
pub fn within_active_hours(active_hours: Option<&str>, now: DateTime<Utc>) -> bool {
    within_active_hours_for_job(active_hours, false, now)
}

/// Checks whether `now` falls inside an optional `"HH:MM-HH:MM"` active-hours window,
/// honoring `use_local_tz`.
pub fn within_active_hours_for_job(
    active_hours: Option<&str>,
    use_local_tz: bool,
    now: DateTime<Utc>,
) -> bool {
    let Some(raw) = active_hours.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    is_within_active_hours_tz(raw, use_local_tz, now)
}

/// Whether `job` may run at `now` given its `active_hours` window and time zone.
pub fn job_within_active_hours(job: &Job, now: DateTime<Utc>) -> bool {
    let Some(raw) = job
        .active_hours
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return true;
    };
    let zone = JobZone::for_job_lossy(job.timezone.as_deref(), job.use_local_tz);
    is_within_window(raw, &zone, now)
}

/// Builds the prompt text delivered to the engine for a scheduled job firing.
pub fn build_scheduled_prompt(job: &Job) -> String {
    build_scheduled_prompt_with_scratch(job, "")
}

/// Builds the prompt text delivered to the engine for a scheduled job firing,
/// appending a framed `<job_scratch>` context block when the job has persistent scratch state.
pub fn build_scheduled_prompt_with_scratch(job: &Job, scratch: &str) -> String {
    build_scheduled_prompt_at(job, scratch, Utc::now())
}

/// Builds the scheduled prompt as of `now`. A harness note with the current local time
/// (in the job's time zone) follows the header so time-sensitive routines need no tool call.
pub fn build_scheduled_prompt_at(job: &Job, scratch: &str, now: DateTime<Utc>) -> String {
    let zone = JobZone::for_job_lossy(job.timezone.as_deref(), job.use_local_tz);
    let time_note = format!(
        "[Current local time: {}]",
        crate::when::describe_now(now, &zone)
    );
    let mut prompt = match job.kind {
        JobKind::Heartbeat => format!(
            "[Scheduled Heartbeat `{}` (job_id={})]\n{time_note}\n\n{}\n\n\
             If nothing requires user attention, call the `nothing_to_do` MCP tool and stop. \
             Otherwise, call the `thread_done` MCP tool with a concise alert summary for the user.",
            job.name, job.id, job.prompt
        ),
        _ => {
            if job.target == JobTarget::Thread {
                format!(
                    "[Scheduled Job `{}` (job_id={})]\n{time_note}\n\n{}\n\n\
                     When finished, call the `thread_done` MCP tool with a concise summary.",
                    job.name, job.id, job.prompt
                )
            } else {
                format!(
                    "[Scheduled Job `{}` (job_id={})]\n{time_note}\n\n{}",
                    job.name, job.id, job.prompt
                )
            }
        }
    };
    let trimmed_scratch = scratch.trim();
    if !trimmed_scratch.is_empty() {
        prompt.push_str(&format!(
            "\n\n<job_scratch job_id=\"{}\">\n{}\n</job_scratch>\n\
             (You may update this persistent job scratchpad via MCP `job_scratch_write`.)",
            job.id, trimmed_scratch
        ));
    }
    prompt
}

/// Spawns the background scheduler ticker AND the debounced `notify` FileWatch monitor
/// tied to a weak `SessionManager` handle.
pub fn spawn_scheduler(weak_mgr: Weak<SessionManager>) {
    let weak_fw = weak_mgr.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(SCHEDULER_TICK_SECS));
        // MissedTickBehavior::Skip prevents burst-firing after sleep/hibernate.
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let Some(mgr) = weak_mgr.upgrade() else {
                break;
            };
            tick_due_jobs(&mgr, Utc::now()).await;
        }
    });

    spawn_file_watcher(weak_fw);
}

/// Evaluates all due jobs at `now`, checking active hours, idle guard, quota guardrail,
/// and zero-token pre-check before waking any LLM or running system actions.
pub async fn tick_due_jobs(mgr: &Arc<SessionManager>, now: DateTime<Utc>) {
    let jobs = match mgr.due_jobs(now) {
        Ok(list) => list,
        Err(err) => {
            warn!(error = %err, "scheduler failed querying due jobs");
            return;
        }
    };

    for job in jobs {
        if !job_within_active_hours(&job, now) {
            debug!(job_id = %job.id, name = %job.name, "skipping job outside active_hours");
            record_deferred_skip_once(
                mgr,
                &job,
                JobRunOutcome::SkippedActiveHours,
                &format!(
                    "outside active_hours `{}`",
                    job.active_hours.as_deref().unwrap_or("")
                ),
            );
            continue;
        }

        if job.idle_only && mgr.is_bot_busy(job.bot_id).await {
            debug!(job_id = %job.id, name = %job.name, "skipping idle_only job while bot is busy");
            record_deferred_skip_once(
                mgr,
                &job,
                JobRunOutcome::SkippedIdleGuard,
                "bot is currently busy (idle_only)",
            );
            continue;
        }

        let next_run = match next_run_for(&job, now) {
            Ok(next) => next,
            Err(err) => {
                warn!(job_id = %job.id, name = %job.name, error = %err, "invalid schedule on due job");
                None
            }
        };

        // Quota guardrail: skip occurrence cleanly without burning quota when utilization is high.
        if job.quota_policy == QuotaPolicy::SkipWhenHigh
            && mgr.is_quota_throttled_for_bot(job.bot_id).await
        {
            debug!(
                job_id = %job.id,
                name = %job.name,
                "skipping job due to quota guardrail (utilization >= quota_throttle_pct)"
            );
            let _ = mgr.record_skipped_job_run(
                &job,
                "schedule",
                JobRunOutcome::SkippedQuota,
                "skipped due to quota guardrail",
            );
            let _ = mgr.mark_job_ran(job.id, now, next_run);
            continue;
        }

        // Feed / calendar watches poll their source first (zero tokens when nothing is
        // new) and run `pre_check_cmd` themselves. Polls run in the background so a slow
        // source never delays other jobs.
        if crate::watch::is_watch_kind(job.kind) {
            if let Err(err) = mgr.mark_job_ran(job.id, now, next_run) {
                warn!(job_id = %job.id, error = %err, "failed advancing next_run_at; skipping watch poll");
                continue;
            }
            tokio::spawn(crate::watch::run_watch_job(Arc::clone(mgr), job, now));
            continue;
        }

        // Zero-token pre-check: run local shell command before waking any LLM.
        let pre_check_output = if let Some(ref cmd) = job.pre_check_cmd {
            match mgr.run_job_pre_check(&job, cmd).await {
                PreCheckOutcome::Skip => {
                    debug!(
                        job_id = %job.id,
                        name = %job.name,
                        "pre_check_cmd exited 0 with empty stdout; skipping LLM wake (0 tokens burned)"
                    );
                    mgr.record_audit(
                        Some(job.bot_id),
                        None,
                        "pre_check_skip",
                        &format!("skipped job `{}` (0 tokens)", job.name),
                    );
                    let _ = mgr.record_skipped_job_run(
                        &job,
                        "schedule",
                        JobRunOutcome::SkippedPreCheck,
                        "pre_check_cmd exited 0 with empty output (0 tokens)",
                    );
                    let _ = mgr.mark_job_ran(job.id, now, next_run);
                    continue;
                }
                PreCheckOutcome::Trigger(output) => Some(output),
                PreCheckOutcome::Refused(reason) => {
                    warn!(job_id = %job.id, name = %job.name, %reason, "pre_check_cmd refused; skipping job");
                    mgr.record_audit(Some(job.bot_id), None, "pre_check_refused", &reason);
                    let _ = mgr.record_skipped_job_run(
                        &job,
                        "schedule",
                        JobRunOutcome::SkippedPreCheck,
                        &reason,
                    );
                    let _ = mgr.mark_job_ran(job.id, now, next_run);
                    continue;
                }
            }
        } else {
            None
        };

        // Advance `next_run_at` BEFORE dispatch so a crash never double-fires!
        if let Err(err) = mgr.mark_job_ran(job.id, now, next_run) {
            warn!(job_id = %job.id, error = %err, "failed advancing next_run_at; aborting dispatch");
            continue;
        }

        match mgr
            .execute_job_action(&job, "schedule", pre_check_output, None, false)
            .await
        {
            Ok(run) => {
                info!(
                    job_id = %job.id,
                    run_id = %run.id,
                    name = %job.name,
                    outcome = run.outcome.as_str(),
                    session_id = ?run.session_id,
                    ?next_run,
                    "executed scheduled routine"
                );
            }
            Err(err) => {
                warn!(
                    job_id = %job.id,
                    name = %job.name,
                    error = %err,
                    "failed dispatching scheduled routine"
                );
            }
        }
    }
}

/// Records a `SkippedActiveHours` or `SkippedIdleGuard` run once per deferral period so
/// 15-second scheduler ticks do not spam duplicate skip rows while waiting to fire.
fn record_deferred_skip_once(
    mgr: &SessionManager,
    job: &Job,
    outcome: JobRunOutcome,
    summary: &str,
) {
    let already_recorded = mgr
        .list_job_runs(Some(job.id), 1)
        .ok()
        .and_then(|runs| runs.into_iter().next())
        .is_some_and(|last| last.outcome == outcome && last.trigger == "schedule");
    if !already_recorded {
        let _ = mgr.record_skipped_job_run(job, "schedule", outcome, summary);
    }
}

/// Evaluates and dispatches a `JobKind::FileWatch` trigger with debounced changed paths.
pub async fn dispatch_file_watch_change(
    mgr: &Arc<SessionManager>,
    job: &Job,
    changed_paths: &[PathBuf],
    now: DateTime<Utc>,
) -> bool {
    if !job_within_active_hours(job, now) {
        debug!(job_id = %job.id, name = %job.name, "skipping file_watch outside active_hours");
        let _ = mgr.record_skipped_job_run(
            job,
            "file_watch",
            JobRunOutcome::SkippedActiveHours,
            "file_watch skipped outside active_hours",
        );
        return false;
    }
    if job.idle_only && mgr.is_bot_busy(job.bot_id).await {
        debug!(job_id = %job.id, name = %job.name, "skipping idle_only file_watch while bot busy");
        let _ = mgr.record_skipped_job_run(
            job,
            "file_watch",
            JobRunOutcome::SkippedIdleGuard,
            "file_watch skipped while bot is busy (idle_only)",
        );
        return false;
    }
    if job.quota_policy == QuotaPolicy::SkipWhenHigh
        && mgr.is_quota_throttled_for_bot(job.bot_id).await
    {
        debug!(job_id = %job.id, name = %job.name, "skipping file_watch due to quota guardrail");
        let _ = mgr.record_skipped_job_run(
            job,
            "file_watch",
            JobRunOutcome::SkippedQuota,
            "file_watch skipped due to quota guardrail",
        );
        return false;
    }

    let pre_check_output = if let Some(ref cmd) = job.pre_check_cmd {
        match mgr.run_job_pre_check(job, cmd).await {
            PreCheckOutcome::Skip => {
                debug!(
                    job_id = %job.id,
                    name = %job.name,
                    "file_watch pre_check_cmd returned empty exit 0; skipping LLM wake"
                );
                mgr.record_audit(
                    Some(job.bot_id),
                    None,
                    "pre_check_skip",
                    &format!("skipped file_watch job `{}` (0 tokens)", job.name),
                );
                let _ = mgr.record_skipped_job_run(
                    job,
                    "file_watch",
                    JobRunOutcome::SkippedPreCheck,
                    "file_watch pre_check_cmd exited 0 with empty output (0 tokens)",
                );
                return false;
            }
            PreCheckOutcome::Trigger(output) => Some(output),
            PreCheckOutcome::Refused(reason) => {
                warn!(job_id = %job.id, name = %job.name, %reason, "file_watch pre_check_cmd refused");
                mgr.record_audit(Some(job.bot_id), None, "pre_check_refused", &reason);
                let _ = mgr.record_skipped_job_run(
                    job,
                    "file_watch",
                    JobRunOutcome::SkippedPreCheck,
                    &reason,
                );
                return false;
            }
        }
    } else {
        None
    };

    let paths_summary = changed_paths
        .iter()
        .take(25)
        .map(|p| format!("- {}", p.display()))
        .collect::<Vec<_>>()
        .join("\n");

    let mut prompt = format!(
        "[FILE CHANGE DETECTED]\nJob: `{}`\nWatched path: `{}`\nChanged files:\n{}\n\n{}",
        job.name, job.spec, paths_summary, job.prompt
    );
    if job.target == JobTarget::Thread {
        prompt
            .push_str("\n\nWhen finished, call the `thread_done` MCP tool with a concise summary.");
    }
    let scratch = mgr.get_job_scratch(job.id).unwrap_or_default();
    let trimmed_scratch = scratch.trim();
    if !trimmed_scratch.is_empty() {
        prompt.push_str(&format!(
            "\n\n<job_scratch job_id=\"{}\">\n{}\n</job_scratch>",
            job.id, trimmed_scratch
        ));
    }
    if let Some(output) = pre_check_output {
        prompt.push_str(&format!("\n\n[Pre-check output]\n{output}"));
    }

    if let Err(err) = mgr.mark_job_ran(job.id, now, None) {
        warn!(job_id = %job.id, error = %err, "failed updating last_run_at for file_watch");
    }

    match mgr
        .execute_job_action(job, "file_watch", None, Some(prompt), false)
        .await
    {
        Ok(run) => {
            info!(
                job_id = %job.id,
                run_id = %run.id,
                name = %job.name,
                outcome = run.outcome.as_str(),
                session_id = ?run.session_id,
                "dispatched file_watch routine"
            );
            run.outcome != JobRunOutcome::Failed
        }
        Err(err) => {
            warn!(job_id = %job.id, name = %job.name, error = %err, "failed dispatching file_watch routine");
            false
        }
    }
}

fn spawn_file_watcher(weak_mgr: Weak<SessionManager>) {
    tokio::spawn(async move {
        let (fs_tx, mut fs_rx) = mpsc::unbounded_channel::<Vec<PathBuf>>();
        let watcher_res = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(event) = res {
                let interesting = matches!(
                    event.kind,
                    EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
                );
                if interesting && !event.paths.is_empty() {
                    let _ = fs_tx.send(event.paths);
                }
            }
        });

        let mut watcher: RecommendedWatcher = match watcher_res {
            Ok(w) => w,
            Err(err) => {
                warn!(error = %err, "failed initializing filesystem watcher; FileWatch jobs disabled");
                return;
            }
        };

        let mut watched_roots: HashSet<PathBuf> = HashSet::new();
        let mut active_jobs: HashMap<Uuid, (Job, PathBuf)> = HashMap::new();
        let mut pending_changes: HashMap<Uuid, (Instant, Vec<PathBuf>)> = HashMap::new();

        let mut sync_tick = tokio::time::interval(Duration::from_secs(FILE_WATCH_SYNC_SECS));
        sync_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut debounce_tick = tokio::time::interval(Duration::from_millis(500));
        debounce_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = sync_tick.tick() => {
                    let Some(mgr) = weak_mgr.upgrade() else {
                        break;
                    };
                    sync_watched_jobs(&mgr, &mut watcher, &mut watched_roots, &mut active_jobs);
                }
                Some(paths) = fs_rx.recv() => {
                    let now_inst = Instant::now();
                    for path in paths {
                        let canonical = std::fs::canonicalize(&path).unwrap_or(path);
                        for (job_id, (_job, root)) in &active_jobs {
                            if canonical.starts_with(root) {
                                let entry = pending_changes
                                    .entry(*job_id)
                                    .or_insert_with(|| (now_inst, Vec::new()));
                                entry.0 = now_inst;
                                if !entry.1.contains(&canonical) && entry.1.len() < 50 {
                                    entry.1.push(canonical.clone());
                                }
                            }
                        }
                    }
                }
                _ = debounce_tick.tick() => {
                    let Some(mgr) = weak_mgr.upgrade() else {
                        break;
                    };
                    let now_inst = Instant::now();
                    let ready_ids: Vec<Uuid> = pending_changes
                        .iter()
                        .filter(|(_, (last_seen, _))| now_inst.duration_since(*last_seen) >= FILE_WATCH_DEBOUNCE)
                        .map(|(id, _)| *id)
                        .collect();

                    for job_id in ready_ids {
                        if let Some((_, changed)) = pending_changes.remove(&job_id)
                            && let Some((job, _)) = active_jobs.get(&job_id).cloned()
                        {
                            dispatch_file_watch_change(&mgr, &job, &changed, Utc::now()).await;
                        }
                    }
                }
            }
        }
    });
}

fn sync_watched_jobs(
    mgr: &SessionManager,
    watcher: &mut RecommendedWatcher,
    watched_roots: &mut HashSet<PathBuf>,
    active_jobs: &mut HashMap<Uuid, (Job, PathBuf)>,
) {
    let jobs = match mgr.list_enabled_file_watch_jobs() {
        Ok(list) => list,
        Err(err) => {
            warn!(error = %err, "failed listing file_watch jobs");
            return;
        }
    };

    let mut desired_roots: HashSet<PathBuf> = HashSet::new();
    let mut next_jobs: HashMap<Uuid, (Job, PathBuf)> = HashMap::new();

    for job in jobs {
        let raw_path = resolve_watch_path(mgr, &job);
        if !raw_path.exists() {
            continue;
        }
        let canonical = std::fs::canonicalize(&raw_path).unwrap_or(raw_path);
        desired_roots.insert(canonical.clone());
        next_jobs.insert(job.id, (job, canonical));
    }

    for stale in watched_roots
        .difference(&desired_roots)
        .cloned()
        .collect::<Vec<_>>()
    {
        let _ = watcher.unwatch(&stale);
        watched_roots.remove(&stale);
    }

    for new_root in desired_roots
        .difference(watched_roots)
        .cloned()
        .collect::<Vec<_>>()
    {
        match watcher.watch(&new_root, RecursiveMode::Recursive) {
            Ok(()) => {
                debug!(path = %new_root.display(), "watching directory for FileWatch job");
                watched_roots.insert(new_root);
            }
            Err(err) => {
                warn!(path = %new_root.display(), error = %err, "failed adding notify watch");
            }
        }
    }

    *active_jobs = next_jobs;
}

fn resolve_watch_path(mgr: &SessionManager, job: &Job) -> PathBuf {
    let p = PathBuf::from(job.spec.trim());
    if p.is_absolute() {
        p
    } else if let Ok(bot) = mgr.get_bot(job.bot_id) {
        PathBuf::from(bot.workspace_path).join(p)
    } else {
        p
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n… [truncated]");
    out
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Timelike};
    use hespa_engine::replay::ReplayEngineFactory;
    use hespa_proto::{
        AuthMode, CreateBotSpec, CreateJobSpec, EngineKind, EventPayload, PermissionMode,
        ReasoningEffort,
    };

    use super::*;
    use crate::db::Store;

    #[test]
    fn compute_next_run_covers_all_job_kinds() {
        let now = Utc.with_ymd_and_hms(2026, 5, 10, 8, 30, 0).unwrap();

        // Cron: 9:00 UTC every day -> 2026-05-10T09:00:00Z
        let cron_next = compute_next_run(JobKind::Cron, "0 9 * * *", now)
            .unwrap()
            .unwrap();
        assert_eq!(
            cron_next,
            Utc.with_ymd_and_hms(2026, 5, 10, 9, 0, 0).unwrap()
        );

        // Invalid cron returns Err
        assert!(compute_next_run(JobKind::Cron, "not a cron", now).is_err());

        // Every & Heartbeat: integer seconds
        let every_next = compute_next_run(JobKind::Every, "300", now)
            .unwrap()
            .unwrap();
        assert_eq!(
            every_next,
            Utc.with_ymd_and_hms(2026, 5, 10, 8, 35, 0).unwrap()
        );

        let hb_next = compute_next_run(JobKind::Heartbeat, "1800", now)
            .unwrap()
            .unwrap();
        assert_eq!(hb_next, Utc.with_ymd_and_hms(2026, 5, 10, 9, 0, 0).unwrap());

        assert!(compute_next_run(JobKind::Every, "0", now).is_err());
        assert!(compute_next_run(JobKind::Heartbeat, "-10", now).is_err());

        // At: future timestamp returns Some, past/equal returns None
        let future = "2026-05-10T10:00:00Z";
        let at_future = compute_next_run(JobKind::At, future, now).unwrap();
        assert_eq!(
            at_future,
            Some(Utc.with_ymd_and_hms(2026, 5, 10, 10, 0, 0).unwrap())
        );
        let past = "2026-05-10T08:00:00Z";
        assert_eq!(compute_next_run(JobKind::At, past, now).unwrap(), None);
        assert!(compute_next_run(JobKind::At, "bad-date", now).is_err());

        // Webhook & FileWatch: always None
        assert_eq!(
            compute_next_run(JobKind::Webhook, "github-pr", now).unwrap(),
            None
        );
        assert_eq!(
            compute_next_run(JobKind::FileWatch, "/tmp/watched", now).unwrap(),
            None
        );
        assert!(compute_next_run(JobKind::FileWatch, "   ", now).is_err());
    }

    #[test]
    fn within_active_hours_handles_normal_and_wrap_around_windows() {
        let t_05 = Utc.with_ymd_and_hms(2026, 5, 10, 5, 30, 0).unwrap();
        let t_08 = Utc.with_ymd_and_hms(2026, 5, 10, 8, 0, 0).unwrap();
        let t_14 = Utc.with_ymd_and_hms(2026, 5, 10, 14, 15, 0).unwrap();
        let t_22 = Utc.with_ymd_and_hms(2026, 5, 10, 22, 0, 0).unwrap();
        let t_23 = Utc.with_ymd_and_hms(2026, 5, 10, 23, 45, 0).unwrap();
        let t_06 = Utc.with_ymd_and_hms(2026, 5, 10, 6, 0, 0).unwrap();

        // None -> always active
        assert!(within_active_hours(None, t_05));

        // Normal daytime window 08:00-22:00
        assert!(!within_active_hours(Some("08:00-22:00"), t_05));
        assert!(within_active_hours(Some("08:00-22:00"), t_08));
        assert!(within_active_hours(Some("08:00-22:00"), t_14));
        assert!(!within_active_hours(Some("08:00-22:00"), t_22));

        // Overnight wrap-around window 22:00-06:00
        assert!(within_active_hours(Some("22:00-06:00"), t_22));
        assert!(within_active_hours(Some("22:00-06:00"), t_23));
        assert!(within_active_hours(Some("22:00-06:00"), t_05));
        assert!(!within_active_hours(Some("22:00-06:00"), t_06));
        assert!(!within_active_hours(Some("22:00-06:00"), t_14));
    }

    #[tokio::test]
    async fn pre_check_cmd_zero_token_skip_vs_trigger() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

        let ws = tmp.path().join("bot-precheck");
        let (bot, _main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "checker".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "CI checker".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();

        // 1. Job whose pre_check_cmd exits 0 with empty stdout -> MUST skip waking LLM.
        let silent_job = mgr
            .create_job(&CreateJobSpec {
                bot_id: bot.id,
                name: "silent-check".to_owned(),
                kind: JobKind::Heartbeat,
                spec: "60".to_owned(),
                prompt: "Investigate alert".to_owned(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: Some("true".to_owned()),
                quota_policy: QuotaPolicy::Run,
                action: hespa_proto::JobAction::default(),
                delivery: hespa_proto::JobDelivery::default(),
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
            })
            .unwrap();

        let t1 = Utc::now() + chrono::Duration::seconds(120);
        tick_due_jobs(&mgr, t1).await;

        // next_run_at advanced, but NO thread was opened (0 tokens spent!).
        let updated_silent = store.get_job(silent_job.id).unwrap();
        assert_eq!(updated_silent.last_run_at, Some(t1));
        assert!(updated_silent.next_run_at.unwrap() > t1);
        let sessions = store.list_sessions(bot.id).unwrap();
        assert_eq!(sessions.len(), 1, "only Main session should exist");

        // 2. Job whose pre_check_cmd outputs text -> MUST wake bot and inject output.
        let noisy_job = mgr
            .create_job(&CreateJobSpec {
                bot_id: bot.id,
                name: "noisy-check".to_owned(),
                kind: JobKind::Every,
                spec: "60".to_owned(),
                prompt: "Inspect dirty files".to_owned(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: Some("echo 'M src/main.rs'".to_owned()),
                quota_policy: QuotaPolicy::Run,
                action: hespa_proto::JobAction::default(),
                delivery: hespa_proto::JobDelivery::default(),
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
            })
            .unwrap();

        let t2 = t1 + chrono::Duration::seconds(120);
        tick_due_jobs(&mgr, t2).await;

        let sessions_after = store.list_sessions(bot.id).unwrap();
        let job_thread = sessions_after
            .iter()
            .find(|s| s.title == "job: noisy-check")
            .expect("noisy pre-check should open job thread");
        let events = store.replay_events(job_thread.id, 0).unwrap();
        let prompt_text = events
            .iter()
            .find_map(|e| match &e.payload {
                EventPayload::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .unwrap();
        assert!(prompt_text.contains("[Pre-check output]"));
        assert!(prompt_text.contains("M src/main.rs"));
        let _ = noisy_job;

        // 3. Non-zero exit code with empty stdout still triggers!
        let fail_outcome = run_pre_check(&ShellExec::host(), &ws, "exit 2").await;
        assert!(matches!(fail_outcome, PreCheckOutcome::Trigger(s) if s.contains("exit_code: 2")));
    }

    #[tokio::test]
    async fn quota_guardrail_skips_when_utilization_exceeds_threshold() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

        mgr.set_quota_throttle_pct(80.0).await;

        let ws = tmp.path().join("bot-quota");
        let (bot, _main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "quotabot".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Quota test".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        let (codex_bot, _main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "codexbot".to_owned(),
                engine: EngineKind::Codex,
                workspace_path: tmp.path().join("bot-codex").to_string_lossy().into_owned(),
                persona: "Quota test".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();

        // Claude's 5-hour window at 85% >= 80%: Claude bots are throttled, Codex bots
        // (whose engine reported nothing) are not.
        mgr.observe_rate_limit(
            bot.id,
            &hespa_proto::RateLimitStatus {
                status: "allowed_warning".to_owned(),
                rate_limit_type: Some("five_hour".to_owned()),
                utilization: Some(0.85),
                resets_at: Some(Utc::now().timestamp() + 3_600),
                ..Default::default()
            },
        )
        .await;
        assert!(mgr.is_quota_throttled_for_bot(bot.id).await);
        assert!(!mgr.is_quota_throttled_for_bot(codex_bot.id).await);

        mgr.create_job(&CreateJobSpec {
            bot_id: codex_bot.id,
            name: "codex-low-prio".to_owned(),
            kind: JobKind::Every,
            spec: "60".to_owned(),
            prompt: "Background scan".to_owned(),
            target: JobTarget::Thread,
            active_hours: None,
            idle_only: false,
            pre_check_cmd: None,
            quota_policy: QuotaPolicy::SkipWhenHigh,
            action: hespa_proto::JobAction::default(),
            delivery: hespa_proto::JobDelivery::default(),
            use_local_tz: true,
            timezone: None,
            deliver_to: Vec::new(),
        })
        .unwrap();

        let throttled_job = mgr
            .create_job(&CreateJobSpec {
                bot_id: bot.id,
                name: "low-prio".to_owned(),
                kind: JobKind::Every,
                spec: "60".to_owned(),
                prompt: "Background scan".to_owned(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::SkipWhenHigh,
                action: hespa_proto::JobAction::default(),
                delivery: hespa_proto::JobDelivery::default(),
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
            })
            .unwrap();

        let critical_job = mgr
            .create_job(&CreateJobSpec {
                bot_id: bot.id,
                name: "always-run".to_owned(),
                kind: JobKind::Every,
                spec: "60".to_owned(),
                prompt: "Critical alert".to_owned(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::Run,
                action: hespa_proto::JobAction::default(),
                delivery: hespa_proto::JobDelivery::default(),
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
            })
            .unwrap();

        let future = Utc::now() + chrono::Duration::seconds(120);
        tick_due_jobs(&mgr, future).await;

        let sessions = store.list_sessions(bot.id).unwrap();
        assert!(
            !sessions.iter().any(|s| s.title == "job: low-prio"),
            "SkipWhenHigh job must be skipped when utilization >= threshold"
        );
        assert!(
            sessions.iter().any(|s| s.title == "job: always-run"),
            "Run policy job must still execute when throttled"
        );
        let codex_sessions = store.list_sessions(codex_bot.id).unwrap();
        assert!(
            codex_sessions
                .iter()
                .any(|s| s.title == "job: codex-low-prio"),
            "the guardrail reads the utilization of the job's own engine"
        );
        // Skipped job still had its next_run_at advanced so it doesn't spin.
        assert!(
            store
                .get_job(throttled_job.id)
                .unwrap()
                .next_run_at
                .unwrap()
                > future
        );
        let _ = critical_job;
    }

    #[tokio::test]
    async fn file_watch_dispatches_change_prompt() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

        let ws = tmp.path().join("bot-fw");
        let watched_dir = tmp.path().join("watched");
        std::fs::create_dir_all(&watched_dir).unwrap();

        let (bot, _main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "watcher".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Watcher".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();

        let job = mgr
            .create_job(&CreateJobSpec {
                bot_id: bot.id,
                name: "src-watch".to_owned(),
                kind: JobKind::FileWatch,
                spec: watched_dir.to_string_lossy().into_owned(),
                prompt: "Check modified files".to_owned(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::Run,
                action: hespa_proto::JobAction::default(),
                delivery: hespa_proto::JobDelivery::default(),
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
            })
            .unwrap();

        let fired =
            dispatch_file_watch_change(&mgr, &job, &[watched_dir.join("config.toml")], Utc::now())
                .await;
        assert!(fired);

        let sessions = store.list_sessions(bot.id).unwrap();
        let thread = sessions
            .iter()
            .find(|s| s.title == "job: src-watch")
            .unwrap();
        let events = store.replay_events(thread.id, 0).unwrap();
        let msg = events
            .iter()
            .find_map(|e| match &e.payload {
                EventPayload::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .unwrap();
        assert!(msg.contains("[FILE CHANGE DETECTED]"));
        assert!(msg.contains("config.toml"));
    }

    #[test]
    fn scheduled_prompt_frames_non_empty_job_scratch() {
        let job = Job {
            id: Uuid::new_v4(),
            bot_id: Uuid::new_v4(),
            name: "ci-watch".to_owned(),
            kind: JobKind::Heartbeat,
            spec: "300".to_owned(),
            prompt: "Monitor main branch CI.".to_owned(),
            target: JobTarget::Thread,
            active_hours: None,
            idle_only: false,
            pre_check_cmd: None,
            quota_policy: QuotaPolicy::SkipWhenHigh,
            action: hespa_proto::JobAction::default(),
            delivery: hespa_proto::JobDelivery::default(),
            use_local_tz: true,
            timezone: None,
            deliver_to: Vec::new(),
            enabled: true,
            webhook_secret: None,
            next_run_at: None,
            last_run_at: None,
            created_at: Utc::now(),
        };
        let without = build_scheduled_prompt_with_scratch(&job, "   ");
        assert!(!without.contains("<job_scratch"));

        let with = build_scheduled_prompt_with_scratch(&job, "last_green_sha=deadbeef");
        assert!(with.contains("<job_scratch job_id="));
        assert!(with.contains("last_green_sha=deadbeef"));
        assert!(with.contains("</job_scratch>"));
    }

    #[test]
    fn local_timezone_vs_utc_cron_and_active_hours_evaluation() {
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 10, 15, 0).unwrap();

        // UTC cron (`use_local_tz = false`) matches `compute_next_run` verbatim.
        let utc_next = compute_next_run_for_job(JobKind::Cron, "0 12 * * *", false, now)
            .unwrap()
            .unwrap();
        assert_eq!(
            utc_next,
            compute_next_run(JobKind::Cron, "0 12 * * *", now)
                .unwrap()
                .unwrap()
        );
        assert_eq!(utc_next.hour(), 12);
        assert_eq!(utc_next.minute(), 0);

        // Local-timezone cron (`use_local_tz = true`) evaluates against `chrono::Local`
        // and converts back to `DateTime<Utc>`.
        let local_next = compute_next_run_for_job(JobKind::Cron, "30 14 * * *", true, now)
            .unwrap()
            .unwrap();
        assert!(local_next > now);
        let local_view = local_next.with_timezone(&Local);
        assert_eq!(local_view.hour(), 14);
        assert_eq!(local_view.minute(), 30);

        // Active-hours UTC vs Local check: construct windows dynamically around the actual
        // UTC and Local hour so the test is deterministic in every timezone (including UTC+0!).
        let local_now = now.with_timezone(&Local);
        let local_start = format!("{:02}:00", local_now.hour());
        let local_end = format!("{:02}:00", (local_now.hour() + 2) % 24);
        let local_window = format!("{local_start}-{local_end}");
        assert!(is_within_active_hours_tz(&local_window, true, now));

        let local_outside_start = format!("{:02}:00", (local_now.hour() + 3) % 24);
        let local_outside_end = format!("{:02}:00", (local_now.hour() + 5) % 24);
        let local_outside = format!("{local_outside_start}-{local_outside_end}");
        assert!(!is_within_active_hours_tz(&local_outside, true, now));

        assert!(is_within_active_hours_tz("10:00-11:00", false, now));
        assert!(!is_within_active_hours_tz("11:00-12:00", false, now));
    }

    #[tokio::test]
    async fn run_job_now_backup_creates_snapshots_prunes_retention_and_records_run() {
        use hespa_proto::{EpistemicState, JobAction, JobDelivery, RememberFactSpec};

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

        let ws = tmp.path().join("bot-backup");
        let (bot, _main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "archivist".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Backup routine".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();

        // Seed a memory fact so `memory.db` exists and is included in the snapshot.
        let _ = mgr.remember_memory(&RememberFactSpec {
            bot_id: Some(bot.id),
            subject: "backup".to_owned(),
            predicate: "verified".to_owned(),
            object: "true".to_owned(),
            valid_from: None,
            source_session_id: None,
            source_seq: None,
            epistemic: EpistemicState::Confirmed,
            base_salience: None,
        });

        let backup_dest = tmp.path().join("auto-backups");
        let job = mgr
            .create_job(&CreateJobSpec {
                bot_id: bot.id,
                name: "daily-backup".to_owned(),
                kind: JobKind::Cron,
                spec: "0 3 * * *".to_owned(),
                prompt: String::new(),
                target: JobTarget::Thread,
                active_hours: Some("03:00-03:05".to_owned()),
                idle_only: true,
                pre_check_cmd: Some("true".to_owned()),
                quota_policy: QuotaPolicy::SkipWhenHigh,
                action: JobAction::Backup {
                    dest_dir: Some(backup_dest.to_string_lossy().into_owned()),
                    keep_last: Some(2),
                },
                delivery: JobDelivery::Silent,
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
            })
            .unwrap();

        // Run 4 times manually -> must ignore active_hours/pre_check_cmd, create snapshots,
        // and prune older `auto-*` directories down to `keep_last = 2`.
        let mut last_run = None;
        for _ in 0..4 {
            let run = mgr.run_job_now(job.id).await.unwrap();
            assert_eq!(run.trigger, "manual");
            assert_eq!(run.outcome, JobRunOutcome::Succeeded);
            assert!(run.summary.contains("hespa.db"));
            assert!(run.summary.contains("memory.db"));
            assert!(run.finished_at.is_some());
            last_run = Some(run);
        }
        assert!(last_run.unwrap().summary.contains("pruned 1 old backup(s)"));

        // Verify only 2 `auto-*` snapshot directories remain and each has valid SQLite DBs.
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(&backup_dest)
            .unwrap()
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        assert_eq!(
            dirs.len(),
            2,
            "expected retention pruning to keep 2 backups"
        );
        for dir in &dirs {
            assert!(dir.join("hespa.db").is_file());
            assert!(dir.join("memory.db").is_file());
            let conn = rusqlite::Connection::open(dir.join("hespa.db")).unwrap();
            let count: i64 = conn
                .query_row("SELECT COUNT(*) FROM bots", [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 1);
        }

        // Silent delivery must NOT post to Postfach.
        assert!(store.list_postfach(false).unwrap().is_empty());

        // All 4 runs are recorded in job_runs.
        let runs = store.list_job_runs(Some(job.id), 10).unwrap();
        assert_eq!(runs.len(), 4);
        assert!(runs.iter().all(|r| r.outcome == JobRunOutcome::Succeeded));
    }

    #[tokio::test]
    async fn run_job_now_evolve_layer_a_with_zero_episodes_is_nothing_to_do_and_zero_llm_calls() {
        use std::future::Future;
        use std::pin::Pin;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use hespa_engine::{EngineError, EngineFactory, EngineHandle, EngineHealth, LaunchConfig};
        use hespa_proto::{JobAction, JobDelivery};

        struct CountingEngineFactory {
            launches: Arc<AtomicUsize>,
        }

        impl EngineFactory for CountingEngineFactory {
            fn spawn<'life0, 'async_trait>(
                &'life0 self,
                _config: LaunchConfig,
            ) -> Pin<
                Box<
                    dyn Future<
                            Output = Result<
                                (
                                    Box<dyn EngineHandle>,
                                    tokio::sync::mpsc::Receiver<EventPayload>,
                                ),
                                EngineError,
                            >,
                        > + Send
                        + 'async_trait,
                >,
            >
            where
                'life0: 'async_trait,
                Self: 'async_trait,
            {
                let launches = Arc::clone(&self.launches);
                Box::pin(async move {
                    launches.fetch_add(1, Ordering::SeqCst);
                    Err(EngineError::Spawn {
                        binary: "counting-mock".to_owned(),
                        source: std::io::Error::other(
                            "should never spawn LLM on 0 friction episodes",
                        ),
                    })
                })
            }

            fn check_health<'life0, 'async_trait>(
                &'life0 self,
            ) -> Pin<
                Box<dyn Future<Output = Result<EngineHealth, EngineError>> + Send + 'async_trait>,
            >
            where
                'life0: 'async_trait,
                Self: 'async_trait,
            {
                Box::pin(async {
                    Ok(EngineHealth {
                        binary_path: "mock".to_owned(),
                        version: "mock".to_owned(),
                        logged_in: true,
                        auth_method: None,
                        subscription_type: None,
                    })
                })
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let launches = Arc::new(AtomicUsize::new(0));
        let engine = Arc::new(CountingEngineFactory {
            launches: Arc::clone(&launches),
        });
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

        let ws = tmp.path().join("bot-evo-a");
        let (bot, _main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "evolver".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Evolver".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();

        let job = mgr
            .create_job(&CreateJobSpec {
                bot_id: bot.id,
                name: "nightly-evolve-a".to_owned(),
                kind: JobKind::Cron,
                spec: "0 2 * * *".to_owned(),
                prompt: String::new(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::SkipWhenHigh,
                action: JobAction::EvolveLayerA,
                delivery: JobDelivery::InboxOnOutput,
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
            })
            .unwrap();

        let run = mgr.run_job_now(job.id).await.unwrap();
        assert_eq!(run.trigger, "manual");
        assert_eq!(run.outcome, JobRunOutcome::NothingToDo);
        assert!(run.summary.contains("0 open friction"));
        assert_eq!(
            launches.load(Ordering::SeqCst),
            0,
            "0 LLM calls must occur when 0 open friction episodes exist"
        );
        // InboxOnOutput stays silent on NothingToDo!
        assert!(store.list_postfach(false).unwrap().is_empty());

        // Switching to InboxAlways posts even on NothingToDo!
        mgr.update_job(
            job.id,
            &hespa_proto::UpdateJobSpec {
                delivery: Some(JobDelivery::InboxAlways),
                ..Default::default()
            },
        )
        .unwrap();
        let run2 = mgr.run_job_now(job.id).await.unwrap();
        assert_eq!(run2.outcome, JobRunOutcome::NothingToDo);
        assert_eq!(launches.load(Ordering::SeqCst), 0);
        let postfach = store.list_postfach(false).unwrap();
        assert_eq!(postfach.len(), 1);
        assert!(postfach[0].title.contains("nightly-evolve-a"));
    }
}
