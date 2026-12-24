use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::NaiveDate;

const MAX_RETRIES: u32 = 2;
const INITIAL_DELAY_MS: f64 = 2000.0;
const BACKOFF_FACTOR: f64 = 2.0;
const MAX_HEADER_DELAY_MS: f64 = 60_000.0;

pub(crate) struct RetryPolicy {
    retries: u32,
    delay_ms: f64,
}

impl RetryPolicy {
    pub(crate) fn new() -> Self {
        Self {
            retries: 0,
            delay_ms: INITIAL_DELAY_MS,
        }
    }

    pub(crate) fn wait_after(
        &mut self,
        status: u16,
        headers: &BTreeMap<String, String>,
        now_ms: f64,
    ) -> Option<Duration> {
        if !is_retryable(status) || self.retries >= MAX_RETRIES {
            return None;
        }
        let wait_ms = retry_delay_ms(headers, self.delay_ms, now_ms);
        self.retries += 1;
        self.delay_ms *= BACKOFF_FACTOR;
        Some(Duration::from_secs_f64(wait_ms / 1000.0))
    }
}

pub(crate) fn now_epoch_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64() * 1000.0)
}

pub fn is_retryable(status: u16) -> bool {
    matches!(status, 408 | 409 | 429) || status >= 500
}

fn retry_delay_ms(headers: &BTreeMap<String, String>, backoff_ms: f64, now_ms: f64) -> f64 {
    let header_ms = headers
        .get("retry-after-ms")
        .and_then(|v| js_parse_float(v))
        .or_else(|| {
            headers
                .get("retry-after")
                .and_then(|v| retry_after_ms(v, now_ms))
        });
    match header_ms {
        Some(ms) if ms >= 0.0 && (ms < MAX_HEADER_DELAY_MS || ms < backoff_ms) => ms,
        _ => backoff_ms,
    }
}

fn retry_after_ms(value: &str, now_ms: f64) -> Option<f64> {
    if value.is_empty() {
        return None;
    }
    js_parse_float(value)
        .map(|seconds| seconds * 1000.0)
        .or_else(|| http_date_epoch_ms(value).map(|at| at - now_ms))
}

fn js_parse_float(text: &str) -> Option<f64> {
    let text = text.trim_start();
    let bytes = text.as_bytes();
    let mut end = usize::from(
        bytes
            .first()
            .is_some_and(|byte| matches!(*byte, b'+' | b'-')),
    );
    if bytes
        .get(end..)
        .is_some_and(|tail| tail.starts_with(b"Infinity"))
    {
        return Some(if bytes.first() == Some(&b'-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }

    let integer_start = end;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    let has_integer = end > integer_start;
    if bytes.get(end) == Some(&b'.') {
        end += 1;
        let fraction_start = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if !has_integer && end == fraction_start {
            return None;
        }
    } else if !has_integer {
        return None;
    }

    if bytes
        .get(end)
        .is_some_and(|byte| matches!(*byte, b'e' | b'E'))
    {
        let exponent_start = end;
        let mut exponent_end = end + 1;
        if bytes
            .get(exponent_end)
            .is_some_and(|byte| matches!(*byte, b'+' | b'-'))
        {
            exponent_end += 1;
        }
        let digits_start = exponent_end;
        while bytes.get(exponent_end).is_some_and(u8::is_ascii_digit) {
            exponent_end += 1;
        }
        if exponent_end > digits_start {
            end = exponent_end;
        } else {
            end = exponent_start;
        }
    }

    text.get(..end)
        .and_then(|number| number.parse::<f64>().ok())
        .filter(|number| !number.is_nan())
}

fn http_date_epoch_ms(text: &str) -> Option<f64> {
    let fields: Vec<&str> = text.split_whitespace().collect();
    let (day, month, year, time, zone) = match fields.as_slice() {
        [_, day, month, year, time, zone] => (*day, *month, *year, *time, *zone),
        [_, date, time, zone] => {
            let mut parts = date.split('-');
            let (day, month, year) = (parts.next()?, parts.next()?, parts.next()?);
            (day, month, year, *time, *zone)
        }
        _ => return None,
    };
    if zone != "GMT" {
        return None;
    }
    let year: i64 = year.parse().ok()?;
    let year = match (year, fields.len()) {
        (y, 4) if y < 100 => {
            if y < 50 {
                2000 + y
            } else {
                1900 + y
            }
        }
        (y, _) => y,
    };
    let year = i32::try_from(year).ok()?;
    let month = month.parse::<chrono::Month>().ok()?.number_from_month();
    let day: i64 = day.parse().ok()?;
    if !(1..=31).contains(&day) {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(year, month, 1)?
        .checked_add_signed(chrono::Duration::days(day - 1))?;
    let mut clock = time.split(':').map(str::parse::<i64>);
    let (hours, minutes, seconds) = (
        clock.next()?.ok()?,
        clock.next()?.ok()?,
        clock.next()?.ok()?,
    );
    if !(0..=24).contains(&hours) || !(0..=59).contains(&minutes) || seconds < 0 {
        return None;
    }
    let seconds = if seconds < 60 { seconds } else { 0 };
    let (date, hours) = if hours == 24 {
        if minutes != 0 || seconds != 0 {
            return None;
        }
        (date.succ_opt()?, 0)
    } else {
        (date, hours)
    };
    Some(
        date.and_hms_opt(hours as u32, minutes as u32, seconds as u32)?
            .and_utc()
            .timestamp_millis() as f64,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{http_date_epoch_ms, is_retryable, js_parse_float, retry_delay_ms};

    #[test]
    fn retries_only_timeouts_conflicts_rate_limits_and_server_errors() {
        for status in [408, 409, 429, 500, 503] {
            assert!(is_retryable(status), "{status}");
        }
        for status in [200, 400, 401, 404] {
            assert!(!is_retryable(status), "{status}");
        }
    }

    fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    const NOW: f64 = 784_111_777_000.0;

    #[test]
    fn backoff_applies_without_usable_header() {
        assert_eq!(retry_delay_ms(&headers(&[]), 2000.0, NOW), 2000.0);
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "soon")]), 2000.0, NOW),
            2000.0
        );
    }

    #[test]
    fn retry_after_ms_beats_seconds_and_backoff() {
        let both = headers(&[("retry-after-ms", "250"), ("retry-after", "3")]);
        assert_eq!(retry_delay_ms(&both, 2000.0, NOW), 250.0);
    }

    #[test]
    fn retry_after_seconds_are_used_when_shorter_than_backoff_cap() {
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "3")]), 2000.0, NOW),
            3000.0
        );
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "0")]), 2000.0, NOW),
            0.0
        );
    }

    #[test]
    fn long_header_delay_needs_to_be_shorter_than_backoff() {
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "120")]), 180_000.0, NOW),
            120_000.0
        );
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "120")]), 4000.0, NOW),
            4000.0
        );
    }

    #[test]
    fn parse_float_reads_a_leading_number() {
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "7s")]), 2000.0, NOW),
            7000.0
        );
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after-ms", "250ms")]), 2000.0, NOW),
            250.0
        );
    }

    #[test]
    fn parse_float_keeps_only_a_complete_numeric_prefix() {
        for (value, expected) in [
            ("  -12.5seconds", Some(-12.5)),
            (".5seconds", Some(0.5)),
            ("+2.5e1x", Some(25.0)),
            ("1e+tail", Some(1.0)),
            ("1e", Some(1.0)),
            ("1e-", Some(1.0)),
            ("Infinityx", Some(f64::INFINITY)),
            ("-Infinityx", Some(f64::NEG_INFINITY)),
            ("+Infinity", Some(f64::INFINITY)),
        ] {
            assert_eq!(js_parse_float(value), expected, "{value}");
        }
        for value in ["+tail", ".tail", "NaN", ""] {
            assert_eq!(js_parse_float(value), None, "{value}");
        }
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "7s")]), 2000.0, NOW),
            7000.0
        );
    }

    #[test]
    fn http_date_retry_after_is_the_time_until_that_date() {
        let later = headers(&[("retry-after", "Sun, 06 Nov 1994 08:49:47 GMT")]);
        assert_eq!(retry_delay_ms(&later, 2000.0, NOW), 10_000.0);
        let rfc850 = headers(&[("retry-after", "Sunday, 06-Nov-94 08:50:07 GMT")]);
        assert_eq!(retry_delay_ms(&rfc850, 2000.0, NOW), 30_000.0);
    }

    #[test]
    fn past_or_malformed_http_date_falls_back_to_backoff() {
        let past = headers(&[("retry-after", "Sun, 06 Nov 1994 08:49:00 GMT")]);
        assert_eq!(retry_delay_ms(&past, 2000.0, NOW), 2000.0);
        let not_gmt = headers(&[("retry-after", "Sun, 06 Nov 1994 08:50:00 PST")]);
        assert_eq!(retry_delay_ms(&not_gmt, 2000.0, NOW), 2000.0);
    }

    #[test]
    fn http_date_epoch_matches_known_instant() {
        assert_eq!(
            http_date_epoch_ms("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777_000.0)
        );
    }

    #[test]
    fn legacy_date_cases_match_messages_retry_behavior() {
        for (date, expected) in [
            ("Sunday, 06-Nov-49 08:49:37 GMT", Some(2_519_801_377_000.0)),
            ("Sunday, 06-Nov-50 08:49:37 GMT", Some(-604_422_623_000.0)),
            ("Mon, 06 Nov 1994 08:49:47 GMT", Some(784_111_787_000.0)),
            ("Sun, 32 Oct 1994 08:49:37 GMT", None),
            ("Sun, 06 Nov 1994 08:49:60 GMT", Some(784_111_740_000.0)),
            ("Sun, 06 Nov 1994 24:00:00 GMT", Some(784_166_400_000.0)),
            ("Sun, 06 Nov 1994 08:49:47 PST", None),
            (
                "Sun, 06 NOVEMBER 1994 08:49:37 GMT",
                Some(784_111_777_000.0),
            ),
            ("Sun, 06 Nov 999999999999999999999 08:49:37 GMT", None),
        ] {
            assert_eq!(http_date_epoch_ms(date), expected, "{date}");
        }
    }

    #[test]
    fn rfc850_year_pivot_matches_legacy_boundaries() {
        for (year, expected) in [
            ("49", 2_519_801_377_000.0),
            ("50", -604_422_623_000.0),
            ("69", -4_806_623_000.0),
            ("70", 26_729_377_000.0),
        ] {
            let date = format!("Sunday, 06-Nov-{year} 08:49:37 GMT");
            assert_eq!(http_date_epoch_ms(&date), Some(expected), "{year}");
        }
    }

    #[test]
    fn invalid_http_dates_remain_rejected() {
        for date in [
            "Sun, 06 Nov 1994 08:49:37 PST",
            "Sun, 32 Nov 1994 08:49:37 GMT",
            "Sun, 06 Xxx 1994 08:49:37 GMT",
            "Sunday, 06-Nov-999999999999999999999 08:49:37 GMT",
        ] {
            assert_eq!(http_date_epoch_ms(date), None, "{date}");
        }
    }
}

#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    fn header_value() -> impl Strategy<Value = String> {
        prop_oneof![
            (-1.0e7f64..1.0e7).prop_map(|n| n.to_string()),
            (0u64..200_000).prop_map(|n| n.to_string()),
            Just("Infinity".to_owned()),
            Just("-Infinity".to_owned()),
            Just("-0".to_owned()),
            Just("NaN".to_owned()),
            Just("1e400".to_owned()),
            Just("Wed, 21 Oct 2015 07:28:00 GMT".to_owned()),
            Just("Sun, 06 Nov 2094 08:49:37 GMT".to_owned()),
            "[ -~]{0,12}",
        ]
    }

    fn headers() -> impl Strategy<Value = BTreeMap<String, String>> {
        (
            prop::option::of(header_value()),
            prop::option::of(header_value()),
        )
            .prop_map(|(ms, s)| {
                let mut headers = BTreeMap::new();
                if let Some(ms) = ms {
                    headers.insert("retry-after-ms".to_owned(), ms);
                }
                if let Some(s) = s {
                    headers.insert("retry-after".to_owned(), s);
                }
                headers
            })
    }

    proptest! {
        /// Whatever a provider sends, the policy retries only retryable
        /// statuses, at most twice, and every wait is a finite duration no
        /// longer than the header cap or the current backoff.
        #[test]
        fn waits_are_bounded_and_retries_stop(
            attempts in prop::collection::vec((100u16..600, headers()), 1..6),
            now_ms in 0.0f64..4.0e12,
        ) {
            let mut policy = RetryPolicy::new();
            let mut retries = 0u32;
            let mut backoff_ms = INITIAL_DELAY_MS;
            for (status, headers) in &attempts {
                let wait = policy.wait_after(*status, headers, now_ms);
                if !is_retryable(*status) || retries >= MAX_RETRIES {
                    prop_assert!(wait.is_none());
                    continue;
                }
                let wait = wait.expect("a retryable status within the limit waits");
                let cap = Duration::from_secs_f64(MAX_HEADER_DELAY_MS.max(backoff_ms) / 1000.0);
                prop_assert!(wait <= cap, "wait {wait:?} over cap {cap:?}");
                retries += 1;
                backoff_ms *= BACKOFF_FACTOR;
            }
            prop_assert!(retries <= MAX_RETRIES);
        }
    }
}
