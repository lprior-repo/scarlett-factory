use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

use crate::units::{self, factory_mastra_api_agent_controller::test_support::storage_at};

const PROJECT: &str = "bb193bc0-e112-4f28-88a0-bd904be90aa8";
const NATIVE_CARD: &str = "35000000-0000-4000-8000-000000000001";
const LEGACY_CARD: &str = "35000000-0000-4000-8000-000000000003";

#[tokio::test]
async fn mounted_decisions_use_only_normalized_cards() -> Result<(), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    db.apply(include_str!(
        "../../../../rust/parity/factory-work-item-split-fixture.sql"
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
    .bind(LEGACY_CARD)
    .execute(&storage.pool)
    .await?;
    let (_stop, stop_rx) = watch::channel(false);
    let dispatch = units::DispatchRuntime::new(storage.pool.clone(), stop_rx);
    let app = units::router(
        storage.clone(),
        Arc::default(),
        Arc::new(Notify::new()),
        units::Original::Disabled,
        dispatch,
    );
    let response = tokio::time::timeout(
        Duration::from_secs(5),
        app.oneshot(
            Request::builder()
                .uri(format!(
                    "/web/factory/projects/{PROJECT}/decisions?statuses=failed"
                ))
                .header("host", "localhost")
                .body(Body::empty())?,
        ),
    )
    .await??;
    let status = response.status();
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65_536).await?)?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["decisions"][0]["workItemId"], json!(LEGACY_CARD));
    assert_eq!(body["decisions"][0]["canRetry"], json!(false));
    assert_eq!(body["decisions"][1]["workItemId"], json!(NATIVE_CARD));
    assert_eq!(body["decisions"][1]["canRetry"], json!(true));
    let copied: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM factory_board_items WHERE id = $1::uuid)")
            .bind(LEGACY_CARD)
            .fetch_one(&storage.pool)
            .await?;
    assert!(!copied);
    drop(storage);
    db.stop().await?;
    Ok(())
}
