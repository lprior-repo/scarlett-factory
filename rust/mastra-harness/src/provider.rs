//! Provider transport boundary and the retry policy for the Responses API.

use serde_json::Value;
use std::collections::BTreeMap;

/// Outcome of one POST to `/v1/responses`.
pub enum ProviderResponse {
    /// 2xx: the SSE body to parse.
    Ok { body: String },
    /// Non-2xx: the captured response, kept for the stored error.
    Http {
        url: String,
        status: u16,
        headers: BTreeMap<String, String>,
        body: String,
    },
    /// No response arrived: a connection or transport failure.
    Transport { message: String },
}

pub trait Provider {
    fn post_responses(&self, body: &Value) -> ProviderResponse;
}

/// Total attempts per model request, including the first.
pub const MAX_ATTEMPTS: u32 = 3;
const BASE_DELAY_MS: u64 = 2000;

/// Whether a failed status should be retried. Matches the recorded `isRetryable` values.
pub fn is_retryable(status: u16) -> bool {
    matches!(status, 408 | 409 | 429) || status >= 500
}

/// Milliseconds to wait after failed attempt `attempt` (1-based), or `None` when no attempts
/// remain.
pub fn retry_delay_ms(attempt: u32) -> Option<u64> {
    (attempt < MAX_ATTEMPTS).then(|| BASE_DELAY_MS << (attempt - 1))
}
