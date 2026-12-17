mod compose;
mod es5;
mod legacy;
mod token;

use chrono::{DateTime, Local, LocalResult, TimeDelta, TimeZone};

use compose::Fields;
use es5::{Es5Exit, parse_es5};
use legacy::parse_legacy;
use token::{Scanner, Token};

const MS_PER_DAY: i64 = 86_400_000;
pub const MAX_TIME_CLIP: i64 = 8_640_000_000_000_000;
const CHRONO_SAFE_MS: i64 = 8_200_000_000_000_000;

pub fn parse_js_date(value: &str) -> Option<i64> {
    let mut scanner = Scanner::new(value);
    let mut fields = Fields::default();
    let first = match parse_es5(&mut scanner, &mut fields) {
        Es5Exit::Done => Token::End,
        Es5Exit::Unhandled(token) => token,
        Es5Exit::Invalid => return None,
    };
    if !parse_legacy(&mut scanner, first, &mut fields) {
        return None;
    }
    instant(fields)
}

pub fn to_iso_string(ms: i64) -> String {
    let (year, month, day) = civil_from_days(ms.div_euclid(MS_PER_DAY));
    let in_day = ms.rem_euclid(MS_PER_DAY);
    let (hour, minute) = (in_day / 3_600_000, in_day / 60_000 % 60);
    let (second, milli) = (in_day / 1000 % 60, in_day % 1000);
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{}{:06}", if year < 0 { '-' } else { '+' }, year.abs())
    };
    format!("{year}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
}

fn instant(fields: Fields) -> Option<i64> {
    let Fields { day, time, zone } = fields;
    let (year, month, date) = day.write()?;
    let [hour, minute, second, milli] = time.write()?;
    let days = days_from_civil(year, month, date)?;
    let time_of_day = ((hour * 60 + minute) * 60 + second) * 1000 + milli;
    let wall = days.checked_mul(MS_PER_DAY)?.checked_add(time_of_day)?;
    let utc = match zone.write()? {
        None => local_to_utc(wall)?,
        Some(offset_seconds) => wall.checked_sub(offset_seconds.checked_mul(1000)?)?,
    };
    (utc.abs() <= MAX_TIME_CLIP).then_some(utc)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let y = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = y.div_euclid(400);
    let year_of_era = y.rem_euclid(400);
    let month_from_march = (month + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era.checked_mul(146_097)?
        .checked_add(day_of_era)?
        .checked_sub(719_468)
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

pub fn local_wall_time(instant_ms: i64) -> i64 {
    instant_ms.saturating_add(local_offset_ms(instant_ms))
}

pub fn instant_from_local_wall_time(wall_ms: i64) -> Option<i64> {
    let limit = MAX_TIME_CLIP + MS_PER_DAY;
    if !(-limit..=limit).contains(&wall_ms) {
        return None;
    }
    local_to_utc(wall_ms).filter(|utc| (-MAX_TIME_CLIP..=MAX_TIME_CLIP).contains(utc))
}

fn local_offset_ms(instant: i64) -> i64 {
    let clamped = instant.clamp(-CHRONO_SAFE_MS, CHRONO_SAFE_MS);
    DateTime::from_timestamp_millis(clamped).map_or(0, |t| {
        i64::from(
            Local
                .offset_from_utc_datetime(&t.naive_utc())
                .local_minus_utc(),
        ) * 1000
    })
}

fn local_to_utc(wall: i64) -> Option<i64> {
    let Some(naive) = DateTime::from_timestamp_millis(wall).map(|t| t.naive_utc()) else {
        return Some(wall - local_offset_ms(wall));
    };
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => Some(t.timestamp_millis()),
        LocalResult::None => {
            let day_before = naive.checked_sub_signed(TimeDelta::days(1))?;
            let before = Local.offset_from_utc_datetime(&day_before);
            wall.checked_sub(i64::from(before.local_minus_utc()) * 1000)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const CORPUS: &str = include_str!("../tests/fixtures/js_date_corpus.json");

    #[test]
    fn matches_node_20_on_corpus() {
        let corpus: Value = serde_json::from_str(CORPUS).unwrap_or_default();
        let entries = corpus["entries"].as_array().cloned().unwrap_or_default();
        assert!(!entries.is_empty(), "corpus has no entries");
        let mut mismatches = Vec::new();
        for entry in &entries {
            let Some(input) = entry["s"].as_str() else {
                continue;
            };
            let expected = entry["ms"].as_i64().map(|ms| {
                if entry["local"].as_bool() == Some(true) {
                    ms - machine_offset_ms(ms)
                } else {
                    ms
                }
            });
            let actual = parse_js_date(input);
            if actual != expected {
                mismatches.push(format!("{input:?}: node {expected:?}, rust {actual:?}"));
            }
        }
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    }

    #[test]
    fn prints_the_extreme_years_as_js_does() {
        let max = parse_js_date("+275760-09-13T00:00:00Z");
        assert_eq!(
            max.map(to_iso_string).as_deref(),
            Some("+275760-09-13T00:00:00.000Z")
        );
        let min = parse_js_date("-271821-04-20T00:00:00Z");
        assert_eq!(
            min.map(to_iso_string).as_deref(),
            Some("-271821-04-20T00:00:00.000Z")
        );
    }

    fn machine_offset_ms(wall_clock_ms: i64) -> i64 {
        DateTime::from_timestamp_millis(wall_clock_ms).map_or(0, |t| {
            let offset = Local.offset_from_utc_datetime(&t.naive_utc());
            i64::from(offset.local_minus_utc()) * 1000
        })
    }
}
