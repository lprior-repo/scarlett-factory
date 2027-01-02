use std::str::FromStr;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use jiff_cron::Schedule;

use crate::domain::{Timing, valid_timezone};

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
    let zone = TimeZone::get(timezone.unwrap_or("UTC"))
        .map_err(|_| CadenceError::InvalidTimezone(timezone.unwrap_or("UTC").to_owned()))?;
    let schedule = parse_schedule(expression)?;
    let after = Timestamp::from_millisecond(after_ms)
        .map_err(|_| CadenceError::InvalidCron("Invalid time value".to_owned()))?
        .to_zoned(zone);
    Ok(schedule
        .after(after)
        .next()
        .map(|date| date.timestamp().as_millisecond()))
}

fn parse_schedule(expression: &str) -> Result<Schedule, CadenceError> {
    let fields = expression.split_whitespace().count();
    let normalized = match fields {
        5 => format!("0 {expression} *"),
        6 => expression.to_owned(),
        _ => expression.to_owned(),
    };
    jiff_cron::Schedule::from_str(&normalized)
        .map_err(|error| CadenceError::InvalidCron(error.to_string()))
}

pub fn validate_cron(expression: &str, timezone: Option<&str>) -> Result<(), CadenceError> {
    if expression.trim().is_empty() {
        return Err(CadenceError::InvalidCron(
            "Invalid cron expression: expected a non-empty cron string (e.g. \"0 * * * *\")"
                .to_owned(),
        ));
    }
    let zone = timezone.unwrap_or("UTC");
    TimeZone::get(zone).map_err(|_| CadenceError::InvalidTimezone(zone.to_owned()))?;
    parse_schedule(expression).map(|_| ())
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
        Timing::RunAt(run_at) => Ok((*run_at, false)),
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
