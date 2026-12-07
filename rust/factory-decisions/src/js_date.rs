//! `new Date(string)` for the ISO-8601 forms V8 accepts, replayed against node 20 by the corpus test
//! (`tests/fixtures/js_date_corpus.json`, captured from node 20 `Date.parse` under TZ=UTC and TZ=Asia/Kolkata; the throwaway capture script is not committed).
//!
//! Grammar, matched to V8's ISO parser:
//! - date: `YYYY`, `YYYY-MM`, `YYYY-MM-DD`, or a six-digit signed year `±YYYYYY`; days up to 31 roll
//!   over like V8. `-000000` is invalid on the `T` form (node: `NaN`, with or without a zone).
//! - date-only forms accept a `Z`/`z` designator and are UTC.
//! - time: `T`, `t` or space, then `HH:mm[:ss[.f…]]`; hour 24 is only midnight.
//! - zone: `Z`/`z`, `±HH:mm` or `±HHmm`; without a zone the time is local, with a DST gap taking the
//!   offset in force before the transition.
//! - the whole input must be consumed; trailing text after a zone makes the date invalid.
//!
//! Not replicated: V8's non-ISO legacy fallback (`2024/01/01`, `2024-1-1`, `2024-01-01 junk`, …).
//! V8 also takes `-000000` in date-only and space-separated forms through that fallback (node:
//! `-000000-01-01` is 2001-01-01, `+000000-01-01 00:00Z` is 2000-01-01); here those are `None`
//! and year 0 respectively. Years beyond chrono's ±262143 range are not replicated either, since
//! `DateTime<Utc>` cannot hold them (V8 allows up to ±275760).

use chrono::{
    DateTime, Days, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone,
    Utc,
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
    let midnight = parse_date(&mut cursor)?.and_time(NaiveTime::MIN);
    let instant = if cursor.at == cursor.bytes.len() || cursor.eat_one_of(b"Zz").is_some() {
        midnight.and_utc()
    } else {
        let millis = parse_time(&mut cursor)?;
        let local = midnight.checked_add_signed(TimeDelta::milliseconds(millis))?;
        parse_zone(&mut cursor, local)?
    };
    (cursor.at == cursor.bytes.len()).then_some(instant)
}

/// `YYYY[-MM[-DD]]` or `±YYYYYY[-MM[-DD]]`, with out-of-month days rolled over.
fn parse_date(cursor: &mut Cursor<'_>) -> Option<NaiveDate> {
    let year = parse_year(cursor)?;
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
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, 1)?.checked_add_days(Days::new(u64::from(day - 1)))
}

/// Four digits, or a sign and six digits. `-000000` is rejected: V8's ISO parser has no negative zero
/// year, so only the legacy fallback (date-only and space-separated forms, not replicated) accepts it.
fn parse_year(cursor: &mut Cursor<'_>) -> Option<i32> {
    let Some(sign) = cursor.eat_one_of(b"+-") else {
        return i32::try_from(cursor.digits(4)?).ok();
    };
    let magnitude = cursor.digits(6)?;
    if sign == b'-' && magnitude == 0 {
        return None;
    }
    let year = i32::try_from(magnitude).ok()?;
    Some(if sign == b'-' { -year } else { year })
}

/// `[T|t| ]HH:mm[:ss[.fff…]]`, returned as milliseconds from midnight (hour 24 only at midnight).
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

/// `Z`, `±HH:mm`, `±HHmm`, or nothing (local time). Anything after the zone is left for the caller to reject.
fn parse_zone(cursor: &mut Cursor<'_>, local: NaiveDateTime) -> Option<DateTime<Utc>> {
    if cursor.eat_one_of(b"Zz").is_some() {
        return Some(local.and_utc());
    }
    if cursor.peek().is_none() {
        return local_to_utc(local);
    }
    let sign = cursor.eat_one_of(b"+-")?;
    let hours = cursor.digits(2)?;
    cursor.eat(b":");
    let minutes = cursor.digits(2)?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    let offset = TimeDelta::minutes(i64::from(hours * 60 + minutes));
    let signed = if sign == b'+' { offset } else { -offset };
    local.checked_sub_signed(signed).map(|t| t.and_utc())
}

/// Local wall-clock time to UTC. Ambiguous times take the earlier instant; a time in a DST gap takes
/// the offset in force before the transition, as V8 does.
fn local_to_utc(local: NaiveDateTime) -> Option<DateTime<Utc>> {
    match Local.from_local_datetime(&local) {
        LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => Some(t.to_utc()),
        LocalResult::None => {
            let day_before = local.checked_sub_signed(TimeDelta::days(1))?;
            let before = Local.offset_from_utc_datetime(&day_before);
            let seconds = TimeDelta::seconds(i64::from(before.local_minus_utc()));
            local.checked_sub_signed(seconds).map(|t| t.and_utc())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const CORPUS: &str = include_str!("../tests/fixtures/js_date_corpus.json");

    /// Every corpus entry must match node 20. Zone-dependent entries (`local: true`) are stored as
    /// wall-clock-as-UTC, so the expected instant subtracts the machine offset at that wall-clock time.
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
            let actual = parse_js_date(input).map(|t| t.timestamp_millis());
            if actual != expected {
                mismatches.push(format!("{input:?}: node {expected:?}, rust {actual:?}"));
            }
        }
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    }

    fn machine_offset_ms(wall_clock_ms: i64) -> i64 {
        DateTime::from_timestamp_millis(wall_clock_ms).map_or(0, |t| {
            let offset = Local.offset_from_utc_datetime(&t.naive_utc());
            i64::from(offset.local_minus_utc()) * 1000
        })
    }
}
