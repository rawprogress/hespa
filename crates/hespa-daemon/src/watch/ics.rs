//! Minimal iCalendar (RFC 5545) reader for `calendar_watch` jobs.
//!
//! Reads `VEVENT`s (UID, SUMMARY, DTSTART/DTEND/DURATION, LOCATION, DESCRIPTION, STATUS,
//! RRULE, EXDATE, RECURRENCE-ID) and expands recurrences with a documented RRULE subset:
//! `FREQ=DAILY|WEEKLY|MONTHLY|YEARLY` with `INTERVAL`, `COUNT`, `UNTIL`, `BYDAY` (weekly;
//! monthly with optional ordinal such as `2TU` or `-1FR`) and `BYMONTHDAY` (monthly).
//! Events whose rule uses anything else only produce their first occurrence.
//!
//! `TZID` parameters resolve through the IANA database; unknown zones (for example
//! Windows names) and floating times use the job's time zone.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Utc, Weekday};
use jiff::tz::TimeZone;

use crate::when::{naive_to_utc, parse_timezone};

/// Longest description kept per occurrence (characters).
const DESCRIPTION_MAX_CHARS: usize = 400;
/// Longest summary / location kept per event (characters).
const SUMMARY_MAX_CHARS: usize = 200;
/// Upper bound on recurrence iterations per event (protects against huge `COUNT`s).
const MAX_EXPANSION_STEPS: usize = 20_000;
/// Recurrence periods and candidate dates evaluated per calendar read, across all
/// events (bounds CPU for hostile calendars).
pub const EXPANSION_BUDGET: usize = 200_000;
/// Most events read from one calendar.
const MAX_EVENTS: usize = 5_000;

/// One `VEVENT` as written in the file.
#[derive(Debug, Clone, Default)]
pub struct Event {
    pub uid: String,
    pub summary: String,
    pub location: Option<String>,
    pub description: Option<String>,
    start: Option<IcsTime>,
    end: Option<IcsTime>,
    duration: Option<Duration>,
    rrule: Option<String>,
    exdates: Vec<IcsTime>,
    recurrence_id: Option<IcsTime>,
    cancelled: bool,
}

/// A concrete occurrence of an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    pub uid: String,
    pub summary: String,
    pub start: DateTime<Utc>,
    pub end: Option<DateTime<Utc>>,
    pub all_day: bool,
    pub location: Option<String>,
    pub description: Option<String>,
}

impl Occurrence {
    /// Dedupe key for reminders: one per event instance.
    pub fn key(&self) -> String {
        format!("{}@{}", self.uid, self.start.timestamp())
    }
}

/// A date or date-time property value.
#[derive(Debug, Clone, PartialEq, Eq)]
enum IcsTime {
    /// `YYYYMMDD` (all-day, floating).
    Date(NaiveDate),
    /// `...Z`.
    Utc(NaiveDateTime),
    /// Local wall time with an optional `TZID` (None = floating).
    Local(NaiveDateTime, Option<String>),
}

impl IcsTime {
    fn is_date(&self) -> bool {
        matches!(self, Self::Date(_))
    }

    /// The zone the wall-clock value lives in.
    fn zone(&self, default_tz: &TimeZone) -> TimeZone {
        match self {
            Self::Utc(_) => TimeZone::UTC,
            Self::Local(_, Some(tzid)) => {
                parse_timezone(tzid).unwrap_or_else(|_| default_tz.clone())
            }
            Self::Date(_) | Self::Local(_, None) => default_tz.clone(),
        }
    }

    fn naive(&self) -> NaiveDateTime {
        match self {
            Self::Date(d) => d.and_time(NaiveTime::MIN),
            Self::Utc(n) | Self::Local(n, _) => *n,
        }
    }

    fn instant(&self, default_tz: &TimeZone) -> Option<DateTime<Utc>> {
        match self {
            Self::Utc(n) => Some(n.and_utc()),
            _ => naive_to_utc(self.naive(), &self.zone(default_tz)),
        }
    }
}

/// Parses all `VEVENT`s of an iCalendar document.
pub fn parse_calendar(text: &str) -> Result<Vec<Event>, String> {
    let lines = unfold(text);
    if !lines
        .iter()
        .any(|l| l.eq_ignore_ascii_case("BEGIN:VCALENDAR"))
    {
        return Err("not an iCalendar file (missing BEGIN:VCALENDAR)".to_owned());
    }
    let mut events = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut current: Option<Event> = None;
    for line in lines {
        let Some((name, params, value)) = split_property(&line) else {
            continue;
        };
        match name.as_str() {
            "BEGIN" => {
                let comp = value.to_ascii_uppercase();
                if comp == "VEVENT" && stack.last().map(String::as_str) == Some("VCALENDAR") {
                    current = Some(Event::default());
                }
                stack.push(comp);
                continue;
            }
            "END" => {
                let comp = value.to_ascii_uppercase();
                if comp == "VEVENT"
                    && stack.len() >= 2
                    && let Some(ev) = current.take()
                    && ev.start.is_some()
                    && events.len() < MAX_EVENTS
                {
                    events.push(ev);
                }
                stack.pop();
                continue;
            }
            _ => {}
        }
        // Only direct VEVENT properties (not nested VALARM).
        if stack.last().map(String::as_str) != Some("VEVENT") {
            continue;
        }
        let Some(ev) = current.as_mut() else {
            continue;
        };
        match name.as_str() {
            "UID" => ev.uid = value,
            "SUMMARY" => ev.summary = truncate(&unescape(&value), SUMMARY_MAX_CHARS),
            "LOCATION" => {
                ev.location =
                    Some(truncate(&unescape(&value), SUMMARY_MAX_CHARS)).filter(|s| !s.is_empty());
            }
            "DESCRIPTION" => {
                ev.description = Some(truncate(&unescape(&value), DESCRIPTION_MAX_CHARS))
                    .filter(|s| !s.is_empty());
            }
            "STATUS" => ev.cancelled = value.eq_ignore_ascii_case("CANCELLED"),
            "DTSTART" => ev.start = parse_time(&value, &params),
            "DTEND" => ev.end = parse_time(&value, &params),
            "DURATION" => ev.duration = parse_duration(&value),
            "RRULE" => ev.rrule = Some(value),
            "RECURRENCE-ID" => ev.recurrence_id = parse_time(&value, &params),
            "EXDATE" => {
                for part in value.split(',') {
                    if let Some(t) = parse_time(part, &params) {
                        ev.exdates.push(t);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(events)
}

/// Occurrences starting in `(from, to]`, sorted by start. Overridden instances
/// (`RECURRENCE-ID`) replace the generated ones; cancelled events are dropped.
pub fn occurrences_between(
    events: &[Event],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    default_tz: &TimeZone,
) -> Vec<Occurrence> {
    let mut budget = EXPANSION_BUDGET;
    occurrences_with_budget(events, from, to, default_tz, &mut budget)
}

/// [`occurrences_between`] with an explicit expansion budget (shared by all events;
/// once spent, remaining recurrences are not expanded).
pub(crate) fn occurrences_with_budget(
    events: &[Event],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    default_tz: &TimeZone,
    budget: &mut usize,
) -> Vec<Occurrence> {
    // uid -> instants that have an override (or a cancelled override).
    let mut overridden: HashMap<&str, HashSet<i64>> = HashMap::new();
    for ev in events {
        if let Some(rid) = ev
            .recurrence_id
            .as_ref()
            .and_then(|r| r.instant(default_tz))
        {
            overridden
                .entry(ev.uid.as_str())
                .or_default()
                .insert(rid.timestamp());
        }
    }

    let mut out = Vec::new();
    for ev in events {
        if ev.cancelled {
            continue;
        }
        let Some(start) = ev.start.as_ref() else {
            continue;
        };
        let length = event_length(ev, default_tz);
        let skip = overridden.get(ev.uid.as_str());
        let excluded: HashSet<i64> = ev
            .exdates
            .iter()
            .filter_map(|x| x.instant(default_tz))
            .map(|x| x.timestamp())
            .collect();
        let starts = if ev.recurrence_id.is_some() {
            start.instant(default_tz).into_iter().collect()
        } else {
            expand(start, ev.rrule.as_deref(), from, to, default_tz, budget)
        };
        for s in starts {
            if s <= from || s > to {
                continue;
            }
            let ts = s.timestamp();
            if excluded.contains(&ts)
                || (ev.recurrence_id.is_none() && skip.is_some_and(|set| set.contains(&ts)))
            {
                continue;
            }
            out.push(Occurrence {
                uid: if ev.uid.is_empty() {
                    ev.summary.clone()
                } else {
                    ev.uid.clone()
                },
                summary: if ev.summary.is_empty() {
                    "(untitled event)".to_owned()
                } else {
                    ev.summary.clone()
                },
                start: s,
                end: length.map(|d| s + d),
                all_day: start.is_date(),
                location: ev.location.clone(),
                description: ev.description.clone(),
            });
        }
    }
    out.sort_by(|a, b| {
        a.start
            .cmp(&b.start)
            .then_with(|| a.summary.cmp(&b.summary))
    });
    out
}

fn event_length(ev: &Event, default_tz: &TimeZone) -> Option<Duration> {
    if let Some(d) = ev.duration {
        return Some(d);
    }
    let start = ev.start.as_ref()?.instant(default_tz)?;
    let end = ev.end.as_ref()?.instant(default_tz)?;
    (end > start).then(|| end - start)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug, Clone)]
struct Rule {
    freq: Freq,
    interval: u32,
    count: Option<usize>,
    until: Option<IcsTime>,
    /// (ordinal, weekday); ordinal 0 = every such weekday.
    by_day: Vec<(i32, Weekday)>,
    by_month_day: Vec<i32>,
}

fn parse_rule(raw: &str) -> Option<Rule> {
    let mut freq = None;
    let mut rule = Rule {
        freq: Freq::Daily,
        interval: 1,
        count: None,
        until: None,
        by_day: Vec::new(),
        by_month_day: Vec::new(),
    };
    for part in raw.split(';').filter(|p| !p.is_empty()) {
        let (key, value) = part.split_once('=')?;
        match key.to_ascii_uppercase().as_str() {
            "FREQ" => {
                freq = Some(match value.to_ascii_uppercase().as_str() {
                    "DAILY" => Freq::Daily,
                    "WEEKLY" => Freq::Weekly,
                    "MONTHLY" => Freq::Monthly,
                    "YEARLY" => Freq::Yearly,
                    _ => return None,
                });
            }
            "INTERVAL" => rule.interval = value.parse().ok().filter(|n: &u32| *n > 0)?,
            "COUNT" => rule.count = Some(value.parse().ok()?),
            "UNTIL" => rule.until = Some(parse_time(value, &[])?),
            "BYDAY" => {
                for d in value.split(',') {
                    rule.by_day.push(parse_by_day(d)?);
                }
            }
            "BYMONTHDAY" => {
                for d in value.split(',') {
                    let n: i32 = d.parse().ok()?;
                    if n == 0 || !(-31..=31).contains(&n) {
                        return None;
                    }
                    rule.by_month_day.push(n);
                }
            }
            "WKST" => {}
            _ => return None,
        }
    }
    rule.freq = freq?;
    // Supported combinations only.
    let ok = match rule.freq {
        Freq::Daily | Freq::Yearly => rule.by_day.is_empty() && rule.by_month_day.is_empty(),
        Freq::Weekly => rule.by_month_day.is_empty() && rule.by_day.iter().all(|(n, _)| *n == 0),
        Freq::Monthly => rule.by_day.is_empty() || rule.by_month_day.is_empty(),
    };
    ok.then_some(rule)
}

fn parse_by_day(raw: &str) -> Option<(i32, Weekday)> {
    let raw = raw.trim();
    if raw.len() < 2 {
        return None;
    }
    let (ord, day) = raw.split_at(raw.len() - 2);
    let weekday = match day.to_ascii_uppercase().as_str() {
        "MO" => Weekday::Mon,
        "TU" => Weekday::Tue,
        "WE" => Weekday::Wed,
        "TH" => Weekday::Thu,
        "FR" => Weekday::Fri,
        "SA" => Weekday::Sat,
        "SU" => Weekday::Sun,
        _ => return None,
    };
    let ordinal = if ord.is_empty() {
        0
    } else {
        let n: i32 = ord.trim_start_matches('+').parse().ok()?;
        if n == 0 || !(-5..=5).contains(&n) {
            return None;
        }
        n
    };
    Some((ordinal, weekday))
}

/// First period worth evaluating for occurrences after `from`: rules without `COUNT`
/// jump there arithmetically (one period of margin for time zones), rules with
/// `COUNT` must count from the start.
fn first_period(rule: &Rule, base: NaiveDate, from: DateTime<Utc>, zone: &TimeZone) -> i64 {
    if rule.count.is_some() {
        return 0;
    }
    let from_date = crate::when::utc_to_naive(from, zone)
        .map_or_else(|| from.date_naive(), |n| n.date())
        .pred_opt()
        .unwrap_or(base);
    if from_date <= base {
        return 0;
    }
    let units = match rule.freq {
        Freq::Daily => (from_date - base).num_days(),
        Freq::Weekly => (from_date - base).num_days() / 7,
        Freq::Monthly => {
            (i64::from(from_date.year()) * 12 + i64::from(from_date.month0()))
                - (i64::from(base.year()) * 12 + i64::from(base.month0()))
        }
        Freq::Yearly => i64::from(from_date.year()) - i64::from(base.year()),
    };
    (units / i64::from(rule.interval) - 1).max(0)
}

/// Start instants of an event in `(from - margin, horizon]` (chronological order).
fn expand(
    start: &IcsTime,
    rrule: Option<&str>,
    from: DateTime<Utc>,
    horizon: DateTime<Utc>,
    default_tz: &TimeZone,
    budget: &mut usize,
) -> Vec<DateTime<Utc>> {
    let Some(first) = start.instant(default_tz) else {
        return Vec::new();
    };
    let Some(rule) = rrule.and_then(parse_rule) else {
        return vec![first];
    };
    let zone = start.zone(default_tz);
    let base = start.naive();
    let time = base.time();
    let until = rule.until.as_ref().and_then(|u| u.instant(&zone));
    let mut out = Vec::new();
    let mut emitted = 0usize;
    let skip = first_period(&rule, base.date(), from, &zone);
    for period in 0..MAX_EXPANSION_STEPS {
        if *budget == 0 {
            break;
        }
        let Ok(period) = i64::try_from(period) else {
            break;
        };
        let Some(step) = skip
            .checked_add(period)
            .and_then(|p| p.checked_mul(i64::from(rule.interval)))
        else {
            break;
        };
        let Some(dates) = period_dates(&rule, base.date(), step) else {
            break;
        };
        *budget = budget.saturating_sub(1 + dates.len());
        let mut past_horizon = false;
        for date in dates {
            if date < base.date() {
                continue;
            }
            let Some(at) = naive_to_utc(date.and_time(time), &zone) else {
                continue;
            };
            if until.is_some_and(|u| at > u) || rule.count.is_some_and(|c| emitted >= c) {
                return out;
            }
            if at > horizon {
                past_horizon = true;
                break;
            }
            emitted += 1;
            out.push(at);
        }
        if past_horizon {
            break;
        }
    }
    out
}

/// Candidate dates of the `step`-th period (sorted).
fn period_dates(rule: &Rule, base: NaiveDate, step: i64) -> Option<Vec<NaiveDate>> {
    match rule.freq {
        Freq::Daily => Some(vec![base.checked_add_signed(Duration::days(step))?]),
        Freq::Weekly => {
            let week_start = base
                .checked_sub_signed(Duration::days(i64::from(
                    base.weekday().num_days_from_monday(),
                )))?
                .checked_add_signed(Duration::weeks(step))?;
            let mut days: Vec<NaiveDate> = if rule.by_day.is_empty() {
                vec![week_start.checked_add_signed(Duration::days(i64::from(
                    base.weekday().num_days_from_monday(),
                )))?]
            } else {
                rule.by_day
                    .iter()
                    .filter_map(|(_, wd)| {
                        week_start.checked_add_signed(Duration::days(i64::from(
                            wd.num_days_from_monday(),
                        )))
                    })
                    .collect()
            };
            days.sort();
            days.dedup();
            Some(days)
        }
        Freq::Monthly => {
            let months = i64::from(base.year()) * 12 + i64::from(base.month0()) + step;
            let year = i32::try_from(months.div_euclid(12)).ok()?;
            let month = u32::try_from(months.rem_euclid(12)).ok()? + 1;
            let last = last_day_of_month(year, month)?;
            let mut days: Vec<NaiveDate> = Vec::new();
            if !rule.by_day.is_empty() {
                for (ord, wd) in &rule.by_day {
                    let matching: Vec<NaiveDate> = (1..=last)
                        .filter_map(|d| NaiveDate::from_ymd_opt(year, month, d))
                        .filter(|d| d.weekday() == *wd)
                        .collect();
                    match *ord {
                        0 => days.extend(matching),
                        n if n > 0 => {
                            if let Some(d) =
                                usize::try_from(n - 1).ok().and_then(|i| matching.get(i))
                            {
                                days.push(*d);
                            }
                        }
                        n => {
                            let back = usize::try_from(-n).ok()?;
                            if back <= matching.len() {
                                days.push(matching[matching.len() - back]);
                            }
                        }
                    }
                }
            } else if !rule.by_month_day.is_empty() {
                for n in &rule.by_month_day {
                    let day = if *n > 0 {
                        u32::try_from(*n).ok()?
                    } else {
                        let back = u32::try_from(-*n).ok()?;
                        if back > last {
                            continue;
                        }
                        last + 1 - back
                    };
                    if let Some(d) = NaiveDate::from_ymd_opt(year, month, day) {
                        days.push(d);
                    }
                }
            } else if let Some(d) = NaiveDate::from_ymd_opt(year, month, base.day()) {
                days.push(d);
            }
            days.sort();
            days.dedup();
            Some(days)
        }
        Freq::Yearly => {
            let year = base.year().checked_add(i32::try_from(step).ok()?)?;
            Some(
                NaiveDate::from_ymd_opt(year, base.month(), base.day())
                    .into_iter()
                    .collect(),
            )
        }
    }
}

fn last_day_of_month(year: i32, month: u32) -> Option<u32> {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(ny, nm, 1)?
        .pred_opt()
        .map(|d| d.day())
}

/// Unfolds continuation lines (RFC 5545 §3.1).
fn unfold(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t'))
            && let Some(last) = out.last_mut()
        {
            last.push_str(rest);
            continue;
        }
        if !line.is_empty() {
            out.push(line.to_owned());
        }
    }
    out
}

/// A content line split into name, parameters and value.
type Property = (String, Vec<(String, String)>, String);

/// `NAME;P1=V1;P2="V2":value` -> (NAME, [(P1,V1),(P2,V2)], value).
fn split_property(line: &str) -> Option<Property> {
    let mut in_quotes = false;
    let mut colon = None;
    for (i, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ':' if !in_quotes => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    let (head, value) = (&line[..colon], &line[colon + 1..]);
    let mut parts = head.split(';');
    let name = parts.next()?.trim().to_ascii_uppercase();
    let params = parts
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| {
            (
                k.trim().to_ascii_uppercase(),
                v.trim_matches('"').to_owned(),
            )
        })
        .collect();
    Some((name, params, value.trim().to_owned()))
}

fn parse_time(value: &str, params: &[(String, String)]) -> Option<IcsTime> {
    let value = value.trim();
    let tzid = params
        .iter()
        .find(|(k, _)| k == "TZID")
        .map(|(_, v)| v.trim_start_matches('/').to_owned());
    if value.len() == 8 {
        return NaiveDate::parse_from_str(value, "%Y%m%d")
            .ok()
            .map(IcsTime::Date);
    }
    if let Some(utc) = value.strip_suffix('Z').or_else(|| value.strip_suffix('z')) {
        return NaiveDateTime::parse_from_str(utc, "%Y%m%dT%H%M%S")
            .ok()
            .map(IcsTime::Utc);
    }
    NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S")
        .ok()
        .map(|n| IcsTime::Local(n, tzid))
}

/// `[+-]P[nW][nD][T[nH][nM][nS]]`.
fn parse_duration(raw: &str) -> Option<Duration> {
    let raw = raw.trim();
    let (neg, rest) = match raw.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, raw.strip_prefix('+').unwrap_or(raw)),
    };
    let rest = rest.strip_prefix('P')?;
    let mut total = 0i64;
    let mut num = String::new();
    let mut in_time = false;
    for ch in rest.chars() {
        match ch {
            '0'..='9' => num.push(ch),
            'T' => in_time = true,
            unit => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                total += n * match (unit, in_time) {
                    ('W', false) => 7 * 86_400,
                    ('D', false) => 86_400,
                    ('H', true) => 3_600,
                    ('M', true) => 60,
                    ('S', true) => 1,
                    _ => return None,
                };
            }
        }
    }
    let secs = if neg { -total } else { total };
    (secs > 0).then(|| Duration::seconds(secs))
}

fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(ch);
        }
    }
    out.trim().to_owned()
}

fn truncate(raw: &str, max: usize) -> String {
    if raw.chars().count() <= max {
        return raw.to_owned();
    }
    let mut out: String = raw.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    fn utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, min, 0).unwrap()
    }

    const CAL: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n\
BEGIN:VEVENT\r\nUID:standup\r\nSUMMARY:Team stand\r\n up\r\n\
DTSTART;TZID=Europe/Berlin:20261201T093000\r\nDTEND;TZID=Europe/Berlin:20261201T094500\r\n\
RRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR;UNTIL=20261231T235959Z\r\n\
EXDATE;TZID=Europe/Berlin:20261211T093000\r\n\
BEGIN:VALARM\r\nSUMMARY:alarm text\r\nTRIGGER:-PT10M\r\nEND:VALARM\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:standup\r\nRECURRENCE-ID;TZID=Europe/Berlin:20261209T093000\r\n\
SUMMARY:Team standup (moved)\r\nDTSTART;TZID=Europe/Berlin:20261209T110000\r\nDURATION:PT30M\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:holiday\r\nSUMMARY:Office closed\r\nDTSTART;VALUE=DATE:20261224\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:cancelled\r\nSUMMARY:Gone\r\nSTATUS:CANCELLED\r\nDTSTART:20261210T120000Z\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:payday\r\nSUMMARY:Pay rent\\, utilities\r\nDTSTART:20260101T080000Z\r\n\
RRULE:FREQ=MONTHLY;BYDAY=-1FR\r\nLOCATION:Bank\r\nDESCRIPTION:Line one\\nLine two\r\nEND:VEVENT\r\n\
END:VCALENDAR\r\n";

    #[test]
    fn expands_weekly_with_exdate_override_and_folding() {
        let events = parse_calendar(CAL).unwrap();
        assert_eq!(events.len(), 5);
        let occ = occurrences_between(
            &events,
            utc(2026, 12, 7, 0, 0),
            utc(2026, 12, 14, 0, 0),
            &TimeZone::UTC,
        );
        let summary: Vec<(String, DateTime<Utc>)> =
            occ.iter().map(|o| (o.summary.clone(), o.start)).collect();
        assert_eq!(
            summary,
            vec![
                ("Team standup".to_owned(), utc(2026, 12, 7, 8, 30)),
                ("Team standup (moved)".to_owned(), utc(2026, 12, 9, 10, 0)),
            ]
        );
        assert_eq!(occ[0].end, Some(utc(2026, 12, 7, 8, 45)));
        assert_eq!(occ[1].end, Some(utc(2026, 12, 9, 10, 30)));
    }

    #[test]
    fn all_day_monthly_last_friday_and_text_escapes() {
        let events = parse_calendar(CAL).unwrap();
        let berlin = TimeZone::get("Europe/Berlin").unwrap();
        let occ = occurrences_between(
            &events,
            utc(2026, 12, 20, 0, 0),
            utc(2027, 1, 31, 0, 0),
            &berlin,
        );
        let names: Vec<(&str, DateTime<Utc>, bool)> = occ
            .iter()
            .filter(|o| o.uid != "standup")
            .map(|o| (o.summary.as_str(), o.start, o.all_day))
            .collect();
        assert_eq!(
            names,
            vec![
                ("Office closed", utc(2026, 12, 23, 23, 0), true),
                ("Pay rent, utilities", utc(2026, 12, 25, 8, 0), false),
                ("Pay rent, utilities", utc(2027, 1, 29, 8, 0), false),
            ]
        );
        let pay = occ.iter().find(|o| o.uid == "payday").unwrap();
        assert_eq!(pay.description.as_deref(), Some("Line one\nLine two"));
        assert_eq!(pay.location.as_deref(), Some("Bank"));
        // The weekly standup ends with its UNTIL (last one on Wed Dec 30).
        let last_standup = occ.iter().rfind(|o| o.uid == "standup").unwrap();
        assert_eq!(last_standup.start, utc(2026, 12, 30, 8, 30));
    }

    #[test]
    fn count_daily_and_unsupported_rules() {
        let cal = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:a\nSUMMARY:Pills\nDTSTART:20261201T070000Z\nRRULE:FREQ=DAILY;INTERVAL=2;COUNT=3\nEND:VEVENT\n\
BEGIN:VEVENT\nUID:b\nSUMMARY:Odd\nDTSTART:20261201T070000Z\nRRULE:FREQ=MONTHLY;BYSETPOS=1;BYDAY=MO\nEND:VEVENT\nEND:VCALENDAR\n";
        let events = parse_calendar(cal).unwrap();
        let occ = occurrences_between(
            &events,
            utc(2026, 11, 1, 0, 0),
            utc(2027, 1, 1, 0, 0),
            &TimeZone::UTC,
        );
        let starts: Vec<(&str, DateTime<Utc>)> =
            occ.iter().map(|o| (o.summary.as_str(), o.start)).collect();
        assert_eq!(
            starts,
            vec![
                ("Odd", utc(2026, 12, 1, 7, 0)),
                ("Pills", utc(2026, 12, 1, 7, 0)),
                ("Pills", utc(2026, 12, 3, 7, 0)),
                ("Pills", utc(2026, 12, 5, 7, 0)),
            ]
        );
        assert!(parse_calendar("hello").is_err());
    }

    #[test]
    fn durations_parse() {
        assert_eq!(parse_duration("PT1H30M"), Some(Duration::minutes(90)));
        assert_eq!(parse_duration("P1W"), Some(Duration::days(7)));
        assert_eq!(parse_duration("P1DT2H"), Some(Duration::hours(26)));
        assert_eq!(parse_duration("-PT5M"), None);
        assert_eq!(parse_duration("garbage"), None);
    }

    #[test]
    fn rules_without_count_jump_to_the_window() {
        // Daily since 1900: without the jump the 20k-step cap would end in 1954.
        let cal = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:old\nSUMMARY:Standup\nDTSTART:19000101T090000Z\nRRULE:FREQ=DAILY\nEND:VEVENT\n\
                   BEGIN:VEVENT\nUID:m\nSUMMARY:Rent\nDTSTART:19000115T090000Z\nRRULE:FREQ=MONTHLY;INTERVAL=3\nEND:VEVENT\n\
                   BEGIN:VEVENT\nUID:w\nSUMMARY:Gym\nDTSTART:19000102T180000Z\nRRULE:FREQ=WEEKLY;BYDAY=TU,TH\nEND:VEVENT\nEND:VCALENDAR\n";
        let events = parse_calendar(cal).unwrap();
        let tz = TimeZone::UTC;
        let mut budget = EXPANSION_BUDGET;
        let occ = occurrences_with_budget(
            &events,
            utc(2026, 12, 10, 0, 0),
            utc(2026, 12, 17, 0, 0),
            &tz,
            &mut budget,
        );
        let standups = occ.iter().filter(|o| o.summary == "Standup").count();
        assert_eq!(standups, 7);
        // 1900-01-15 + multiples of 3 months → Jan/Apr/Jul/Oct: none in this week.
        assert!(!occ.iter().any(|o| o.summary == "Rent"));
        let gym: Vec<_> = occ
            .iter()
            .filter(|o| o.summary == "Gym")
            .map(|o| o.start)
            .collect();
        assert_eq!(
            gym,
            vec![utc(2026, 12, 10, 18, 0), utc(2026, 12, 15, 18, 0)]
        );
        assert!(EXPANSION_BUDGET - budget < 100, "jumped, not iterated");
        let rent = occurrences_between(&events, utc(2027, 1, 1, 0, 0), utc(2027, 1, 31, 0, 0), &tz);
        assert_eq!(
            rent.iter()
                .filter(|o| o.summary == "Rent")
                .map(|o| o.start)
                .collect::<Vec<_>>(),
            vec![utc(2027, 1, 15, 9, 0)]
        );
    }

    #[test]
    fn hostile_calendars_stop_at_the_global_budget() {
        // Thousands of COUNT rules (no jump possible) starting long ago.
        let mut cal = String::from("BEGIN:VCALENDAR\n");
        for i in 0..2_000 {
            cal.push_str(&format!(
                "BEGIN:VEVENT\nUID:e{i}\nSUMMARY:x\nDTSTART:19000101T000000Z\nRRULE:FREQ=DAILY;COUNT=1000000000\nEND:VEVENT\n"
            ));
        }
        cal.push_str("END:VCALENDAR\n");
        let events = parse_calendar(&cal).unwrap();
        let mut budget = EXPANSION_BUDGET;
        let started = std::time::Instant::now();
        let _ = occurrences_with_budget(
            &events,
            utc(2026, 12, 10, 0, 0),
            utc(2026, 12, 11, 0, 0),
            &TimeZone::UTC,
            &mut budget,
        );
        assert_eq!(budget, 0);
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
    }

    #[test]
    fn long_summary_and_location_are_truncated() {
        let long = "A".repeat(5_000);
        let cal = format!(
            "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:t\nSUMMARY:{long}\nLOCATION:{long}\nDTSTART:20261210T100000Z\nEND:VEVENT\nEND:VCALENDAR\n"
        );
        let events = parse_calendar(&cal).unwrap();
        assert!(events[0].summary.chars().count() <= SUMMARY_MAX_CHARS + 1);
        assert!(events[0].location.as_deref().unwrap().chars().count() <= SUMMARY_MAX_CHARS + 1);
    }
}
