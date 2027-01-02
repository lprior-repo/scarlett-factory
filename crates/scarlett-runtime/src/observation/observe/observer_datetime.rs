use std::borrow::Cow;
use std::str::FromStr;
use std::sync::{LazyLock, Mutex};

use chrono::{DateTime, NaiveDateTime, Offset, TimeZone};
use chrono_tz::{OffsetComponents, TZ_VARIANTS, Tz};

use super::civil::{DAY_MS, civil_from_days};
use super::zone_footer;

const TABULATED_LAST_YEAR: i64 = 2037;
const TABULATED_LAST_MS: i64 = 2_145_916_799_999;
const MAX_TZ_ENV_HOURS: i32 = 24;
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];

const DOMAIN_MIN_YEAR: i64 = -262143;
const DOMAIN_MAX_YEAR: i64 = 262142;

static ICU_NAMES: [(&str, &str, &str); 25] = [
    (
        "UTC",
        "Coordinated Universal Time",
        "Coordinated Universal Time",
    ),
    (
        "Etc/UTC",
        "Coordinated Universal Time",
        "Coordinated Universal Time",
    ),
    (
        "Zulu",
        "Coordinated Universal Time",
        "Coordinated Universal Time",
    ),
    (
        "Etc/Zulu",
        "Coordinated Universal Time",
        "Coordinated Universal Time",
    ),
    ("GMT", "Greenwich Mean Time", "Greenwich Mean Time"),
    (
        "America/Chicago",
        "Central Standard Time",
        "Central Daylight Time",
    ),
    (
        "US/Central",
        "Central Standard Time",
        "Central Daylight Time",
    ),
    (
        "America/New_York",
        "Eastern Standard Time",
        "Eastern Daylight Time",
    ),
    (
        "US/Eastern",
        "Eastern Standard Time",
        "Eastern Daylight Time",
    ),
    (
        "America/Denver",
        "Mountain Standard Time",
        "Mountain Daylight Time",
    ),
    (
        "US/Mountain",
        "Mountain Standard Time",
        "Mountain Daylight Time",
    ),
    (
        "America/Los_Angeles",
        "Pacific Standard Time",
        "Pacific Daylight Time",
    ),
    (
        "US/Pacific",
        "Pacific Standard Time",
        "Pacific Daylight Time",
    ),
    (
        "America/Phoenix",
        "Mountain Standard Time",
        "Mountain Standard Time",
    ),
    (
        "US/Arizona",
        "Mountain Standard Time",
        "Mountain Standard Time",
    ),
    (
        "Europe/London",
        "Greenwich Mean Time",
        "British Summer Time",
    ),
    (
        "Europe/Paris",
        "Central European Standard Time",
        "Central European Summer Time",
    ),
    (
        "Europe/Berlin",
        "Central European Standard Time",
        "Central European Summer Time",
    ),
    ("Asia/Kathmandu", "Nepal Time", "Nepal Time"),
    (
        "Asia/Shanghai",
        "China Standard Time",
        "China Standard Time",
    ),
    ("Asia/Tokyo", "Japan Standard Time", "Japan Standard Time"),
    ("Asia/Kolkata", "India Standard Time", "India Standard Time"),
    (
        "Australia/Sydney",
        "Australian Eastern Standard Time",
        "Australian Eastern Daylight Time",
    ),
    (
        "Pacific/Auckland",
        "New Zealand Standard Time",
        "New Zealand Daylight Time",
    ),
    (
        "America/Sao_Paulo",
        "Brasilia Standard Time",
        "Brasilia Standard Time",
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObserverZone {
    Named(Tz),
    Fixed(i32),
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ObserverDateError {
    #[error("epoch milliseconds {0} is outside the representable date range")]
    Domain(i64),
    #[error("timezone {0} has no ICU display name")]
    Zone(&'static str),
}

pub fn parse_zone(name: &str) -> Option<ObserverZone> {
    parse_offset(name.as_bytes())
        .map(ObserverZone::Fixed)
        .or_else(|| parse_named(name).map(ObserverZone::Named))
}

fn parse_named(name: &str) -> Option<Tz> {
    match Tz::from_str(name) {
        Ok(zone) => Some(zone),
        Err(_) => TZ_VARIANTS
            .iter()
            .copied()
            .find(|tz| tz.name().eq_ignore_ascii_case(name)),
    }
}

pub fn observer_zone_in(requested: Option<&str>, process: ObserverZone) -> ObserverZone {
    match requested
        .filter(|name| !name.is_empty())
        .and_then(parse_zone)
    {
        Some(zone) => zone,
        None => process,
    }
}

pub fn observer_zone(requested: Option<&str>) -> ObserverZone {
    observer_zone_in(requested, process_zone())
}

pub fn process_zone() -> ObserverZone {
    static CACHE: Mutex<Option<(Option<String>, ObserverZone)>> = Mutex::new(None);
    resolve_process_zone(
        &CACHE,
        || match std::env::var("TZ") {
            Ok(tz) => Some(tz),
            Err(_) => None,
        },
        || *HOST_ZONE,
    )
}

static HOST_ZONE: LazyLock<ObserverZone> = LazyLock::new(host_zone);

fn resolve_process_zone(
    cache: &Mutex<Option<(Option<String>, ObserverZone)>>,
    read: impl FnOnce() -> Option<String>,
    host: impl FnOnce() -> ObserverZone,
) -> ObserverZone {
    let tz = read();
    let mut cached = match cache.lock() {
        Ok(cached) => cached,
        Err(error) => error.into_inner(),
    };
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
    match iana_time_zone::get_timezone() {
        Ok(name) => match parse_zone(&name) {
            Some(zone) => zone,
            None => ObserverZone::Fixed(0),
        },
        Err(_) => ObserverZone::Fixed(0),
    }
}

pub fn process_zone_from(tz: Option<&str>, host: impl FnOnce() -> ObserverZone) -> ObserverZone {
    let Some(raw) = tz else {
        return host();
    };
    let name = match raw.strip_prefix(':') {
        Some(name) => name,
        None => raw,
    };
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
        match name.get(letters..) {
            Some(tail) => (false, tail),
            None => return PosixShape::Unknown,
        }
    };
    let sign = tail
        .as_bytes()
        .first()
        .copied()
        .filter(|b| matches!(b, b'+' | b'-'));
    let digits_at = usize::from(sign.is_some());
    let hours = match tail.get(digits_at..) {
        Some(digits) => digits.bytes().take_while(u8::is_ascii_digit).count(),
        None => return PosixShape::Unknown,
    };
    if hours == 0 {
        return PosixShape::Unknown;
    }
    if hours > 2 {
        return PosixShape::Rules;
    }
    let value: i32 = match tail.get(digits_at..digits_at + hours) {
        Some(digits) => match digits.parse() {
            Ok(value) => value,
            Err(_) => 0,
        },
        None => 0,
    };
    let rest = match tail.get(digits_at + hours..) {
        Some(rest) => rest,
        None => return PosixShape::Unknown,
    };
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
        match MONTHS.get(local.month_index()) {
            Some(month) => *month,
            None => "Jan",
        },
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
        match usize::try_from(self.month - 1) {
            Ok(index) => index,
            Err(_) => 0,
        }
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

fn icu_lookup(name: &str) -> Option<(&'static str, &'static str)> {
    ICU_NAMES
        .iter()
        .find(|(candidate, _, _)| *candidate == name)
        .map(|(_, standard, daylight)| (*standard, *daylight))
}

fn is_etc_gmt(name: &str) -> bool {
    name.starts_with("Etc/GMT")
}

fn numeric_name(offset_seconds: i64) -> Cow<'static, str> {
    let sign = if offset_seconds < 0 { '-' } else { '+' };
    let abs = offset_seconds.unsigned_abs();
    let hours = abs / 3600;
    let minutes = (abs % 3600) / 60;
    Cow::Owned(format!("GMT{sign}{hours:02}:{minutes:02}"))
}

fn offset_label(offset_seconds: i64) -> String {
    let sign = if offset_seconds < 0 { '-' } else { '+' };
    let abs = offset_seconds.unsigned_abs();
    let hours = abs / 3600;
    let minutes = (abs % 3600) / 60;
    format!("GMT{sign}{hours:02}{minutes:02}")
}

fn format_year(year: i64) -> String {
    let abs = year.unsigned_abs();
    if abs <= 9999 {
        if year < 0 {
            format!("-{abs:04}")
        } else {
            format!("{abs:04}")
        }
    } else {
        format!("{year}")
    }
}

fn dst_offset_seconds(tz: Tz, ms: i64) -> i64 {
    DateTime::from_timestamp_millis(ms).map_or(0, |utc| {
        tz.offset_from_utc_datetime(&utc.naive_utc())
            .dst_offset()
            .num_seconds()
    })
}

fn icu_name(zone: ObserverZone, ms: i64) -> Result<Cow<'static, str>, ObserverDateError> {
    match zone {
        ObserverZone::Fixed(seconds) => Ok(numeric_name(i64::from(seconds))),
        ObserverZone::Named(tz) => {
            let name = tz.name();
            if let Some((standard, daylight)) = icu_lookup(name) {
                let dst = dst_offset_seconds(tz, ms);
                Ok(Cow::Borrowed(if dst != 0 { daylight } else { standard }))
            } else if is_etc_gmt(name) {
                let offset = named_offset_seconds(tz, ms);
                if offset == 0 {
                    Ok(Cow::Borrowed("Greenwich Mean Time"))
                } else {
                    Ok(numeric_name(offset))
                }
            } else {
                Err(ObserverDateError::Zone(name))
            }
        }
    }
}

pub fn js_date_zone(process_tz: Option<&str>) -> ObserverZone {
    process_zone_from(process_tz, process_zone)
}

pub fn format_js_date_string(
    epoch_ms: i64,
    process_tz: Option<&str>,
) -> Result<String, ObserverDateError> {
    format_js_date_string_in_zone(epoch_ms, js_date_zone(process_tz))
}

pub fn format_js_date_string_in_zone(
    epoch_ms: i64,
    zone: ObserverZone,
) -> Result<String, ObserverDateError> {
    let utc_year = civil_from_days(epoch_ms.div_euclid(DAY_MS)).0;
    if !(DOMAIN_MIN_YEAR..=DOMAIN_MAX_YEAR).contains(&utc_year) {
        return Err(ObserverDateError::Domain(epoch_ms));
    }
    let offset = zone.offset_seconds(epoch_ms);
    let local = epoch_ms + offset * 1000;
    let local_days = local.div_euclid(DAY_MS);
    let (year, month, day) = civil_from_days(local_days);
    let ms_of_day = local.rem_euclid(DAY_MS);
    let name = icu_name(zone, epoch_ms)?;
    let weekday_index = match usize::try_from(local_days.rem_euclid(7)) {
        Ok(index) => index,
        Err(_) => 0,
    };
    let month_index = match usize::try_from(month - 1) {
        Ok(index) => index,
        Err(_) => 0,
    };
    let weekday = match WEEKDAYS.get(weekday_index) {
        Some(weekday) => *weekday,
        None => "Thu",
    };
    let month_name = match MONTHS.get(month_index) {
        Some(month) => *month,
        None => "Jan",
    };
    let hour = ms_of_day / 3_600_000;
    let minute = (ms_of_day / 60_000) % 60;
    let second = (ms_of_day / 1000) % 60;
    Ok(format!(
        "{weekday} {month_name} {day:02} {} {hour:02}:{minute:02}:{second:02} {} ({name})",
        format_year(year),
        offset_label(offset),
    ))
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

    #[test]
    fn js_date_zone_resolves_named_and_fixed() {
        assert!(matches!(
            js_date_zone(Some("America/Chicago")),
            ObserverZone::Named(_)
        ));
        assert!(matches!(js_date_zone(Some("EST5")), ObserverZone::Fixed(_)));
    }

    #[test]
    fn format_js_date_string_named_winter() {
        let ms = 1_673_784_000_000;
        assert_eq!(
            format_js_date_string(ms, Some("UTC")).ok().as_deref(),
            Some("Sun Jan 15 2023 12:00:00 GMT+0000 (Coordinated Universal Time)")
        );
        assert_eq!(
            format_js_date_string(ms, Some("America/Chicago"))
                .ok()
                .as_deref(),
            Some("Sun Jan 15 2023 06:00:00 GMT-0600 (Central Standard Time)")
        );
        assert_eq!(
            format_js_date_string(ms, Some("America/New_York"))
                .ok()
                .as_deref(),
            Some("Sun Jan 15 2023 07:00:00 GMT-0500 (Eastern Standard Time)")
        );
        assert_eq!(
            format_js_date_string(ms, Some("Europe/London"))
                .ok()
                .as_deref(),
            Some("Sun Jan 15 2023 12:00:00 GMT+0000 (Greenwich Mean Time)")
        );
        assert_eq!(
            format_js_date_string(ms, Some("Asia/Kathmandu"))
                .ok()
                .as_deref(),
            Some("Sun Jan 15 2023 17:45:00 GMT+0545 (Nepal Time)")
        );
        assert_eq!(
            format_js_date_string(ms, Some("Australia/Sydney"))
                .ok()
                .as_deref(),
            Some("Sun Jan 15 2023 23:00:00 GMT+1100 (Australian Eastern Daylight Time)")
        );
        assert_eq!(
            format_js_date_string(ms, Some("Pacific/Auckland"))
                .ok()
                .as_deref(),
            Some("Mon Jan 16 2023 01:00:00 GMT+1300 (New Zealand Daylight Time)")
        );
    }

    #[test]
    fn format_js_date_string_dst_summer() {
        let summer = 1_689_422_400_000;
        assert_eq!(
            format_js_date_string(summer, Some("America/Chicago"))
                .ok()
                .as_deref(),
            Some("Sat Jul 15 2023 07:00:00 GMT-0500 (Central Daylight Time)")
        );
        assert_eq!(
            format_js_date_string(summer, Some("Europe/London"))
                .ok()
                .as_deref(),
            Some("Sat Jul 15 2023 13:00:00 GMT+0100 (British Summer Time)")
        );
        assert_eq!(
            format_js_date_string(summer, Some("Australia/Sydney"))
                .ok()
                .as_deref(),
            Some("Sat Jul 15 2023 22:00:00 GMT+1000 (Australian Eastern Standard Time)")
        );
    }

    #[test]
    fn format_js_date_string_etc_gmt() {
        let ms = 1_673_784_000_000;
        assert_eq!(
            format_js_date_string(ms, Some("Etc/GMT+5")).ok().as_deref(),
            Some("Sun Jan 15 2023 07:00:00 GMT-0500 (GMT-05:00)")
        );
        assert_eq!(
            format_js_date_string(ms, Some("Etc/GMT+0")).ok().as_deref(),
            Some("Sun Jan 15 2023 12:00:00 GMT+0000 (Greenwich Mean Time)")
        );
        assert_eq!(
            format_js_date_string(ms, Some("Etc/GMT-0")).ok().as_deref(),
            Some("Sun Jan 15 2023 12:00:00 GMT+0000 (Greenwich Mean Time)")
        );
    }

    #[test]
    fn format_js_date_string_fixed_zone() {
        let ms = 1_673_784_000_000;
        assert_eq!(
            format_js_date_string_in_zone(ms, ObserverZone::Fixed(0))
                .ok()
                .as_deref(),
            Some("Sun Jan 15 2023 12:00:00 GMT+0000 (GMT+00:00)")
        );
        assert_eq!(
            format_js_date_string_in_zone(ms, ObserverZone::Fixed(-21_600))
                .ok()
                .as_deref(),
            Some("Sun Jan 15 2023 06:00:00 GMT-0600 (GMT-06:00)")
        );
    }

    #[test]
    fn format_js_date_string_year_formatting() {
        assert_eq!(
            format_js_date_string(-62_167_219_200_000, Some("UTC"))
                .ok()
                .as_deref(),
            Some("Sat Jan 01 0000 00:00:00 GMT+0000 (Coordinated Universal Time)")
        );
        assert_eq!(
            format_js_date_string(253_402_300_800_000, Some("UTC"))
                .ok()
                .as_deref(),
            Some("Sat Jan 01 10000 00:00:00 GMT+0000 (Coordinated Universal Time)")
        );
        assert_eq!(
            format_js_date_string(-62_198_755_200_000, Some("UTC"))
                .ok()
                .as_deref(),
            Some("Fri Jan 01 -0001 00:00:00 GMT+0000 (Coordinated Universal Time)")
        );
    }

    #[test]
    fn format_js_date_string_domain_error() {
        assert_eq!(
            format_js_date_string(i64::MAX, Some("UTC")),
            Err(ObserverDateError::Domain(i64::MAX))
        );
        assert_eq!(
            format_js_date_string(i64::MIN, Some("UTC")),
            Err(ObserverDateError::Domain(i64::MIN))
        );
    }

    #[test]
    fn format_js_date_string_zone_error() {
        assert_eq!(
            format_js_date_string(1_673_784_000_000, Some("Asia/Dubai")),
            Err(ObserverDateError::Zone("Asia/Dubai"))
        );
    }
}
