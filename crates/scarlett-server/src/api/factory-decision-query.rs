use std::borrow::Cow;

use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig, general_purpose};
use base64::{Engine, alphabet};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};

use super::factory_js_text::is_whitespace;
use super::factory_projects::is_uuid;

pub(super) const MILLIS_PER_DAY: i64 = 86_400_000;
const DATE_LIMIT_MS: i64 = 8_640_000_000_000_000;
const CYCLE_DAYS: i64 = 146_097;
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

pub(super) struct Cursor {
    pub(super) millis: i64,
    pub(super) id: String,
}

pub(super) struct DecisionQuery<'a> {
    pub(super) statuses: Vec<&'a str>,
    pub(super) before: Option<Cursor>,
    pub(super) decision_id: Option<&'a str>,
    pub(super) automation_request_id: Option<&'a str>,
    pub(super) limit: u32,
}

impl<'a> DecisionQuery<'a> {
    pub(super) fn parse(pairs: &'a [(Cow<'_, str>, Cow<'_, str>)]) -> Option<Self> {
        let first = |name| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map_or("", |(_, value)| value.as_ref())
        };
        let mut statuses = Vec::new();
        for status in first("statuses")
            .split(',')
            .map(|status| status.trim_matches(is_whitespace))
        {
            if matches!(
                status,
                "pending"
                    | "proposed"
                    | "dismissed"
                    | "superseded"
                    | "leased"
                    | "retry"
                    | "succeeded"
                    | "failed"
            ) && !statuses.contains(&status)
            {
                statuses.push(status);
            }
        }
        let before = match first("before") {
            "" => None,
            value => Some(decode_cursor(value)?),
        };
        let uuid_param = |key| match pairs.iter().find(|(name, _)| name == key) {
            None => Some(None),
            Some((_, value)) if is_uuid(value) => Some(Some(value.as_ref())),
            _ => None,
        };
        Some(Self {
            statuses,
            before,
            decision_id: uuid_param("decisionId")?,
            automation_request_id: uuid_param("automationRequestId")?,
            limit: bounded_limit(first("limit")),
        })
    }
}

pub(super) fn bounded_limit(value: &str) -> u32 {
    let text = value.trim_start_matches(is_whitespace);
    let digits = text.trim_start_matches(['+', '-']);
    if text.len() - digits.len() > 1 {
        return 25;
    }
    let end = digits.bytes().take_while(u8::is_ascii_digit).count();
    match digits
        .get(..end)
        .and_then(|digits| digits.parse::<f64>().ok())
    {
        Some(value) if value.is_finite() && text.starts_with('-') => 1,
        Some(value) if value.is_finite() => value.clamp(1.0, 50.0) as u32,
        _ => 25,
    }
}

fn decode_cursor(value: &str) -> Option<Cursor> {
    let decoded = decode_base64url(value)?;
    let (date, id): (String, String) =
        serde_json::from_str(&String::from_utf8_lossy(&decoded)).ok()?;
    is_uuid(&id).then_some(())?;
    Some(Cursor {
        millis: scarlett_runtime::js_date::parse_js_date(&date)?,
        id,
    })
}

pub(super) fn decode_base64url(value: &str) -> Option<Vec<u8>> {
    let mut encoded: Vec<_> = value
        .bytes()
        .take_while(|&byte| byte != b'=')
        .filter_map(|byte| match byte {
            b'-' => Some(b'+'),
            b'_' => Some(b'/'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' => Some(byte),
            _ => None,
        })
        .collect();
    if encoded.len() % 4 == 1 {
        encoded.pop();
    }
    BASE64.decode(encoded).ok()
}

pub(super) fn encode_cursor(time: &str, id: &str) -> Result<String, serde_json::Error> {
    Ok(general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(&(time, id))?))
}

pub(super) fn date_millis(value: &str) -> Option<i64> {
    parse_iso(value)
        .or_else(|| parse_text_date(value))
        .or_else(|| parse_comma_date(value))
        .filter(|time| time.unsigned_abs() <= DATE_LIMIT_MS as u64)
}

// V8's legacy year-first comma form also comes from Date([year, month, day]).
// Handle unambiguous four-digit years here; shorter years use different rules.
fn parse_comma_date(value: &str) -> Option<i64> {
    let mut fields = value
        .splitn(3, ',')
        .map(|field| field.trim_matches(is_whitespace));
    let year = fields.next()?;
    if year.len() != 4 || !year.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let year: i32 = year.parse().ok()?;
    let month = legacy_date_field(fields.next()?)?;
    let day = legacy_date_field(fields.next()?)?;
    if year < 1000 || !(1..=31).contains(&day) {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, 1)?
        .checked_add_signed(TimeDelta::days(i64::from(day - 1)))?
        .and_hms_opt(0, 0, 0)
        .map(|date| date.and_utc().timestamp_millis())
}

fn legacy_date_field(field: &str) -> Option<u32> {
    ((1..=2).contains(&field.len()) && field.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| field.parse().ok())
        .flatten()
}

fn parse_iso(value: &str) -> Option<i64> {
    let (date, clock) = value
        .split_once(['T', 't', ' '])
        .map_or((value, None), |(date, time)| (date, Some(time)));
    let unsigned_date = date.strip_prefix(['+', '-']).unwrap_or(date);
    let mut fields = unsigned_date.split('-');
    let year_text = fields.next()?;
    if year_text.len() != if unsigned_date == date { 4 } else { 6 }
        || !year_text.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let year = year_text.parse::<i32>().ok()?;
    let year = if date.starts_with('-') && year != 0 {
        -year
    } else if date.starts_with('-') {
        return None;
    } else {
        year
    };
    let month = parse_optional_digits(fields.next(), 1)?;
    let day = parse_optional_digits(fields.next(), 1)?;
    if fields.next().is_some() || !(1..=31).contains(&day) {
        return None;
    }
    let cycles = year.div_euclid(400);
    let date = NaiveDate::from_ymd_opt(year.rem_euclid(400), month, 1)?
        .checked_add_signed(TimeDelta::days(i64::from(day - 1)))?;
    let midnight = date.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis();
    let midnight = midnight + i64::from(cycles) * CYCLE_DAYS * MILLIS_PER_DAY;
    let offset = match clock {
        Some(value) => parse_clock(value)?,
        None => 0,
    };
    Some(midnight + offset)
}

fn parse_optional_digits(value: Option<&str>, default: u32) -> Option<u32> {
    value.map_or(Some(default), two_digits)
}

fn two_digits(input: &str) -> Option<u32> {
    match input.as_bytes() {
        [a @ b'0'..=b'9', b @ b'0'..=b'9'] => Some(u32::from(a - b'0') * 10 + u32::from(b - b'0')),
        _ => None,
    }
}

fn parse_clock(clock: &str) -> Option<i64> {
    let (time, zone) = time_zone(clock)?;
    let mut fields = time.split(':');
    let hour = two_digits(fields.next()?)?;
    let minute = two_digits(fields.next()?)?;
    let (seconds, fraction) = match fields.next() {
        None => (0, 0),
        Some(seconds) => match seconds.split_once('.') {
            Some((seconds, digits))
                if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) =>
            {
                if hour == 24 && digits.bytes().any(|byte| byte != b'0') {
                    return None;
                }
                let fraction = digits
                    .bytes()
                    .chain([b'0'; 3])
                    .take(3)
                    .fold(0, |m, b| m * 10 + u32::from(b - b'0'));
                (two_digits(seconds)?, fraction)
            }
            Some(_) => return None,
            None => (two_digits(seconds)?, 0),
        },
    };
    if fields.next().is_some() {
        return None;
    }
    let time = match (hour, minute, seconds, fraction) {
        (24, 0, 0, 0) => MILLIS_PER_DAY,
        values => {
            let time = NaiveTime::from_hms_milli_opt(values.0, values.1, values.2, values.3)?;
            use chrono::Timelike;
            i64::from(time.num_seconds_from_midnight()) * 1000 + i64::from(fraction)
        }
    };
    Some(time - zone)
}

fn time_zone(clock: &str) -> Option<(&str, i64)> {
    if let Some(time) = clock.strip_suffix(['Z', 'z']) {
        return Some((time, 0));
    }
    let Some(index) = clock.rfind(['+', '-']) else {
        return Some((clock, 0));
    };
    let (time, offset) = clock.split_at(index);
    let zone = offset.get(1..)?;
    let (hour, minute) = match zone.split_once(':') {
        Some(parts) => parts,
        None => (zone.get(..2)?, zone.get(2..)?),
    };
    let hour = two_digits(hour)?;
    let minute = two_digits(minute)?;
    if hour > 23 || minute > 59 {
        return None;
    }
    let millis = i64::from(hour * 60 + minute) * 60_000;
    Some((
        time,
        if offset.starts_with('-') {
            -millis
        } else {
            millis
        },
    ))
}

fn parse_text_date(value: &str) -> Option<i64> {
    let text = value
        .trim_matches(is_whitespace)
        .trim_end_matches(" (Coordinated Universal Time)");
    if let Ok(date) = DateTime::parse_from_rfc2822(text) {
        return Some(date.timestamp_millis());
    }
    for format in ["%a %b %d %Y %H:%M:%S GMT%z", "%d %b %Y %H:%M:%S %z"] {
        if let Ok(date) = DateTime::parse_from_str(text, format) {
            return Some(date.timestamp_millis());
        }
    }
    [
        "%b %d, %Y %H:%M:%S UTC",
        "%b %d, %Y %H:%M UTC",
        "%B %d, %Y %H:%M GMT",
        "%b %d, %y %H:%M GMT",
        "%b %d, %y %H:%M:%S GMT",
        "%Y/%m/%d %H:%M:%S GMT",
    ]
    .iter()
    .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
    .map(|date| date.and_utc().timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::{DecisionQuery, date_millis};
    use std::borrow::Cow;

    #[test]
    fn decision_id_filter_requires_uuid_and_is_retained_for_exact_query() {
        let pairs = vec![(
            Cow::Borrowed("decisionId"),
            Cow::Borrowed("550e8400-e29b-41d4-a716-446655440000"),
        )];
        let query = DecisionQuery::parse(&pairs).expect("valid UUID filter should parse");
        assert_eq!(
            query.decision_id,
            Some("550e8400-e29b-41d4-a716-446655440000")
        );

        let invalid = vec![(Cow::Borrowed("decisionId"), Cow::Borrowed("not-a-uuid"))];
        assert!(DecisionQuery::parse(&invalid).is_none());
    }

    #[test]
    fn legacy_comma_dates_use_unambiguous_year_month_day_and_roll_over() {
        assert_eq!(date_millis("2026,2,10"), Some(1_770_681_600_000));
        assert_eq!(date_millis("2026, 02,30"), Some(1_772_409_600_000));
        assert_eq!(date_millis("2026,13,1"), None);
        assert_eq!(date_millis("2026,2,0"), None);
    }

    #[test]
    fn end_of_day_requires_every_fraction_digit_to_be_zero() {
        assert_eq!(date_millis("2026-02-10T24:00:00.0001Z"), None);
        assert_eq!(
            date_millis("2026-02-10T24:00:00.0000Z"),
            Some(1_770_768_000_000)
        );
        assert_eq!(
            date_millis("2026-02-10T23:59:59.0001Z"),
            Some(1_770_767_999_000)
        );
    }
}
