use serde_json::Value;
use std::collections::BTreeMap;

pub enum ProviderResponse {
    Ok {
        body: String,
    },
    Http {
        url: String,
        status: u16,
        headers: BTreeMap<String, String>,
        body: String,
    },
}

pub trait Provider {
    fn post_responses(&self, body: &Value) -> ProviderResponse;
}

pub const MAX_ATTEMPTS: u32 = 3;
const BASE_DELAY_MS: u64 = 2000;

pub fn is_retryable(status: u16) -> bool {
    matches!(status, 408 | 409 | 429) || status >= 500
}

pub fn retry_delay_ms(attempt: u32) -> Option<u64> {
    (attempt < MAX_ATTEMPTS).then(|| BASE_DELAY_MS << (attempt - 1))
}
