//! Croner-compatible next-run calculation for native schedule resume.
//!
//! Mastra's installed `@mastra/core/dist/schedules-Cc2ek_6p.js:69-70` uses
//! Croner 10 (`new Cron(expression, { timezone }).nextRun(reference)`). The
//! supported common cron forms below are differential-tested against that
//! implementation at fixed instants and IANA timezones.

use std::str::FromStr;

use chrono::{DateTime, Duration, LocalResult, NaiveDateTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use cron::Schedule;
pub(super) fn next_fire_at(
    expression: &str,
    timezone: Option<&str>,
    after_ms: i64,
) -> Result<Option<i64>, ()> {
    let after = DateTime::<Utc>::from_timestamp_millis(after_ms).ok_or(())?;
    let timezone = timezone.unwrap_or("UTC");
    next_in_timezone(expression, timezone, after)
}

/// Croner rejects patterns that are not five to seven whitespace-separated fields before
/// touching the schedule row (croner/dist/croner.js, `CronPattern: invalid configuration
/// format`). Nickname patterns (`@...`) are rewritten first, so they are not covered here.
pub(super) fn invalid_field_count_message(expression: &str) -> Option<String> {
    if expression.contains('@') {
        return None;
    }
    let fields = expression.split_whitespace().count();
    (!(5..=7).contains(&fields)).then(|| {
        format!(
            "CronPattern: invalid configuration format ('{expression}'), exactly five, six, or seven space separated parts are required."
        )
    })
}

fn next_in_timezone(
    expression: &str,
    timezone: &str,
    after: DateTime<Utc>,
) -> Result<Option<i64>, ()> {
    let zone = Tz::from_str(timezone).map_err(|_| ())?;
    let fields = normalized_fields(expression)?;
    let schedule = Schedule::from_str(&fields.join(" ")).map_err(|_| ())?;
    let after_local = after.with_timezone(&zone).naive_local().and_utc();
    Ok(schedule.after(&after_local).find_map(|candidate| {
        let local = candidate.naive_utc();
        let next = resolve_local(&zone, local)?;
        (next.timestamp_millis() > after.timestamp_millis()).then_some(next.timestamp_millis())
    }))
}

fn resolve_local(zone: &Tz, local: NaiveDateTime) -> Option<DateTime<Tz>> {
    match zone.from_local_datetime(&local) {
        LocalResult::Single(value) => Some(value),
        LocalResult::Ambiguous(first, second) => {
            Some(if first.timestamp_millis() <= second.timestamp_millis() {
                first
            } else {
                second
            })
        }
        LocalResult::None => shifted_gap_occurrence(zone, local),
    }
}

fn shifted_gap_occurrence(zone: &Tz, local: NaiveDateTime) -> Option<DateTime<Tz>> {
    let gap_seconds = (1..=1440).find_map(|minutes| {
        let delta = Duration::minutes(minutes);
        let before = resolve_existing_local(zone, local.checked_sub_signed(delta)?)?;
        let after = resolve_existing_local(zone, local.checked_add_signed(delta)?)?;
        let offset_delta = after
            .offset()
            .fix()
            .local_minus_utc()
            .checked_sub(before.offset().fix().local_minus_utc())?;
        (offset_delta > 0).then_some(offset_delta)
    })?;
    resolve_existing_local(
        zone,
        local.checked_add_signed(Duration::seconds(gap_seconds.into()))?,
    )
}

fn resolve_existing_local(zone: &Tz, local: NaiveDateTime) -> Option<DateTime<Tz>> {
    match zone.from_local_datetime(&local) {
        LocalResult::Single(value) => Some(value),
        LocalResult::Ambiguous(first, second) => {
            Some(if first.timestamp_millis() <= second.timestamp_millis() {
                first
            } else {
                second
            })
        }
        LocalResult::None => None,
    }
}

fn normalized_fields(expression: &str) -> Result<Vec<String>, ()> {
    let mut fields = expression
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if fields.len() == 5 {
        fields.insert(0, "0".to_owned());
    }
    if !matches!(fields.len(), 6 | 7) {
        return Err(());
    }
    let weekday = fields.get_mut(5).ok_or(())?;
    *weekday = normalize_weekdays(weekday)?;
    Ok(fields)
}

fn normalize_weekdays(field: &str) -> Result<String, ()> {
    field
        .split(',')
        .map(normalize_weekday_segment)
        .collect::<Result<Vec<_>, _>>()
        .map(|segments| segments.join(","))
}

fn normalize_weekday_segment(segment: &str) -> Result<String, ()> {
    let (range, step) = segment
        .split_once('/')
        .map_or((segment, None), |(range, step)| (range, Some(step)));
    if range == "*" || range == "?" {
        return Ok(segment.to_owned());
    }
    let mapped = match range.split_once('-') {
        Some((start, end)) => match (start.parse::<u8>(), end.parse::<u8>()) {
            (Ok(start), Ok(end)) if end < 7 && start <= end => {
                format!("{}-{}", weekday_number(start)?, weekday_number(end)?)
            }
            (Ok(start), Ok(7)) if start <= 6 && step.is_none() => {
                format!("{}-7,1", weekday_number(start)?)
            }
            (Ok(_), Ok(_)) => return Err(()),
            _ => range.to_owned(),
        },
        None => match range.parse::<u8>() {
            Ok(number) => weekday_number(number)?.to_string(),
            Err(_) => range.to_owned(),
        },
    };
    match step {
        Some(_) if mapped.contains(',') => Err(()),
        Some(value) => Ok(format!("{mapped}/{value}")),
        None => Ok(mapped),
    }
}

fn weekday_number(number: u8) -> Result<u8, ()> {
    match number {
        0 | 7 => Ok(1),
        1..=6 => number.checked_add(1).ok_or(()),
        _ => Err(()),
    }
}

#[cfg(test)]
mod tests {
    use super::next_fire_at;

    #[test]
    fn matches_croner_next_run_for_common_expressions_and_timezones() {
        let vectors = [
            ("*/5 * * * *", "UTC", 1772971333456, 1772971500000),
            (
                "30 9 * * 1-5",
                "America/New_York",
                1772807460000,
                1773063000000,
            ),
            ("0 9 * * 0", "UTC", 1772971200000, 1773565200000),
            ("0 9 * * 7", "UTC", 1772971200000, 1773565200000),
            ("0 9 * * 5-7", "UTC", 1772971200000, 1773392400000),
            ("*/15 * * * * *", "UTC", 1772971200000, 1772971215000),
            ("0 0 12 1 JAN * 2027", "UTC", 1772971200000, 1798804800000),
            (
                "0 0 9 1 JAN *",
                "Europe/Paris",
                1798718400000,
                1798790400000,
            ),
            ("0 0 9 13 * MON", "UTC", 1775988000000, 1776070800000),
            (
                "30 1 * * *",
                "America/New_York",
                1793505600000,
                1793511000000,
            ),
            (
                "30 2 * * *",
                "America/New_York",
                1772952000000,
                1772955000000,
            ),
            ("0 0 0 * * *", "Asia/Kolkata", 1767292199999, 1767292200000),
        ];
        vectors
            .into_iter()
            .for_each(|(expression, zone, after, expected)| {
                assert_eq!(
                    next_fire_at(expression, Some(zone), after),
                    Ok(Some(expected))
                );
            });
    }
}
