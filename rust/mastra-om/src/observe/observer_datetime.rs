use std::str::FromStr;
use std::sync::{LazyLock, Mutex, PoisonError};

use chrono::{DateTime, NaiveDateTime, Offset, TimeZone};
use chrono_tz::{TZ_VARIANTS, Tz};

use super::civil::{DAY_MS, civil_from_days};
use super::zone_footer;

const TABULATED_LAST_YEAR: i64 = 2037;
const TABULATED_LAST_MS: i64 = 2_145_916_799_999;
const MAX_TZ_ENV_HOURS: i32 = 24;
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObserverZone {
    Named(Tz),
    Fixed(i32),
}

pub fn parse_zone(name: &str) -> Option<ObserverZone> {
    parse_offset(name.as_bytes())
        .map(ObserverZone::Fixed)
        .or_else(|| parse_named(name).map(ObserverZone::Named))
}

fn parse_named(name: &str) -> Option<Tz> {
    Tz::from_str(name).ok().or_else(|| {
        TZ_VARIANTS
            .iter()
            .copied()
            .find(|tz| tz.name().eq_ignore_ascii_case(name))
    })
}

pub fn observer_zone_in(requested: Option<&str>, process: ObserverZone) -> ObserverZone {
    requested
        .filter(|name| !name.is_empty())
        .and_then(parse_zone)
        .unwrap_or(process)
}

pub fn observer_zone(requested: Option<&str>) -> ObserverZone {
    observer_zone_in(requested, process_zone())
}

pub fn process_zone() -> ObserverZone {
    static CACHE: Mutex<Option<(Option<String>, ObserverZone)>> = Mutex::new(None);
    resolve_process_zone(&CACHE, || std::env::var("TZ").ok(), || *HOST_ZONE)
}

static HOST_ZONE: LazyLock<ObserverZone> = LazyLock::new(host_zone);

fn resolve_process_zone(
    cache: &Mutex<Option<(Option<String>, ObserverZone)>>,
    read: impl FnOnce() -> Option<String>,
    host: impl FnOnce() -> ObserverZone,
) -> ObserverZone {
    let tz = read();
    let mut cached = cache.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((key, zone)) = cached.as_ref()
        && *key == tz
    {
        return *zone;
    }
    let zone = process_zone_from(tz.as_deref(), host);
    *cached = Some((tz, zone));
    zone
}

fn host_zone() -> ObserverZone {
    iana_time_zone::get_timezone()
        .ok()
        .and_then(|name| parse_zone(&name))
        .unwrap_or(ObserverZone::Fixed(0))
}

pub fn process_zone_from(tz: Option<&str>, host: impl FnOnce() -> ObserverZone) -> ObserverZone {
    let Some(raw) = tz else {
        return host();
    };
    let name = raw.strip_prefix(':').unwrap_or(raw);
    if let Ok(zone) = Tz::from_str(name) {
        return ObserverZone::Named(zone);
    }
    match posix_shape(name) {
        PosixShape::Offset(seconds) => ObserverZone::Fixed(seconds),
        PosixShape::Rules => host(),
        PosixShape::Unknown => ObserverZone::Fixed(0),
    }
}

enum PosixShape {
    Offset(i32),
    Rules,
    Unknown,
}

fn posix_shape(name: &str) -> PosixShape {
    let (quoted, tail) = if name.starts_with('<') {
        match name.split_once('>') {
            Some((_, tail)) => (true, tail),
            None => return PosixShape::Unknown,
        }
    } else {
        let letters = name.bytes().take_while(u8::is_ascii_alphabetic).count();
        if letters < 3 {
            return match name.as_bytes() {
                [b'+' | b'-', a, b, b':', ..] if a.is_ascii_digit() && b.is_ascii_digit() => {
                    PosixShape::Rules
                }
                _ => PosixShape::Unknown,
            };
        }
        (false, &name[letters..])
    };
    let sign = tail
        .as_bytes()
        .first()
        .copied()
        .filter(|b| matches!(b, b'+' | b'-'));
    let digits_at = usize::from(sign.is_some());
    let hours = tail[digits_at..]
        .bytes()
        .take_while(u8::is_ascii_digit)
        .count();
    if hours == 0 {
        return PosixShape::Unknown;
    }
    if hours > 2 {
        return PosixShape::Rules;
    }
    let value: i32 = tail[digits_at..digits_at + hours].parse().unwrap_or(0);
    let rest = &tail[digits_at + hours..];
    if quoted || !rest.is_empty() {
        return PosixShape::Rules;
    }
    let hours = value.min(MAX_TZ_ENV_HOURS);
    let east = if sign == Some(b'-') { hours } else { -hours };
    PosixShape::Offset(east * 3600)
}

pub fn format_observer_date(ms: i64, zone: ObserverZone) -> String {
    let local = LocalTime::new(ms, zone);
    format!(
        "{} {} {}",
        MONTHS[local.month_index()],
        local.day,
        local.era_free_year()
    )
}

pub fn format_observer_time(ms: i64, zone: ObserverZone) -> String {
    let local = LocalTime::new(ms, zone);
    let hour = local.ms_of_day / 3_600_000;
    let minute = (local.ms_of_day / 60_000) % 60;
    let meridiem = if hour < 12 { "AM" } else { "PM" };
    let hour12 = match hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{hour12}:{minute:02} {meridiem}")
}

impl ObserverZone {
    fn offset_seconds(self, ms: i64) -> i64 {
        match self {
            Self::Fixed(seconds) => i64::from(seconds),
            Self::Named(tz) => named_offset_seconds(tz, ms),
        }
    }
}

fn named_offset_seconds(tz: Tz, ms: i64) -> i64 {
    let year = civil_from_days(ms.div_euclid(DAY_MS)).0;
    if year <= TABULATED_LAST_YEAR {
        return tabulated_offset_seconds(tz, ms);
    }
    if let Some(offset) = zone_footer::explicit_offset(tz.name(), ms) {
        return offset;
    }
    zone_footer::footer(tz.name()).map_or_else(
        || tabulated_offset_seconds(tz, TABULATED_LAST_MS),
        |footer| footer.offset_at(ms),
    )
}

fn tabulated_offset_seconds(tz: Tz, ms: i64) -> i64 {
    let min = NaiveDateTime::MIN.and_utc().timestamp_millis();
    DateTime::from_timestamp_millis(ms.max(min)).map_or(0, |utc| {
        i64::from(
            tz.offset_from_utc_datetime(&utc.naive_utc())
                .fix()
                .local_minus_utc(),
        )
    })
}

struct LocalTime {
    year: i64,
    month: i64,
    day: i64,
    ms_of_day: i64,
}

impl LocalTime {
    fn new(ms: i64, zone: ObserverZone) -> Self {
        let local = ms + zone.offset_seconds(ms) * 1000;
        let (year, month, day) = civil_from_days(local.div_euclid(DAY_MS));
        Self {
            year,
            month,
            day,
            ms_of_day: local.rem_euclid(DAY_MS),
        }
    }

    fn month_index(&self) -> usize {
        usize::try_from(self.month - 1).unwrap_or(0)
    }

    fn era_free_year(&self) -> i64 {
        if self.year <= 0 {
            1 - self.year
        } else {
            self.year
        }
    }
}

fn parse_offset(text: &[u8]) -> Option<i32> {
    let (sign, rest) = match text {
        [b'+', rest @ ..] => (1, rest),
        [b'-', rest @ ..] => (-1, rest),
        _ => return None,
    };
    let (hours, minutes) = match rest {
        [h1, h2] => (digits(&[*h1, *h2])?, 0),
        [h1, h2, m1, m2] => (digits(&[*h1, *h2])?, digits(&[*m1, *m2])?),
        [h1, h2, b':', m1, m2] => (digits(&[*h1, *h2])?, digits(&[*m1, *m2])?),
        _ => return None,
    };
    (hours <= 23 && minutes <= 59).then_some(sign * (hours * 3600 + minutes * 60))
}

fn digits(pair: &[u8; 2]) -> Option<i32> {
    pair.iter().try_fold(0i32, |acc, &byte| match byte {
        b'0'..=b'9' => Some(acc * 10 + i32::from(byte - b'0')),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_zone_follows_each_tz_value_not_the_first() {
        let cache = Mutex::new(None);
        let host = || ObserverZone::Named(Tz::Europe__Paris);
        let steps = [
            Some("Asia/Kolkata"),
            Some("EST5"),
            None,
            Some("Asia/Kolkata"),
        ];
        for tz in steps {
            let expected = process_zone_from(tz, host);
            let got = resolve_process_zone(&cache, || tz.map(str::to_owned), host);
            assert_eq!(got, expected, "TZ={tz:?}");
        }
    }

    #[test]
    fn sequence_changes_the_resolved_zone() {
        let host = || ObserverZone::Named(Tz::Europe__Paris);
        let kolkata = process_zone_from(Some("Asia/Kolkata"), host);
        assert_ne!(kolkata, process_zone_from(Some("EST5"), host));
        assert_ne!(kolkata, process_zone_from(None, host));
    }
}
