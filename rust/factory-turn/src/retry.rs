//! Retries for provider requests, following the original's
//! `retryWithExponentialBackoffRespectingRetryHeaders` (`@mastra/core`): a 408,
//! 409, 429 or 5xx answer is posted again with the same body, at most twice,
//! after a delay that starts at 2000 ms and doubles, unless the `retry-after-ms`
//! or `retry-after` header gives a shorter wait. HTTP-date `retry-after` values
//! are not parsed, so they fall back to the backoff delay. Transport failures are
//! not retried.

use std::collections::BTreeMap;
use std::time::Duration;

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
    /// A returned wait spends one retry and doubles the backoff.
    pub(crate) fn wait_after(
        &mut self,
        status: u16,
        headers: &BTreeMap<String, String>,
    ) -> Option<Duration> {
        if !is_retryable(status) || self.retries >= MAX_RETRIES {
            return None;
        }
        let wait_ms = retry_delay_ms(headers, self.delay_ms);
        self.retries += 1;
        self.delay_ms *= BACKOFF_FACTOR;
        Some(Duration::from_secs_f64(wait_ms / 1000.0))
    }
}

/// The original's `APICallError` retry rule for a status answer.
fn is_retryable(status: u16) -> bool {
    matches!(status, 408 | 409 | 429) || status >= 500
}

/// The original's `getRetryDelayInMs`: a header delay wins when it is usable
/// and either under a minute or shorter than the backoff delay.
fn retry_delay_ms(headers: &BTreeMap<String, String>, backoff_ms: f64) -> f64 {
    let header_ms = headers
        .get("retry-after-ms")
        .and_then(|v| js_parse_float(v))
        .or_else(|| {
            headers
                .get("retry-after")
                .and_then(|v| js_parse_float(v))
                .map(|seconds| seconds * 1000.0)
        });
    match header_ms {
        Some(ms) if ms >= 0.0 && (ms < MAX_HEADER_DELAY_MS || ms < backoff_ms) => ms,
        _ => backoff_ms,
    }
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{is_retryable, retry_delay_ms};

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

    #[test]
    fn backoff_applies_without_usable_header() {
        assert_eq!(retry_delay_ms(&headers(&[]), 2000.0), 2000.0);
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "soon")]), 2000.0),
            2000.0
        );
    }

    #[test]
    fn retry_after_ms_beats_seconds_and_backoff() {
        let both = headers(&[("retry-after-ms", "250"), ("retry-after", "3")]);
        assert_eq!(retry_delay_ms(&both, 2000.0), 250.0);
    }

    #[test]
    fn retry_after_seconds_are_used_when_shorter_than_backoff_cap() {
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "3")]), 2000.0),
            3000.0
        );
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "0")]), 2000.0),
            0.0
        );
    }

    #[test]
    fn long_header_delay_needs_to_be_shorter_than_backoff() {
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "120")]), 180_000.0),
            120_000.0
        );
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "120")]), 4000.0),
            4000.0
        );
    }

    #[test]
    fn parse_float_reads_a_leading_number() {
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "7s")]), 2000.0),
            7000.0
        );
    }
}
