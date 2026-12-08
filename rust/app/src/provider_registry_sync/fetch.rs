//! One gateway's `fetchProviders()` with `fetchProvidersFromGateways`' silent retry (registry-generator-DZqo-E_s.js:97-120).
//! Fetch, status, JSON parse and transform are all inside one attempt, so a transform failure is retried as well.

use std::time::Duration;

use mastra_contracts::provider_registry::Gateway;
use mastra_contracts::provider_registry::TransformError;

const MAX_ATTEMPTS: u32 = 3;

/// A gateway transform applied to the parsed upstream body.
pub type Transform = fn(&serde_json::Value) -> Result<Gateway, TransformError>;

async fn attempt(client: &reqwest::Client, url: &str, transform: Transform) -> Option<Gateway> {
    let response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body = response.bytes().await.ok()?;
    let body: serde_json::Value = serde_json::from_slice(&body).ok()?;
    transform(&body).ok()
}

/// Fetches `url` up to three times. Between failed attempts it waits `min(1000 * 2^(attempt - 1), 5000)` ms.
/// Returns `None` once every attempt has failed; the failure is never surfaced, as in the original.
pub async fn fetch_gateway(
    client: &reqwest::Client,
    url: &str,
    transform: Transform,
) -> Option<Gateway> {
    for n in 1..=MAX_ATTEMPTS {
        if let Some(gateway) = attempt(client, url, transform).await {
            return Some(gateway);
        }
        if n < MAX_ATTEMPTS {
            tokio::time::sleep(Duration::from_millis((1000u64 << (n - 1)).min(5000))).await;
        }
    }
    None
}
