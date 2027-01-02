use std::time::Duration;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::units::agent_controller::test_support::storage_at;

const PROJECT: &str = "bb193bc0-e112-4f28-88a0-bd904be90aa8";
const NATIVE_CARD: &str = "35000000-0000-4000-8000-000000000001";
const OLDER_CARD: &str = "35000000-0000-4000-8000-000000000003";

#[tokio::test]
async fn mounted_decisions_use_only_normalized_cards() -> Result<(), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    db.apply(include_str!(
        "../../../tests/fixtures/factory-work-item-split-fixture.sql"
    ))
    .await?;
    sqlx::query(
        "UPDATE factory_deferred_decisions SET status = 'failed',
        decision = '{\"type\":\"invokeSkill\",\"role\":\"plan\"}', failure_code = 'run_failed'
        WHERE evaluation_id = 'eval-1'",
    )
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id,
        work_item_id, evaluation_id, idempotency_key, causal_chain, decision, status, attempts,
        failure_code, available_at, created_at, updated_at)
        SELECT '37000000-0000-4000-8000-000000000003', org_id, factory_project_id, $1,
            'eval-3', 'job-3', causal_chain, decision, status, attempts, failure_code,
            available_at, created_at, updated_at
        FROM factory_deferred_decisions WHERE evaluation_id = 'eval-1'",
    )
    .bind(OLDER_CARD)
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
        VALUES ('bb193bc0-e112-4f28-88a0-bd904be90aa9', 'local', 'owner', 'Foreign project', '2026-01-01', '2026-01-01')",
    )
    .execute(&storage.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id,
        work_item_id, evaluation_id, idempotency_key, causal_chain, decision, status, attempts,
        failure_code, available_at, created_at, updated_at)
        SELECT '37000000-0000-4000-8000-000000000005', org_id, 'bb193bc0-e112-4f28-88a0-bd904be90aa9', $1,
            'eval-5', 'job-5', causal_chain, decision, status, attempts, failure_code,
            available_at, '2026-01-03'::timestamptz, updated_at
        FROM factory_deferred_decisions WHERE evaluation_id = 'eval-1'",
    )
    .bind(OLDER_CARD)
    .execute(&storage.pool)
    .await?;
    let app = crate::units::test_app(storage.clone());
    let response = tokio::time::timeout(
        Duration::from_secs(5),
        app.clone().oneshot(
            Request::builder()
                .extension(crate::connection_metadata::loopback())
                .uri(format!(
                    "/web/factory/projects/{PROJECT}/decisions?statuses=failed"
                ))
                .header("host", "localhost")
                .header("origin", "http://localhost")
                .header("x-scarlett-project", PROJECT)
                .body(Body::empty())?,
        ),
    )
    .await??;
    let status = response.status();
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65_536).await?)?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["decisions"][0]["workItemId"], json!(OLDER_CARD));
    assert_eq!(body["decisions"][0]["canRetry"], json!(false));
    assert_eq!(body["decisions"][1]["workItemId"], json!(NATIVE_CARD));
    assert_eq!(body["decisions"][1]["canRetry"], json!(true));
    let copied: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM factory_board_items WHERE id = $1::uuid)")
            .bind(OLDER_CARD)
            .fetch_one(&storage.pool)
            .await?;
    assert!(!copied);
    sqlx::query(
        "INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id,
        work_item_id, evaluation_id, idempotency_key, causal_chain, decision, status, attempts,
        failure_code, available_at, created_at, updated_at)
        SELECT '37000000-0000-4000-8000-000000000004', org_id, factory_project_id, $1,
            'eval-4', 'job-4', causal_chain, decision, status, attempts, failure_code,
            available_at, '2026-01-02'::timestamptz, updated_at
        FROM factory_deferred_decisions WHERE evaluation_id = 'eval-1'",
    )
    .bind(OLDER_CARD)
    .execute(&storage.pool)
    .await?;
    let before_exact: Value = serde_json::from_slice(
        &to_bytes(
            app.clone().oneshot(
                Request::builder().extension(crate::connection_metadata::loopback())
                    .uri(format!(
                        "/web/factory/projects/{PROJECT}/decisions?decisionId=37000000-0000-4000-8000-000000000003&limit=1"
                    ))
                    .header("host", "localhost")
                    .header("origin", "http://localhost")
                    .header("x-scarlett-project", PROJECT)
                    .body(Body::empty())?,
            )
            .await?
            .into_body(),
            65_536,
        )
        .await?,
    )?;
    assert_eq!(before_exact["decisions"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        before_exact["decisions"][0]["id"],
        json!("37000000-0000-4000-8000-000000000003")
    );
    assert_ne!(
        before_exact["decisions"][0]["createdAt"],
        json!("2026-01-02T00:00:00Z")
    );
    let exact: Value = serde_json::from_slice(
        &to_bytes(
            app.clone().oneshot(
                Request::builder().extension(crate::connection_metadata::loopback())
                    .uri(format!(
                        "/web/factory/projects/{PROJECT}/decisions?decisionId=37000000-0000-4000-8000-000000000003&limit=1"
                    ))
                    .header("host", "localhost")
                    .header("origin", "http://localhost")
                    .header("x-scarlett-project", PROJECT)
                    .body(Body::empty())?,
            )
            .await?
            .into_body(),
            65_536,
        )
        .await?,
    )?;
    assert_eq!(exact["decisions"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        exact["decisions"][0]["id"],
        json!("37000000-0000-4000-8000-000000000003")
    );
    assert_eq!(
        exact["decisions"][0]["createdAt"],
        json!("2026-01-01T00:00:01.000Z")
    );
    let absent: Value = serde_json::from_slice(
        &to_bytes(
            app.clone().oneshot(
                Request::builder().extension(crate::connection_metadata::loopback())
                    .uri(format!(
                        "/web/factory/projects/{PROJECT}/decisions?decisionId=37000000-0000-4000-8000-000000000005&limit=1"
                    ))
                    .header("host", "localhost")
                    .header("origin", "http://localhost")
                    .header("x-scarlett-project", PROJECT)
                    .body(Body::empty())?,
            )
            .await?
            .into_body(),
            65_536,
        )
        .await?,
    )?;
    assert_eq!(absent["decisions"].as_array().map(Vec::len), Some(0));
    drop(storage);
    db.stop().await?;
    Ok(())
}
