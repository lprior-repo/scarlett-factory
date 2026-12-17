//! JSON observability date input coercion matching V8 `new Date(value)` /
//! `Date.parse(value)` semantics under an explicit IANA zone.
//!
//! Numeric and boolean inputs go through JS ToNumber + TimeClip. Strings go
//! through the strict landed ISO parser first (`factory_decision_query::date_millis`),
//! then slash/comma date shapes resolved as local wall clock midnight, then the
//! es5/legacy grammar in `factory_decisions::js_date`. Zone-less ISO clocks and
//! legacy date-only values are wall-clock resolved in the requested zone with
//! V8 gap-advance and earlier-fold semantics via `chrono_tz::GapInfo`.

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, Offset, TimeZone};
use chrono_tz::{GapInfo, Tz};
use serde_json::{Number, Value};

use super::factory_decision_query::date_millis;
use super::factory_js_text::is_whitespace;
use factory_decisions::js_date::parse_js_date;

const TIME_CLIP_MS: i64 = 8_640_000_000_000_000;
const JOIN_DEPTH_LIMIT: usize = 32;
const DEFAULT_LEGACY_YEAR: i64 = 2001;
const LOW_YEAR_OFFSET: i64 = 2000;
const MID_YEAR_OFFSET: i64 = 1900;
const LOW_YEAR_MAX: i64 = 49;
const MONTH_MAX: i64 = 12;
const DAY_MAX: i64 = 31;
const SMALL_YEAR_MAX: i64 = 99;

/// Coerce a JSON observability value to epoch milliseconds under `timezone`,
/// mirroring V8 `new Date(value).getTime()`. `None` mirrors `Invalid Date`.
pub fn coerce(value: &Value, timezone: Tz) -> Option<i64> {
    match value {
        Value::Number(number) => number_millis(number),
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Null => Some(0),
        Value::Array(items) => array_millis(items, timezone, 0),
        Value::String(text) => string_millis(text, timezone),
        Value::Object(_) => None,
    }
}

fn number_millis(number: &Number) -> Option<i64> {
    let value = number.as_f64()?;
    if !value.is_finite() {
        return None;
    }
    clip_millis(i64::try_from(value.trunc() as i128).ok()?)
}

fn clip_millis(time: i64) -> Option<i64> {
    let limit = u64::try_from(TIME_CLIP_MS).ok()?;
    (time.unsigned_abs() <= limit).then_some(time)
}

fn string_millis(text: &str, timezone: Tz) -> Option<i64> {
    let trimmed = text.trim_matches(is_whitespace);
    if trimmed.is_empty() {
        return None;
    }
    // Pure integers (optionally signed) are fully decided by the bare-number
    // rule so the legacy grammar never rescues V8-invalid forms like "13" or "26".
    let bare_digits = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    if !bare_digits.is_empty() && bare_digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return bare_number_millis(trimmed, timezone);
    }
    if is_iso_shape(trimmed) {
        // V8 rejects a trailing space after an otherwise valid ISO value.
        if text.trim_end_matches(is_whitespace).len() != text.len() {
            return None;
        }
        let leading_space = text.len() != trimmed.len();
        return iso_shape_millis(trimmed, leading_space, timezone);
    }
    if let Some(millis) = split_shape_millis(trimmed, timezone) {
        return Some(millis);
    }
    legacy_millis(trimmed, timezone)
}

/// Bare integer strings (optionally signed) follow V8's numeric date rule:
/// four digits are a date-only year at UTC midnight; `0` maps to 2000; 1-12 are
/// months of 2001; 13-31 are invalid; 32-49 map to +2000 years; 50-99 to +1900;
/// >=100 are used as-is. Every non-four-digit form resolves as local wall midnight.
fn bare_number_millis(text: &str, timezone: Tz) -> Option<i64> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let value: i64 = digits.parse().ok()?;
    let signed = text.starts_with(['+', '-']);
    // Unsigned four-digit year: strict ISO date-only at UTC midnight. Signed
    // four-digit years fall through to local wall midnight like the legacy forms.
    if digits.len() == 4 && !signed {
        let date = NaiveDate::from_ymd_opt(i32::try_from(value).ok()?, 1, 1)?;
        return clip_millis(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis());
    }
    let (year, month, day) = if value == 0 {
        (LOW_YEAR_OFFSET, 1, 1)
    } else if value <= MONTH_MAX {
        (DEFAULT_LEGACY_YEAR, value, 1)
    } else if value <= DAY_MAX {
        return None;
    } else if value <= LOW_YEAR_MAX {
        (value + LOW_YEAR_OFFSET, 1, 1)
    } else if value <= SMALL_YEAR_MAX {
        (value + MID_YEAR_OFFSET, 1, 1)
    } else {
        (value, 1, 1)
    };
    wall_midnight_millis(year, month, day, timezone)
}

fn is_iso_shape(text: &str) -> bool {
    let body = text.trim_start_matches(['+', '-']);
    let (date, clock) = body
        .split_once(['T', 't', ' '])
        .map_or((body, None), |(date, clock)| (date, Some(clock)));
    let mut fields = date.split('-');
    let Some(year) = fields.next() else {
        return false;
    };
    if year.len() != 4 || !year.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let month = fields.next();
    let day = fields.next();
    match (month, day, fields.next(), clock) {
        (None, None, None, _) => true,
        (Some(_), Some(_), None, _) => true,
        _ => false,
    }
}

fn is_digits_width(field: &str, width: usize) -> bool {
    !field.is_empty() && field.len() <= width && field.bytes().all(|byte| byte.is_ascii_digit())
}

/// Strict landed ISO path. Date-only and bare-year values keep landed UTC
/// midnight semantics; zone-less clocks are wall-resolved in `timezone`;
/// explicit-zone clocks keep landed true-UTC results.
fn iso_shape_millis(text: &str, leading_space: bool, timezone: Tz) -> Option<i64> {
    let millis = date_millis(text)?;
    let Some((_, clock)) = text.split_once(['T', 't', ' ']) else {
        // A leading space makes V8 treat the date-only value as local wall
        // midnight instead of the strict ISO UTC midnight.
        if leading_space {
            return resolve_wall(millis, timezone);
        }
        return clip_millis(millis);
    };
    if has_zone_suffix(clock) {
        return clip_millis(millis);
    }
    resolve_wall(millis, timezone)
}

fn has_zone_suffix(clock: &str) -> bool {
    clock.ends_with(['Z', 'z']) || clock.contains(['+', '-'])
}

/// Slash/comma/odd-dash date shapes. V8 resolves these as local wall clock
/// midnight: `YYYY-M-D`, `M-D-YYYY` (2-digit years map <50 -> +2000, else +1900),
/// and bare `M-D` pairs default to year 2001.
fn split_shape_millis(text: &str, timezone: Tz) -> Option<i64> {
    let mut parts = text.split(['-', '/', ',']);
    let (Some(first), Some(second), Some(third)) = (parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if parts.next().is_some() {
        return None;
    }
    if first.len() == 4 && first.bytes().all(|byte| byte.is_ascii_digit()) {
        let year = parse_field(first, 4)?;
        let month = parse_field(second, 2)?;
        let day = parse_field(third, 2)?;
        return wall_midnight_millis(year, month, day, timezone);
    }
    if !is_digits_width(first, 2) || !is_digits_width(second, 2) {
        return None;
    }
    let year_raw = if third.len() <= 2 {
        let small = parse_field(third, 2)?;
        small
            + if small <= LOW_YEAR_MAX {
                LOW_YEAR_OFFSET
            } else {
                MID_YEAR_OFFSET
            }
    } else if is_digits_width(third, 4) {
        parse_field(third, 4)?
    } else {
        DEFAULT_LEGACY_YEAR
    };
    let month = parse_field(first, 2)?;
    let day = parse_field(second, 2)?;
    wall_midnight_millis(year_raw, month, day, timezone)
}

fn parse_field(field: &str, width: usize) -> Option<i64> {
    if !is_digits_width(field, width) {
        return None;
    }
    field.parse::<i64>().ok()
}

fn wall_midnight_millis(year: i64, month: i64, day: i64, timezone: Tz) -> Option<i64> {
    let date = NaiveDate::from_ymd_opt(
        i32::try_from(year).ok()?,
        u32::try_from(month).ok()?,
        u32::try_from(day).ok()?,
    )?;
    let naive = date.and_hms_opt(0, 0, 0)?;
    resolve_wall(naive.and_utc().timestamp_millis(), timezone)
}

fn legacy_millis(text: &str, timezone: Tz) -> Option<i64> {
    let rewritten = rewrite_bare_year(text);
    let host_utc = parse_js_date(&rewritten)?;
    if has_explicit_zone(text) {
        return clip_millis(host_utc);
    }
    // es5 date-only values get zone offset 0 applied, so host_utc already is the
    // written wall clock as UTC. Keyword/slash legacy values resolve zone-less
    // clocks through chrono::Local; recover the wall clock from that instant.
    let wall_ms = if starts_with_four_digit_year(&rewritten) {
        host_utc
    } else {
        host_wall_ms(host_utc)?
    };
    resolve_wall(wall_ms, timezone)
}

fn starts_with_four_digit_year(text: &str) -> bool {
    let body = text.trim_start_matches(['+', '-']);
    body.len() >= 4 && body[..4].bytes().all(|byte| byte.is_ascii_digit())
}

fn host_wall_ms(utc_ms: i64) -> Option<i64> {
    let instant = DateTime::from_timestamp_millis(utc_ms)?;
    let offset_secs = Local
        .offset_from_utc_datetime(&instant.naive_utc())
        .local_minus_utc();
    let offset_ms = i64::from(offset_secs).checked_mul(1000)?;
    utc_ms.checked_add(offset_ms)
}

fn rewrite_bare_year(text: &str) -> String {
    let small_year =
        !text.is_empty() && text.len() <= 3 && text.bytes().all(|byte| byte.is_ascii_digit());
    match small_year.then(|| text.parse::<i64>().ok()).flatten() {
        Some(year) if year.abs() < 100 => format!("{:04}", year + LOW_YEAR_OFFSET),
        _ => text.to_owned(),
    }
}

fn has_explicit_zone(text: &str) -> bool {
    text.contains("GMT") || text.contains("UTC") || text.ends_with(['Z', 'z'])
}

/// Resolve a naive wall clock instant in `timezone` with V8 semantics:
/// single offset as-is, ambiguous folds take the earlier instant, gaps advance
/// by the pre-transition offset.
fn resolve_wall(wall_ms: i64, timezone: Tz) -> Option<i64> {
    let naive = DateTime::from_timestamp_millis(wall_ms)?.naive_utc();
    match timezone.from_local_datetime(&naive) {
        chrono::LocalResult::Single(instant) => clip_millis(instant.timestamp_millis()),
        chrono::LocalResult::Ambiguous(earlier, _) => clip_millis(earlier.timestamp_millis()),
        chrono::LocalResult::None => gap_millis(wall_ms, &naive, timezone),
    }
}

fn gap_millis(wall_ms: i64, naive: &NaiveDateTime, timezone: Tz) -> Option<i64> {
    let gap = GapInfo::new(naive, &timezone)?;
    let (_, offset_pre) = gap.begin?;
    let offset_ms = i64::from(offset_pre.fix().local_minus_utc()).checked_mul(1000)?;
    clip_millis(wall_ms.checked_sub(offset_ms)?)
}

fn array_millis(items: &[Value], timezone: Tz, depth: usize) -> Option<i64> {
    if depth > JOIN_DEPTH_LIMIT {
        return None;
    }
    let joined = items
        .iter()
        .map(|item| array_to_string(item, depth + 1))
        .collect::<Vec<_>>()
        .join(",");
    string_millis(&joined, timezone)
}

fn array_to_string(item: &Value, depth: usize) -> String {
    match item {
        Value::String(text) => text.clone(),
        Value::Array(items) if depth <= JOIN_DEPTH_LIMIT => items
            .iter()
            .map(|inner| array_to_string(inner, depth + 1))
            .collect::<Vec<_>>()
            .join(","),
        Value::Array(_) => String::new(),
        Value::Object(_) => "[object Object]".to_string(),
        Value::Null => String::new(),
        Value::Bool(flag) => i64::from(*flag).to_string(),
        Value::Number(number) => number_to_string(number),
    }
}

fn number_to_string(number: &Number) -> String {
    match number.as_i64() {
        Some(whole) => whole.to_string(),
        None => number
            .as_f64()
            .map(|value| value.to_string())
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use chrono_tz::Tz;
    use serde_json::json;

    use super::coerce;

    const CHICAGO: Tz = Tz::America__Chicago;
    const EPOCH_CHICAGO_FEB10: i64 = 1_770_703_200_000;
    const UTC_FEB10_MIDNIGHT: i64 = 1_770_681_600_000;
    const UTC_FEB10_0230: i64 = 1_770_690_600_000;
    const UTC_FEB10_0830: i64 = 1_770_712_200_000;

    #[test]
    fn numeric_and_bool_primitives() {
        assert_eq!(coerce(&json!(0), CHICAGO), Some(0));
        assert_eq!(coerce(&json!(false), CHICAGO), Some(0));
        assert_eq!(coerce(&json!(true), CHICAGO), Some(1));
        assert_eq!(coerce(&json!(null), CHICAGO), Some(0));
        assert_eq!(coerce(&json!(1.5), CHICAGO), Some(1));
        assert_eq!(coerce(&json!(-1.5), CHICAGO), Some(-1));
    }

    #[test]
    fn numeric_epoch_success_and_timeclip_bounds() {
        assert_eq!(
            coerce(&json!(1_770_681_600_000u64), CHICAGO),
            Some(UTC_FEB10_MIDNIGHT)
        );
        assert_eq!(
            coerce(&json!(8_640_000_000_000_000u64), CHICAGO),
            Some(8_640_000_000_000_000)
        );
        assert_eq!(coerce(&json!(8_640_000_000_000_001u64), CHICAGO), None);
        assert_eq!(coerce(&json!(9e15), CHICAGO), None);
        assert_eq!(coerce(&json!(1e20), CHICAGO), None);
    }

    #[test]
    fn zoneless_iso_clock_resolves_wall_in_chicago() {
        assert_eq!(
            coerce(&json!("2026-02-10T02:30:00"), CHICAGO),
            Some(UTC_FEB10_0830)
        );
        assert_eq!(
            coerce(&json!("2026-02-10 02:30:00"), CHICAGO),
            Some(UTC_FEB10_0830)
        );
        assert_eq!(
            coerce(&json!("2026-02-10t02:30:00"), CHICAGO),
            Some(UTC_FEB10_0830)
        );
    }

    #[test]
    fn dst_gap_advances_by_pre_transition_offset() {
        // 2026-03-08 02:30 does not exist in Chicago (02:00 CST -> 03:00 CDT).
        // V8 advances to 08:30Z (wall minus pre-transition -06:00 offset).
        assert_eq!(
            coerce(&json!("2026-03-08T02:30:00"), CHICAGO),
            Some(1_772_958_600_000)
        );
        assert_eq!(
            coerce(&json!("2026-03-08T02:00:00"), CHICAGO),
            Some(1_772_956_800_000)
        );
    }

    #[test]
    fn dst_fold_takes_earlier_instant() {
        // 2026-11-01 01:30 occurs twice in Chicago; V8 picks the earlier CDT instant.
        assert_eq!(
            coerce(&json!("2026-11-01T01:30:00"), CHICAGO),
            Some(1_793_514_600_000)
        );
    }

    #[test]
    fn padded_iso_with_t_rejected() {
        assert_eq!(coerce(&json!("2026-2-10T02:30:00"), CHICAGO), None);
        assert_eq!(coerce(&json!("2026-02-10T2:30:00"), CHICAGO), None);
        assert_eq!(coerce(&json!("2026-02-10T0230:00"), CHICAGO), None);
        assert_eq!(coerce(&json!("2026-13-01"), CHICAGO), None);
    }

    #[test]
    fn explicit_zone_iso_keeps_true_utc() {
        assert_eq!(
            coerce(&json!("2026-02-10T02:30:00Z"), CHICAGO),
            Some(UTC_FEB10_0230)
        );
        assert_eq!(
            coerce(&json!("2026-02-10T02:30:00-06:00"), CHICAGO),
            Some(UTC_FEB10_0830)
        );
        assert_eq!(
            coerce(&json!("2026-02-10T24:00:00Z"), CHICAGO),
            Some(UTC_FEB10_MIDNIGHT + 86_400_000)
        );
    }

    #[test]
    fn iso_date_only_stays_utc_midnight() {
        assert_eq!(
            coerce(&json!("2026-02-10"), CHICAGO),
            Some(UTC_FEB10_MIDNIGHT)
        );
        assert_eq!(coerce(&json!("2026"), CHICAGO), Some(1_767_225_600_000));
    }

    #[test]
    fn legacy_strings_resolve_local_midnight_chicago() {
        assert_eq!(coerce(&json!("0"), CHICAGO), Some(946_706_400_000));
        assert_eq!(
            coerce(&json!("2/10/26"), CHICAGO),
            Some(EPOCH_CHICAGO_FEB10)
        );
        assert_eq!(
            coerce(&json!("February 2026"), CHICAGO),
            Some(1_769_925_600_000)
        );
        assert_eq!(
            coerce(&json!("2026,2,10"), CHICAGO),
            Some(EPOCH_CHICAGO_FEB10)
        );
        assert_eq!(
            coerce(&json!("02/10/2026"), CHICAGO),
            Some(EPOCH_CHICAGO_FEB10)
        );
        assert_eq!(
            coerce(&json!("2026/02/10"), CHICAGO),
            Some(EPOCH_CHICAGO_FEB10)
        );
        assert_eq!(
            coerce(&json!("10 February 2026"), CHICAGO),
            Some(EPOCH_CHICAGO_FEB10)
        );
        assert_eq!(
            coerce(&json!("February 10 2026"), CHICAGO),
            Some(EPOCH_CHICAGO_FEB10)
        );
        assert_eq!(
            coerce(&json!("Feb 10, 2026"), CHICAGO),
            Some(EPOCH_CHICAGO_FEB10)
        );
        assert_eq!(coerce(&json!("2/10"), CHICAGO), Some(981_784_800_000));
    }

    #[test]
    fn arrays_join_then_parse() {
        assert_eq!(
            coerce(&json!([2, 10, 2026]), CHICAGO),
            Some(EPOCH_CHICAGO_FEB10)
        );
        assert_eq!(
            coerce(&json!([[2, 10, 2026]]), CHICAGO),
            Some(EPOCH_CHICAGO_FEB10)
        );
        assert_eq!(
            coerce(&json!(["2/10/26"]), CHICAGO),
            Some(EPOCH_CHICAGO_FEB10)
        );
        assert_eq!(coerce(&json!([]), CHICAGO), None);
    }

    #[test]
    fn objects_and_garbage_rejected() {
        assert_eq!(coerce(&json!({}), CHICAGO), None);
        assert_eq!(coerce(&json!(""), CHICAGO), None);
        assert_eq!(coerce(&json!("not a date"), CHICAGO), None);
        assert_eq!(coerce(&json!("1770681600000"), CHICAGO), None);
    }

    #[test]
    fn bare_integers_follow_v8_numeric_rule() {
        // 1-12 are months of 2001 at local midnight; 13-31 invalid; 32-49 -> +2000;
        // 50-99 -> +1900; >=100 used as-is; unsigned 4-digit year is UTC midnight.
        assert_eq!(coerce(&json!("1"), CHICAGO), Some(978_328_800_000));
        assert_eq!(coerce(&json!("12"), CHICAGO), Some(1_007_186_400_000));
        assert_eq!(coerce(&json!("13"), CHICAGO), None);
        assert_eq!(coerce(&json!("26"), CHICAGO), None);
        assert_eq!(coerce(&json!("33"), CHICAGO), Some(1_988_172_000_000));
        assert_eq!(coerce(&json!("50"), CHICAGO), Some(-631_130_400_000));
        assert_eq!(coerce(&json!("99"), CHICAGO), Some(915_170_400_000));
        assert_eq!(coerce(&json!("100"), CHICAGO), Some(-59_011_438_164_000));
        assert_eq!(coerce(&json!("0000"), CHICAGO), Some(-62_167_219_200_000));
    }

    #[test]
    fn signed_and_whitespace_variants() {
        // Signed four-digit years resolve as local wall midnight, not UTC midnight.
        assert_eq!(coerce(&json!("-1500"), CHICAGO), Some(-14_831_748_564_000));
        assert_eq!(coerce(&json!("+2026"), CHICAGO), Some(1_767_247_200_000));
        // Leading space makes date-only resolve as local midnight; trailing space
        // after a valid ISO clock is rejected.
        assert_eq!(
            coerce(&json!(" 2026-02-10"), CHICAGO),
            Some(EPOCH_CHICAGO_FEB10)
        );
        assert_eq!(coerce(&json!("2026-02-10T02:30:00Z "), CHICAGO), None);
        // Single-digit zone offsets are invalid in V8.
        assert_eq!(coerce(&json!("2026-02-10T02:30:00+05"), CHICAGO), None);
    }

    #[test]
    fn other_zones_get_their_own_wall_resolution() {
        let york = Tz::America__New_York;
        assert_eq!(
            coerce(&json!("2026-02-10T02:30:00"), york),
            Some(UTC_FEB10_0230 + 5 * 3_600_000)
        );
    }
}
