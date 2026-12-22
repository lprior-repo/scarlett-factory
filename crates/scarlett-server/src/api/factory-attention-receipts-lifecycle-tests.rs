use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use std::error::Error;
use tower::ServiceExt;

use crate::units::factory_scarlett_api_agent_controller::test_support::storage_at;

const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
const SOURCE: &str = "d7000000-0000-4000-8000-000000000001";

async fn action(router: &Router, suffix: &str) -> Result<(StatusCode, Value), Box<dyn Error>> {
    send(router, Method::POST, &format!("/{suffix}")).await
}

async fn status(
    router: &Router,
    method: Method,
    suffix: &str,
) -> Result<StatusCode, Box<dyn Error>> {
    let request = Request::builder()
        .method(method)
        .uri(format!("/web/factory/projects/{PROJECT}/attention{suffix}"))
        .header("host", "localhost")
        .body(Body::empty())?;
    Ok(router.clone().oneshot(request).await?.status())
}

async fn send(
    router: &Router,
    method: Method,
    suffix: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = Request::builder()
        .method(method)
        .uri(format!("/web/factory/projects/{PROJECT}/attention{suffix}"))
        .header("host", "localhost")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let body = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&body)?))
}


