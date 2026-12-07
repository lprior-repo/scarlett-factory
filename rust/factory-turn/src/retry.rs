//! Retries for provider requests, following the original's
//! `retryWithExponentialBackoffRespectingRetryHeaders` (`@mastra/core`): a 408,
//! 409, 429 or 5xx answer is posted again with the same body, at most twice,
//! after a delay that starts at 2000 ms and doubles, unless the `retry-after-ms`
//! or `retry-after` header gives a shorter wait. A `retry-after` that is not a
//! number is read as an HTTP-date (IMF-fixdate or RFC 850 form) relative to the
//! clock. Transport failures are not retried.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_RETRIES: u32 = 2;
const INITIAL_DELAY_MS: f64 = 2000.0;
const BACKOFF_FACTOR: f64 = 2.0;
const MAX_HEADER_DELAY_MS: f64 = 60_000.0;

/// The retry budget of one request.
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

    /// The wait before posting again, or `None` when this answer is final.
    /// A returned wait spends one retry and doubles the backoff. `now_ms` is
    /// the current epoch time, used only to read an HTTP-date `retry-after`.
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

/// The current epoch time in milliseconds.
pub(crate) fn now_epoch_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64() * 1000.0)
}

/// The original's `APICallError` retry rule for a status answer.
pub(crate) fn is_retryable(status: u16) -> bool {
    matches!(status, 408 | 409 | 429) || status >= 500
}

/// The original's `getRetryDelayInMs`: a header delay wins when it is usable
/// and either under a minute or shorter than the backoff delay.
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

/// `retry-after` as milliseconds: seconds when it parses as a number, else
/// the time until the HTTP-date it names.
fn retry_after_ms(value: &str, now_ms: f64) -> Option<f64> {
    if value.is_empty() {
        return None;
    }
    js_parse_float(value)
        .map(|seconds| seconds * 1000.0)
        .or_else(|| http_date_epoch_ms(value).map(|at| at - now_ms))
}

/// `parseFloat`: the longest leading prefix of the text that is a number.
fn js_parse_float(text: &str) -> Option<f64> {
    let text = text.trim_start();
    (1..=text.len())
        .rev()
        .filter(|&end| text.is_char_boundary(end))
        .find_map(|end| text[..end].parse::<f64>().ok())
        .filter(|ms| !ms.is_nan())
}

/// Epoch milliseconds of an HTTP-date in IMF-fixdate
/// (`Sun, 06 Nov 1994 08:49:37 GMT`) or RFC 850
/// (`Sunday, 06-Nov-94 08:49:37 GMT`) form.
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
    let month = MONTHS.iter().position(|m| *m == month)? as i64 + 1;
    let day: i64 = day.parse().ok()?;
    let mut clock = time.split(':').map(str::parse::<i64>);
    let (hours, minutes, seconds) = (
        clock.next()?.ok()?,
        clock.next()?.ok()?,
        clock.next()?.ok()?,
    );
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hours * 3600 + minutes * 60 + seconds;
    Some(seconds as f64 * 1000.0)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Days from 1970-01-01 to the given proleptic Gregorian date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{http_date_epoch_ms, is_retryable, retry_delay_ms};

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

    const NOW: f64 = 784_111_777_000.0; // Sun, 06 Nov 1994 08:49:37 GMT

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
}
