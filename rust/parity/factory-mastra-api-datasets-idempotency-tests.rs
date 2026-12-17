use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Method,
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

fn stored_payload(input: Value, request_context: Option<Value>) -> Value {
    json!({
        "input": input,
        "groundTruth": null,
        "expectedTrajectory": null,
        "toolMocks": null,
        "unmockedToolPolicy": null,
        "scorerIds": null,
        "requestContext": request_context.unwrap_or(Value::Null),
        "metadata": null,
        "source": null,
    })
}

fn group(
    external_id: &str,
    first_id: &str,
    first_payload: Value,
    current_id: Option<&str>,
    current_is_deleted: bool,
    id_count: i64,
) -> HistoryGroup {
    HistoryGroup {
        external_id: external_id.to_owned(),
        id_count,
        first_id: first_id.to_owned(),
        first_payload,
        current_id: current_id.map(str::to_owned),
        current_is_deleted,
    }
}

async fn seed_item(
    pool: &PgPool,
    id: &str,
    external_id: &str,
    version: i32,
    input: Value,
) -> Result<(), Box<dyn Error>> {
    sqlx::query("INSERT INTO mastra_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"requestContext\",\"createdAt\",\"updatedAt\") VALUES($1,'ds',$2,$3,false,$4::jsonb,$5::jsonb,now(),now())")
        .bind(id)
        .bind(version)
        .bind(external_id)
        .bind(input.to_string())
        .bind(default_request_context_value().to_string())
        .execute(pool)
        .await?;
    Ok(())
}

#[test]
fn plan_exact_replay_resolves_existing_current_item() {
    let items = [json!({"externalId":"ext-1","input":{"q":"a"}})];
    let groups = [group("ext-1", "row-1", stored_payload(json!({"q":"a"}), Some(default_request_context_value())), Some("row-1"), false, 1)];
    let plan = plan_dataset_items(&items, &groups, true).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Replayed("row-1".to_owned())]);
    assert!(plan.inserts.is_empty());
}

#[test]
fn plan_payload_comparison_ignores_object_key_order() {
    let items = [json!({"externalId":"ext-1","input":{"a":1,"b":2}})];
    let groups = [group("ext-1", "row-1", stored_payload(json!({"b":2,"a":1}), Some(default_request_context_value())), Some("row-1"), false, 1)];
    let plan = plan_dataset_items(&items, &groups, true).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Replayed("row-1".to_owned())]);
}

#[test]
fn plan_payload_comparison_treats_integral_float_equal_to_integer() {
    let items = [json!({"externalId":"ext-1","input":{"q":1}})];
    let groups = [group("ext-1", "row-1", stored_payload(json!({"q":1.0}), Some(default_request_context_value())), Some("row-1"), false, 1)];
    let plan = plan_dataset_items(&items, &groups, true).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Replayed("row-1".to_owned())]);
}

#[test]
fn plan_payload_mismatch_conflicts_with_indexed_reason() {
    let items = [json!({"externalId":"ext-1","input":{"q":"b"}})];
    let groups = [group("ext-1", "row-1", stored_payload(json!({"q":"a"}), Some(default_request_context_value())), Some("row-1"), false, 1)];
    let failure = plan_dataset_items(&items, &groups, true).expect_err("plan conflicts");
    let PlanFailure::Conflicts(conflicts) = failure else {
        panic!("expected conflicts");
    };
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].index, 0);
    assert_eq!(conflicts[0].external_id, "ext-1");
    assert_eq!(conflicts[0].reason, IdentityConflictReason::PayloadMismatch);
}

#[test]
fn plan_deleted_current_item_conflicts() {
    let items = [json!({"externalId":"ext-1","input":{"q":"a"}})];
    let groups = [group("ext-1", "row-1", stored_payload(json!({"q":"a"}), Some(default_request_context_value())), Some("row-1"), true, 1)];
    let failure = plan_dataset_items(&items, &groups, true).expect_err("plan conflicts");
    let PlanFailure::Conflicts(conflicts) = failure else {
        panic!("expected conflicts");
    };
    assert_eq!(conflicts[0].reason, IdentityConflictReason::Deleted);
}

#[test]
fn plan_missing_current_item_conflicts_as_deleted() {
    let items = [json!({"externalId":"ext-1","input":{"q":"a"}})];
    let groups = [group("ext-1", "row-1", stored_payload(json!({"q":"a"}), Some(default_request_context_value())), None, false, 1)];
    let failure = plan_dataset_items(&items, &groups, true).expect_err("plan conflicts");
    let PlanFailure::Conflicts(conflicts) = failure else {
        panic!("expected conflicts");
    };
    assert_eq!(conflicts[0].reason, IdentityConflictReason::Deleted);
}

#[test]
fn plan_corrupt_history_fails_without_resolving_any_item() {
    let items = [
        json!({"externalId":"ext-1","input":{"q":"a"}}),
        json!({"externalId":"ext-2","input":{"q":"b"}}),
    ];
    let groups = [
        group("ext-1", "row-a", stored_payload(json!({"q":"a"}), Some(default_request_context_value())), Some("row-a"), false, 2),
        group("ext-2", "row-b", stored_payload(json!({"q":"b"}), Some(default_request_context_value())), Some("row-b"), false, 1),
    ];
    let failure = plan_dataset_items(&items, &groups, true).expect_err("plan corrupt");
    let PlanFailure::Corrupt(external_id) = failure else {
        panic!("expected corruption");
    };
    assert_eq!(external_id, "ext-1");
}

#[test]
fn plan_numeric_external_id_canonicalizes_to_string_key() {
    let items = [json!({"externalId":7,"input":{"q":1}})];
    let groups = [group("7", "row-1", stored_payload(json!({"q":1}), Some(default_request_context_value())), Some("row-1"), false, 1)];
    let plan = plan_dataset_items(&items, &groups, true).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Replayed("row-1".to_owned())]);
    assert_eq!(canonical_external_id(&items[0]).ok().flatten().as_deref(), Some("7"));
}

#[test]
fn plan_request_local_identical_duplicates_resolve_one_insert() {
    let items = [
        json!({"externalId":"ext-1","input":{"q":"a"}}),
        json!({"externalId":"ext-1","input":{"q":"a"}}),
    ];
    let plan = plan_dataset_items(&items, &[], false).expect("plan succeeds");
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
    let failure = plan_dataset_items(&items, &[], false).expect_err("plan conflicts");
    let PlanFailure::Conflicts(conflicts) = failure else {
        panic!("expected conflicts");
    };
    assert_eq!(conflicts[0].index, 1);
    assert_eq!(conflicts[0].reason, IdentityConflictReason::PayloadMismatch);
}

#[test]
fn plan_fresh_identity_inserts_without_bump() {
    let items = [json!({"externalId":"ext-new","input":{"q":"a"}})];
    let plan = plan_dataset_items(&items, &[], false).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Inserted(0)]);
    assert_eq!(plan.inserts.len(), 1);
}

#[test]
fn plan_missing_external_id_always_inserts() {
    let items = [json!({"input":{"q":"a"}})];
    let plan = plan_dataset_items(&items, &[], false).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Inserted(0)]);
}

#[test]
fn plan_batch_route_stored_null_context_replays_without_injection() {
    let items = [json!({"externalId":"ext-1","input":{"q":"a"}})];
    let groups = [group("ext-1", "row-1", stored_payload(json!({"q":"a"}), None), Some("row-1"), false, 1)];
    let plan = plan_dataset_items(&items, &groups, false).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Replayed("row-1".to_owned())]);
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
    let seed = json!({"items":[{"externalId":"ext-b","input":{"p":"b"}}]});
    let (status, seeded) = dataset_request(&router, Method::POST, "/batch", seed).await?;
    assert_eq!(status, StatusCode::OK, "{seeded}");
    let existing_id = seeded["items"][0]["id"].clone();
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
    let seed = json!({"items":[body.clone()]});
    let (status, seeded) = dataset_request(&router, Method::POST, "/batch", seed).await?;
    assert_eq!(status, StatusCode::OK, "{seeded}");
    let existing_id = seeded["items"][0]["id"].clone();
    let (status, response) = dataset_request(&router, Method::POST, "/batch", json!({"items":[body]})).await?;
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
    let seed = json!({"items":[{"externalId":"ext-c1","input":{"p":"c1"}}]});
    let (status, _) = dataset_request(&router, Method::POST, "/batch", seed).await?;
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
async fn batch_replay_of_single_route_row_without_context_conflicts() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, _) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-x","input":{"q":"a"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let batch = json!({"items":[{"externalId":"ext-x","input":{"q":"a"}}]});
    let (status, conflicted) = dataset_request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflicted["error"], json!(CONFLICT_MESSAGE));
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn numeric_external_id_replays_across_string_and_number_forms() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, inserted) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":7,"input":{"q":1}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{inserted}");
    assert_eq!(inserted["externalId"], json!("7"));
    let item_id = inserted["id"].clone();
    let (status, replayed) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"7","input":{"q":1.0}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["id"], item_id);
    assert_eq!(replayed["datasetVersion"], json!(1));
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn corrupt_identity_history_fails_without_returning_rows() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    seed_item(&pool, "row-a", "ext-c", 0, json!({"q":"a"})).await?;
    seed_item(&pool, "row-b", "ext-c", 1, json!({"q":"a"})).await?;
    let (status, body) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-c","input":{"q":"a"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body["error"],
        json!("Dataset item identity history is corrupt for externalId: ext-c")
    );
    assert_eq!(counts(&pool).await?, (0, 2, 0));
    Ok(())
}

#[tokio::test]
async fn identity_history_overflow_fails_before_writes() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    sqlx::query(&format!(
        "INSERT INTO mastra_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"requestContext\",\"createdAt\",\"updatedAt\") SELECT 'cap-'||g,'ds',g,'ext-cap',false,'1'::jsonb,'{ctx}'::jsonb,now(),now() FROM generate_series(0,4096) g",
        ctx = default_request_context_value().to_string()
    ))
    .execute(&pool)
    .await?;
    let (status, body) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-cap","input":{"q":1}}),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body["error"],
        json!("Dataset identity history overflow for dataset: ds")
    );
    assert_eq!(counts(&pool).await?, (0, 4097, 0));
    Ok(())
}

#[tokio::test]
async fn empty_external_id_is_rejected_on_both_routes() -> Result<(), Box<dyn Error>> {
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
    let batch = json!({"items":[{"externalId":"","input":{"p":1}}]});
    let (status, body) = dataset_request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!(EXTERNAL_ID_MESSAGE));
    assert_eq!(counts(&pool).await?, (0, 0, 0));
    Ok(())
}

#[tokio::test]
async fn missing_input_is_rejected_on_both_routes() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, body) = dataset_request(&router, Method::POST, "", json!({"externalId":"ext-x"})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("input is required"));
    let batch = json!({"items":[{"input":{"p":1}},{"externalId":"ext-y"}]});
    let (status, body) = dataset_request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("input is required"));
    assert_eq!(counts(&pool).await?, (0, 0, 0));
    Ok(())
}