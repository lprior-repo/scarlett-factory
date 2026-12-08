//! Croner-compatible next-run calculation for native schedule resume.
//!
//! Mirrors Croner 10 (`new Cron(expression, { timezone }).nextRun(reference)`) as installed
//! under Mastra's `@mastra/core/dist/schedules-*.js`. The search walks wall-clock time from
//! the reference's next whole second in the schedule's timezone, returns the first wall time
//! whose fields match, and resolves it to an instant with Croner's DST rules.

use std::str::FromStr;

use chrono::{
    DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, Offset,
    TimeZone, Timelike, Utc,
};
use chrono_tz::Tz;

use super::schedule_pattern::Pattern;

/// Croner's message when a stored timezone fails the `CronDate` conversion in `nextRun`.
pub(super) fn timezone_error(zone: &str) -> String {
    format!(
        "CronDate: Failed to convert date to timezone '{zone}'. This may happen with invalid timezone names or dates. Original error: toTZ: Invalid timezone '{zone}' or date. Please provide a valid IANA timezone (e.g., 'America/New_York', 'Europe/Stockholm'). Original error: Invalid time zone specified: {zone}"
    )
}

pub(super) fn next_fire_at(
    expression: &str,
    timezone: Option<&str>,
    after_ms: i64,
) -> Result<Option<i64>, String> {
    let after = DateTime::<Utc>::from_timestamp_millis(after_ms)
        .ok_or_else(|| format!("Invalid time value: {after_ms}"))?;
    let timezone = timezone.unwrap_or("UTC");
    let zone = Tz::from_str(timezone).map_err(|_| timezone_error(timezone))?;
    let pattern = Pattern::parse(expression)?;
    let wall = after.with_timezone(&zone).naive_local();
    let mut start = wall
        .with_nanosecond(0)
        .and_then(|floor| floor.checked_add_signed(Duration::seconds(1)))
        .ok_or_else(|| format!("Invalid time value: {after_ms}"))?;
    loop {
        let Some(local) = next_wall(&pattern, start) else {
            return Ok(None);
        };
        if let Some(next) =
            resolve_local(&zone, local).filter(|next| next.timestamp_millis() > after_ms)
        {
            return Ok(Some(next.timestamp_millis()));
        }
        start = local
            .checked_add_signed(Duration::seconds(1))
            .ok_or_else(|| format!("Invalid time value: {after_ms}"))?;
    }
}

/// The earliest wall-clock time at or after `start` that matches every field.
fn next_wall(pattern: &Pattern, start: NaiveDateTime) -> Option<NaiveDateTime> {
    let start_date = start.date();
    let start_seconds = start.time().num_seconds_from_midnight();
    let mut date = start_date;
    // Croner stops searching wildcard-year patterns once the wall year reaches 3000 (its
    // `recurse` guard); explicit year fields are bounded by croner's 10000-year table.
    let last_year = if pattern.years.is_none() { 2999 } else { 9999 };
    while date.year() <= last_year {
        if year_matches(pattern, date)
            && has(pattern.months, date.month())
            && day_matches(pattern, date)
        {
            let from = if date == start_date { start_seconds } else { 0 };
            if let Some(time) = first_time_of_day(pattern, from) {
                return Some(date.and_time(time));
            }
        }
        date = date.succ_opt()?;
    }
    None
}

fn first_time_of_day(pattern: &Pattern, from: u32) -> Option<NaiveTime> {
    (0..24)
        .filter(|hour| has(pattern.hours, *hour))
        .find_map(|hour| {
            (0..60)
                .filter(|minute| has(pattern.minutes, *minute))
                .find_map(|minute| {
                    (0..60)
                        .filter(|second| has(pattern.seconds, *second))
                        .filter(|second| hour * 3600 + minute * 60 + second >= from)
                        .find_map(|second| NaiveTime::from_hms_opt(hour, minute, second))
                })
        })
}

fn year_matches(pattern: &Pattern, date: NaiveDate) -> bool {
    pattern
        .years
        .as_ref()
        .is_none_or(|years| u32::try_from(date.year()).is_ok_and(|year| years.contains(&year)))
}

/// Croner's day-of-month and day-of-week matching (`legacyMode`: OR unless the day-of-month
/// is `*`, AND when `+` is used, and day-of-week ignored when it is `*`).
fn day_matches(pattern: &Pattern, date: NaiveDate) -> bool {
    let day = date.day();
    let last = last_day_of_month(date.year(), date.month());
    let day_of_month = has(pattern.days, day)
        || (pattern.last_day && day == last)
        || (pattern.last_weekday && day == last_weekday(date.year(), date.month(), last))
        || (1..=31).any(|target| {
            has(pattern.nearest_weekdays, target)
                && nearest_weekday(date.year(), date.month(), target, last) == Some(day)
        });
    if pattern.star_dow {
        return day_of_month;
    }
    let weekday = date.weekday().num_days_from_sunday() as usize;
    let day_of_week = nth_matches(pattern.weekdays[weekday], day, last);
    if pattern.and_logic || pattern.star_dom {
        day_of_month && day_of_week
    } else {
        day_of_month || day_of_week
    }
}

fn nth_matches(bits: u8, day: u32, last: u32) -> bool {
    let occurrence = (day - 1) / 7;
    (bits & (1 << occurrence) != 0) || (bits & 32 != 0 && day + 7 > last)
}

fn last_day_of_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if NaiveDate::from_ymd_opt(year, 2, 29).is_some() => 29,
        _ => 28,
    }
}

fn last_weekday(year: i32, month: u32, last: u32) -> u32 {
    match NaiveDate::from_ymd_opt(year, month, last).map(sunday_index) {
        Some(0) => last - 2,
        Some(6) => last - 1,
        _ => last,
    }
}

/// Croner's `getNearestWeekday`: `None` when the month is shorter than `target`.
fn nearest_weekday(year: i32, month: u32, target: u32, last: u32) -> Option<u32> {
    if target > last {
        return None;
    }
    match sunday_index(NaiveDate::from_ymd_opt(year, month, target)?) {
        0 if target == last => Some(target - 2),
        0 => Some(target + 1),
        6 if target == 1 => Some(target + 2),
        6 => Some(target - 1),
        _ => Some(target),
    }
}

fn sunday_index(date: NaiveDate) -> u32 {
    date.weekday().num_days_from_sunday()
}

fn has<T: Into<u64>>(bits: T, value: u32) -> bool {
    (bits.into() >> value) & 1 == 1
}

/// Croner's wall-clock → instant mapping: ambiguous times take the earlier instant, and
/// times in a DST gap shift forward by the gap length.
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

#[cfg(test)]
mod tests {
    use super::next_fire_at;

    #[test]
    fn expands_croner_nicknames_before_parsing() {
        assert_eq!(
            next_fire_at("@yearly", Some("UTC"), 1772971200000),
            Ok(Some(1798761600000))
        );
    }

    #[test]
    fn wildcard_year_search_stops_at_croner_year_3000_bound() {
        assert_eq!(
            next_fire_at("0 0 0 1 1 *", Some("UTC"), 32472144000000),
            Ok(None)
        );
    }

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
