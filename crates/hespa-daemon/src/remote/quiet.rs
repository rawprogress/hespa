//! Quiet hours (`[notifications] quiet_hours = "22:00-07:00"`) and the per-notification
//! delivery decision (priority, silent delivery, desktop suppression).

use chrono::{DateTime, Local, Timelike, Utc};
use hespa_proto::{NotificationConfig, NotifyKind, NotifyPriority, QuietHoursMode};
use jiff::tz::TimeZone;

/// A daily time window in minutes since midnight; `start > end` wraps past midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietHours {
    pub start_min: u16,
    pub end_min: u16,
}

impl QuietHours {
    /// Parses `"HH:MM-HH:MM"` (24-hour clock). Equal start and end are rejected.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let (start, end) = raw
            .split_once('-')
            .ok_or_else(|| format!("quiet_hours `{raw}` must look like \"22:00-07:00\""))?;
        let start_min = parse_hhmm(start)?;
        let end_min = parse_hhmm(end)?;
        if start_min == end_min {
            return Err(format!(
                "quiet_hours `{raw}` has the same start and end time"
            ));
        }
        Ok(Self { start_min, end_min })
    }

    /// Whether `minute_of_day` (0..1440) falls inside the window (start inclusive, end
    /// exclusive).
    pub const fn contains(self, minute_of_day: u16) -> bool {
        if self.start_min < self.end_min {
            minute_of_day >= self.start_min && minute_of_day < self.end_min
        } else {
            minute_of_day >= self.start_min || minute_of_day < self.end_min
        }
    }
}

fn parse_hhmm(raw: &str) -> Result<u16, String> {
    let raw = raw.trim();
    let (h, m) = raw
        .split_once(':')
        .ok_or_else(|| format!("`{raw}` is not a HH:MM time"))?;
    let h: u16 = h
        .trim()
        .parse()
        .map_err(|_| format!("`{raw}` is not a HH:MM time"))?;
    let m: u16 = m
        .trim()
        .parse()
        .map_err(|_| format!("`{raw}` is not a HH:MM time"))?;
    if h > 23 || m > 59 {
        return Err(format!("`{raw}` is not a valid time of day"));
    }
    Ok(h * 60 + m)
}

/// Parses an IANA time zone name.
pub fn parse_timezone(raw: &str) -> Result<TimeZone, String> {
    TimeZone::get(raw.trim())
        .map_err(|_| format!("unknown time zone `{raw}` (use an IANA name like \"Europe/Berlin\")"))
}

/// Minute of the day of `now` in `timezone` (IANA name) or the local time zone.
pub fn minute_of_day(now: DateTime<Utc>, timezone: Option<&str>) -> u16 {
    let zoned = timezone
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|tz| parse_timezone(tz).ok())
        .and_then(|tz| {
            jiff::Timestamp::from_second(now.timestamp())
                .ok()
                .map(|ts| ts.to_zoned_datetime(tz))
        });
    let (h, m) = match zoned {
        Some(t) => (
            u32::try_from(t.hour()).unwrap_or(0),
            u32::try_from(t.minute()).unwrap_or(0),
        ),
        None => {
            let t = now.with_timezone(&Local);
            (t.hour(), t.minute())
        }
    };
    u16::try_from(h * 60 + m).unwrap_or(0)
}

/// Whether quiet hours are active at `now` (invalid settings never silence anything).
pub fn is_quiet(cfg: &NotificationConfig, now: DateTime<Utc>) -> bool {
    let Some(window) = cfg
        .quiet_hours
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|raw| QuietHours::parse(raw).ok())
    else {
        return false;
    };
    window.contains(minute_of_day(now, cfg.timezone.as_deref()))
}

/// How one notification is delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delivery {
    pub priority: NotifyPriority,
    /// Deliver without sound or vibration (quiet hours).
    pub silent: bool,
    /// Show a native desktop notification.
    pub desktop: bool,
    /// Hold for the end-of-quiet-hours summary instead of delivering now.
    pub hold: bool,
}

/// Decides priority and silence for a notification of `kind` at `now`.
pub fn delivery_for(cfg: &NotificationConfig, kind: NotifyKind, now: DateTime<Utc>) -> Delivery {
    delivery_with_priority(cfg, kind, None, now)
}

/// Like [`delivery_for`] with an explicit per-event priority (`None` = the kind's
/// configured priority). `urgent` gets through quiet hours unless
/// `urgent_bypasses_quiet_hours = false`.
pub fn delivery_with_priority(
    cfg: &NotificationConfig,
    kind: NotifyKind,
    priority: Option<NotifyPriority>,
    now: DateTime<Utc>,
) -> Delivery {
    let priority = priority.unwrap_or_else(|| cfg.priority_for(kind));
    let bypass = cfg.quiet_hours_bypass.contains(&kind)
        || (priority == NotifyPriority::Urgent && cfg.urgent_bypasses_quiet_hours);
    let quiet = !bypass && is_quiet(cfg, now);
    match (quiet, cfg.quiet_hours_mode) {
        (false, _) => Delivery {
            priority,
            silent: false,
            desktop: cfg.desktop,
            hold: false,
        },
        (true, QuietHoursMode::Silent) => Delivery {
            priority: NotifyPriority::Min,
            silent: true,
            desktop: false,
            hold: false,
        },
        (true, QuietHoursMode::Hold) => Delivery {
            priority,
            silent: true,
            desktop: false,
            hold: true,
        },
    }
}

/// Problems with the quiet-hours settings, for `hespa doctor` and startup logs.
pub fn validate(cfg: &NotificationConfig) -> Vec<String> {
    let mut problems = Vec::new();
    if let Some(raw) = cfg.quiet_hours.as_deref().filter(|s| !s.trim().is_empty())
        && let Err(err) = QuietHours::parse(raw)
    {
        problems.push(err);
    }
    if let Some(tz) = cfg.timezone.as_deref().filter(|s| !s.trim().is_empty())
        && let Err(err) = parse_timezone(tz)
    {
        problems.push(err);
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn cfg(quiet: &str, tz: Option<&str>) -> NotificationConfig {
        NotificationConfig {
            desktop: true,
            quiet_hours: Some(quiet.to_owned()),
            timezone: tz.map(str::to_owned),
            ..NotificationConfig::default()
        }
    }

    #[test]
    fn parses_and_wraps_midnight() {
        let q = QuietHours::parse("22:00-07:00").unwrap();
        assert_eq!(q.start_min, 22 * 60);
        assert_eq!(q.end_min, 7 * 60);
        assert!(q.contains(22 * 60));
        assert!(q.contains(23 * 60 + 59));
        assert!(q.contains(0));
        assert!(q.contains(6 * 60 + 59));
        assert!(!q.contains(7 * 60));
        assert!(!q.contains(12 * 60));
        assert!(!q.contains(21 * 60 + 59));

        let day = QuietHours::parse("09:30 - 17:00").unwrap();
        assert!(day.contains(9 * 60 + 30));
        assert!(!day.contains(17 * 60));
        assert!(!day.contains(0));
    }

    #[test]
    fn rejects_malformed_windows() {
        assert!(QuietHours::parse("22-07").is_err());
        assert!(QuietHours::parse("24:00-07:00").is_err());
        assert!(QuietHours::parse("22:00-07:60").is_err());
        assert!(QuietHours::parse("08:00-08:00").is_err());
        assert!(QuietHours::parse("late").is_err());
    }

    #[test]
    fn quiet_hours_follow_the_configured_time_zone() {
        // 21:30 UTC is 23:30 in Berlin (summer, UTC+2) and 14:30 in Los Angeles (UTC-7).
        let now = Utc.with_ymd_and_hms(2026, 7, 1, 21, 30, 0).unwrap();
        assert!(is_quiet(&cfg("22:00-07:00", Some("Europe/Berlin")), now));
        assert!(!is_quiet(
            &cfg("22:00-07:00", Some("America/Los_Angeles")),
            now
        ));
        assert!(!is_quiet(&cfg("22:00-07:00", Some("UTC")), now));

        // Winter: Berlin is UTC+1, so 21:30 UTC is 22:30 — still quiet; 05:59 UTC is 06:59.
        let winter_late = Utc.with_ymd_and_hms(2026, 1, 15, 21, 30, 0).unwrap();
        assert!(is_quiet(
            &cfg("22:00-07:00", Some("Europe/Berlin")),
            winter_late
        ));
        let winter_morning = Utc.with_ymd_and_hms(2026, 1, 15, 5, 59, 0).unwrap();
        assert!(is_quiet(
            &cfg("22:00-07:00", Some("Europe/Berlin")),
            winter_morning
        ));
        let winter_wake = Utc.with_ymd_and_hms(2026, 1, 15, 6, 0, 0).unwrap();
        assert!(!is_quiet(
            &cfg("22:00-07:00", Some("Europe/Berlin")),
            winter_wake
        ));

        // Invalid settings never silence notifications.
        assert!(!is_quiet(&cfg("nonsense", Some("UTC")), now));
        assert_eq!(validate(&cfg("nonsense", Some("Mars/Base"))).len(), 2);
        assert!(validate(&cfg("22:00-07:00", Some("Asia/Tokyo"))).is_empty());
    }

    #[test]
    fn permission_prompts_bypass_quiet_hours_by_default() {
        let now = Utc.with_ymd_and_hms(2026, 7, 1, 23, 0, 0).unwrap();
        let mut c = cfg("22:00-07:00", Some("UTC"));
        c.quiet_hours_mode = QuietHoursMode::Silent;

        let perm = delivery_for(&c, NotifyKind::Permission, now);
        assert!(!perm.silent);
        assert!(perm.desktop);
        assert_eq!(perm.priority, NotifyPriority::High);

        let done = delivery_for(&c, NotifyKind::TurnFinished, now);
        assert!(done.silent);
        assert!(!done.desktop);
        assert_eq!(done.priority, NotifyPriority::Min);

        // Bypass list and priority overrides are configurable.
        let mut custom = c.clone();
        custom.quiet_hours_bypass = vec![NotifyKind::Failure];
        custom
            .priority
            .insert(NotifyKind::Failure, NotifyPriority::Urgent);
        assert!(delivery_for(&custom, NotifyKind::Permission, now).silent);
        let failure = delivery_for(&custom, NotifyKind::Failure, now);
        assert!(!failure.silent);
        assert_eq!(failure.priority, NotifyPriority::Urgent);

        // Outside quiet hours the configured priority applies.
        let noon = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).unwrap();
        let inbox = delivery_for(&c, NotifyKind::Inbox, noon);
        assert!(!inbox.silent);
        assert_eq!(inbox.priority, NotifyPriority::Default);
    }

    #[test]
    fn hold_mode_holds_and_urgent_gets_through() {
        let now = Utc.with_ymd_and_hms(2026, 7, 1, 23, 0, 0).unwrap();
        let c = cfg("22:00-07:00", Some("UTC"));
        assert_eq!(c.quiet_hours_mode, QuietHoursMode::Hold);

        let inbox = delivery_for(&c, NotifyKind::Inbox, now);
        assert!(inbox.hold);
        assert!(!inbox.desktop);

        // Per-event urgent priority bypasses quiet hours by default …
        let urgent =
            delivery_with_priority(&c, NotifyKind::Inbox, Some(NotifyPriority::Urgent), now);
        assert!(!urgent.hold);
        assert!(!urgent.silent);
        assert_eq!(urgent.priority, NotifyPriority::Urgent);
        // … unless turned off.
        let mut strict = c.clone();
        strict.urgent_bypasses_quiet_hours = false;
        assert!(
            delivery_with_priority(
                &strict,
                NotifyKind::Inbox,
                Some(NotifyPriority::Urgent),
                now
            )
            .hold
        );

        // Permission prompts are on the bypass list.
        assert!(!delivery_for(&c, NotifyKind::Permission, now).hold);

        // Outside quiet hours a per-event priority wins over the kind's.
        let noon = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).unwrap();
        let low = delivery_with_priority(&c, NotifyKind::Failure, Some(NotifyPriority::Low), noon);
        assert_eq!(low.priority, NotifyPriority::Low);
        assert!(!low.hold);
    }
}
