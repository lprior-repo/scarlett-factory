use std::time::Duration;

use rig_reqwest::reqwest;

use scarlett_core::contracts::provider_registry::{Gateway, TransformError};
use scarlett_core::contracts::registry_refresh::{MAX_FETCH_ATTEMPTS, retry_delay};

const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REGISTRY_BODY_BYTES: usize = 16 * 1024 * 1024;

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
        .timeout(FETCH_TIMEOUT)
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body = crate::turn::rig_http::read_bounded(response, MAX_REGISTRY_BODY_BYTES, FETCH_TIMEOUT)
        .await.ok()?;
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

#[cfg(test)]
#[tokio::test]
async fn registry_fetch_rejects_an_oversized_json_document() -> Result<(), Box<dyn std::error::Error>> {
    use axum::{Router, routing::get};
    use scarlett_core::contracts::provider_registry::models_dev;

    let app = Router::new()
        .route("/small", get(|| async { "{}" }))
        .route("/large", get(|| async { format!("{{}}{}", " ".repeat(MAX_REGISTRY_BODY_BYTES)) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let task = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = reqwest::Client::builder().no_proxy().build()?;
    let small = attempt(&client, &format!("{origin}/small"), models_dev::fetch_providers).await;
    let large = attempt(&client, &format!("{origin}/large"), models_dev::fetch_providers).await;
    task.abort();
    assert!(small.is_some());
    assert!(large.is_none());
    Ok(())
}
