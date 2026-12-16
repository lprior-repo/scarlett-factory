use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, BodyDataStream, Bytes, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use futures_util::StreamExt as _;
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tokio::time::timeout;
use tower::ServiceExt as _;

const REQUEST_LIMIT: Duration = Duration::from_secs(5);
const DELIVERY_LIMIT: Duration = Duration::from_secs(2);
const ISOLATION_WINDOW: Duration = Duration::from_millis(120);

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    json_body: Option<Value>,
) -> Result<Response, Box<dyn Error>> {
    let builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost");
    let request = if let Some(value) = json_body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(value.to_string()))?
    } else {
        builder.body(Body::empty())?
    };
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

async fn response_json(response: Response, expected: StatusCode) -> Result<Value, Box<dyn Error>> {
    let status = response.status();
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    Ok(serde_json::from_slice(&bytes)?)
}

async fn project(router: &Router, name: &str) -> Result<String, Box<dyn Error>> {
    let response = request(
        router,
        Method::POST,
        "/web/factory/projects",
        Some(json!({"name": name})),
    )
    .await?;
    let payload = response_json(response, StatusCode::CREATED).await?;
    Ok(payload["project"]["id"]
        .as_str()
        .ok_or("project ID missing")?
        .to_owned())
}

async fn subscribe(router: &Router, project: &str) -> Result<BodyDataStream, Box<dyn Error>> {
    let path = format!("/web/factory/projects/{project}/feed-events");
    let response = request(router, Method::GET, &path, None).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    let mut stream = response.into_body().into_data_stream();
    let first = timeout(REQUEST_LIMIT, stream.next())
        .await?
        .ok_or("feed closed before ping")??;
    assert_eq!(first, Bytes::from_static(b": ping\n\n"));
    Ok(stream)
}

#[tokio::test]
async fn mounted_feed_delivers_to_uppercase_subscription_without_notifying_other_project()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let (_shutdown, shutdown_rx) = watch::channel(false);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        crate::units::DispatchRuntime::new(pool, shutdown_rx),
    );
    let a = project(&router, "Feed A").await?;
    let b = project(&router, "Feed B").await?;
    let uppercase_a = a.to_ascii_uppercase();
    assert_ne!(a, uppercase_a, "fixture must exercise mixed spelling");
    assert_ne!(a, b);
    let (mut stream_a, mut stream_b) =
        tokio::try_join!(subscribe(&router, &uppercase_a), subscribe(&router, &b))?;

    let path = format!("/web/factory/projects/{a}/work-items");
    let response = request(
        &router,
        Method::POST,
        &path,
        Some(json!({"title":"Feed isolation card","board":"work"})),
    )
    .await?;
    let payload = response_json(response, StatusCode::OK).await?;
    assert_eq!(payload["workItem"]["factoryProjectId"], a);
    assert_eq!(payload["workItem"]["title"], "Feed isolation card");
    assert_eq!(payload["workItem"]["stages"], json!(["intake"]));

    let (received, unrelated) = tokio::join!(
        timeout(DELIVERY_LIMIT, stream_a.next()),
        timeout(ISOLATION_WINDOW, stream_b.next())
    );
    assert_eq!(
        received?.ok_or("project A feed closed")??,
        Bytes::from_static(b"event: feed\ndata: {}\n\n")
    );
    assert!(
        unrelated.is_err(),
        "project B unexpectedly received {unrelated:?}"
    );
    Ok(())
}
