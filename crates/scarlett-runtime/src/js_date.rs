use chrono::{DateTime, Local, LocalResult, TimeDelta, TimeZone};

use scarlett_core::decisions::js_date::parse_js_date as parse_js_date_with_local_conversion;
pub use scarlett_core::decisions::js_date::{MAX_TIME_CLIP, to_iso_string};

const MS_PER_DAY: i64 = 86_400_000;
const CHRONO_SAFE_MS: i64 = 8_200_000_000_000_000;

pub fn parse_js_date(value: &str) -> Option<i64> {
    parse_js_date_with_local_conversion(value, local_to_utc)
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
    DateTime::from_timestamp_millis(clamped).map_or(0, |time| {
        i64::from(
            Local
                .offset_from_utc_datetime(&time.naive_utc())
                .local_minus_utc(),
        ) * 1000
    })
}

fn local_to_utc(wall: i64) -> Option<i64> {
    let Some(naive) = DateTime::from_timestamp_millis(wall).map(|time| time.naive_utc()) else {
        return wall.checked_sub(local_offset_ms(wall));
    };
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(time) | LocalResult::Ambiguous(time, _) => {
            Some(time.timestamp_millis())
        }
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

    const CORPUS: &str =
        include_str!("../../scarlett-core/tests/decisions/fixtures/js_date_corpus.json");

    #[test]
    fn matches_node_20_on_corpus_in_machine_timezone() {
        let corpus: Value = serde_json::from_str(CORPUS).unwrap_or_default();
        let entries = corpus["entries"].as_array().cloned().unwrap_or_default();
        assert!(!entries.is_empty(), "corpus has no entries");
        let mismatches: Vec<_> = entries
            .iter()
            .filter_map(|entry| {
                let input = entry["s"].as_str()?;
                let expected = entry["ms"].as_i64().map(|ms| {
                    if entry["local"].as_bool() == Some(true) {
                        ms - local_offset_ms(ms)
                    } else {
                        ms
                    }
                });
                let actual = parse_js_date(input);
                (actual != expected)
                    .then(|| format!("{input:?}: node {expected:?}, rust {actual:?}"))
            })
            .collect();
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    }

    #[test]
    fn resolves_local_wall_time_with_native_dst_disambiguation() {
        let gap = chrono::NaiveDate::from_ymd_opt(2024, 3, 10)
            .and_then(|date| date.and_hms_opt(2, 30, 0))
            .expect("valid gap fixture");
        let expected_gap = match Local.from_local_datetime(&gap) {
            LocalResult::Single(time) | LocalResult::Ambiguous(time, _) => {
                Some(time.timestamp_millis())
            }
            LocalResult::None => {
                let before = gap
                    .checked_sub_signed(TimeDelta::days(1))
                    .expect("valid day before gap fixture");
                let offset = Local.offset_from_utc_datetime(&before).local_minus_utc();
                Some(gap.and_utc().timestamp_millis() - i64::from(offset) * 1000)
            }
        };
        assert_eq!(parse_js_date("2024-03-10T02:30:00"), expected_gap);

        let overlap = chrono::NaiveDate::from_ymd_opt(2024, 11, 3)
            .and_then(|date| date.and_hms_opt(1, 30, 0))
            .expect("valid overlap fixture");
        let expected_overlap = match Local.from_local_datetime(&overlap) {
            LocalResult::Single(time) | LocalResult::Ambiguous(time, _) => {
                Some(time.timestamp_millis())
            }
            LocalResult::None => {
                let before = overlap
                    .checked_sub_signed(TimeDelta::days(1))
                    .expect("valid day before overlap fixture");
                let offset = Local.offset_from_utc_datetime(&before).local_minus_utc();
                Some(overlap.and_utc().timestamp_millis() - i64::from(offset) * 1000)
            }
        };
        assert_eq!(parse_js_date("2024-11-03T01:30:00"), expected_overlap);
    }
}
