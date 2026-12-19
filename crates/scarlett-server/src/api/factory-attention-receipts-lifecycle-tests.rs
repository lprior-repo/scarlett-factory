use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use std::{error::Error, sync::Arc};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

use crate::units::{self, factory_mastra_api_agent_controller::test_support::storage_at};

const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
const SOURCE: &str = "d7000000-0000-4000-8000-000000000001";

async fn action(router: &Router, suffix: &str) -> Result<(StatusCode, Value), Box<dyn Error>> {
    send(router, Method::POST, &format!("/{suffix}")).await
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

#[tokio::test]
async fn attention_archive_is_preserved_by_read_all_and_cleared_by_restore()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    db.apply("INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ('a1000000-0000-4000-8000-000000000001', 'local', 'local', 'Attention fixture', now(), now());").await?;
    db.apply(include_str!(
        "../../../../rust/parity/sql/attention-receipts-fixtures.sql"
    ))
    .await?;
    let (_stop, shutdown) = watch::channel(false);
    let runtime = units::DispatchRuntime::new(storage.pool.clone(), shutdown);
    let router = units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        units::Original::Disabled,
        runtime,
    );

    let route = format!("automation-failed/{SOURCE}/1");
    let (status, archived) = action(&router, &format!("{route}/archive")).await?;
    assert_eq!(status, StatusCode::OK, "{archived}");
    let key = format!("factory:{PROJECT}:attention:automation-failed:{SOURCE}:1");
    let archived = &archived["receipt"];
    assert_eq!(archived["key"], key);
    assert_eq!(archived["state"], "archived");
    assert_eq!(archived["readAt"], "2026-01-06T00:00:00.000Z");
    assert!(archived["archivedAt"].is_string());

    let unread = "?view=unread&kind=automation-failed";
    let (status, before) = send(&router, Method::GET, unread).await?;
    assert_eq!(status, StatusCode::OK, "{before}");
    assert_eq!(before["items"].as_array().map(Vec::len), Some(1));
    let (status, bulk) = action(&router, "read-all").await?;
    assert_eq!(status, StatusCode::OK, "{bulk}");
    assert_eq!(bulk, json!({"ok":true,"hasMore":false}));
    let (status, after) = send(&router, Method::GET, unread).await?;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["items"], json!([]));
    let (status, read) = action(&router, &format!("{route}/read")).await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(&read["receipt"], archived);
    let (status, restored) = action(&router, &format!("{route}/restore")).await?;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(
        restored["receipt"],
        json!({"key":key,"state":"read","readAt":"2026-01-06T00:00:00.000Z","archivedAt":null})
    );
    assert_eq!(
        action(&router, &format!("automation-failed/{SOURCE}/2/archive")).await?,
        (
            StatusCode::CONFLICT,
            json!({"error":"attention_item_not_current"})
        )
    );
    assert_eq!(
        action(&router, &format!("{route}/read")).await?,
        (StatusCode::OK, restored)
    );
    Ok(())
}
