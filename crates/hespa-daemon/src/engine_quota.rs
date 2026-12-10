//! Per-engine usage-limit snapshots: merging engine reports, staleness and status.
//!
//! Engines report limits in two ways (see `hespa_engine::quota`): during turns (Claude
//! `rate_limit_event`, Codex `account/rateLimits/updated`), merged window by window, and
//! on demand (Codex `account/rateLimits/read`, `agy usage --json`), which replace the
//! snapshot. Values are never guessed: engines without an official surface are listed as
//! "not reported".

use hespa_proto::{
    EngineKind, EngineQuota, QuotaSource, QuotaStatus, QuotaWindow, RateLimitStatus,
};

/// Engines in the order the clients list them.
pub const ENGINE_ORDER: [EngineKind; 5] = [
    EngineKind::ClaudeCode,
    EngineKind::Codex,
    EngineKind::Gemini,
    EngineKind::Antigravity,
    EngineKind::Acp,
];

/// A snapshot whose newest value is older than this is marked stale.
pub const STALE_AFTER_SECS: i64 = 60 * 60;

/// After a turn, engines with a read call refresh their snapshot when it is older than
/// this (and no refresh was attempted within it).
pub const AUTO_REFRESH_AFTER_SECS: i64 = 10 * 60;

/// Whether `engine` has an official surface that reports usage limits.
pub const fn engine_reports_quota(engine: EngineKind) -> bool {
    matches!(
        engine,
        EngineKind::ClaudeCode | EngineKind::Codex | EngineKind::Antigravity
    )
}

/// Windows of a stream update. Engines that only report a single utilization (older
/// Claude Code versions) become one window keyed by `rate_limit_type`.
fn stream_windows(info: &RateLimitStatus) -> Vec<QuotaWindow> {
    if !info.windows.is_empty() {
        return info.windows.clone();
    }
    let Some(util) = info.utilization else {
        return Vec::new();
    };
    let key = info
        .rate_limit_type
        .clone()
        .unwrap_or_else(|| "default".to_owned());
    vec![QuotaWindow {
        label: hespa_engine::quota::claude_window_label(&key),
        key,
        used_pct: Some(crate::scheduler::utilization_to_pct(util)),
        resets_at: info.resets_at,
        limited: info.status.eq_ignore_ascii_case("rejected"),
        source: QuotaSource::Stream,
        ..QuotaWindow::default()
    }]
}

/// Merges a rate-limit update reported during a turn into `existing`: windows with the
/// same key are replaced, others are kept. `None` when the update carries no window.
pub fn merge_stream(
    existing: Option<EngineQuota>,
    engine: EngineKind,
    info: &RateLimitStatus,
    now: i64,
) -> Option<EngineQuota> {
    let updates = stream_windows(info);
    if updates.is_empty() {
        return None;
    }
    let mut quota = existing.unwrap_or_else(|| EngineQuota {
        engine,
        ..EngineQuota::default()
    });
    for mut window in updates {
        window.observed_at = now;
        window.source = QuotaSource::Stream;
        window.stale = false;
        match quota.windows.iter_mut().find(|w| w.key == window.key) {
            Some(slot) => *slot = window,
            None => quota.windows.push(window),
        }
    }
    quota.windows.sort_by(|a, b| a.key.cmp(&b.key));
    if info.plan.is_some() {
        quota.account.clone_from(&info.plan);
    }
    quota.error = None;
    Some(quota)
}

/// Replaces `existing` with an on-demand reading, keeping the account label when the
/// reading has none.
pub fn apply_read(
    existing: Option<&EngineQuota>,
    mut reading: EngineQuota,
    now: i64,
) -> EngineQuota {
    for window in &mut reading.windows {
        window.observed_at = now;
        window.source = QuotaSource::Read;
        window.stale = false;
    }
    if reading.account.is_none() {
        reading.account = existing.and_then(|q| q.account.clone());
    }
    reading.error = None;
    reading
}

/// Records a failed on-demand read on the snapshot, keeping its last values.
pub fn apply_read_error(
    existing: Option<EngineQuota>,
    engine: EngineKind,
    error: String,
) -> EngineQuota {
    let mut quota = existing.unwrap_or_else(|| EngineQuota {
        engine,
        ..EngineQuota::default()
    });
    quota.error = Some(error);
    quota
}

/// Fills the derived fields (`stale`, `status`, `observed_at`, `reported`,
/// `can_refresh`) for serving at `now`.
pub fn finalize(
    mut quota: EngineQuota,
    now: i64,
    throttle_pct: f64,
    can_refresh: bool,
) -> EngineQuota {
    quota.reported = engine_reports_quota(quota.engine);
    quota.can_refresh = can_refresh;
    for window in &mut quota.windows {
        window.stale = window.resets_at.is_some_and(|r| r <= now);
    }
    quota.observed_at = quota.windows.iter().map(|w| w.observed_at).max();
    quota.stale = quota
        .observed_at
        .is_some_and(|t| now.saturating_sub(t) > STALE_AFTER_SECS);
    quota.status = status_of(&quota, throttle_pct);
    quota
}

fn status_of(quota: &EngineQuota, throttle_pct: f64) -> QuotaStatus {
    let current: Vec<&QuotaWindow> = quota.windows.iter().filter(|w| !w.stale).collect();
    if current.is_empty() {
        return QuotaStatus::Unknown;
    }
    if current
        .iter()
        .any(|w| w.limited || w.used_pct.is_some_and(|u| u >= 100.0))
    {
        return QuotaStatus::Limited;
    }
    if current
        .iter()
        .any(|w| w.used_pct.is_some_and(|u| u >= throttle_pct))
    {
        return QuotaStatus::Near;
    }
    QuotaStatus::Ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(key: &str, used: f64, resets_at: Option<i64>) -> QuotaWindow {
        QuotaWindow {
            key: key.to_owned(),
            label: key.to_owned(),
            used_pct: Some(used),
            resets_at,
            ..QuotaWindow::default()
        }
    }

    fn update(windows: Vec<QuotaWindow>) -> RateLimitStatus {
        RateLimitStatus {
            status: "allowed".to_owned(),
            windows,
            ..RateLimitStatus::default()
        }
    }

    #[test]
    fn stream_updates_merge_by_window_key() {
        let first = merge_stream(
            None,
            EngineKind::ClaudeCode,
            &update(vec![
                window("five_hour", 10.0, None),
                window("seven_day", 20.0, None),
            ]),
            100,
        )
        .unwrap();
        assert_eq!(first.windows.len(), 2);
        assert!(first.windows.iter().all(|w| w.observed_at == 100));

        let second = merge_stream(
            Some(first),
            EngineKind::ClaudeCode,
            &update(vec![window("seven_day", 35.0, None)]),
            200,
        )
        .unwrap();
        let five = second
            .windows
            .iter()
            .find(|w| w.key == "five_hour")
            .unwrap();
        let week = second
            .windows
            .iter()
            .find(|w| w.key == "seven_day")
            .unwrap();
        assert_eq!((five.used_pct, five.observed_at), (Some(10.0), 100));
        assert_eq!((week.used_pct, week.observed_at), (Some(35.0), 200));
    }

    #[test]
    fn legacy_single_utilization_becomes_a_window() {
        let info = RateLimitStatus {
            status: "allowed".to_owned(),
            rate_limit_type: Some("seven_day".to_owned()),
            utilization: Some(0.4),
            resets_at: Some(50),
            ..RateLimitStatus::default()
        };
        let q = merge_stream(None, EngineKind::ClaudeCode, &info, 1).unwrap();
        assert_eq!(q.windows[0].label, "weekly");
        assert_eq!(q.windows[0].used_pct, Some(40.0));
        assert!(
            merge_stream(None, EngineKind::ClaudeCode, &RateLimitStatus::default(), 1).is_none()
        );
    }

    #[test]
    fn plan_from_stream_is_kept_and_reads_keep_the_account() {
        let info = RateLimitStatus {
            plan: Some("plus".to_owned()),
            ..update(vec![window("codex:primary", 5.0, None)])
        };
        let q = merge_stream(None, EngineKind::Codex, &info, 1).unwrap();
        assert_eq!(q.account.as_deref(), Some("plus"));
        let read = apply_read(
            Some(&q),
            EngineQuota {
                engine: EngineKind::Codex,
                windows: vec![window("codex:secondary", 50.0, None)],
                ..EngineQuota::default()
            },
            9,
        );
        assert_eq!(read.account.as_deref(), Some("plus"));
        assert_eq!(read.windows.len(), 1, "a read replaces the snapshot");
        assert_eq!(read.windows[0].source, QuotaSource::Read);
        assert_eq!(read.windows[0].observed_at, 9);
    }

    #[test]
    fn status_and_staleness() {
        let now = 10_000;
        let mut q = EngineQuota {
            engine: EngineKind::ClaudeCode,
            windows: vec![window("a", 30.0, Some(now + 60))],
            ..EngineQuota::default()
        };
        q.windows[0].observed_at = now - 10;
        let f = finalize(q.clone(), now, 80.0, false);
        assert_eq!(f.status, QuotaStatus::Ok);
        assert!(f.reported && !f.stale && !f.can_refresh);
        assert_eq!(f.observed_at, Some(now - 10));

        q.windows[0].used_pct = Some(85.0);
        assert_eq!(
            finalize(q.clone(), now, 80.0, false).status,
            QuotaStatus::Near
        );
        q.windows[0].limited = true;
        assert_eq!(
            finalize(q.clone(), now, 80.0, false).status,
            QuotaStatus::Limited
        );

        // The window reset since it was observed: its value no longer counts.
        let reset = finalize(q.clone(), now + 120, 80.0, false);
        assert!(reset.windows[0].stale);
        assert_eq!(reset.status, QuotaStatus::Unknown);
        assert_eq!(reset.max_used_pct(), None);

        // Old observations are flagged with their age.
        q.windows[0].resets_at = None;
        let old = finalize(q, now + STALE_AFTER_SECS + 60, 80.0, false);
        assert!(old.stale);
        assert_eq!(old.status, QuotaStatus::Limited);
    }

    #[test]
    fn engines_without_a_surface_are_not_reported() {
        let gemini = finalize(
            EngineQuota {
                engine: EngineKind::Gemini,
                ..EngineQuota::default()
            },
            1,
            80.0,
            false,
        );
        assert!(!gemini.reported);
        assert_eq!(gemini.status, QuotaStatus::Unknown);
        assert!(engine_reports_quota(EngineKind::Antigravity));
        assert!(!engine_reports_quota(EngineKind::Acp));
    }

    #[test]
    fn read_errors_keep_the_last_values() {
        let q = EngineQuota {
            engine: EngineKind::Codex,
            windows: vec![window("codex:primary", 5.0, None)],
            ..EngineQuota::default()
        };
        let e = apply_read_error(Some(q), EngineKind::Codex, "boom".to_owned());
        assert_eq!(e.windows.len(), 1);
        assert_eq!(e.error.as_deref(), Some("boom"));
    }
}
