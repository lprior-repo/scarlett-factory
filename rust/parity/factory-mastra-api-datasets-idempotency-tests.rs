use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use std::{error::Error, sync::Arc};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

const CONFLICT_MESSAGE: &str =
    "One or more dataset item identities conflict with previously accepted items.";
const EXTERNAL_ID_MESSAGE: &str = "Dataset item externalId must be a non-empty string.";

async fn dataset_request(
    router: &Router,
    method: Method,
    suffix: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = axum::http::Request::builder()
        .method(method)
        .uri(format!("/api/datasets/ds/items{suffix}"))
        .header("host", "localhost")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let data = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&data)?))
}

async fn counts(pool: &PgPool) -> Result<(i32, i64, i64), Box<dyn Error>> {
    let version: i32 = sqlx::query_scalar("SELECT version FROM mastra_datasets WHERE id='ds'")
        .fetch_one(pool)
        .await?;
    let items: i64 = sqlx::query_scalar("SELECT count(*) FROM mastra_dataset_items")
        .fetch_one(pool)
        .await?;
    let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM mastra_dataset_versions")
        .fetch_one(pool)
        .await?;
    Ok((version, items, versions))
}

async fn idempotency_fixture(db: &ReplayDb) -> Result<(Router, PgPool), Box<dyn Error>> {
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    let (_stop, shutdown) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(pool.clone(), shutdown);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
    ready(&pool).await?;
    sqlx::query("INSERT INTO mastra_datasets(id,name,version,\"createdAt\",\"updatedAt\") VALUES('ds','d',0,now(),now())")
        .execute(&pool)
        .await?;
    Ok((router, pool))
}

fn default_request_context_value() -> Value {
    serde_json::from_str(DEFAULT_REQUEST_CONTEXT).unwrap_or(Value::Null)
}

fn history_row(id: &str, external_id: &str, input: Value, valid_to: Option<i32>, is_deleted: bool) -> Value {
    json!({
        "id": id,
        "externalId": external_id,
        "validTo": valid_to,
        "isDeleted": is_deleted,
        "input": input,
        "groundTruth": null,
        "expectedTrajectory": null,
        "toolMocks": null,
        "unmockedToolPolicy": null,
        "scorerIds": null,
        "requestContext": default_request_context_value(),
        "metadata": null,
        "source": null,
    })
}

#[test]
fn plan_exact_replay_resolves_existing_current_item() {
    let items = [json!({"externalId":"ext-1","input":{"q":"a"}})];
    let history = [history_row("row-1", "ext-1", json!({"q":"a"}), None, false)];
    let plan = plan_dataset_items(&items, &history).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Replayed("row-1".to_owned())]);
    assert!(plan.inserts.is_empty());
}

#[test]
fn plan_payload_comparison_ignores_object_key_order() {
    let items = [json!({"externalId":"ext-1","input":{"a":1,"b":2}})];
    let history = [history_row("row-1", "ext-1", json!({"b":2,"a":1}), None, false)];
    let plan = plan_dataset_items(&items, &history).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Replayed("row-1".to_owned())]);
}

#[test]
fn plan_payload_mismatch_conflicts_with_indexed_reason() {
    let items = [json!({"externalId":"ext-1","input":{"q":"b"}})];
    let history = [history_row("row-1", "ext-1", json!({"q":"a"}), None, false)];
    let conflicts = plan_dataset_items(&items, &history).expect_err("plan conflicts");
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].index, 0);
    assert_eq!(conflicts[0].external_id, "ext-1");
    assert_eq!(conflicts[0].reason, IdentityConflictReason::PayloadMismatch);
}

#[test]
fn plan_deleted_current_item_conflicts() {
    let items = [json!({"externalId":"ext-1","input":{"q":"a"}})];
    let history = [history_row("row-1", "ext-1", json!({"q":"a"}), None, true)];
    let conflicts = plan_dataset_items(&items, &history).expect_err("plan conflicts");
    assert_eq!(conflicts[0].reason, IdentityConflictReason::Deleted);
}

#[test]
fn plan_compares_against_first_accepted_version() {
    let items = [json!({"externalId":"ext-1","input":{"q":"original"}})];
    let history = [
        history_row("row-v0", "ext-1", json!({"q":"original"}), Some(1), false),
        history_row("row-v1", "ext-1", json!({"q":"updated"}), None, false),
    ];
    let plan = plan_dataset_items(&items, &history).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Replayed("row-v1".to_owned())]);
    let mismatch_items = [json!({"externalId":"ext-1","input":{"q":"updated"}})];
    let conflicts = plan_dataset_items(&mismatch_items, &history).expect_err("plan conflicts");
    assert_eq!(conflicts[0].reason, IdentityConflictReason::PayloadMismatch);
}

#[test]
fn plan_request_local_identical_duplicates_resolve_one_insert() {
    let items = [
        json!({"externalId":"ext-1","input":{"q":"a"}}),
        json!({"externalId":"ext-1","input":{"q":"a"}}),
    ];
    let plan = plan_dataset_items(&items, &[]).expect("plan succeeds");
    assert_eq!(plan.inserts.len(), 1);
    assert_eq!(
        plan.resolutions,
        vec![ItemResolution::Inserted(0), ItemResolution::Inserted(0)]
    );
}

#[test]
fn plan_request_local_mismatch_conflicts() {
    let items = [
        json!({"externalId":"ext-1","input":{"q":"a"}}),
        json!({"externalId":"ext-1","input":{"q":"b"}}),
    ];
    let conflicts = plan_dataset_items(&items, &[]).expect_err("plan conflicts");
    assert_eq!(conflicts[0].index, 1);
    assert_eq!(conflicts[0].reason, IdentityConflictReason::PayloadMismatch);
}

#[test]
fn plan_fresh_identity_inserts_without_bump() {
    let items = [json!({"externalId":"ext-new","input":{"q":"a"}})];
    let plan = plan_dataset_items(&items, &[]).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Inserted(0)]);
    assert_eq!(plan.inserts.len(), 1);
}

#[test]
fn plan_missing_external_id_always_inserts() {
    let items = [json!({"input":{"q":"a"}})];
    let plan = plan_dataset_items(&items, &[]).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Inserted(0)]);
}

#[tokio::test]
async fn single_fresh_insert_then_exact_replay_keeps_version() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let body = json!({"externalId":"ext-1","input":{"q":"a"}});
    let (status, inserted) = dataset_request(&router, Method::POST, "", body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{inserted}");
    assert_eq!(inserted["datasetVersion"], json!(1));
    assert_eq!(inserted["externalId"], json!("ext-1"));
    let item_id = inserted["id"].clone();
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    let (status, replayed) = dataset_request(&router, Method::POST, "", body).await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["id"], item_id);
    assert_eq!(replayed["datasetVersion"], json!(1));
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn single_replay_payload_mismatch_is_conflict_without_bump() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, _) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-1","input":{"q":"a"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, conflicted) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-1","input":{"q":"b"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflicted["error"], json!(CONFLICT_MESSAGE));
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn single_replay_after_purge_conflicts_and_never_restores() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let body = json!({
        "externalId":"ext-p",
        "input":{"prompt":"erase"},
        "groundTruth":{"answer":"erase"},
    });
    let (status, inserted) = dataset_request(&router, Method::POST, "", body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{inserted}");
    let item_id = inserted["id"].as_str().expect("item id present").to_owned();
    let (status, purged) = dataset_request(&router, Method::DELETE, &format!("/{item_id}/purge"), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{purged}");
    assert_eq!(purged["success"], json!(true));
    let (status, conflicted) = dataset_request(&router, Method::POST, "", body).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflicted["error"], json!(CONFLICT_MESSAGE));
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    let (status, item) = dataset_request(&router, Method::GET, &format!("/{item_id}"), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{item}");
    assert_eq!(item["metadata"]["__purged"], json!(true));
    assert_eq!(item["input"], json!(null));
    Ok(())
}

#[tokio::test]
async fn single_replay_after_delete_conflicts() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let body = json!({"externalId":"ext-d","input":{"q":"a"}});
    let (status, inserted) = dataset_request(&router, Method::POST, "", body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{inserted}");
    let item_id = inserted["id"].as_str().expect("item id present").to_owned();
    let (status, deleted) = dataset_request(&router, Method::DELETE, &format!("/{item_id}"), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    let (status, conflicted) = dataset_request(&router, Method::POST, "", body).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflicted["error"], json!(CONFLICT_MESSAGE));
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn batch_mixed_fresh_and_replay_bumps_once_and_keeps_order() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, inserted) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-b","input":{"p":"b"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{inserted}");
    let existing_id = inserted["id"].clone();
    let batch = json!({"items":[
        {"externalId":"ext-b","input":{"p":"b"}},
        {"externalId":"ext-new","input":{"p":"n"}}
    ]});
    let (status, response) = dataset_request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["count"], json!(2));
    assert_eq!(response["items"][0]["id"], existing_id);
    assert_eq!(response["items"][0]["datasetVersion"], json!(1));
    assert_eq!(response["items"][1]["datasetVersion"], json!(2));
    assert_eq!(response["items"][1]["externalId"], json!("ext-new"));
    assert_eq!(counts(&pool).await?, (2, 2, 2));
    Ok(())
}

#[tokio::test]
async fn batch_all_replay_keeps_version_and_resolves_existing_items() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let body = json!({"externalId":"ext-r","input":{"p":"r"}});
    let (status, inserted) = dataset_request(&router, Method::POST, "", body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{inserted}");
    let existing_id = inserted["id"].clone();
    let batch = json!({"items":[body]});
    let (status, response) = dataset_request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["count"], json!(1));
    assert_eq!(response["items"][0]["id"], existing_id);
    assert_eq!(response["items"][0]["datasetVersion"], json!(1));
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn batch_identity_conflict_rejects_whole_batch_atomically() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, _) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-c1","input":{"p":"c1"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let batch = json!({"items":[
        {"externalId":"ext-c1","input":{"p":"other"}},
        {"externalId":"ext-c2","input":{"p":"c2"}}
    ]});
    let (status, conflicted) = dataset_request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflicted["error"], json!(CONFLICT_MESSAGE));
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn batch_empty_external_id_is_rejected_before_writes() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let batch = json!({"items":[{"externalId":"","input":{"p":1}}]});
    let (status, body) = dataset_request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!(EXTERNAL_ID_MESSAGE));
    assert_eq!(counts(&pool).await?, (0, 0, 0));
    Ok(())
}

#[tokio::test]
async fn single_empty_external_id_is_rejected() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, body) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"","input":{"q":"a"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!(EXTERNAL_ID_MESSAGE));
    assert_eq!(counts(&pool).await?, (0, 0, 0));
    Ok(())
}

#[tokio::test]
async fn missing_input_is_rejected_before_writes() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, body) = dataset_request(&router, Method::POST, "", json!({"externalId":"ext-x"})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("input is required"));
    assert_eq!(counts(&pool).await?, (0, 0, 0));
    let batch = json!({"items":[{"input":{"p":1}},{"externalId":"ext-y"}]});
    let (status, body) = dataset_request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("input is required"));
    assert_eq!(counts(&pool).await?, (0, 0, 0));
    Ok(())
}

#[tokio::test]
async fn batch_and_single_default_request_context_are_comparable() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let batch = json!({"items":[{"externalId":"ext-rc","input":{"p":1}}]});
    let (status, response) = dataset_request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let existing_id = response["items"][0]["id"].clone();
    let single = json!({
        "externalId":"ext-rc",
        "input":{"p":1},
        "requestContext": default_request_context_value(),
    });
    let (status, replayed) = dataset_request(&router, Method::POST, "", single).await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["id"], existing_id);
    assert_eq!(replayed["datasetVersion"], json!(1));
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}