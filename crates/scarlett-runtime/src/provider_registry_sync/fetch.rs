use rig_reqwest::reqwest;
use std::future::Future;

use scarlett_core::contracts::provider_registry::{Gateway, TransformError};
use scarlett_core::contracts::registry_refresh::{MAX_FETCH_ATTEMPTS, retry_delay};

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
