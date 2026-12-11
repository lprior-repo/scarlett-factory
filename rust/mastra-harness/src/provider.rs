use crate::env::Env;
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

pub fn post_with_retry<P: Provider, E: Env>(
    provider: &P,
    env: &E,
    body: &Value,
) -> ProviderResponse {
    let mut attempt = 0;
    loop {
        let response = provider.post_responses(body);
        attempt += 1;
        match &response {
            ProviderResponse::Http { status, .. }
                if is_retryable(*status) && attempt < MAX_ATTEMPTS =>
            {
                env.sleep_ms(BASE_DELAY_MS << (attempt - 1));
            }
            _ => return response,
        }
    }
}
