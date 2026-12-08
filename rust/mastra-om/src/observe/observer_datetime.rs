//! Observer timestamps: `resolveTimeZone`, `formatObserverDate` and `formatObserverTime` from the `@mastra/memory`
//! dist. Node renders these through ICU `en-US`; this module reproduces that output from the zone's offset and
//! calendar arithmetic, so the whole JavaScript `Date` range (±275,760 years) formats. Inputs are epoch milliseconds
//! of a valid `Date`.
//!
//! A named zone's offset comes from chrono-tz's transitions through 2037 and from the zone's POSIX footer after them,
//! which is how ICU extends a zone's rules.

use std::str::FromStr;
use std::sync::{LazyLock, Mutex, PoisonError};

use chrono::{DateTime, NaiveDateTime, Offset, TimeZone};
use chrono_tz::{TZ_VARIANTS, Tz};

use super::civil::{DAY_MS, civil_from_days};
use super::zone_footer;

/// The last year whose transitions chrono-tz tabulates. Later instants take the zone's POSIX footer.
const TABULATED_LAST_YEAR: i64 = 2037;
/// 2037-12-31T23:59:59.999Z, the last instant of the tabulated span.
const TABULATED_LAST_MS: i64 = 2_145_916_799_999;
/// ICU clamps a two-digit `TZ` POSIX offset to 24 hours, so `EST25` is the same as `EST24`.
const MAX_TZ_ENV_HOURS: i32 = 24;
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A zone that observer timestamps are rendered in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObserverZone {
    /// An IANA zone.
    Named(Tz),
    /// A fixed offset from UTC in seconds, from a `±HH`, `±HHMM` or `±HH:MM` string.
    Fixed(i32),
}

/// Parses a zone string as the dist's `Intl.DateTimeFormat` accepts it: an IANA name (case-insensitive) or a
/// numeric offset. `None` when this runtime does not recognise the zone.
pub fn parse_zone(name: &str) -> Option<ObserverZone> {
    parse_offset(name.as_bytes())
        .map(ObserverZone::Fixed)
        .or_else(|| parse_named(name).map(ObserverZone::Named))
}

/// An IANA zone by name, matching case-insensitively as ICU does.
fn parse_named(name: &str) -> Option<Tz> {
    Tz::from_str(name).ok().or_else(|| {
        TZ_VARIANTS
            .iter()
            .copied()
            .find(|tz| tz.name().eq_ignore_ascii_case(name))
    })
}

/// The zone for a requested `timeZone`: that zone when it is recognised, otherwise `process`.
pub fn observer_zone_in(requested: Option<&str>, process: ObserverZone) -> ObserverZone {
    requested
        .filter(|name| !name.is_empty())
        .and_then(parse_zone)
        .unwrap_or(process)
}

/// The observer zone for a requested `timeZone` in the process zone.
pub fn observer_zone(requested: Option<&str>) -> ObserverZone {
    observer_zone_in(requested, process_zone())
}

/// The process zone: `TZ` as Node/ICU reads it (see [`process_zone_from`]), or the system zone when `TZ` is unset.
/// `TZ` is read on every call, as Node does when `process.env.TZ` changes, so the resolved zone is cached per value.
pub fn process_zone() -> ObserverZone {
    static CACHE: Mutex<Option<(Option<String>, ObserverZone)>> = Mutex::new(None);
    resolve_process_zone(&CACHE, || std::env::var("TZ").ok(), || *HOST_ZONE)
}

static HOST_ZONE: LazyLock<ObserverZone> = LazyLock::new(host_zone);

/// The zone for the `TZ` value `read` returns now, reusing `cache` while that value is unchanged.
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

/// The system zone from the OS, UTC when it names no zone.
fn host_zone() -> ObserverZone {
    iana_time_zone::get_timezone()
        .ok()
        .and_then(|name| parse_zone(&name))
        .unwrap_or(ObserverZone::Fixed(0))
}

/// The process zone for a `TZ` value as ICU resolves it. Unset `TZ` takes `host`. Otherwise one leading colon is
/// dropped, then: an IANA name matches exactly (case-sensitive); a POSIX `NAME[+-]h` with no rules is a fixed offset
/// whose sign is inverted (`EST5` is UTC-5); a POSIX string with DST rules, minutes or a quoted name takes `host`;
/// anything else is UTC.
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
    /// `NAME[+-]h` with no rules: the offset in seconds east of UTC.
    Offset(i32),
    /// A POSIX string ICU cannot map to a zone, which Node resolves to the system zone.
    Rules,
    /// Not POSIX-shaped.
    Unknown,
}

/// Classifies a non-IANA `TZ` string by its POSIX shape: an alphabetic name of at least three letters or a quoted
/// `<...>` name, then a signed hour of one or two digits.
fn posix_shape(name: &str) -> PosixShape {
    let (quoted, tail) = if name.starts_with('<') {
        match name.split_once('>') {
            Some((_, tail)) => (true, tail),
            None => return PosixShape::Unknown,
        }
    } else {
        let letters = name.bytes().take_while(u8::is_ascii_alphabetic).count();
        if letters < 3 {
            // Offset-led `+05:30` takes the system zone; a bare `+03` is UTC.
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
        // Node takes the system zone for three or more digits, leading zeros included.
        return PosixShape::Rules;
    }
    let value: i32 = tail[digits_at..digits_at + hours].parse().unwrap_or(0);
    let rest = &tail[digits_at + hours..];
    if quoted || !rest.is_empty() {
        return PosixShape::Rules;
    }
    // ICU clamps the hour count to 24: `EST25` is `EST24`.
    let hours = value.min(MAX_TZ_ENV_HOURS);
    // POSIX counts hours west of Greenwich, so a `+` sign or no sign is a negative offset.
    let east = if sign == Some(b'-') { hours } else { -hours };
    PosixShape::Offset(east * 3600)
}

/// The `en-US` date `Mon d yyyy` for `ms` in `zone`, e.g. `Mar 8 2026`.
pub fn format_observer_date(ms: i64, zone: ObserverZone) -> String {
    let local = LocalTime::new(ms, zone);
    format!(
        "{} {} {}",
        MONTHS[local.month_index()],
        local.day,
        local.era_free_year()
    )
}

/// The `en-US` 12-hour time `h:mm AM/PM` for `ms` in `zone`, e.g. `12:59 AM`.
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
    /// Offset from UTC in seconds at the instant `ms`.
    fn offset_seconds(self, ms: i64) -> i64 {
        match self {
            Self::Fixed(seconds) => i64::from(seconds),
            Self::Named(tz) => named_offset_seconds(tz, ms),
        }
    }
}

/// Offset of `tz` at `ms`: chrono's transitions through 2037, then the zone's POSIX footer. An instant before chrono's
/// first representable one takes the zone's first offset (LMT), as ICU does.
fn named_offset_seconds(tz: Tz, ms: i64) -> i64 {
    let year = civil_from_days(ms.div_euclid(DAY_MS)).0;
    if year <= TABULATED_LAST_YEAR {
        return tabulated_offset_seconds(tz, ms);
    }
    if let Some(offset) = zone_footer::explicit_offset(tz.name(), ms) {
        return offset;
    }
    // Every zone has a footer (a test checks the table against chrono-tz); the last tabulated offset is the
    // fallback that keeps this total.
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

/// Calendar fields of an instant in a zone.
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

    /// ICU labels year 0 as `1` and year -1 as `2` in `en-US` (no era is shown).
    fn era_free_year(&self) -> i64 {
        if self.year <= 0 {
            1 - self.year
        } else {
            self.year
        }
    }
}

/// Offset string as Node parses it: `±HH`, `±HHMM` or `±HH:MM`, with hours ≤ 23 and minutes ≤ 59.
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

    /// The process zone must follow each `TZ` value in turn, not keep the first one resolved. The expected zone for
    /// each step is `process_zone_from` on that value, with the host zone the same for every step.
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

    /// Guards the test above: the sequence must actually change the zone, or a stale cache would pass.
    #[test]
    fn sequence_changes_the_resolved_zone() {
        let host = || ObserverZone::Named(Tz::Europe__Paris);
        let kolkata = process_zone_from(Some("Asia/Kolkata"), host);
        assert_ne!(kolkata, process_zone_from(Some("EST5"), host));
        assert_ne!(kolkata, process_zone_from(None, host));
    }
}
