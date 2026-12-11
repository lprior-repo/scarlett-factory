//! One gateway's `fetchProviders()` with `fetchProvidersFromGateways`' silent retry (registry-generator-DZqo-E_s.js:97-120).
//! Fetch, status, JSON parse and transform are all inside one attempt, so a transform failure is retried as well.

use std::future::Future;
use std::time::Duration;

use mastra_contracts::gateway_catalog::{
    CatalogConfig, CatalogSource, GatewayModelsGet, catalog_source, decode_v2_catalog_response,
};
use mastra_contracts::provider_registry_port::Gateway;
use mastra_contracts::provider_registry_port::TransformError;
use mastra_contracts::provider_registry_port::mastra;

use super::MastraConfig;

const MAX_ATTEMPTS: u32 = 3;

/// A gateway transform applied to the parsed upstream body.
pub type Transform = fn(&serde_json::Value) -> Result<Gateway, TransformError>;

/// Runs `attempt` up to three times. Between failed attempts it waits `min(1000 * 2^(attempt - 1), 5000)` ms.
/// Returns `None` once every attempt has failed; the failure is never surfaced, as in the original.
async fn with_retries<T, F, Fut>(mut attempt: F) -> Option<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    for n in 1..=MAX_ATTEMPTS {
        if let Some(value) = attempt().await {
            return Some(value);
        }
        if n < MAX_ATTEMPTS {
            tokio::time::sleep(Duration::from_millis((1000u64 << (n - 1)).min(5000))).await;
        }
    }
    None
}

async fn attempt(client: &reqwest::Client, url: &str, transform: Transform) -> Option<Gateway> {
    let response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body = response.bytes().await.ok()?;
    let body = mastra_contracts::js_json::parse_js_json(&String::from_utf8_lossy(&body)).ok()?;
    transform(&body).ok()
}

/// Fetches `url` with the retry policy above.
pub async fn fetch_gateway(
    client: &reqwest::Client,
    url: &str,
    transform: Transform,
) -> Option<Gateway> {
    with_retries(|| attempt(client, url, transform)).await
}

/// `MastraGateway.fetchProviders()`. The source is planned on every attempt, as the original reads its config each call.
/// A v2 key without a value, or any v2 response that is not a 2xx JSON catalog, is a failed attempt. `dist_registry` is
/// the loaded registry the v1 list reads its OpenRouter models from.
pub async fn fetch_mastra(
    client: &reqwest::Client,
    config: &MastraConfig,
    dist_registry: Option<&serde_json::Value>,
) -> Option<Gateway> {
    with_retries(|| async {
        let source = catalog_source(CatalogConfig {
            version: config.version.as_deref(),
            key: Some(&config.key),
            base_url: config.base_url.as_deref(),
            custom_fetch: false,
        })
        .ok()?;
        match source {
            CatalogSource::Bundled => mastra::bundled_v1(dist_registry).ok(),
            CatalogSource::Remote(plan) => fetch_v2(client, &plan).await,
        }
    })
    .await
}

async fn fetch_v2(client: &reqwest::Client, plan: &GatewayModelsGet<'_>) -> Option<Gateway> {
    let response = client
        .get(&plan.url)
        .header(plan.authorization_header, format!("Bearer {}", plan.key))
        .timeout(plan.timeout)
        .send()
        .await
        .ok()?;
    let status = response.status().as_u16();
    let body = response.text().await.ok()?;
    let models = decode_v2_catalog_response(status, &body).ok()?;
    Some(mastra::remote_v2(models))
}
