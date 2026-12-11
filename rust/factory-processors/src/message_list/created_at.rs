//! `createdAt` as the dist's JS `Date` reads it: a timestamp in epoch milliseconds, written back
//! with `Date.prototype.toISOString`.
//!
//! `parse` accepts the ECMAScript date-time string format, plus the forms V8 also takes:
//! `±YYYYYY` extended years, `±HHMM` offsets without a colon, day 31 in short months (which
//! overflows into the next month, as `MakeDay` does), and `24:00` as the end of the day.
//! Time-of-day strings with no offset are read as host-local time, as V8 reads them; the dist
//! always writes `Z`, so such a value round-trips as UTC. Other non-ISO legacy layouts are
//! rejected too.

use chrono::{DateTime, Local, LocalResult, Offset, TimeZone};

const MS_PER_HOUR: i64 = 3_600_000;
const MS_PER_MINUTE: i64 = 60_000;
const MS_PER_DAY: i64 = 86_400_000;
/// ECMAScript `TimeClip` bound: |t| <= 8.64e15 ms from the epoch.
const MAX_EPOCH_MS: i64 = 8_640_000_000_000_000;
/// Inside chrono's calendar, which covers years ±262143; wall times beyond it are shifted in.
const CHRONO_SAFE_MS: i64 = 8_000_000_000_000_000;
/// 400 Gregorian years: 146097 days, the exact repeat of the calendar and weekdays.
const GREGORIAN_CYCLE_MS: i64 = 146_097 * MS_PER_DAY;

/// A `Date` value. Holds epoch milliseconds, so every equal instant has one representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CreatedAt(i64);

impl CreatedAt {
    /// Parses a date string the way `new Date(text)` reads an ISO string. `None` is an invalid
    /// date, the case where the dist's `Date` is `NaN`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut cursor = Cursor {
            bytes: text.as_bytes(),
            pos: 0,
        };
        let epoch_ms = parse_iso(&mut cursor)?;
        Self::from_epoch_ms(epoch_ms)
    }

    pub fn from_epoch_ms(epoch_ms: i64) -> Option<Self> {
        (epoch_ms.abs() <= MAX_EPOCH_MS).then_some(Self(epoch_ms))
    }

    pub fn epoch_ms(self) -> i64 {
        self.0
    }

    /// `toISOString`: `YYYY-MM-DDTHH:mm:ss.sssZ`, or `±YYYYYY` outside years 0 to 9999.
    pub fn to_iso(self) -> String {
        let days = self.0.div_euclid(MS_PER_DAY);
        let within_day = self.0.rem_euclid(MS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        let hour = within_day / MS_PER_HOUR;
        let minute = within_day % MS_PER_HOUR / MS_PER_MINUTE;
        let second = within_day % MS_PER_MINUTE / 1000;
        let millis = within_day % 1000;
        let year = if (0..=9999).contains(&year) {
            format!("{year:04}")
        } else {
            let sign = if year < 0 { '-' } else { '+' };
            format!("{sign}{:06}", year.abs())
        };
        format!("{year}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn at_end(&self) -> bool {
        self.pos == self.bytes.len()
    }

    /// Exactly `count` ASCII digits.
    fn digits(&mut self, count: usize) -> Option<i64> {
        let mut value = 0_i64;
        for _ in 0..count {
            let byte = self.peek().filter(u8::is_ascii_digit)?;
            value = value * 10 + i64::from(byte - b'0');
            self.pos += 1;
        }
        Some(value)
    }
}

fn parse_iso(cursor: &mut Cursor<'_>) -> Option<i64> {
    let year = match cursor.peek()? {
        sign @ (b'+' | b'-') => {
            cursor.pos += 1;
            let magnitude = cursor.digits(6)?;
            match sign {
                b'-' if magnitude == 0 => return None,
                b'-' => -magnitude,
                _ => magnitude,
            }
        }
        _ => cursor.digits(4)?,
    };
    let (month, day) = if cursor.eat(b'-') {
        let month = cursor.digits(2)?;
        let day = if cursor.eat(b'-') {
            cursor.digits(2)?
        } else {
            1
        };
        (month, day)
    } else {
        (1, 1)
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let date_ms = days_from_civil(year, month) * MS_PER_DAY + (day - 1) * MS_PER_DAY;
    if cursor.at_end() {
        return Some(date_ms);
    }
    if !cursor.eat(b'T') {
        return None;
    }
    let hour = cursor.digits(2)?;
    if !cursor.eat(b':') {
        return None;
    }
    let minute = cursor.digits(2)?;
    let second = if cursor.eat(b':') {
        cursor.digits(2)?
    } else {
        0
    };
    let millis = if cursor.eat(b'.') {
        parse_fraction_millis(cursor)?
    } else {
        0
    };
    if hour > 24 || minute > 59 || second > 59 || (hour == 24 && (minute | second | millis) != 0) {
        return None;
    }
    let time_ms = hour * MS_PER_HOUR + minute * MS_PER_MINUTE + second * 1000 + millis;
    let offset_ms = if cursor.at_end() {
        local_offset_ms(date_ms + time_ms)?
    } else {
        let offset_minutes = parse_zone(cursor)?;
        if !cursor.at_end() {
            return None;
        }
        offset_minutes * MS_PER_MINUTE
    };
    Some(date_ms + time_ms - offset_ms)
}

/// One or more fraction digits; only the first three count, as milliseconds.
fn parse_fraction_millis(cursor: &mut Cursor<'_>) -> Option<i64> {
    let mut millis = 0_i64;
    let mut seen = 0_usize;
    while let Some(byte) = cursor.peek().filter(u8::is_ascii_digit) {
        if seen < 3 {
            millis = millis * 10 + i64::from(byte - b'0');
        }
        seen += 1;
        cursor.pos += 1;
    }
    if seen == 0 {
        return None;
    }
    for _ in seen.min(3)..3 {
        millis *= 10;
    }
    Some(millis)
}

/// `Z`, `±HH:mm`, or `±HHmm`. Returns the offset in minutes east of UTC.
fn parse_zone(cursor: &mut Cursor<'_>) -> Option<i64> {
    if cursor.eat(b'Z') {
        return Some(0);
    }
    let sign = match cursor.peek()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    cursor.pos += 1;
    let hours = cursor.digits(2)?;
    cursor.eat(b':');
    let minutes = cursor.digits(2)?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (hours * 60 + minutes))
}

/// Host-local offset in milliseconds east of UTC for the wall-clock time `wall_ms` (epoch ms read
/// as if UTC). Ambiguous times take the earlier instant, as ECMAScript does; skipped times take
/// the offset in force a day before, which is the offset before the transition.
fn local_offset_ms(wall_ms: i64) -> Option<i64> {
    let wall_ms = within_chrono_range(wall_ms);
    let wall = DateTime::from_timestamp_millis(wall_ms)?.naive_utc();
    let offset = match Local.offset_from_local_datetime(&wall) {
        LocalResult::Single(offset) => offset,
        LocalResult::Ambiguous(earliest, _) => earliest,
        LocalResult::None => {
            let day_before = DateTime::from_timestamp_millis(wall_ms - MS_PER_DAY)?.naive_utc();
            Local.offset_from_utc_datetime(&day_before)
        }
    };
    Some(i64::from(offset.fix().local_minus_utc()) * 1000)
}

/// Moves `wall_ms` by whole 400-year Gregorian cycles into the span chrono's calendar covers.
/// A cycle is 146097 days, so the calendar and weekdays repeat exactly, and a zone whose rules
/// repeat yearly gives the same offset. ECMAScript reaches years chrono does not (±275760).
fn within_chrono_range(wall_ms: i64) -> i64 {
    if wall_ms.abs() <= CHRONO_SAFE_MS {
        return wall_ms;
    }
    let cycles = (wall_ms.abs() - CHRONO_SAFE_MS + GREGORIAN_CYCLE_MS - 1) / GREGORIAN_CYCLE_MS;
    wall_ms - wall_ms.signum() * cycles * GREGORIAN_CYCLE_MS
}

/// Days from 1970-01-01 to the first of `month` in `year` (proleptic Gregorian).
fn days_from_civil(year: i64, month: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let month_index = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_index + 2) / 5;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Inverse of `days_from_civil`: `(year, month, day)` for a day count from the epoch.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}
