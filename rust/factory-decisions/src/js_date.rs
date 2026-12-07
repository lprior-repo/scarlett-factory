//! `new Date(string)` as V8 parses it: the ISO-8601 reader (`es5`), then V8's legacy fallback
//! (`legacy`) for whatever it leaves unread. Both share V8's tokenizer (`token`) and field
//! composers (`compose`). Replayed against node 20 by the corpus test
//! (`tests/fixtures/js_date_corpus.json`, captured from node 20 `Date.parse` under TZ=UTC and
//! TZ=Asia/Kolkata; the throwaway capture script is not committed).
//!
//! Residual mismatches: none on the corpus.
//!
//! Not replicated: years beyond chrono's ±262143 range, since `DateTime<Utc>` cannot hold them (V8
//! allows up to ±275760).

mod compose;
mod es5;
mod legacy;
mod token;

use chrono::{
    DateTime, Days, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone,
    Utc,
};

use compose::Fields;
use es5::{Es5Exit, parse_es5};
use legacy::parse_legacy;
use token::{Scanner, Token};

/// Parses `value` as V8 does; `None` is an invalid date.
pub fn parse_js_date(value: &str) -> Option<DateTime<Utc>> {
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

/// Resolves the fields into an instant, applying V8's `MakeDay`, `MakeTime`, the zone and `TimeClip`.
fn instant(fields: Fields) -> Option<DateTime<Utc>> {
    let Fields { day, time, zone } = fields;
    let (year, month, date) = day.write()?;
    let [hour, minute, second, milli] = time.write()?;
    let year = i32::try_from(year).ok()?;
    let month_start = NaiveDate::from_ymd_opt(year, u32::try_from(month).ok()?, 1)?;
    let day_start = month_start.checked_add_days(Days::new(u64::try_from(date - 1).ok()?))?;
    let time_of_day = ((hour * 60 + minute) * 60 + second) * 1000 + milli;
    let local = day_start
        .and_time(NaiveTime::MIN)
        .checked_add_signed(TimeDelta::milliseconds(time_of_day))?;
    let utc = match zone.write()? {
        None => local_to_utc(local)?,
        Some(offset_seconds) => local
            .checked_sub_signed(TimeDelta::seconds(offset_seconds))?
            .and_utc(),
    };
    (utc.timestamp_millis().abs() <= 8_640_000_000_000_000).then_some(utc)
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
