use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Method,
};
use replay_db_rs::{ReplayDb, ToolPaths};
use std::error::Error;
use tower::ServiceExt;

#[path = "factory-scarlett-api-datasets-batch-budget-tests.rs"]
mod batch_budget;

const CONFLICT_MESSAGE: &str =
    "One or more dataset item identities conflict with previously accepted items.";
const EXTERNAL_ID_MESSAGE: &str = "Dataset item externalId must be a non-empty string.";
const EXTERNAL_ID_TYPE_MESSAGE: &str = "Dataset item externalId must be a string or null.";
const REQUEST_CONTEXT_TYPE_MESSAGE: &str = "Dataset item requestContext must be an object.";
const TOOL_POLICY_MESSAGE: &str = "Dataset item unmockedToolPolicy must be 'allow' or 'deny'.";
const SCORER_IDS_MESSAGE: &str = "Dataset item scorerIds must be an array of strings.";
const NONFINITE_MESSAGE: &str =
    "Dataset item payload must be JSON-serializable: non-finite number would become null.";
const PROJECT_ID: &str = "a1000000-0000-4000-8000-000000000011";
const FOREIGN_PROJECT_ID: &str = "a1000000-0000-4000-8000-000000000012";

async fn dataset_request(
    router: &Router,
    method: Method,
    suffix: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    dataset_request_raw(router, method, suffix, &body.to_string()).await
}

async fn dataset_request_raw(
    router: &Router,
    method: Method,
    suffix: &str,
    raw: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    send_request(
        router,
        &format!("/api/datasets/ds/items{suffix}"),
        method,
        raw,
    )
    .await
}

async fn send_request(
    router: &Router,
    uri: &str,
    method: Method,
    raw: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("x-scarlett-project", PROJECT_ID)
        .body(Body::from(raw.to_owned()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let data = to_bytes(response.into_body(), ITEM_RESPONSE_LIMIT).await?;
    Ok((status, serde_json::from_slice(&data)?))
}

async fn counts(pool: &PgPool) -> Result<(i32, i64, i64), Box<dyn Error>> {
    let version: Option<i32> =
        sqlx::query_scalar("SELECT version FROM scarlett_datasets WHERE id='ds'")
            .fetch_optional(pool)
            .await?;
    let items: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_dataset_items")
        .fetch_one(pool)
        .await?;
    let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_dataset_versions")
        .fetch_one(pool)
        .await?;
    Ok((version.unwrap_or(0), items, versions))
}

async fn idempotency_fixture(db: &ReplayDb) -> Result<(Router, PgPool), Box<dyn Error>> {
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    let router = crate::units::test_app(storage);
    crate::units::factory_scarlett_api_datasets::ensure_schema(&pool)
        .await
        .map_err(std::io::Error::other)?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS public.factory_projects (id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL, name text NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)",
    )
    .execute(&pool)
    .await?;
    for id in [PROJECT_ID, FOREIGN_PROJECT_ID] {
        sqlx::query(
            "INSERT INTO public.factory_projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Dataset fixture',now(),now()) ON CONFLICT (id) DO NOTHING",
        )
        .bind(id)
        .execute(&pool)
        .await?;
    }
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES('ds','d',0,'local',$1,now(),now())")
        .bind(PROJECT_ID)
        .execute(&pool)
        .await?;
    Ok((router, pool))
}

fn default_request_context_value() -> Value {
    json!({
        "factoryInteractive":true,
        "scarlett__messageAuthor":{"id":"local","name":"Local user"},
        "user":{"id":"local","name":"Local user","organizationId":"local","organizationMembershipIds":[]}
    })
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

fn group(external_id: &str, payload: Value, open_count: i64) -> HistoryGroup {
    HistoryGroup {
        external_id: external_id.to_owned(),
        open_count,
        current_deleted: (open_count > 0).then_some(false),
        current_projection: (open_count > 0).then(|| payload.to_string()),
        current_projection_bytes: None,
        projections_fit: true,
    }
}

async fn seed_item(
    pool: &PgPool,
    id: &str,
    external_id: &str,
    version: i32,
    input: Value,
) -> Result<(), Box<dyn Error>> {
    sqlx::query("INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"requestContext\",\"createdAt\",\"updatedAt\") VALUES($1,'ds',$2,$3,false,$4::jsonb,$5::jsonb,now(),now())")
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
    let groups = [group(
        "ext-1",
        stored_payload(json!({"q":"a"}), Some(default_request_context_value())),
        1,
    )];
    let plan = plan_dataset_items(&items, &groups, Some(&default_request_context_value()))
        .expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Replayed(0)]);
    assert!(plan.inserts.is_empty());
}

#[test]
fn plan_payload_comparison_ignores_object_key_order() {
    let items = [json!({"externalId":"ext-1","input":{"a":1,"b":2}})];
    let groups = [group(
        "ext-1",
        stored_payload(json!({"b":2,"a":1}), Some(default_request_context_value())),
        1,
    )];
    let plan = plan_dataset_items(&items, &groups, Some(&default_request_context_value()))
        .expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Replayed(0)]);
}

#[test]
fn plan_payload_comparison_treats_integral_float_equal_to_integer() {
    let items = [json!({"externalId":"ext-1","input":{"q":1}})];
    let groups = [group(
        "ext-1",
        stored_payload(json!({"q":1.0}), Some(default_request_context_value())),
        1,
    )];
    let plan = plan_dataset_items(&items, &groups, Some(&default_request_context_value()))
        .expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Replayed(0)]);
}

#[test]
fn plan_payload_mismatch_conflicts_with_indexed_reason() {
    let items = [json!({"externalId":"ext-1","input":{"q":"b"}})];
    let groups = [group(
        "ext-1",
        stored_payload(json!({"q":"a"}), Some(default_request_context_value())),
        1,
    )];
    let failure = plan_dataset_items(&items, &groups, Some(&default_request_context_value()))
        .expect_err("plan conflicts");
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
    let groups = [group(
        "ext-1",
        stored_payload(json!({"q":"a"}), Some(default_request_context_value())),
        0,
    )];
    let failure = plan_dataset_items(&items, &groups, Some(&default_request_context_value()))
        .expect_err("plan conflicts");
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
        group(
            "ext-1",
            stored_payload(json!({"q":"a"}), Some(default_request_context_value())),
            2,
        ),
        group(
            "ext-2",
            stored_payload(json!({"q":"b"}), Some(default_request_context_value())),
            1,
        ),
    ];
    let failure = plan_dataset_items(&items, &groups, Some(&default_request_context_value()))
        .expect_err("plan corrupt");
    let PlanFailure::Corrupt(external_id) = failure else {
        panic!("expected corruption");
    };
    assert_eq!(external_id, "ext-1");
}

#[test]
fn plan_request_local_identical_duplicates_resolve_one_insert() {
    let items = [
        json!({"externalId":"ext-1","input":{"q":"a"}}),
        json!({"externalId":"ext-1","input":{"q":"a"}}),
    ];
    let plan = plan_dataset_items(&items, &[], None).expect("plan succeeds");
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
    let failure = plan_dataset_items(&items, &[], None).expect_err("plan conflicts");
    let PlanFailure::Conflicts(conflicts) = failure else {
        panic!("expected conflicts");
    };
    assert_eq!(conflicts[0].index, 1);
    assert_eq!(conflicts[0].reason, IdentityConflictReason::PayloadMismatch);
}

#[test]
fn plan_missing_external_id_always_inserts() {
    let items = [json!({"input":{"q":"a"}})];
    let plan = plan_dataset_items(&items, &[], None).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Inserted(0)]);
}

#[test]
fn plan_batch_route_stored_null_context_replays_without_injection() {
    let items = [json!({"externalId":"ext-1","input":{"q":"a"}})];
    let groups = [group("ext-1", stored_payload(json!({"q":"a"}), None), 1)];
    let plan = plan_dataset_items(&items, &groups, None).expect("plan succeeds");
    assert_eq!(plan.resolutions, vec![ItemResolution::Replayed(0)]);
}

#[test]
fn reject_item_enforces_external_id_type_and_context_shape() {
    assert_eq!(
        reject_item(&json!({"externalId":7,"input":{"q":1}})),
        Some(ItemRejection::ExternalIdType)
    );
    assert_eq!(
        reject_item(&json!({"externalId":"ok","input":{"q":1},"requestContext":null})),
        Some(ItemRejection::RequestContextType)
    );
    assert_eq!(
        reject_item(&json!({"externalId":null,"input":{"q":1}})),
        None
    );
    assert_eq!(reject_item(&json!({"input":{"q":1}})), None);
    assert_eq!(
        reject_item(&json!({"externalId":"ok","input":{"q":1},"unmockedToolPolicy":"maybe"})),
        Some(ItemRejection::ToolPolicyInvalid)
    );
    assert_eq!(
        reject_item(&json!({"externalId":"ok","input":{"q":1},"scorerIds":["a",1]})),
        Some(ItemRejection::ScorerIdsInvalid)
    );
    let inf_item: Value =
        serde_json::from_str(r#"{"externalId":"ok","input":{"q":1e400}}"#).expect("parses");
    assert_eq!(
        reject_item(&inf_item),
        Some(ItemRejection::NonFinitePayload)
    );
    let nested_inf: Value =
        serde_json::from_str(r#"{"externalId":"ok","input":{"q":1,"nested":{"deep":[1,2e999]}}}"#)
            .expect("parses");
    assert_eq!(
        reject_item(&nested_inf),
        Some(ItemRejection::NonFinitePayload)
    );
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
async fn single_empty_context_object_replays_with_effective_context() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, inserted) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-ctx","input":{"q":"a"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{inserted}");
    assert_eq!(inserted["requestContext"], default_request_context_value());
    let item_id = inserted["id"].clone();
    let (status, replayed) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-ctx","input":{"q":"a"},"requestContext":{}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["id"], item_id);
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn single_auth_context_cannot_override_stored_identity() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, _) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-ctx","input":{"q":"a"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, replayed) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-ctx","input":{"q":"a"},"requestContext":{
            "user":{"id":"other","organizationMembershipIds":["other"]},
            "scarlett__messageAuthor":{"id":"other","name":"Other"}
        }}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["requestContext"], default_request_context_value());
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn single_query_context_overrides_body_and_retains_project_data() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let body = json!({"externalId":"query","input":1,"requestContext":{
        "mode":"body", "bodyOnly":true, "projectId":"item-project", "scarlett__scopes":["ignored"]
    }});
    let query = r#"{"mode":"query","organizationId":"ignored","scarlett__user":{"id":"ignored"}}"#;
    let json_query = format!(
        "?{}",
        form_urlencoded::Serializer::new(String::new())
            .append_pair("requestContext", query)
            .finish()
    );
    let (status, first) = dataset_request(&router, Method::POST, &json_query, body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    let mut expected = default_request_context_value();
    expected["mode"] = json!("query");
    expected["bodyOnly"] = json!(true);
    expected["projectId"] = json!("item-project");
    assert_eq!(first["requestContext"], expected);
    let encoded = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, query);
    let (status, replay) = dataset_request(
        &router,
        Method::POST,
        &format!("?requestContext={encoded}"),
        body.clone(),
    )
    .await?;
    assert_eq!((status, replay), (StatusCode::OK, first));
    let (status, conflict) = dataset_request(&router, Method::POST, "", body).await?;
    assert_eq!(
        (status, conflict),
        (StatusCode::CONFLICT, json!({"error":CONFLICT_MESSAGE}))
    );
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn single_forced_and_reserved_context_replays_as_default() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, inserted) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-ctx","input":{"q":"a"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{inserted}");
    let item_id = inserted["id"].clone();
    let (status, replayed) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-ctx","input":{"q":"a"},"requestContext":{"factoryInteractive":false,"organizationId":"other"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["id"], item_id);
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn single_closed_current_item_conflicts_as_deleted() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    seed_item(&pool, "row-closed", "ext-closed", 0, json!({"q":"a"})).await?;
    sqlx::query("UPDATE scarlett_dataset_items SET \"validTo\"=1 WHERE id='row-closed'")
        .execute(&pool)
        .await?;
    let (status, conflicted) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-closed","input":{"q":"a"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{conflicted}");
    assert_eq!(conflicted["error"], json!(CONFLICT_MESSAGE));
    assert_eq!(counts(&pool).await?, (0, 1, 0));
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
    let (status, purged) = dataset_request(
        &router,
        Method::DELETE,
        &format!("/{item_id}/purge"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{purged}");
    assert_eq!(purged["success"], json!(true));
    let (status, conflicted) = dataset_request(&router, Method::POST, "", body).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflicted["error"], json!(CONFLICT_MESSAGE));
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    let (status, item) =
        dataset_request(&router, Method::GET, &format!("/{item_id}"), json!({})).await?;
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
    let item_id = inserted["id"].as_str().ok_or("missing inserted item id")?;
    let path = format!("/{item_id}");
    let (status, deleted) = dataset_request(&router, Method::DELETE, &path, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    let after_delete = counts(&pool).await?;
    let (status, conflicted) = dataset_request(&router, Method::POST, "", body).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflicted["error"], json!(CONFLICT_MESSAGE));
    assert_eq!(counts(&pool).await?, after_delete);
    let (status, current) = dataset_request(&router, Method::GET, &path, Value::Null).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{current}");
    let original = format!("{path}/versions/{}", inserted["datasetVersion"]);
    let (status, version) = dataset_request(&router, Method::GET, &original, Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{version}");
    assert_eq!(version["input"], inserted["input"]);
    Ok(())
}

#[tokio::test]
async fn deleted_dataset_recreation_inserts_fresh_without_orphan_history()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let body = json!({"externalId":"ext-re","input":{"q":"a"}});
    let (status, inserted) = dataset_request(&router, Method::POST, "", body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{inserted}");
    let first_id = inserted["id"].clone();
    let (status, deleted) = send_request(&router, "/api/datasets/ds", Method::DELETE, "{}").await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(counts(&pool).await?, (0, 0, 0));
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES('ds','d',0,'local',$1,now(),now())")
        .bind(PROJECT_ID)
        .execute(&pool)
        .await?;
    let (status, recreated) = dataset_request(&router, Method::POST, "", body).await?;
    assert_eq!(status, StatusCode::OK, "{recreated}");
    assert_ne!(recreated["id"], first_id);
    assert_eq!(recreated["datasetVersion"], json!(1));
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn nested_and_explicit_nulls_survive_insert_and_replay() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let body = json!({
        "externalId":"ext-null",
        "input":{"answer":null,"deep":{"x":null}},
        "groundTruth":null,
    });
    let (status, inserted) = dataset_request(&router, Method::POST, "", body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{inserted}");
    assert_eq!(inserted["input"], json!({"answer":null,"deep":{"x":null}}));
    assert_eq!(inserted["groundTruth"], json!(null));
    let item_id = inserted["id"].clone();
    let (status, replayed) = dataset_request(&router, Method::POST, "", body).await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["id"], item_id);
    assert_eq!(replayed["input"], json!({"answer":null,"deep":{"x":null}}));
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn nonfinite_payload_is_rejected_before_any_write() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let raw = r#"{"externalId":"ext-nf","input":{"n":1e400}}"#;
    let (status, body) = dataset_request_raw(&router, Method::POST, "", raw).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], json!(NONFINITE_MESSAGE));
    let batch = r#"{"items":[{"externalId":"ext-nf","input":{"n":1e400}}]}"#;
    let (status, body) = dataset_request_raw(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], json!(NONFINITE_MESSAGE));
    assert_eq!(counts(&pool).await?, (0, 0, 0));
    Ok(())
}

#[tokio::test]
async fn invalid_tool_policy_and_scorer_ids_are_rejected() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, body) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-pol","input":{"q":1},"unmockedToolPolicy":"maybe"}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!(TOOL_POLICY_MESSAGE));
    let (status, body) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-pol","input":{"q":1},"scorerIds":["a",1]}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!(SCORER_IDS_MESSAGE));
    let valid = json!({"externalId":"ext-pol","input":{"q":1},"unmockedToolPolicy":"allow","scorerIds":["s1"]});
    let (status, inserted) = dataset_request(&router, Method::POST, "", valid.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{inserted}");
    let item_id = inserted["id"].clone();
    let (status, replayed) = dataset_request(&router, Method::POST, "", valid).await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["id"], item_id);
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn numeric_external_id_is_rejected_on_both_routes() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, body) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":7,"input":{"q":1}}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], json!(EXTERNAL_ID_TYPE_MESSAGE));
    let batch = json!({"items":[{"externalId":7,"input":{"q":1}}]});
    let (status, body) = dataset_request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], json!(EXTERNAL_ID_TYPE_MESSAGE));
    assert_eq!(counts(&pool).await?, (0, 0, 0));
    Ok(())
}

#[tokio::test]
async fn batch_request_context_null_is_rejected() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let batch = json!({"items":[{"externalId":"ext-rc","input":{"q":1},"requestContext":null}]});
    let (status, body) = dataset_request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], json!(REQUEST_CONTEXT_TYPE_MESSAGE));
    assert_eq!(counts(&pool).await?, (0, 0, 0));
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
async fn batch_all_replay_keeps_version_and_resolves_existing_items() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let body = json!({"externalId":"ext-r","input":{"p":"r"}});
    let seed = json!({"items":[body.clone()]});
    let (status, seeded) = dataset_request(&router, Method::POST, "/batch", seed).await?;
    assert_eq!(status, StatusCode::OK, "{seeded}");
    let existing_id = seeded["items"][0]["id"].clone();
    let (status, response) =
        dataset_request(&router, Method::POST, "/batch", json!({"items":[body]})).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["count"], json!(1));
    assert_eq!(response["items"][0]["id"], existing_id);
    assert_eq!(response["items"][0]["datasetVersion"], json!(1));
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn batch_of_4097_items_inserts_once_and_replays_without_bump() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let items: Vec<Value> = (0..4097)
        .map(|index| json!({"externalId":format!("ext-{index}"),"input":{"p":index}}))
        .collect();
    let body = json!({"items":items});
    let (status, first) = dataset_request(&router, Method::POST, "/batch", body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["count"], json!(4097));
    assert_eq!(first["items"][0]["datasetVersion"], json!(1));
    let first_ids: Vec<Value> = first["items"]
        .as_array()
        .expect("items array")
        .iter()
        .map(|item| item["id"].clone())
        .collect();
    let (status, second) = dataset_request(&router, Method::POST, "/batch", body).await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["count"], json!(4097));
    assert_eq!(second["items"][0]["datasetVersion"], json!(1));
    let second_ids: Vec<Value> = second["items"]
        .as_array()
        .expect("items array")
        .iter()
        .map(|item| item["id"].clone())
        .collect();
    assert_eq!(first_ids, second_ids);
    assert_eq!(counts(&pool).await?, (1, 4097, 1));
    Ok(())
}

#[tokio::test]
async fn batch_oversized_history_replays_current_item() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    sqlx::query("INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"requestContext\",\"createdAt\",\"updatedAt\") SELECT 'cap','ds',g,'ext-cap',false,'{\"q\":1}'::jsonb,NULL,now(),now() FROM generate_series(0,4096) g")
        .execute(&pool)
        .await?;
    let body = json!({"items":[{"externalId":"ext-cap","input":{"q":1}}]});
    let (status, first) = dataset_request(&router, Method::POST, "/batch", body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["count"], json!(1));
    assert_eq!(first["items"][0]["datasetVersion"], json!(4096));
    let (status, retry) = dataset_request(&router, Method::POST, "/batch", body).await?;
    assert_eq!(status, StatusCode::OK, "{retry}");
    assert_eq!(retry["items"][0]["datasetVersion"], json!(4096));
    assert_eq!(counts(&pool).await?, (0, 4097, 0));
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
async fn batch_replay_of_single_route_row_without_context_conflicts() -> Result<(), Box<dyn Error>>
{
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
async fn identity_history_oversized_replays_current_item() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    sqlx::query("INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"requestContext\",\"createdAt\",\"updatedAt\") SELECT 'cap','ds',g,'ext-cap',false,'{\"q\":1}'::jsonb,$1::jsonb,now(),now() FROM generate_series(0,4096) g")
        .bind(default_request_context_value().to_string())
        .execute(&pool)
        .await?;
    let (status, body) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-cap","input":{"q":1}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["datasetVersion"], json!(4096));
    assert_eq!(counts(&pool).await?, (0, 4097, 0));
    Ok(())
}

#[tokio::test]
async fn dataset_delete_detaches_experiments_and_deletes_results() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    sqlx::query("INSERT INTO scarlett_experiments(id,\"datasetId\",\"datasetVersion\",status,\"totalItems\",\"succeededCount\",\"failedCount\",name,\"createdAt\",\"updatedAt\") VALUES('exp-1','ds',1,'completed',1,1,0,'e',now(),now())")
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_experiment_results(id,\"experimentId\",\"itemId\",input,\"startedAt\",\"completedAt\",\"retryCount\",\"createdAt\") VALUES('res-1','exp-1','cap-1','{\"q\":1}'::jsonb,now(),now(),0,now())")
        .execute(&pool)
        .await?;
    let (status, body) = send_request(&router, "/api/datasets/ds", Method::DELETE, "{}").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let results: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_experiment_results")
        .fetch_one(&pool)
        .await?;
    assert_eq!(results, 0);
    let attached: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_experiments WHERE \"datasetId\"='ds'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(attached, 0);
    let detached: Option<Option<String>> =
        sqlx::query_scalar("SELECT \"datasetId\" FROM scarlett_experiments WHERE id='exp-1'")
            .fetch_optional(&pool)
            .await?;
    assert_eq!(detached, Some(None));
    Ok(())
}

#[tokio::test]
async fn dataset_delete_tenancy_mismatch_is_noop() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    sqlx::query("INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"createdAt\",\"updatedAt\") VALUES('cap','ds',0,'ext-cap',false,'{\"q\":1}'::jsonb,now(),now())")
        .execute(&pool)
        .await?;
    let (status, body) = send_request(
        &router,
        "/api/datasets/ds?organizationId=org-b",
        Method::DELETE,
        "{}",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let datasets: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_datasets WHERE id='ds'")
        .fetch_one(&pool)
        .await?;
    assert_eq!(datasets, 1);
    let items: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_dataset_items WHERE \"datasetId\"='ds'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(items, 1);
    Ok(())
}

#[tokio::test]
async fn newest_open_tombstone_marks_item_deleted() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    sqlx::query("INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"requestContext\",\"createdAt\",\"updatedAt\") VALUES('cap','ds',0,'ext-t',false,'{\"q\":1}'::jsonb,$1::jsonb,now(),now())")
        .bind(default_request_context_value().to_string())
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"requestContext\",\"createdAt\",\"updatedAt\") VALUES('cap','ds',1,'ext-t',true,'{\"q\":1}'::jsonb,$1::jsonb,now(),now())")
        .bind(default_request_context_value().to_string())
        .execute(&pool)
        .await?;
    let (status, body) = send_request(
        &router,
        "/api/datasets/ds/items",
        Method::POST,
        &json!({"externalId":"ext-t","input":{"q":1}}).to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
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
    let (status, body) =
        dataset_request(&router, Method::POST, "", json!({"externalId":"ext-x"})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("input is required"));
    let batch = json!({"items":[{"input":{"p":1}},{"externalId":"ext-y"}]});
    let (status, body) = dataset_request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("input is required"));
    assert_eq!(counts(&pool).await?, (0, 0, 0));
    Ok(())
}

#[tokio::test]
async fn full_replay_returns_identical_projection_to_original_insert() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let body =
        json!({"externalId":"ext-full","input":{"q":"a"},"groundTruth":{"a":1},"metadata":{"m":2}});
    let (status, inserted) = dataset_request(&router, Method::POST, "", body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{inserted}");
    let (status, replayed) = dataset_request(&router, Method::POST, "", body).await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(inserted, replayed);
    assert_eq!(counts(&pool).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn organic_edit_then_replay_resolves_latest_current_revision() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    seed_item(&pool, "org-old", "ext-org", 0, json!({"q":"a"})).await?;
    sqlx::query("UPDATE scarlett_dataset_items SET \"validTo\"=1 WHERE id='org-old'")
        .execute(&pool)
        .await?;
    seed_item(&pool, "org-cur", "ext-org", 1, json!({"q":"b"})).await?;
    let (status, replayed) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-org","input":{"q":"b"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["id"], json!("org-cur"));
    let (status, conflicted) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"externalId":"ext-org","input":{"q":"a"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{conflicted}");
    assert_eq!(counts(&pool).await?, (0, 2, 0));
    Ok(())
}

#[tokio::test]
async fn batch_duplicate_external_id_with_differing_context_conflicts() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let batch = json!({"items":[
        {"externalId":"ext-dup","input":{"q":"a"}},
        {"externalId":"ext-dup","input":{"q":"a"},"requestContext":{"scarlett__messageAuthor":{"id":"other","name":"Other"}}}
    ]});
    let (status, conflicted) = dataset_request(&router, Method::POST, "/batch", batch).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{conflicted}");
    assert_eq!(conflicted["error"], json!(CONFLICT_MESSAGE));
    assert_eq!(counts(&pool).await?, (0, 0, 0));
    Ok(())
}

#[tokio::test]
async fn matched_scope_delete_succeeds_and_neighbor_dataset_is_isolated()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES('ds-neighbor','n',1,'local',$1,now(),now())")
        .bind(FOREIGN_PROJECT_ID)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"organizationId\",\"projectId\",\"isDeleted\",input,\"createdAt\",\"updatedAt\") VALUES('nb-1','ds-neighbor',1,'ext-nb','local',$1,false,'{\"q\":1}'::jsonb,now(),now())")
        .bind(FOREIGN_PROJECT_ID)
        .execute(&pool)
        .await?;
    let (status, body) = send_request(
        &router,
        "/api/datasets/ds",
        Method::DELETE,
        "{}",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ds_count: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_datasets WHERE id='ds'")
        .fetch_one(&pool)
        .await?;
    assert_eq!(ds_count, 0);
    let neighbor: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_datasets WHERE id='ds-neighbor'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(neighbor, 1);
    let neighbor_items: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_dataset_items WHERE \"datasetId\"='ds-neighbor'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(neighbor_items, 1);
    Ok(())
}

#[tokio::test]
async fn concurrent_experiment_create_and_dataset_delete_leave_no_dataset_reference()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    sqlx::query("INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"requestContext\",\"createdAt\",\"updatedAt\") VALUES('cap','ds',0,'ext-c',false,'{\"q\":1}'::jsonb,$1::jsonb,now(),now())")
        .bind(default_request_context_value().to_string())
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO scarlett_experiments(id,\"datasetId\",\"datasetVersion\",status,\"totalItems\",\"succeededCount\",\"failedCount\",name,\"createdAt\",\"updatedAt\") VALUES('exp-1','ds',0,'completed',1,1,0,'e',now(),now())")
        .execute(&pool)
        .await?;
    let delete = async { send_request(&router, "/api/datasets/ds", Method::DELETE, "{}").await };
    let create = async {
        send_request(
            &router,
            "/api/datasets/ds/experiments",
            Method::POST,
            &json!({"name":"e2","targetType":"agent","targetId":"t","scorerIds":["s"]}).to_string(),
        )
        .await
    };
    let _ = tokio::join!(delete, create);
    let attached: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_experiments WHERE \"datasetId\"='ds'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(attached, 0);
    Ok(())
}

#[tokio::test]
async fn items_that_break_the_dataset_schema_are_refused_everywhere() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, body) = send_request(
        &router,
        "/api/datasets/ds",
        Method::PATCH,
        &json!({
            "inputSchema":{"type":"object","required":["q"],"properties":{"q":{"type":"string"},"n":{"type":"integer"}}},
            "groundTruthSchema":{"type":"string"}
        })
        .to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    let refused = |(status, body): (StatusCode, Value), field: &str| {
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let error = body["error"].as_str().unwrap_or_default();
        assert!(error.contains(field), "{field} is not named in: {error}");
    };
    for (item, field) in [
        (json!({"input":{"q":1}}), "input.q: expected string"),
        (json!({"input":{"n":1}}), "input.q: is required"),
        (
            json!({"input":{"q":"a"},"groundTruth":4}),
            "groundTruth: expected string",
        ),
    ] {
        refused(
            dataset_request(&router, Method::POST, "", item).await?,
            field,
        );
    }
    let batch = json!({"items":[{"input":{"q":"a"}},{"input":{"q":"b","n":1.5}}]});
    refused(
        dataset_request(&router, Method::POST, "/batch", batch).await?,
        "items[1].input.n: expected integer",
    );
    let before = counts(&pool).await?;
    assert_eq!(before.1, 0, "a refused write must save nothing");

    let (status, item) =
        dataset_request(&router, Method::POST, "", json!({"input":{"q":"a"}})).await?;
    assert_eq!(status, StatusCode::OK, "{item}");
    let path = format!("/{}", item["id"].as_str().ok_or("item has no id")?);
    let saved = counts(&pool).await?;
    refused(
        dataset_request(&router, Method::PATCH, &path, json!({"input":{"q":false}})).await?,
        "input.q",
    );
    assert_eq!(counts(&pool).await?, saved);
    let (status, body) =
        dataset_request(&router, Method::PATCH, &path, json!({"groundTruth":"yes"})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["input"], json!({"q":"a"}));

    let (status, body) = send_request(
        &router,
        "/api/datasets/ds",
        Method::PATCH,
        &json!({"inputSchema":null,"groundTruthSchema":null}).to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = dataset_request(
        &router,
        Method::POST,
        "",
        json!({"input":[1],"groundTruth":2}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}
