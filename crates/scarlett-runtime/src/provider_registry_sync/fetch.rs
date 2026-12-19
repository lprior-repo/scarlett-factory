use rig_reqwest::reqwest;
use std::future::Future;

use scarlett_core::contracts::gateway_catalog::{
    CatalogConfig, CatalogSource, GatewayModelsGet, catalog_source, decode_v2_catalog_response,
};
use scarlett_core::contracts::provider_registry::{Gateway, TransformError, mastra};
use scarlett_core::contracts::registry_refresh::{MAX_FETCH_ATTEMPTS, retry_delay};

use super::MastraConfig;

pub type Transform = fn(&serde_json::Value) -> Result<Gateway, TransformError>;

async fn with_retries<T, F, Fut>(mut attempt: F) -> Option<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    for n in 1..=MAX_FETCH_ATTEMPTS {
        if let Some(value) = attempt().await {
            return Some(value);
        }
        if let Some(delay) = retry_delay(n) {
            tokio::time::sleep(delay).await;
        }
    }
    None
}

async fn attempt(client: &reqwest::Client, url: &str, transform: Transform) -> Option<Gateway> {
    let response = client
        .get(url)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body = response.bytes().await.ok()?;
    let body =
        scarlett_core::contracts::js_json::parse_js_json(&String::from_utf8_lossy(&body)).ok()?;
    transform(&body).ok()
}

pub async fn fetch_gateway(
    client: &reqwest::Client,
    url: &str,
    transform: Transform,
) -> Option<Gateway> {
    with_retries(|| attempt(client, url, transform)).await
}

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
