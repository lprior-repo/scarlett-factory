use chrono::{DateTime, Datelike, Utc};
use croner::{Cron, errors::CronError, parser::CronParser};
use jiff::{Timestamp, tz::TimeZone};

use crate::domain::{Timing, valid_timezone};

const LAST_CRON_YEAR: i32 = 2999;
const CRON_WALL_ATTEMPTS: usize = 86_401;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CadenceError {
    #[error("Invalid timezone: {0}")]
    InvalidTimezone(String),
    #[error("{0}")]
    InvalidCron(String),
    #[error("Schedule has no next occurrence")]
    NoNextOccurrence,
}

pub fn next_fire_at(
    timing: &Timing,
    timezone: Option<&str>,
    after_ms: i64,
) -> Result<Option<i64>, CadenceError> {
    match timing {
        Timing::RunAt(run_at) => Ok((*run_at > after_ms).then_some(*run_at)),
        Timing::Cron(expression) => cron_after(expression, timezone, after_ms),
    }
}

fn cron_after(
    expression: &str,
    timezone: Option<&str>,
    after_ms: i64,
) -> Result<Option<i64>, CadenceError> {
    let name = timezone.map_or("UTC", |name| name);
    let zone = TimeZone::get(name).map_err(|_| CadenceError::InvalidTimezone(name.to_owned()))?;
    let schedule = parse_schedule(expression)?;
    let after = Timestamp::from_millisecond(after_ms).map_err(invalid_cron)?;
    let local = zone.to_datetime(after);
    let wall_as_utc = TimeZone::UTC.to_zoned(local).map_err(invalid_cron)?.timestamp();
    let mut cursor = DateTime::<Utc>::from_timestamp(wall_as_utc.as_second(), 0)
        .ok_or_else(|| CadenceError::InvalidCron("Invalid time value".to_owned()))?;
    for _ in 0..CRON_WALL_ATTEMPTS {
        if cursor.year() > LAST_CRON_YEAR {
            return Ok(None);
        }
        let next = match schedule.find_next_occurrence(&cursor, false) {
            Ok(next) if next.year() <= LAST_CRON_YEAR => next,
            Ok(_) | Err(CronError::TimeSearchLimitExceeded) => return Ok(None),
            Err(error) => return Err(invalid_cron(error)),
        };
        let wall = Timestamp::from_second(next.timestamp()).map_err(invalid_cron)?;
        let local = TimeZone::UTC.to_datetime(wall);
        let occurrence = zone.to_ambiguous_zoned(local).compatible().map_err(invalid_cron)?.timestamp();
        if occurrence > after {
            return Ok(Some(occurrence.as_millisecond()));
        }
        cursor = next;
    }
    Err(CadenceError::NoNextOccurrence)
}

fn invalid_cron(error: impl std::fmt::Display) -> CadenceError {
    CadenceError::InvalidCron(error.to_string())
}

fn parse_schedule(expression: &str) -> Result<Cron, CadenceError> {
    let parser = CronParser::new();
    let expression = expression.trim();
    let mut fields = expression.split_whitespace();
    let year = match fields.clone().count() {
        5 => return parser.parse(&format!("0 {expression} 1-{LAST_CRON_YEAR}")).map_err(invalid_cron),
        6 => return parser.parse(&format!("{expression} 1-{LAST_CRON_YEAR}")).map_err(invalid_cron),
        7 => fields.nth(6),
        _ => None,
    };
    if year == Some("*") {
        let prefix = expression.trim_end_matches('*').trim_end();
        return parser.parse(&format!("{prefix} 1-{LAST_CRON_YEAR}")).map_err(invalid_cron);
    }
    parser.parse(expression).map_err(invalid_cron)
}

pub fn validate_cron(expression: &str, timezone: Option<&str>) -> Result<(), CadenceError> {
    if expression.trim().is_empty() {
        return Err(CadenceError::InvalidCron(
            "Invalid cron expression: expected a non-empty cron string (e.g. \"0 * * * *\")"
                .to_owned(),
        ));
    }
    validate_timezone(timezone)?;
    parse_schedule(expression).map(|_| ())
}

pub(crate) fn validate_timezone(timezone: Option<&str>) -> Result<(), CadenceError> {
    if let Some(zone) = timezone {
        TimeZone::get(zone).map_err(|_| CadenceError::InvalidTimezone(zone.to_owned()))?;
    }
    Ok(())
}

pub fn initial_fire(
    timing: &Timing,
    timezone: Option<&str>,
    end_at: Option<i64>,
    now_ms: i64,
) -> Result<(i64, bool), CadenceError> {
    match timing {
        Timing::RunAt(run_at) if *run_at <= now_ms => Err(CadenceError::InvalidCron(
            "Schedule `runAt` must be in the future.".to_owned(),
        )),
        Timing::RunAt(run_at) if end_at.is_some() => Err(CadenceError::InvalidCron(
            "Schedule `endAt` is only allowed together with `cron`.".to_owned(),
        )),
        Timing::RunAt(run_at) => {
            validate_timezone(timezone)?;
            Ok((*run_at, false))
        }
        Timing::Cron(_) => {
            if end_at.is_some_and(|end| end <= now_ms) {
                return Err(CadenceError::InvalidCron(
                    "Schedule `endAt` must be in the future.".to_owned(),
                ));
            }
            let next =
                next_fire_at(timing, timezone, now_ms)?.ok_or(CadenceError::NoNextOccurrence)?;
            Ok((next, end_at.is_some_and(|end| next > end)))
        }
    }
}

pub fn following_fire(
    schedule: &crate::Schedule,
    now_ms: i64,
) -> Result<(Option<i64>, bool), CadenceError> {
    match &schedule.timing {
        Timing::RunAt(run_at) if *run_at <= now_ms => Ok((None, true)),
        Timing::RunAt(run_at) => Ok((Some(*run_at), false)),
        Timing::Cron(_) => {
            let Some(next) = next_fire_at(&schedule.timing, schedule.timezone.as_deref(), now_ms)?
            else {
                return Ok((None, true));
            };
            if schedule.end_at.is_some_and(|end| next > end) {
                return Ok((None, true));
            }
            Ok((Some(next), false))
        }
    }
}

pub fn valid_timezone_name(zone: &str) -> bool {
    valid_timezone(zone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserved_cron_expressions_find_the_expected_wall_clock_occurrence() {
        let vectors = [
            ("@yearly", "UTC", 1772971200000, 1798761600000),
            ("*/5 * * * *", "UTC", 1772971333456, 1772971500000),
            ("30 9 * * 1-5", "America/New_York", 1772807460000, 1773063000000),
            ("0 9 * * 0", "UTC", 1772971200000, 1773565200000),
            ("0 9 * * 1", "UTC", 1772971200000, 1773046800000),
            ("0 9 * * 7", "UTC", 1772971200000, 1773565200000),
            ("0 9 * * 5-7", "UTC", 1772971200000, 1773392400000),
            ("*/15 * * * * *", "UTC", 1772971200000, 1772971215000),
            ("0 0 12 1 JAN * 2027", "UTC", 1772971200000, 1798804800000),
            ("0 0 9 1 JAN *", "Europe/Paris", 1798718400000, 1798790400000),
            ("0 0 9 13 * MON", "UTC", 1775988000000, 1776070800000),
            ("30 1 * * *", "America/New_York", 1793505600000, 1793511000000),
            ("30 2 * * *", "America/New_York", 1772952000000, 1772955000000),
            ("0 0 0 * * *", "Asia/Kolkata", 1767292199999, 1767292200000),
        ];
        for (expression, zone, after, expected) in vectors {
            let timing = Timing::Cron(expression.to_owned());
            assert_eq!(next_fire_at(&timing, Some(zone), after), Ok(Some(expected)), "{expression} in {zone}");
        }
    }

    #[test]
    fn exhausted_cron_returns_no_next_occurrence_at_admission() {
        let timing = Timing::Cron("0 0 0 1 1 *".to_owned());
        assert_eq!(next_fire_at(&timing, Some("UTC"), 32472144000000), Ok(None));
        assert_eq!(
            initial_fire(&timing, Some("UTC"), None, 32503679999000),
            Err(CadenceError::NoNextOccurrence)
        );
        let impossible = Timing::Cron("0 0 31 FEB *".to_owned());
        assert_eq!(
            initial_fire(&impossible, Some("UTC"), None, 1772971200000),
            Err(CadenceError::NoNextOccurrence)
        );
    }
}
