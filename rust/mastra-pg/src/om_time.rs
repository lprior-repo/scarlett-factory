//! ECMAScript `Date` text for observational-memory cursors: the ISO 8601 subset of `Date.parse`
//! and `Date.prototype.toISOString` (`ECMA-262` 21.4.3.2 and 21.4.4.36). Mastra's chunk cursors and
//! boundary text take only these forms.
//!
//! Not ported: `Date.parse` legacy formats, and date-time text without an offset, which
//! JavaScript reads as host-local time. Both return `None`, so the caller reports an invalid time.

const DAY_MS: i64 = 86_400_000;
/// `TimeClip` bound: a `Date` beyond ±8.64e15 ms is invalid.
const MAX_TIME_MS: i64 = 8_640_000_000_000_000;

struct Text<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Text<'_> {
    fn eat(&mut self, byte: u8) -> bool {
        if self.bytes.get(self.pos) == Some(&byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn digits(&mut self, count: usize) -> Option<i64> {
        let slice = self.bytes.get(self.pos..self.pos + count)?;
        if !slice.iter().all(u8::is_ascii_digit) {
            return None;
        }
        self.pos += count;
        Some(
            slice
                .iter()
                .fold(0, |acc, d| acc * 10 + i64::from(*d - b'0')),
        )
    }

    /// Fractional seconds: the first three digits, as milliseconds.
    fn millis(&mut self) -> Option<i64> {
        let start = self.pos;
        while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
        }
        let digits = &self.bytes[start..self.pos];
        if digits.is_empty() {
            return None;
        }
        Some((0..3).fold(0, |acc, i| {
            acc * 10 + digits.get(i).map_or(0, |d| i64::from(*d - b'0'))
        }))
    }
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`]: `(year, month, day)`.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// `new Date(text).getTime()` for the ISO 8601 subset; `None` where JavaScript gives `NaN`.
pub fn parse_iso_ms(text: &str) -> Option<i64> {
    let mut t = Text {
        bytes: text.as_bytes(),
        pos: 0,
    };
    let year = if t.eat(b'+') {
        t.digits(6)?
    } else if t.eat(b'-') {
        -t.digits(6)?
    } else {
        t.digits(4)?
    };
    let (month, day) = if t.eat(b'-') {
        let month = t.digits(2)?;
        let day = if t.eat(b'-') { t.digits(2)? } else { 1 };
        (month, day)
    } else {
        (1, 1)
    };
    if !(1..=12).contains(&month) || !(1..=days_in_month(year, month)).contains(&day) {
        return None;
    }
    let has_time = t.eat(b'T');
    let (hour, minute, second, millis) = if has_time {
        let hour = t.digits(2)?;
        if !t.eat(b':') {
            return None;
        }
        let minute = t.digits(2)?;
        let (second, millis) = if t.eat(b':') {
            let second = t.digits(2)?;
            let millis = if t.eat(b'.') { t.millis()? } else { 0 };
            (second, millis)
        } else {
            (0, 0)
        };
        let end_of_day = hour == 24 && minute == 0 && second == 0 && millis == 0;
        if !(end_of_day || hour <= 23) || minute > 59 || second > 59 {
            return None;
        }
        (hour, minute, second, millis)
    } else {
        (0, 0, 0, 0)
    };
    let offset_minutes = if !has_time || t.eat(b'Z') {
        0
    } else {
        let sign = if t.eat(b'+') {
            1
        } else if t.eat(b'-') {
            -1
        } else {
            return None;
        };
        let hours = t.digits(2)?;
        if !t.eat(b':') {
            return None;
        }
        let minutes = t.digits(2)?;
        if hours > 23 || minutes > 59 {
            return None;
        }
        sign * (hours * 60 + minutes)
    };
    if t.pos != t.bytes.len() {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let ms = days * DAY_MS + hour * 3_600_000 + minute * 60_000 + second * 1_000 + millis
        - offset_minutes * 60_000;
    (ms.abs() <= MAX_TIME_MS).then_some(ms)
}

/// `new Date(ms).toISOString()`; `None` where it throws `RangeError: Invalid time value`.
pub fn format_iso_ms(ms: i64) -> Option<String> {
    if ms.abs() > MAX_TIME_MS {
        return None;
    }
    let (year, month, day) = civil_from_days(ms.div_euclid(DAY_MS));
    let rem = ms.rem_euclid(DAY_MS);
    let year = if (0..=9_999).contains(&year) {
        format!("{year:04}")
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{year:06}")
    };
    Some(format!(
        "{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1_000 % 60,
        rem % 1_000
    ))
}

#[cfg(test)]
mod tests {
    use super::{format_iso_ms, parse_iso_ms};

    #[test]
    fn iso_text_round_trips_and_rejects_what_javascript_rejects() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:02.100Z"), Some(2_100));
        assert_eq!(
            format_iso_ms(2_100).as_deref(),
            Some("1970-01-01T00:00:02.100Z")
        );
        assert_eq!(parse_iso_ms("1970-01-02"), Some(86_400_000));
        assert_eq!(parse_iso_ms("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(parse_iso_ms("2000-02-30"), None);
        assert_eq!(parse_iso_ms("garbage"), None);
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00"), None);
        assert_eq!(format_iso_ms(8_640_000_000_000_001), None);
    }
}
