//! `new Date(string)` for the ISO-8601 forms V8 accepts: `YYYY`, `YYYY-MM`, `YYYY-MM-DD`, optionally
//! followed by `T` (or a space) and `HH:mm[:ss[.fff]]` with a `Z` or `±HH:mm` zone. Date-only forms are
//! UTC, date-time forms without a zone are local time, days up to 31 and hour 24 roll over like V8.
//! Not replicated: extended (six-digit) years and V8's non-ISO legacy fallback.

use chrono::{
    DateTime, Days, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone, Utc,
};

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn eat(&mut self, expected: &[u8]) -> bool {
        let matched = self.bytes[self.at..].starts_with(expected);
        if matched {
            self.at += expected.len();
        }
        matched
    }

    fn eat_one_of(&mut self, options: &[u8]) -> Option<u8> {
        let c = self.peek().filter(|c| options.contains(c))?;
        self.at += 1;
        Some(c)
    }

    fn digits(&mut self, count: usize) -> Option<u32> {
        let run = self.bytes.get(self.at..self.at + count)?;
        if !run.iter().all(u8::is_ascii_digit) {
            return None;
        }
        self.at += count;
        run.iter()
            .try_fold(0u32, |acc, d| Some(acc * 10 + u32::from(d - b'0')))
    }
}

/// Parses `value` as V8 does for the supported forms; `None` is an invalid date.
pub fn parse_js_date(value: &str) -> Option<DateTime<Utc>> {
    let mut cursor = Cursor {
        bytes: value.as_bytes(),
        at: 0,
    };
    let year = i32::try_from(cursor.digits(4)?).ok()?;
    let (month, day) = if cursor.eat(b"-") {
        let month = cursor.digits(2)?;
        let day = if cursor.eat(b"-") {
            cursor.digits(2)?
        } else {
            1
        };
        (month, day)
    } else {
        (1, 1)
    };
    let date_only = cursor.peek().is_none();
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let date =
        NaiveDate::from_ymd_opt(year, month, 1)?.checked_add_days(Days::new(u64::from(day - 1)))?;
    if date_only {
        return Some(date.and_time(NaiveTime::MIN).and_utc());
    }
    let millis = parse_time(&mut cursor)?;
    let local = date
        .and_time(NaiveTime::MIN)
        .checked_add_signed(TimeDelta::milliseconds(millis))?;
    parse_zone(&mut cursor, local)
}

/// `[T| ]HH:mm[:ss[.fff…]]`, returned as milliseconds from midnight (hour 24 only at midnight).
fn parse_time(cursor: &mut Cursor<'_>) -> Option<i64> {
    cursor.eat_one_of(b"Tt ")?;
    let hour = cursor.digits(2)?;
    if !cursor.eat(b":") {
        return None;
    }
    let minute = cursor.digits(2)?;
    let mut second = 0;
    let mut milli = 0;
    if cursor.eat(b":") {
        second = cursor.digits(2)?;
        if cursor.eat(b".") {
            milli = fraction_millis(cursor)?;
        }
    }
    let in_day = hour <= 23 && minute <= 59 && second <= 59;
    let midnight_end = hour == 24 && minute == 0 && second == 0 && milli == 0;
    let valid = in_day || midnight_end;
    valid.then(|| {
        let minutes = i64::from(hour) * 60 + i64::from(minute);
        (minutes * 60 + i64::from(second)) * 1000 + i64::from(milli)
    })
}

/// One or more fraction digits; the first three give milliseconds.
fn fraction_millis(cursor: &mut Cursor<'_>) -> Option<u32> {
    let start = cursor.at;
    while cursor.peek().is_some_and(|c| c.is_ascii_digit()) {
        cursor.at += 1;
    }
    let digits = &cursor.bytes[start..cursor.at];
    if digits.is_empty() {
        return None;
    }
    let padded: String = digits
        .iter()
        .map(|d| *d as char)
        .chain("000".chars())
        .take(3)
        .collect();
    padded.parse().ok()
}

/// `Z`, `±HH:mm`, or nothing (local time, which is `local` interpreted in the process zone).
fn parse_zone(cursor: &mut Cursor<'_>, local: NaiveDateTime) -> Option<DateTime<Utc>> {
    if cursor.eat_one_of(b"Zz").is_some() {
        return Some(local.and_utc());
    }
    if let Some(sign) = cursor.eat_one_of(b"+-") {
        let hours = cursor.digits(2)?;
        if !cursor.eat(b":") {
            return None;
        }
        let minutes = cursor.digits(2)?;
        if hours > 23 || minutes > 59 || cursor.peek().is_some() {
            return None;
        }
        let offset = TimeDelta::minutes(i64::from(hours * 60 + minutes));
        let signed = if sign == b'+' { offset } else { -offset };
        return Some((local - signed).and_utc());
    }
    if cursor.peek().is_some() {
        return None;
    }
    Local
        .from_local_datetime(&local)
        .earliest()
        .map(|t| t.with_timezone(&Utc))
}
