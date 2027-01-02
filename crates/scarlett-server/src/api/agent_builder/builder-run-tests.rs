use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::pg::{
    workflow_owner_leases::claim_run_ownership,
    workflow_run_checkpoints::{WorkflowRunCheckpointRequest, write_workflow_run_checkpoint},
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::error::Error;
use tower::ServiceExt;

const TEMPLATE_ACTION: &str = "merge-template";
const TEMPLATE_WORKFLOW: &str = "agent-builder-template";
const BUILDER_ACTION: &str = "workflow-builder";

#[path = "builder-run-list-tests.rs"]
mod list_tests;

const PROJECT: &str = "11111111-1111-1111-1111-111111111111";
const OTHER_PROJECT: &str = "22222222-2222-2222-2222-222222222222";

async fn mounted_router() -> Result<(ReplayDb, Router), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    for project in [PROJECT, OTHER_PROJECT] {
        sqlx::query(
            "INSERT INTO projects (id, org_id, created_by, name) VALUES ($1::uuid, 'local', 'test', $1) ON CONFLICT (id) DO NOTHING",
        )
        .bind(project)
        .execute(&storage.pool)
        .await?;
    }
    let router = crate::units::test_app(storage);
    Ok((db, router))
}

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    raw_request(
        router,
        method,
        path,
        body.is_some(),
        body.map_or_else(String::new, |value| value.to_string()),
    )
    .await
}

async fn raw_request(
    router: &Router,
    method: Method,
    path: &str,
    json_content_type: bool,
    raw_body: String,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    raw_request_in_project(router, method, path, json_content_type, raw_body, PROJECT).await
}

async fn raw_request_in_project(
    router: &Router,
    method: Method,
    path: &str,
    json_content_type: bool,
    raw_body: String,
    project: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let mut builder = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("x-scarlett-project", project);
    if json_content_type {
        builder = builder.header("content-type", "application/json");
    }
    let mut request = builder.body(Body::from(raw_body))?;
    request
        .extensions_mut()
        .insert(crate::connection_metadata::ConnectionMetadata::new(
            std::net::SocketAddr::from(([127, 0, 0, 1], 12345)),
            std::net::SocketAddr::from(([127, 0, 0, 1], 4111)),
        ));
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn seed_run(
    pool: &PgPool,
    workflow: &str,
    run_id: &str,
    status: &str,
) -> Result<(), Box<dyn Error>> {
    let mut header = json!({
        "runId": run_id,
        "status": status,
        "timestamp": 0,
        "result": {"seeded": true},
        "activeStepsPath": {},
        "serializedStepGraph": super::builder_graph(workflow).ok_or("missing builder graph")?,
        "suspendedPaths": {},
        "resumeLabels": {},
        "waitingPaths": {}
    });
    if workflow == TEMPLATE_WORKFLOW {
        header[super::TEMPLATE_OWNER] = json!("local");
    } else {
        header[super::MARKER] = json!("seed-project");
    }
    let steps = Map::new();
    write_workflow_run_checkpoint(
        pool,
        WorkflowRunCheckpointRequest {
            workflow_name: workflow,
            run_id,
            resource_id: Some(if workflow == BUILDER_ACTION { "local" } else { "seed-resource" }),
            project_id: Some(PROJECT),
            thread_id: None,
            header: &header,
            steps: &steps,
            state: None,
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("seed checkpoint was not written")?;
    Ok(())
}

async fn stored_journal_state(
    pool: &PgPool,
    workflow: &str,
    run_id: &str,
) -> Result<Option<Value>, Box<dyn Error>> {
    Ok(sqlx::query_scalar::<_, Value>(
        "SELECT payload FROM public.scarlett_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2 AND kind = 'state' ORDER BY seq DESC LIMIT 1",
    )
    .bind(workflow)
    .bind(run_id)
    .fetch_optional(pool)
    .await?)
}

async fn stored_checkpoint_marker(
    pool: &PgPool,
    workflow: &str,
    run_id: &str,
) -> Result<(i32, String), Box<dyn Error>> {
    Ok(sqlx::query_as::<_, (i32, String)>(
        "SELECT \"lastSeq\", \"runToken\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow)
    .bind(run_id)
    .fetch_one(pool)
    .await?)
}

async fn stored_checkpoint_header(
    pool: &PgPool,
    workflow: &str,
    run_id: &str,
) -> Result<Value, Box<dyn Error>> {
    Ok(sqlx::query_scalar::<_, Value>(
        "SELECT header FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow)
    .bind(run_id)
    .fetch_one(pool)
    .await?)
}

async fn stored_status(
    pool: &PgPool,
    workflow: &str,
    run_id: &str,
) -> Result<Option<String>, Box<dyn Error>> {
    Ok(sqlx::query_scalar::<_, String>(
        "SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow)
    .bind(run_id)
    .fetch_optional(pool)
    .await?)
}

async fn run_count(pool: &PgPool, workflow: &str) -> Result<i64, Box<dyn Error>> {
    Ok(sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name = $1",
    )
    .bind(workflow)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn create_run_persists_pending_checkpoint_and_cancel_persists_canceled()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let run_id = body["runId"].as_str().expect("runId string");
    assert!(!run_id.is_empty());
    assert_eq!(body, json!({"runId": run_id}));
    let original_marker = stored_checkpoint_marker(&pool, TEMPLATE_WORKFLOW, run_id).await?;

    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, run_id).await?,
        Some("pending".to_owned())
    );
    let header = stored_checkpoint_header(&pool, TEMPLATE_WORKFLOW, run_id).await?;
    assert_eq!(header["runId"], run_id);
    assert_eq!(header["status"], "pending");
    assert_eq!(
        header["serializedStepGraph"][0]["step"]["id"],
        "clone-template"
    );
    assert_eq!(
        stored_journal_state(&pool, TEMPLATE_WORKFLOW, run_id).await?,
        Some(json!({}))
    );

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/{run_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("pending"));
    assert_eq!(body["workflowName"], json!(TEMPLATE_WORKFLOW));
    assert_eq!(body["runId"], json!(run_id));
    assert_eq!(body["suspendedPaths"], json!({}));
    assert_eq!(body["resumeLabels"], json!({}));
    assert_eq!(body["waitingPaths"], json!({}));
    assert_eq!(
        body["serializedStepGraph"][0]["step"]["id"],
        "clone-template"
    );

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/{run_id}/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!({"message":"Workflow run cancelled"}))
    );

    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, run_id).await?,
        Some("canceled".to_owned())
    );
    let header = stored_checkpoint_header(&pool, TEMPLATE_WORKFLOW, run_id).await?;
    assert_eq!(header["runId"], run_id);
    assert_eq!(header["status"], "canceled");
    assert_eq!(
        header["serializedStepGraph"][0]["step"]["id"],
        "clone-template"
    );
    assert_eq!(
        stored_journal_state(&pool, TEMPLATE_WORKFLOW, run_id).await?,
        Some(json!({}))
    );
    assert_eq!(
        stored_checkpoint_marker(&pool, TEMPLATE_WORKFLOW, run_id).await?,
        original_marker
    );
    assert_eq!(run_count(&pool, TEMPLATE_WORKFLOW).await?, 1);

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/{run_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("canceled"));
    Ok(())
}

#[tokio::test]
async fn create_run_accepts_custom_run_id_and_read_back() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run?runId=builder-custom-run"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runId"], json!("builder-custom-run"));
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, "builder-custom-run").await?,
        Some("pending".to_owned())
    );

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/builder-custom-run"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runId"], json!("builder-custom-run"));
    assert_eq!(body["status"], json!("pending"));
    Ok(())
}

#[tokio::test]
async fn create_run_with_existing_run_id_does_not_duplicate_row() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_run(&pool, TEMPLATE_WORKFLOW, "run-dup", "running").await?;
    let original_marker = stored_checkpoint_marker(&pool, TEMPLATE_WORKFLOW, "run-dup").await?;
    let original_header = stored_checkpoint_header(&pool, TEMPLATE_WORKFLOW, "run-dup").await?;
    let original_state = stored_journal_state(&pool, TEMPLATE_WORKFLOW, "run-dup").await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run?runId=run-dup"),
        Some(json!({"resourceId":"replacement-resource"})),
    )
    .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({"runId":"run-dup"})));
    assert_eq!(run_count(&pool, TEMPLATE_WORKFLOW).await?, 1);
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, "run-dup").await?,
        Some("running".to_owned())
    );
    assert_eq!(
        stored_journal_state(&pool, TEMPLATE_WORKFLOW, "run-dup").await?,
        original_state
    );
    assert_eq!(
        stored_checkpoint_marker(&pool, TEMPLATE_WORKFLOW, "run-dup").await?,
        original_marker
    );
    assert_eq!(
        stored_checkpoint_header(&pool, TEMPLATE_WORKFLOW, "run-dup").await?,
        original_header
    );
    let (status, detail) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/run-dup"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["runId"], "run-dup");
    assert_eq!(detail["workflowName"], TEMPLATE_WORKFLOW);
    assert_eq!(detail["resourceId"], "seed-resource");
    assert_eq!(detail["status"], "running");
    assert_eq!(detail["result"], json!({"seeded":true}));
    assert!(detail.get("initialState").is_none());
    assert_eq!(detail["steps"], json!({}));
    Ok(())
}

#[tokio::test]
async fn duplicate_create_run_query_is_rejected_without_writing() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let created = request(
        &router,
        Method::POST,
        "/api/agent-builder/merge-template/create-run?runId=a&runId=b",
        None,
    )
    .await?;
    assert_eq!(
        created,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"runId","message":"Invalid input: expected string, received array"}]})
        )
    );
    assert_eq!(run_count(&pool, TEMPLATE_WORKFLOW).await?, 0);
    Ok(())
}

#[tokio::test]
async fn concurrent_create_run_converges_on_the_same_checkpoint() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    const PATH: &str = "/api/agent-builder/merge-template/create-run?runId=shared";
    let (first, second) = tokio::join!(
        request(&router, Method::POST, PATH, None),
        request(&router, Method::POST, PATH, None)
    );
    let expected = (StatusCode::OK, json!({"runId":"shared"}));
    assert_eq!(first?, expected);
    assert_eq!(second?, expected);
    assert_eq!(run_count(&pool, TEMPLATE_WORKFLOW).await?, 1);
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, "shared")
            .await?
            .as_deref(),
        Some("pending")
    );
    let header = stored_checkpoint_header(&pool, TEMPLATE_WORKFLOW, "shared").await?;
    assert_eq!(header["runId"], "shared");
    assert_eq!(header["status"], "pending");
    assert_eq!(
        header["serializedStepGraph"][0]["step"]["id"],
        "clone-template"
    );
    assert_eq!(
        stored_journal_state(&pool, TEMPLATE_WORKFLOW, "shared").await?,
        Some(json!({}))
    );
    Ok(())
}

#[tokio::test]
async fn builder_accepts_body_identity_and_persists_resource() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let created = request(
        &router,
        Method::POST,
        "/api/agent-builder/workflow-builder/create-run?runId=query",
        Some(json!({"runId":"body+id","resourceId":"resource"})),
    )
    .await?;
    assert_eq!(created, (StatusCode::OK, json!({"runId":"body+id"})));
    assert_eq!(run_count(&pool, BUILDER_ACTION).await?, 1);
    assert_eq!(
        stored_status(&pool, BUILDER_ACTION, "body+id").await?,
        Some("pending".to_owned())
    );
    let header = stored_checkpoint_header(&pool, BUILDER_ACTION, "body+id").await?;
    assert_eq!(header["runId"], "body+id");
    assert_eq!(header["status"], "pending");
    assert_eq!(
        header["serializedStepGraph"][0]["step"]["id"],
        "workflow-discovery"
    );
    assert_eq!(
        stored_journal_state(&pool, BUILDER_ACTION, "body+id").await?,
        Some(json!({}))
    );
    let (status, row) = request(
        &router,
        Method::GET,
        "/api/agent-builder/workflow-builder/runs/body+id",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{row}");
    assert_eq!(row["runId"], "body+id");
    assert_eq!(row["workflowName"], BUILDER_ACTION);
    assert_eq!(row["resourceId"], "resource");
    assert_eq!(
        row["serializedStepGraph"][0]["step"]["id"],
        "workflow-discovery"
    );
    assert!(
        stored_status(&pool, BUILDER_ACTION, "query")
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn run_lookup_and_cancel_are_scoped_to_action_workflow() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run(&pool, BUILDER_ACTION, "run-scope", "running").await?;

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/run-scope"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/run-scope/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{BUILDER_ACTION}/runs/run-scope/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run cancelled"));
    assert_eq!(
        stored_status(&pool, BUILDER_ACTION, "run-scope").await?,
        Some("canceled".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn unknown_action_create_and_cancel_return_action_error() -> Result<(), Box<dyn Error>> {
    let (_db, router) = mounted_router().await?;

    let (status, body) = request(
        &router,
        Method::POST,
        "/api/agent-builder/no-such-action/create-run",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        json!("Invalid agent-builder action: no-such-action")
    );

    let (status, body) = request(
        &router,
        Method::POST,
        "/api/agent-builder/no-such-action/runs/no-such-run/cancel",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        json!("Invalid agent-builder action: no-such-action")
    );
    Ok(())
}

#[tokio::test]
async fn create_run_rejects_malformed_json_body() -> Result<(), Box<dyn Error>> {
    let (_db, router) = mounted_router().await?;

    let (status, body) = raw_request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run"),
        true,
        "{".to_owned(),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("Invalid request body"));
    Ok(())
}

#[tokio::test]
async fn create_run_ignores_empty_and_null_json_bodies() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;

    let (status, body) = raw_request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run"),
        true,
        String::new(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let first_run_id = body["runId"].as_str().expect("runId string");
    assert!(!first_run_id.is_empty());

    let (status, body) = raw_request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run"),
        true,
        "null".to_owned(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let second_run_id = body["runId"].as_str().expect("runId string");
    assert!(!second_run_id.is_empty());
    assert_ne!(first_run_id, second_run_id);

    assert_eq!(run_count(&pool, TEMPLATE_WORKFLOW).await?, 2);
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, first_run_id).await?,
        Some("pending".to_owned())
    );
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, second_run_id).await?,
        Some("pending".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn cancel_missing_run_returns_not_found() -> Result<(), Box<dyn Error>> {
    let (_db, router) = mounted_router().await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/run-missing/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));
    Ok(())
}

#[tokio::test]
async fn cancel_terminal_run_preserves_status() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run(&pool, TEMPLATE_WORKFLOW, "run-terminal", "success").await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/run-terminal/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run cancelled"));
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, "run-terminal").await?,
        Some("success".to_owned())
    );

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/run-terminal"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("success"));
    Ok(())
}

#[tokio::test]
async fn create_run_rejects_a_run_id_owned_by_another_project() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_run(&pool, TEMPLATE_WORKFLOW, "cross-project-run", "running").await?;

    let (status, body) = raw_request_in_project(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run?runId=cross-project-run"),
        true,
        json!({}).to_string(),
        OTHER_PROJECT,
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::CONFLICT,
            json!({"error":"Workflow run ID is unavailable"})
        )
    );
    assert_eq!(run_count(&pool, TEMPLATE_WORKFLOW).await?, 1);
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, "cross-project-run").await?,
        Some("running".to_owned())
    );

    let (status, body) = raw_request_in_project(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/cross-project-run"),
        false,
        String::new(),
        OTHER_PROJECT,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));
    let (status, body) = raw_request_in_project(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/cross-project-run/cancel"),
        true,
        json!({}).to_string(),
        OTHER_PROJECT,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, "cross-project-run").await?,
        Some("running".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn workflow_builder_create_run_persists_under_its_workflow() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{BUILDER_ACTION}/create-run"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let run_id = body["runId"].as_str().expect("runId string");
    assert!(!run_id.is_empty());
    assert_eq!(body, json!({"runId": run_id}));

    assert_eq!(
        stored_status(&pool, BUILDER_ACTION, run_id).await?,
        Some("pending".to_owned())
    );
    assert_eq!(
        stored_journal_state(&pool, BUILDER_ACTION, run_id).await?,
        Some(json!({}))
    );
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{BUILDER_ACTION}/runs/{run_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["workflowName"], json!(BUILDER_ACTION));
    assert_eq!(body["status"], json!("pending"));
    Ok(())
}

#[tokio::test]
async fn builder_cancel_rejects_an_active_v2_owner_without_changing_the_run()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{BUILDER_ACTION}/create-run?runId=owned-builder-run"),
        Some(json!({"resourceId":"builder-resource"})),
    )
    .await?;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!({"runId":"owned-builder-run"}))
    );
    let claim = claim_run_ownership(
        &pool,
        "owned-builder-run",
        "builder-test-owner",
        60_000,
        false,
        Some(0),
    )
    .await?;
    assert!(claim.acquired);

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{BUILDER_ACTION}/runs/owned-builder-run/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::CONFLICT,
            json!({"error":"Workflow run is currently owned by another executor"})
        )
    );
    assert_eq!(
        stored_status(&pool, BUILDER_ACTION, "owned-builder-run").await?,
        Some("pending".to_owned())
    );
    assert_eq!(
        stored_journal_state(&pool, BUILDER_ACTION, "owned-builder-run").await?,
        Some(json!({}))
    );
    let (status, detail) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{BUILDER_ACTION}/runs/owned-builder-run"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["status"], "pending");
    assert_eq!(detail["resourceId"], "builder-resource");
    Ok(())
}

#[tokio::test]
async fn create_run_persists_pending_snapshot_and_cancel_persists_canceled()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let run_id = body["runId"].as_str().expect("runId string");
    assert!(!run_id.is_empty());

    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, run_id).await?,
        Some("pending".to_owned())
    );

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/{run_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("pending"));
    assert_eq!(body["workflowName"], json!(TEMPLATE_WORKFLOW));
    assert_eq!(body["runId"], json!(run_id));
    assert_eq!(body["suspendedPaths"], json!({}));
    assert_eq!(body["resumeLabels"], json!({}));
    assert_eq!(body["waitingPaths"], json!({}));
    assert_eq!(
        body["serializedStepGraph"][0]["step"]["id"],
        "clone-template"
    );

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/{run_id}/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run cancelled"));

    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, run_id).await?,
        Some("canceled".to_owned())
    );
    assert_eq!(run_count(&pool, TEMPLATE_WORKFLOW).await?, 1);

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/{run_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("canceled"));
    Ok(())
}

#[tokio::test]
async fn concurrent_create_run_converges_on_the_same_snapshot() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    const PATH: &str = "/api/agent-builder/merge-template/create-run?runId=shared";
    let (first, second) = tokio::join!(
        request(&router, Method::POST, PATH, None),
        request(&router, Method::POST, PATH, None)
    );
    let expected = (StatusCode::OK, json!({"runId":"shared"}));
    assert_eq!(first?, expected);
    assert_eq!(second?, expected);
    assert_eq!(run_count(&pool, TEMPLATE_WORKFLOW).await?, 1);
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, "shared")
            .await?
            .as_deref(),
        Some("pending")
    );
    Ok(())
}
