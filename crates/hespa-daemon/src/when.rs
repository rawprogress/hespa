//! Plain-language time expressions for one-shot jobs (`at`) and per-job IANA time zones.
//!
//! Accepted `at` expressions (case-insensitive), resolved against "now" in the job's time
//! zone (or the host's local zone):
//!
//! - ISO / RFC 3339: `2026-12-24T18:00:00+01:00`, `2026-12-24T18:00`, `2026-12-24 18:00`
//! - Relative: `+2h`, `+30m`, `+1h30m`, `+1d`, `in 2h`, `in 45 minutes`, `in 3 days`
//! - Day words: `today 18:00`, `tomorrow 09:00`, `heute 18:00`, `morgen 09:00`,
//!   `übermorgen 9:00`
//! - Weekdays: `fri 18:00`, `friday 18:00`, `fr 18:00`, `freitag 18:00` (next occurrence)
//! - A bare time: `18:00`, `9am`, `9:30pm` (today, or tomorrow once it has passed)
//!
//! Hours/minutes add exact elapsed time; days add calendar days and keep the wall-clock
//! time across DST changes. Wall-clock times that fall into a DST gap move forward.

use chrono::{DateTime, Local, Timelike, Utc};
use jiff::civil::{Date, Time, Weekday};
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, ToSpan, ZonedDateTime};

/// A job's effective time zone.
#[derive(Debug, Clone)]
pub enum JobZone {
    Utc,
    /// The host's local zone (`use_local_tz = true`).
    Local,
    Iana(TimeZone),
}

impl JobZone {
    /// The zone for a job: an explicit IANA `timezone` wins over `use_local_tz`.
    pub fn for_job(timezone: Option<&str>, use_local_tz: bool) -> Result<Self, String> {
        match timezone.map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => parse_timezone(name).map(Self::Iana),
            None if use_local_tz => Ok(Self::Local),
            None => Ok(Self::Utc),
        }
    }

    /// Like [`Self::for_job`], falling back to `use_local_tz` for an unknown zone name.
    pub fn for_job_lossy(timezone: Option<&str>, use_local_tz: bool) -> Self {
        Self::for_job(timezone, use_local_tz).unwrap_or(if use_local_tz {
            Self::Local
        } else {
            Self::Utc
        })
    }

    /// The jiff time zone.
    pub fn tz(&self) -> TimeZone {
        match self {
            Self::Utc => TimeZone::UTC,
            Self::Local => TimeZone::system(),
            Self::Iana(tz) => tz.clone(),
        }
    }

    /// Minute of the day of `now` in this zone.
    pub fn minute_of_day(&self, now: DateTime<Utc>) -> u32 {
        match self {
            Self::Utc => now.hour() * 60 + now.minute(),
            Self::Local => {
                let local = now.with_timezone(&Local);
                local.hour() * 60 + local.minute()
            }
            Self::Iana(tz) => to_zoned(now, tz).map_or_else(
                || now.hour() * 60 + now.minute(),
                |z| {
                    u32::try_from(z.hour()).unwrap_or(0) * 60
                        + u32::try_from(z.minute()).unwrap_or(0)
                },
            ),
        }
    }
}

/// Parses an IANA time zone name (`Europe/Berlin`, `America/New_York`, `UTC`).
pub fn parse_timezone(raw: &str) -> Result<TimeZone, String> {
    TimeZone::get(raw.trim()).map_err(|_| {
        format!(
            "unknown time zone `{}` (use an IANA name like \"Europe/Berlin\")",
            raw.trim()
        )
    })
}

/// Validates an optional `timezone` value and returns it trimmed (`None` when blank).
pub fn normalize_timezone(raw: Option<&str>) -> Result<Option<String>, String> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => {
            parse_timezone(name)?;
            Ok(Some(name.to_owned()))
        }
        None => Ok(None),
    }
}

fn to_zoned(at: DateTime<Utc>, tz: &TimeZone) -> Option<ZonedDateTime> {
    let ts = Timestamp::new(
        at.timestamp(),
        i32::try_from(at.timestamp_subsec_nanos()).ok()?,
    )
    .ok()?;
    Some(ts.to_zoned_datetime(tz.clone()))
}

/// The wall-clock time of `at` in `tz`.
pub(crate) fn utc_to_naive(at: DateTime<Utc>, tz: &TimeZone) -> Option<chrono::NaiveDateTime> {
    let civil = to_zoned(at, tz)?.datetime();
    let date = chrono::NaiveDate::from_ymd_opt(
        i32::from(civil.year()),
        u32::try_from(civil.month()).ok()?,
        u32::try_from(civil.day()).ok()?,
    )?;
    date.and_hms_opt(
        u32::try_from(civil.hour()).ok()?,
        u32::try_from(civil.minute()).ok()?,
        u32::try_from(civil.second()).ok()?,
    )
}

/// The instant of wall-clock time `naive` in `tz` (gaps resolve forward, folds earlier).
pub(crate) fn naive_to_utc(naive: chrono::NaiveDateTime, tz: &TimeZone) -> Option<DateTime<Utc>> {
    let civil = jiff::civil::DateTime::new(
        i16::try_from(chrono::Datelike::year(&naive)).ok()?,
        i8::try_from(chrono::Datelike::month(&naive)).ok()?,
        i8::try_from(chrono::Datelike::day(&naive)).ok()?,
        i8::try_from(naive.hour()).ok()?,
        i8::try_from(naive.minute()).ok()?,
        i8::try_from(naive.second()).ok()?,
        0,
    )
    .ok()?;
    let zoned = civil.to_zoned_datetime(tz.clone()).ok()?;
    to_chrono(zoned.timestamp()).ok()
}

fn to_chrono(ts: Timestamp) -> Result<DateTime<Utc>, String> {
    DateTime::<Utc>::from_timestamp(
        ts.as_second(),
        u32::try_from(ts.subsec_nanosecond()).unwrap_or(0),
    )
    .ok_or_else(|| "time out of range".to_owned())
}

/// Resolves a plain-language `at` expression to an absolute instant.
pub fn parse_when(expr: &str, now: DateTime<Utc>, zone: &JobZone) -> Result<DateTime<Utc>, String> {
    let raw = expr.trim();
    if raw.is_empty() {
        return Err("empty time expression".to_owned());
    }
    // Absolute timestamps with an offset need no zone.
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Ok(dt.with_timezone(&Utc));
    }
    let tz = zone.tz();
    let now_z = to_zoned(now, &tz).ok_or_else(|| "current time out of range".to_owned())?;
    let lower = raw.to_lowercase();
    let lower = lower.trim();

    if let Some(rest) = lower
        .strip_prefix('+')
        .or_else(|| lower.strip_prefix("in "))
    {
        return relative(rest, &now_z).and_then(|z| to_chrono(z.timestamp()));
    }
    if let Some(z) = civil_datetime(lower, &tz)? {
        return to_chrono(z.timestamp());
    }

    let mut words = lower.split_whitespace();
    let first = words.next().unwrap_or_default();
    let rest: Vec<&str> = words.collect();
    let rest_str = rest.join(" ");

    if let Some(offset_days) = day_word(first) {
        let time = if rest_str.is_empty() {
            Time::constant(9, 0, 0, 0)
        } else {
            parse_clock(&rest_str)?
        };
        let date = now_z
            .date()
            .checked_add(offset_days.days())
            .map_err(|e| e.to_string())?;
        let z = at_wall_clock(date, time, &tz)?;
        if offset_days == 0 && z.timestamp() <= now_z.timestamp() {
            return Err(format!("`{raw}` is already in the past"));
        }
        return to_chrono(z.timestamp());
    }

    if let Some(weekday) = weekday_word(first) {
        let time = if rest_str.is_empty() {
            Time::constant(9, 0, 0, 0)
        } else {
            parse_clock(&rest_str)?
        };
        let today = now_z.date();
        let ahead = i64::from(weekday.to_monday_zero_offset())
            - i64::from(today.weekday().to_monday_zero_offset());
        let mut days = ahead.rem_euclid(7);
        let mut z = at_wall_clock(
            today.checked_add(days.days()).map_err(|e| e.to_string())?,
            time,
            &tz,
        )?;
        if z.timestamp() <= now_z.timestamp() {
            days += 7;
            z = at_wall_clock(
                today.checked_add(days.days()).map_err(|e| e.to_string())?,
                time,
                &tz,
            )?;
        }
        return to_chrono(z.timestamp());
    }

    if rest.is_empty()
        && let Ok(time) = parse_clock(first)
    {
        let today = now_z.date();
        let mut z = at_wall_clock(today, time, &tz)?;
        if z.timestamp() <= now_z.timestamp() {
            z = at_wall_clock(
                today.checked_add(1.days()).map_err(|e| e.to_string())?,
                time,
                &tz,
            )?;
        }
        return to_chrono(z.timestamp());
    }

    Err(format!(
        "could not understand `{raw}` (try `+2h`, `tomorrow 09:00`, `fri 18:00` or an ISO time)"
    ))
}

/// Canonical schedule spec for a job: `at` expressions become RFC 3339 instants (with the
/// job zone's offset), other kinds pass through trimmed.
pub fn normalize_at_spec(spec: &str, now: DateTime<Utc>, zone: &JobZone) -> Result<String, String> {
    let instant = parse_when(spec, now, zone)?;
    let tz = zone.tz();
    let zoned = to_zoned(instant, &tz).ok_or_else(|| "time out of range".to_owned())?;
    let offset = zoned.offset();
    let fixed = chrono::FixedOffset::east_opt(offset.seconds())
        .ok_or_else(|| "invalid UTC offset".to_owned())?;
    Ok(instant
        .with_timezone(&fixed)
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// A short, human-readable local timestamp (`Thu 2026-12-10 09:00 CET`) for prompts.
pub fn describe_now(now: DateTime<Utc>, zone: &JobZone) -> String {
    let tz = zone.tz();
    match to_zoned(now, &tz) {
        Some(z) => {
            let name = match zone {
                JobZone::Iana(_) => tz
                    .iana_name()
                    .map(|n| format!(" ({n})"))
                    .unwrap_or_default(),
                JobZone::Local => tz
                    .iana_name()
                    .map(|n| format!(" ({n})"))
                    .unwrap_or_default(),
                JobZone::Utc => String::new(),
            };
            format!("{}{name}", z.strftime("%a %Y-%m-%d %H:%M %Z"))
        }
        None => now.format("%a %Y-%m-%d %H:%M UTC").to_string(),
    }
}

fn relative(rest: &str, now: &ZonedDateTime) -> Result<ZonedDateTime, String> {
    let rest = rest.trim();
    if rest.is_empty() {
        return Err("missing duration after `+`".to_owned());
    }
    let mut hours: i64 = 0;
    let mut minutes: i64 = 0;
    let mut days: i64 = 0;
    let mut weeks: i64 = 0;
    let compact: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
    let mut chars = compact.chars().peekable();
    let mut any = false;
    while chars.peek().is_some() {
        let mut digits = String::new();
        while let Some(c) = chars.peek().copied().filter(char::is_ascii_digit) {
            digits.push(c);
            chars.next();
        }
        let mut unit = String::new();
        while let Some(c) = chars.peek().copied().filter(|c| c.is_alphabetic()) {
            unit.push(c);
            chars.next();
        }
        if digits.is_empty() || unit.is_empty() {
            return Err(format!("could not understand duration `{rest}`"));
        }
        let n: i64 = digits
            .parse()
            .map_err(|_| format!("duration `{rest}` is too large"))?;
        match unit.as_str() {
            "m" | "min" | "mins" | "minute" | "minutes" | "minute(n)" | "minuten" => minutes += n,
            "h" | "hr" | "hrs" | "hour" | "hours" | "std" | "stunde" | "stunden" => hours += n,
            "d" | "day" | "days" | "tag" | "tage" | "tagen" => days += n,
            "w" | "week" | "weeks" | "woche" | "wochen" => weeks += n,
            other => return Err(format!("unknown time unit `{other}` in `{rest}`")),
        }
        any = true;
    }
    if !any {
        return Err(format!("could not understand duration `{rest}`"));
    }
    // Calendar part first (keeps the wall clock across DST), then exact elapsed time.
    let calendar = Span::new()
        .try_days(days + weeks * 7)
        .map_err(|e| e.to_string())?;
    let exact = Span::new()
        .try_hours(hours)
        .and_then(|s| s.try_minutes(minutes))
        .map_err(|e| e.to_string())?;
    let shifted = now.checked_add(calendar).map_err(|e| e.to_string())?;
    let shifted = shifted
        .timestamp()
        .checked_add(exact)
        .map_err(|e| e.to_string())?
        .to_zoned_datetime(now.time_zone().clone());
    if shifted.timestamp() <= now.timestamp() {
        return Err(format!("duration `{rest}` must be greater than zero"));
    }
    Ok(shifted)
}

fn civil_datetime(lower: &str, tz: &TimeZone) -> Result<Option<ZonedDateTime>, String> {
    let normalized = lower.replacen(' ', "T", 1);
    let looks_like_date = lower.len() >= 10
        && lower.as_bytes().get(4) == Some(&b'-')
        && lower.as_bytes().get(7) == Some(&b'-');
    if !looks_like_date {
        return Ok(None);
    }
    if let Ok(dt) = normalized.parse::<jiff::civil::DateTime>() {
        return at_wall_clock(dt.date(), dt.time(), tz).map(Some);
    }
    if let Ok(date) = lower.parse::<Date>() {
        return at_wall_clock(date, Time::constant(9, 0, 0, 0), tz).map(Some);
    }
    Err(format!("invalid date/time `{lower}`"))
}

fn at_wall_clock(date: Date, time: Time, tz: &TimeZone) -> Result<ZonedDateTime, String> {
    // `compatible`: gaps move forward, folds pick the earlier instant.
    date.to_datetime(time)
        .to_zoned_datetime(tz.clone())
        .map_err(|e| e.to_string())
}

fn day_word(word: &str) -> Option<i64> {
    match word {
        "today" | "heute" => Some(0),
        "tomorrow" | "tmrw" | "morgen" => Some(1),
        "übermorgen" | "uebermorgen" => Some(2),
        _ => None,
    }
}

fn weekday_word(word: &str) -> Option<Weekday> {
    let w = word.trim_end_matches('.');
    Some(match w {
        "mon" | "monday" | "mo" | "montag" => Weekday::Monday,
        "tue" | "tues" | "tuesday" | "di" | "dienstag" => Weekday::Tuesday,
        "wed" | "wednesday" | "mi" | "mittwoch" => Weekday::Wednesday,
        "thu" | "thur" | "thurs" | "thursday" | "do" | "donnerstag" => Weekday::Thursday,
        "fri" | "friday" | "fr" | "freitag" => Weekday::Friday,
        "sat" | "saturday" | "sa" | "samstag" | "sonnabend" => Weekday::Saturday,
        "sun" | "sunday" | "so" | "sonntag" => Weekday::Sunday,
        _ => return None,
    })
}

/// Parses `18:00`, `9:05`, `18`, `9am`, `9:30pm`, `18 uhr`, `18:00 uhr`.
fn parse_clock(raw: &str) -> Result<Time, String> {
    let s = raw
        .trim()
        .trim_start_matches("at ")
        .trim_start_matches("um ");
    let s = s.trim_end_matches("uhr").trim();
    let (body, pm) = if let Some(b) = s.strip_suffix("pm") {
        (b.trim(), Some(true))
    } else if let Some(b) = s.strip_suffix("am") {
        (b.trim(), Some(false))
    } else {
        (s, None)
    };
    let (h, m) = match body.split_once(':').or_else(|| body.split_once('.')) {
        Some((h, m)) => (h, m),
        None => (body, "0"),
    };
    let mut hour: i8 = h
        .trim()
        .parse()
        .map_err(|_| format!("invalid time `{raw}`"))?;
    let minute: i8 = m
        .trim()
        .parse()
        .map_err(|_| format!("invalid time `{raw}`"))?;
    if let Some(pm) = pm {
        if !(1..=12).contains(&hour) {
            return Err(format!("invalid time `{raw}`"));
        }
        hour = match (hour, pm) {
            (12, false) => 0,
            (12, true) => 12,
            (h, true) => h + 12,
            (h, false) => h,
        };
    }
    Time::new(hour, minute, 0, 0).map_err(|_| format!("invalid time `{raw}`"))
}

/// Next fire time of a Cron expression evaluated on the wall clock of `tz`.
///
/// Cron fields describe local wall-clock times: the expression is matched against the
/// zone's civil time and each match is mapped back to an instant (DST gaps move
/// forward, a repeated hour fires once).
pub fn next_cron_in_zone(
    cron: &croner::Cron,
    tz: &TimeZone,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, String> {
    let now_z = to_zoned(now, tz).ok_or_else(|| "current time out of range".to_owned())?;
    // Treat the zone's wall clock as if it were UTC so croner iterates civil time.
    let civil = now_z.datetime();
    let mut cursor = naive_as_utc(civil)?;
    for _ in 0..1000 {
        let next_civil = cron
            .find_next_occurrence(&cursor, false)
            .map_err(|e| e.to_string())?;
        let civil_dt = jiff::civil::DateTime::new(
            i16::try_from(chrono::Datelike::year(&next_civil)).map_err(|e| e.to_string())?,
            i8::try_from(chrono::Datelike::month(&next_civil)).map_err(|e| e.to_string())?,
            i8::try_from(chrono::Datelike::day(&next_civil)).map_err(|e| e.to_string())?,
            i8::try_from(next_civil.hour()).map_err(|e| e.to_string())?,
            i8::try_from(next_civil.minute()).map_err(|e| e.to_string())?,
            i8::try_from(next_civil.second()).map_err(|e| e.to_string())?,
            0,
        )
        .map_err(|e| e.to_string())?;
        let zoned = civil_dt
            .to_zoned_datetime(tz.clone())
            .map_err(|e| e.to_string())?;
        let instant = to_chrono(zoned.timestamp())?;
        if instant > now {
            return Ok(instant);
        }
        cursor = next_civil;
    }
    Err("no upcoming cron occurrence found".to_owned())
}

fn naive_as_utc(civil: jiff::civil::DateTime) -> Result<DateTime<Utc>, String> {
    let naive = chrono::NaiveDate::from_ymd_opt(
        i32::from(civil.year()),
        u32::try_from(civil.month()).map_err(|e| e.to_string())?,
        u32::try_from(civil.day()).map_err(|e| e.to_string())?,
    )
    .and_then(|d| {
        d.and_hms_opt(
            u32::try_from(civil.hour()).ok()?,
            u32::try_from(civil.minute()).ok()?,
            u32::try_from(civil.second()).ok()?,
        )
    })
    .ok_or_else(|| "invalid civil time".to_owned())?;
    Ok(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;
    use std::str::FromStr;

    fn berlin() -> JobZone {
        JobZone::Iana(parse_timezone("Europe/Berlin").unwrap())
    }

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
    }

    #[test]
    fn relative_offsets_are_exact_durations() {
        let now = utc(2026, 12, 10, 8, 0);
        assert_eq!(
            parse_when("+2h", now, &berlin()).unwrap(),
            utc(2026, 12, 10, 10, 0)
        );
        assert_eq!(
            parse_when("+30m", now, &berlin()).unwrap(),
            utc(2026, 12, 10, 8, 30)
        );
        assert_eq!(
            parse_when("+1h30m", now, &berlin()).unwrap(),
            utc(2026, 12, 10, 9, 30)
        );
        assert_eq!(
            parse_when("in 45 minutes", now, &berlin()).unwrap(),
            utc(2026, 12, 10, 8, 45)
        );
        assert_eq!(
            parse_when("in 2 Stunden", now, &berlin()).unwrap(),
            utc(2026, 12, 10, 10, 0)
        );
        assert_eq!(
            parse_when("+1w", now, &JobZone::Utc).unwrap(),
            utc(2026, 12, 17, 8, 0)
        );
        assert!(parse_when("+0m", now, &berlin()).is_err());
        assert!(parse_when("+2x", now, &berlin()).is_err());
        assert!(parse_when("+", now, &berlin()).is_err());
    }

    #[test]
    fn day_words_and_weekdays_use_the_job_zone() {
        // Thu 2026-12-10 08:00 UTC = 09:00 CET.
        let now = utc(2026, 12, 10, 8, 0);
        assert_eq!(
            parse_when("tomorrow 09:00", now, &berlin()).unwrap(),
            utc(2026, 12, 11, 8, 0)
        );
        assert_eq!(
            parse_when("morgen 9:00", now, &berlin()).unwrap(),
            utc(2026, 12, 11, 8, 0)
        );
        assert_eq!(
            parse_when("übermorgen 18 uhr", now, &berlin()).unwrap(),
            utc(2026, 12, 12, 17, 0)
        );
        assert_eq!(
            parse_when("today 18:00", now, &berlin()).unwrap(),
            utc(2026, 12, 10, 17, 0)
        );
        assert!(parse_when("today 08:00", now, &berlin()).is_err());
        // Friday is tomorrow.
        assert_eq!(
            parse_when("fri 18:00", now, &berlin()).unwrap(),
            utc(2026, 12, 11, 17, 0)
        );
        assert_eq!(
            parse_when("Freitag 18:00", now, &berlin()).unwrap(),
            utc(2026, 12, 11, 17, 0)
        );
        // Thursday 08:00 local already passed today -> next week.
        assert_eq!(
            parse_when("thu 08:00", now, &berlin()).unwrap(),
            utc(2026, 12, 17, 7, 0)
        );
        // Thursday later today -> today.
        assert_eq!(
            parse_when("do 20:00", now, &berlin()).unwrap(),
            utc(2026, 12, 10, 19, 0)
        );
        // Bare times roll over to tomorrow once passed.
        assert_eq!(
            parse_when("18:00", now, &berlin()).unwrap(),
            utc(2026, 12, 10, 17, 0)
        );
        assert_eq!(
            parse_when("7am", now, &berlin()).unwrap(),
            utc(2026, 12, 11, 6, 0)
        );
        assert_eq!(
            parse_when("9:30pm", now, &berlin()).unwrap(),
            utc(2026, 12, 10, 20, 30)
        );
        assert!(parse_when("someday", now, &berlin()).is_err());
        assert!(parse_when("tomorrow 25:00", now, &berlin()).is_err());
    }

    #[test]
    fn iso_inputs_with_and_without_offset() {
        let now = utc(2026, 12, 10, 8, 0);
        assert_eq!(
            parse_when("2026-12-24T18:00:00+01:00", now, &JobZone::Utc).unwrap(),
            utc(2026, 12, 24, 17, 0)
        );
        assert_eq!(
            parse_when("2026-12-24 18:00", now, &berlin()).unwrap(),
            utc(2026, 12, 24, 17, 0)
        );
        assert_eq!(
            parse_when("2026-07-01T18:00", now, &berlin()).unwrap(),
            utc(2026, 7, 1, 16, 0)
        );
        assert!(parse_when("2026-13-01 10:00", now, &berlin()).is_err());
    }

    #[test]
    fn dst_transitions_keep_wall_clock_for_calendar_offsets() {
        // Europe/Berlin springs forward on 2027-03-28 (02:00 -> 03:00).
        // Sat 2027-03-27 09:00 CET = 08:00 UTC.
        let now = utc(2027, 3, 27, 8, 0);
        // "tomorrow 09:00" is 09:00 CEST = 07:00 UTC.
        assert_eq!(
            parse_when("tomorrow 09:00", now, &berlin()).unwrap(),
            utc(2027, 3, 28, 7, 0)
        );
        // +1d keeps the wall clock (09:00 local), +24h is exact elapsed time.
        assert_eq!(
            parse_when("+1d", now, &berlin()).unwrap(),
            utc(2027, 3, 28, 7, 0)
        );
        assert_eq!(
            parse_when("+24h", now, &berlin()).unwrap(),
            utc(2027, 3, 28, 8, 0)
        );
        // 02:30 does not exist that night: it moves forward to 03:30 CEST (01:30 UTC).
        assert_eq!(
            parse_when("tomorrow 02:30", now, &berlin()).unwrap(),
            utc(2027, 3, 28, 1, 30)
        );
        // Fall back on 2026-10-25 (03:00 -> 02:00): 02:30 is ambiguous, earlier wins.
        let now = utc(2026, 10, 24, 12, 0);
        assert_eq!(
            parse_when("tomorrow 02:30", now, &berlin()).unwrap(),
            utc(2026, 10, 25, 0, 30)
        );
        assert_eq!(
            parse_when("tomorrow 09:00", now, &berlin()).unwrap(),
            utc(2026, 10, 25, 8, 0)
        );
    }

    #[test]
    fn normalized_at_spec_carries_the_zone_offset() {
        let now = utc(2026, 12, 10, 8, 0);
        assert_eq!(
            normalize_at_spec("tomorrow 09:00", now, &berlin()).unwrap(),
            "2026-12-11T09:00:00+01:00"
        );
        assert_eq!(
            normalize_at_spec("+2h", now, &JobZone::Utc).unwrap(),
            "2026-12-10T10:00:00Z"
        );
        let summer = utc(2026, 7, 1, 8, 0);
        assert_eq!(
            normalize_at_spec("18:00", summer, &berlin()).unwrap(),
            "2026-07-01T18:00:00+02:00"
        );
    }

    #[test]
    fn timezone_validation() {
        assert_eq!(
            normalize_timezone(Some(" America/New_York "))
                .unwrap()
                .as_deref(),
            Some("America/New_York")
        );
        assert_eq!(normalize_timezone(Some("  ")).unwrap(), None);
        assert!(normalize_timezone(Some("Mars/Base")).is_err());
        assert!(JobZone::for_job(Some("Nope/Nope"), true).is_err());
        assert!(matches!(
            JobZone::for_job_lossy(Some("Nope/Nope"), false),
            JobZone::Utc
        ));
    }

    #[test]
    fn describe_now_names_the_zone() {
        let now = utc(2026, 12, 10, 8, 0);
        assert_eq!(
            describe_now(now, &berlin()),
            "Thu 2026-12-10 09:00 CET (Europe/Berlin)"
        );
        assert_eq!(describe_now(now, &JobZone::Utc), "Thu 2026-12-10 08:00 UTC");
    }

    #[test]
    fn cron_follows_wall_clock_across_dst() {
        let cron = croner::Cron::from_str("0 9 * * *").unwrap();
        let tz = parse_timezone("Europe/Berlin").unwrap();
        // Before spring forward: 09:00 CET = 08:00 UTC.
        let now = utc(2027, 3, 27, 9, 0);
        let next = next_cron_in_zone(&cron, &tz, now).unwrap();
        assert_eq!(next, utc(2027, 3, 28, 7, 0));
        let after = next_cron_in_zone(&cron, &tz, next).unwrap();
        assert_eq!(after, utc(2027, 3, 29, 7, 0));
        // A New York schedule at 18:00 local.
        let ny = parse_timezone("America/New_York").unwrap();
        let cron = croner::Cron::from_str("0 18 * * FRI").unwrap();
        let next = next_cron_in_zone(&cron, &ny, utc(2026, 12, 10, 8, 0)).unwrap();
        assert_eq!(next, utc(2026, 12, 11, 23, 0));
        // Ambiguous fall-back hour fires once.
        let cron = croner::Cron::from_str("30 2 * * *").unwrap();
        let first = next_cron_in_zone(&cron, &tz, utc(2026, 10, 24, 12, 0)).unwrap();
        assert_eq!(first, utc(2026, 10, 25, 0, 30));
        let second = next_cron_in_zone(&cron, &tz, first).unwrap();
        assert_eq!(second, utc(2026, 10, 26, 1, 30));
    }
}
