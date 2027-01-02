use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use std::error::Error;
use tower::ServiceExt;

use crate::units::agent_controller::test_support::storage_at;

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
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(format!("/web/factory/projects/{PROJECT}/attention{suffix}"))
        .header("origin", "http://localhost")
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
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(format!("/web/factory/projects/{PROJECT}/attention{suffix}"))
        .header("origin", "http://localhost")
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
    db.apply("INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ('a1000000-0000-4000-8000-000000000001', 'local', 'local', 'Attention fixture', now(), now());").await?;
    db.apply(include_str!(
        "../../../tests/fixtures/sql/attention-receipts-fixtures.sql"
    ))
    .await?;
    let router = crate::units::test_app(storage.clone());

    let route = format!("automation-failed/{SOURCE}/1");
    let receipts_before: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(r) ORDER BY r.id), '[]'::jsonb) \
         FROM attention_receipts r WHERE factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&storage.pool)
    .await?;
    let mut read_all_statuses = Vec::new();
    for method in [Method::GET, Method::PUT, Method::PATCH, Method::DELETE] {
        read_all_statuses.push(status(&router, method, "/read-all").await?);
    }
    let receipts_after: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(r) ORDER BY r.id), '[]'::jsonb) \
         FROM attention_receipts r WHERE factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&storage.pool)
    .await?;
    assert!(
        read_all_statuses
            .iter()
            .all(|status| *status == StatusCode::NOT_FOUND),
        "unsupported read-all methods unexpectedly reached the handler: {read_all_statuses:?}"
    );
    assert_eq!(
        receipts_after, receipts_before,
        "unsupported read-all methods changed persisted receipts"
    );
    let before: Value = sqlx::query_scalar(
        "SELECT to_jsonb(r) FROM attention_receipts r \
         WHERE org_id = 'local' AND factory_project_id = $1 AND user_id = 'local' \
           AND kind = 'automation-failed' AND source_id = $2 AND occurrence = 1",
    )
    .bind(PROJECT)
    .bind(SOURCE)
    .fetch_one(&storage.pool)
    .await?;
    for action in ["archive", "read", "restore"] {
        for method in [Method::GET, Method::PUT, Method::PATCH, Method::DELETE] {
            let response_status =
                status(&router, method.clone(), &format!("/{route}/{action}")).await?;
            assert_eq!(
                response_status,
                StatusCode::NOT_FOUND,
                "{method} {route}/{action}"
            );
        }
    }
    let after: Value = sqlx::query_scalar(
        "SELECT to_jsonb(r) FROM attention_receipts r \
         WHERE org_id = 'local' AND factory_project_id = $1 AND user_id = 'local' \
           AND kind = 'automation-failed' AND source_id = $2 AND occurrence = 1",
    )
    .bind(PROJECT)
    .bind(SOURCE)
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(
        after, before,
        "unsupported methods changed persisted receipt"
    );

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
