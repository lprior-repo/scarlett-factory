use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::pg::{
    workflow_append::{AppendHeader, WorkflowAppendRequest, append_workflow_run_entries},
    workflow_run_checkpoints::{WorkflowRunCheckpointRequest, write_workflow_run_checkpoint},
    workflow_snapshot_compat::{MAX_WORKFLOW_RUN_DETAIL_BYTES, read_v2_workflow_run_detail},
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, types::Json};
use std::{error::Error, future::Future, time::Duration};
use tokio::time::{sleep, timeout};
use tower::ServiceExt;

const INPUT: &str = "/api/workflows/code-agent-input-processor";
const OUTPUT: &str = "/api/workflows/code-agent-output-processor";
const OUTPUT_WORKFLOW: &str = "code-agent-output-processor";

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn router(url: &str) -> (PgPool, Router) {
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(url);
    let pool = storage.pool.clone();
    let router = crate::units::test_app(storage);
    (pool, router)
}

async fn mounted() -> TestResult<(ReplayDb, PgPool, Router)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (pool, mounted) = router(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    Ok((db, pool, mounted))
}

async fn request_bytes(
    router: &Router,
    method: Method,
    path: &str,
    body: Body,
    expected: StatusCode,
) -> TestResult<Bytes> {
    request_with_media_type(router, method, path, body, expected, None).await
}

async fn request_with_media_type(
    router: &Router,
    method: Method,
    path: &str,
    body: Body,
    expected: StatusCode,
    media_type: Option<&str>,
) -> TestResult<Bytes> {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("content-type", "application/json")
        .body(body)?;
    let response = router.clone().oneshot(req).await?;
    let status = response.status();
    if let Some(media_type) = media_type {
        assert_eq!(response.headers()[header::CONTENT_TYPE], media_type);
    }
    let bytes = to_bytes(
        response.into_body(),
        MAX_WORKFLOW_RUN_DETAIL_BYTES as usize + 65_536,
    )
    .await?;
    assert_eq!(
        status,
        expected,
        "{path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    Ok(bytes)
}

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Body,
    expected: StatusCode,
) -> TestResult<Value> {
    let bytes = request_bytes(router, method, path, body, expected).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[tokio::test]
async fn streaming_and_unsupported_resume_preserve_suspended_checkpoint() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    let workflow = "code-agent-input-processor";
    let id = "suspended-stream-failure";
    let detail_path = format!("{INPUT}/runs/{id}");
    let header = json!({"runId": id, "status":"suspended", "__scarlettNativeProcessor":true});
    let steps = Map::from_iter([("input".to_owned(), json!({"phase":"input"}))]);
    let state = json!({"saved":true});
    write_workflow_run_checkpoint(
        &pool,
        WorkflowRunCheckpointRequest {
            workflow_name: workflow,
            run_id: id,
            resource_id: Some("existing-resource"),
            thread_id: None,
            header: &header,
            steps: &steps,
            state: Some(&state),
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("suspension was not written")?;
    let before = v2_storage(&pool, workflow, id).await?;
    for route in ["stream"] {
        request_bytes(
            &mounted,
            Method::POST,
            &format!("{INPUT}/{route}?runId={id}"),
            Body::from("{}"),
            StatusCode::CONFLICT,
        )
        .await?;
        assert_eq!(v2_storage(&pool, workflow, id).await?, before);
    }
    for route in ["resume"] {
        let rejected = request(
            &mounted,
            Method::POST,
            &format!("{INPUT}/{route}?runId={id}"),
            Body::from("{}"),
            StatusCode::CONFLICT,
        )
        .await?;
        assert_eq!(
            rejected,
            json!({"error":"Native processor workflows have no resumable steps"})
        );
        assert_eq!(v2_storage(&pool, workflow, id).await?, before);
    }
    let detail = get(&mounted, &detail_path).await?;
    assert_eq!(detail["status"], "suspended");
    assert_eq!(detail["resourceId"], "existing-resource");
    assert_eq!(detail["initialState"], state);
    Ok(())
}

#[tokio::test]
async fn observe_reads_committed_steps_and_finishes_after_rebuilding_router() -> TestResult {
    let (db, pool, mounted) = mounted().await?;
    let workflow = "code-agent-input-processor";
    let id = "observe-committed-processor";
    let input = json!({"phase":"input", "messages":[], "systemMessages":[]});
    let first = request_bytes(
        &mounted,
        Method::POST,
        &format!("{INPUT}/stream?runId={id}"),
        Body::from(json!({"inputData":input}).to_string()),
        StatusCode::OK,
    )
    .await?;
    let (_, fresh) = router(&db.url());
    let observed = request_with_media_type(
        &fresh,
        Method::POST,
        &format!("{INPUT}/observe?runId={id}"),
        Body::empty(),
        StatusCode::OK,
        Some("text/plain"),
    )
    .await?;
    let decode = |body: &[u8]| -> TestResult<Vec<Value>> {
        Ok(std::str::from_utf8(body)?
            .split_terminator('\u{1e}')
            .map(serde_json::from_str::<Value>)
            .collect::<Result<_, _>>()?)
    };
    let expected = decode(&first)?;
    assert_eq!(decode(&observed)?, expected);
    let tail = request_bytes(
        &fresh,
        Method::POST,
        &format!("{INPUT}/observe?runId={id}&offset=2"),
        Body::empty(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(decode(&tail)?, decode(&first)?[2..]);
    for invalid in ["-1", "1.5", "bad"] {
        request_bytes(
            &fresh,
            Method::POST,
            &format!("{INPUT}/observe?runId={id}&offset={invalid}"),
            Body::empty(),
            StatusCode::BAD_REQUEST,
        )
        .await?;
    }
    let frames = decode(&observed)?;
    let finish = frames.last().ok_or("missing finish frame")?;
    assert_eq!(finish["type"], "workflow-finish");
    assert_eq!(finish["payload"]["workflowStatus"], "success");
    assert!(
        frames
            .iter()
            .any(|event| event["type"] == "workflow-step-result"
                && event["payload"]["id"] == "processor:scarlettcode-account-start-notice")
    );
    let detail = get(&fresh, &format!("{INPUT}/runs/{id}")).await?;
    assert_eq!(finish["payload"]["finalWorkflowResult"], detail["result"]);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET header = jsonb_set(header, '{result,observedFromStorage}', 'true'::jsonb) WHERE workflow_name = $1 AND run_id = $2")
        .bind(workflow).bind(id).execute(&pool).await?;
    let observed = request_bytes(
        &fresh,
        Method::POST,
        &format!("{INPUT}/observe?runId={id}"),
        Body::empty(),
        StatusCode::OK,
    )
    .await?;
    let frames = std::str::from_utf8(&observed)?
        .split_terminator('\u{1e}')
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let finish = frames
        .last()
        .ok_or("missing finish frame after checkpoint edit")?;
    assert_eq!(
        finish["payload"]["finalWorkflowResult"]["observedFromStorage"],
        true
    );
    Ok(())
}

#[tokio::test]
async fn create_run_rejects_invalid_body_without_creating_a_run() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    for (id, body) in [
        ("create-invalid-resource", json!({"resourceId":17})),
        ("create-invalid-scorers", json!({"disableScorers":"yes"})),
        ("create-invalid-extra", json!({"unexpected":true})),
    ] {
        let response = request(
            &mounted,
            Method::POST,
            &format!("{INPUT}/create-run?runId={id}"),
            Body::from(body.to_string()),
            StatusCode::BAD_REQUEST,
        )
        .await?;
        assert_eq!(response["error"], "Invalid body");
        assert_no_workflow_run(&pool, "code-agent-input-processor", id).await?;
    }
    Ok(())
}

async fn create_and_start(router: &Router, path: &str, body: Value) -> TestResult<Value> {
    let (base, id) = path.split_once("/start?runId=").ok_or("missing run id")?;
    let create = match body.get("resourceId") {
        Some(id) => json!({"resourceId":id}),
        None => json!({}),
    };
    post(router, &format!("{base}/create-run?runId={id}"), create).await?;
    let ack = post(router, path, body).await?;
    assert_eq!(ack["message"], "Workflow run started");
    get(router, &format!("{base}/runs/{id}")).await
}
async fn post(router: &Router, path: &str, body: Value) -> TestResult<Value> {
    request(
        router,
        Method::POST,
        path,
        Body::from(body.to_string()),
        StatusCode::OK,
    )
    .await
}

async fn get(router: &Router, path: &str) -> TestResult<Value> {
    request(router, Method::GET, path, Body::empty(), StatusCode::OK).await
}

async fn assert_v2_only(pool: &PgPool, workflow: &str, run: &str) -> TestResult {
    let older_data: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow)
    .bind(run)
    .fetch_one(pool)
    .await?;
    let journal: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow)
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(older_data, 0, "workflow run must not create a V1 snapshot");
    assert_eq!(journal, 1, "workflow run must have one V2 journal row");
    Ok(())
}

async fn v2_storage(pool: &PgPool, workflow: &str, run: &str) -> TestResult<Value> {
    Ok(sqlx::query_scalar::<_, Json<Value>>(
        r#"SELECT jsonb_build_object(
               'run', to_jsonb(r),
               'entries', COALESCE((
                   SELECT jsonb_agg(to_jsonb(e) ORDER BY e.seq)
                   FROM public.scarlett_workflow_run_entries e
                   WHERE e.workflow_name = r.workflow_name AND e.run_id = r.run_id
               ), '[]'::jsonb)
           )
           FROM public.scarlett_workflow_runs r
           WHERE r.workflow_name = $1 AND r.run_id = $2"#,
    )
    .bind(workflow)
    .bind(run)
    .fetch_one(pool)
    .await?
    .0)
}

async fn assert_v2_row_count(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    expected: i64,
) -> TestResult {
    let older_data: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow)
    .bind(run)
    .fetch_one(pool)
    .await?;
    let journal: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow)
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        older_data, 0,
        "workflow start must not create a V1 snapshot"
    );
    assert_eq!(journal, expected);
    Ok(())
}

async fn assert_no_workflow_run(pool: &PgPool, workflow: &str, run: &str) -> TestResult {
    let older_data: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow)
    .bind(run)
    .fetch_one(pool)
    .await?;
    let journal: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow)
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(older_data, 0);
    assert_eq!(journal, 0);
    Ok(())
}

#[tokio::test]
async fn start_persists_processor_result_for_detail_and_list() -> TestResult {
    let (db, _pool, mounted) = mounted().await?;
    let input = json!({"phase":"outputStep","messages":[],"systemMessages":[],"stepNumber":7});
    let state = json!({"start":"state"});
    let started = create_and_start(
        &mounted,
        &format!("{OUTPUT}/start?runId=started-output"),
        json!({
            "inputData":input, "initialState":state, "resourceId":"output-owner",
            "requestContext":{"tag":"ctx", "scarlett__authToken":"do-not-persist"}
        }),
    )
    .await?;
    assert_eq!(started["runId"], "started-output");
    assert_eq!(started["status"], "success");
    assert_eq!(started["result"]["messageList"]["messages"], json!([]));
    assert_eq!(started["result"]["stepNumber"], 7);

    let (_fresh_pool, fresh) = router(&db.url());
    assert_v2_only(&_pool, OUTPUT_WORKFLOW, "started-output").await?;

    let detail = get(&fresh, &format!("{OUTPUT}/runs/started-output")).await?;
    assert_eq!(detail["runId"], "started-output");
    assert_eq!(detail["workflowName"], "code-agent-output-processor");
    assert_eq!(detail["resourceId"], "output-owner");
    assert_eq!(detail["initialState"], state);
    assert_eq!(detail["status"], "success");
    assert_eq!(detail["payload"], input);
    assert_eq!(detail["result"], started["result"]);
    assert_eq!(
        detail["steps"]["processor:cyber-refusal-handler"]["status"],
        "success"
    );
    assert_eq!(
        detail["steps"]["processor:factory-reply-credential"]["output"],
        detail["result"]
    );
    assert_eq!(
        detail["steps"].as_object().map(serde_json::Map::len),
        Some(2)
    );
    assert_eq!(
        detail["serializedStepGraph"][1]["step"]["id"],
        "processor:factory-reply-credential"
    );

    let list = get(
        &fresh,
        &format!("{OUTPUT}/runs?status=success&resourceId=output-owner"),
    )
    .await?;
    assert_eq!(list["total"], 1);
    let run = &list["runs"][0];
    assert_eq!(run["runId"], "started-output");
    assert_eq!(run["snapshot"]["context"]["input"], input);
    assert_eq!(
        run["snapshot"]["context"]["processor:factory-reply-credential"]["status"],
        "success"
    );
    assert_eq!(run["snapshot"]["requestContext"], json!({"tag":"ctx"}));
    Ok(())
}

#[tokio::test]
async fn start_acknowledges_only_after_processor_result_is_observable() -> TestResult {
    let (db, pool, mounted) = mounted().await?;
    let path = format!("{INPUT}/start?runId=prepared-input");
    let missing = request(
        &mounted,
        Method::POST,
        &path,
        Body::from("{}"),
        StatusCode::NOT_FOUND,
    )
    .await?;
    assert_eq!(missing, json!({"error":"Workflow run not found"}));
    assert_no_workflow_run(&pool, "code-agent-input-processor", "prepared-input").await?;
    let created = post(
        &mounted,
        &format!("{INPUT}/create-run?runId=prepared-input"),
        json!({}),
    )
    .await?;
    assert_eq!(created, json!({"runId":"prepared-input"}));
    assert_v2_only(&pool, "code-agent-input-processor", "prepared-input").await?;
    let prepared_storage =
        v2_storage(&pool, "code-agent-input-processor", "prepared-input").await?;
    let invalid = request(
        &mounted,
        Method::POST,
        &path,
        Body::from("[]"),
        StatusCode::BAD_REQUEST,
    )
    .await?;
    assert_eq!(invalid["error"], "Invalid request body");
    assert_eq!(
        v2_storage(&pool, "code-agent-input-processor", "prepared-input").await?,
        prepared_storage
    );
    let input = json!({"phase":"input", "messages":[], "systemMessages":[{"role":"system", "content":"caller message"}]});
    let ack = post(&mounted, &path, json!({"inputData":input})).await?;
    assert_eq!(ack, json!({"message":"Workflow run started"}));

    let (_fresh_pool, fresh) = router(&db.url());
    assert_v2_only(&pool, "code-agent-input-processor", "prepared-input").await?;

    let detail = get(&fresh, &format!("{INPUT}/runs/prepared-input")).await?;
    assert_eq!(detail["status"], "success");
    assert_eq!(detail["payload"], input);
    assert_eq!(
        detail["result"]["systemMessages"][0]["content"],
        "caller message"
    );
    assert_eq!(detail["result"]["systemMessages"][1]["role"], "system");
    assert!(
        detail["result"]["systemMessages"][1]["content"]
            .as_str()
            .is_some_and(
                |notice| notice.starts_with("Task list state may appear in the conversation")
            )
    );
    assert_eq!(
        detail["steps"]["processor:scarlettcode-account-start-notice"]["status"],
        "success"
    );
    let listed = get(&fresh, &format!("{INPUT}/runs")).await?;
    assert_eq!(listed["runs"][0]["snapshot"]["requestContext"], json!({}));
    assert_v2_only(&pool, "code-agent-input-processor", "prepared-input").await?;
    Ok(())
}

#[tokio::test]
async fn started_run_keeps_terminal_contract_across_mounted_consumers() -> TestResult {
    let (db, _pool, mounted) = mounted().await?;
    let run_id = "started-terminal-output";
    let input = json!({"phase":"outputStep", "messages":[], "stepNumber":17});
    let started = create_and_start(
        &mounted,
        &format!("{OUTPUT}/start?runId={run_id}"),
        json!({"inputData":input}),
    )
    .await?;
    assert_eq!(started["runId"], run_id);
    assert_eq!(started["payload"], input);
    assert_eq!(started["status"], "success");
    assert_eq!(started["result"]["stepNumber"], 17);
    assert_eq!(started["result"]["messageList"]["messages"], json!([]));

    let (_fresh_pool, fresh) = router(&db.url());
    let run = format!("{OUTPUT}/runs/{run_id}");
    let before = get(&fresh, &run).await?;
    assert_eq!(before["status"], "success");
    assert_eq!(before["payload"], input);
    assert_eq!(before["result"], started["result"]);
    assert_eq!(
        post(&fresh, &format!("{run}/cancel"), json!({})).await?,
        json!({"message":"Workflow run was already terminal; status preserved"}),
    );
    assert_eq!(get(&fresh, &run).await?, before);
    assert_eq!(
        request(
            &fresh,
            Method::POST,
            &format!("{OUTPUT}/stream?runId={run_id}"),
            Body::from("{}"),
            StatusCode::CONFLICT,
        )
        .await?,
        json!({"error": format!(
            "Workflow run {run_id} already finished with status \"success\". Use /observe to read its stream back, or stream a new runId."
        )}),
    );
    assert_eq!(
        request(&fresh, Method::DELETE, &run, Body::empty(), StatusCode::OK).await?,
        json!({"message":"Workflow run deleted"}),
    );
    assert_eq!(
        request(
            &fresh,
            Method::GET,
            &run,
            Body::empty(),
            StatusCode::NOT_FOUND
        )
        .await?,
        json!({"error":"Workflow run not found"}),
    );
    Ok(())
}

#[tokio::test]
async fn repeated_starts_keep_the_finished_outcome_within_each_workflow_identity() -> TestResult {
    let (db, pool, mounted) = mounted().await?;
    let start = format!("{INPUT}/start?runId=shared-start-id");
    let detail_path = format!("{INPUT}/runs/shared-start-id");
    let original_owner = "original-owner";
    let original_run_id = "shared-start-id";
    create_and_start(
        &mounted,
        &start,
        json!({"inputData":{}, "initialState":{"old":true}, "resourceId":original_owner}),
    )
    .await?;
    let original = get(&mounted, &detail_path).await?;
    assert_eq!(original["status"], "success");
    assert_eq!(original["resourceId"], original_owner);
    assert_eq!(original["initialState"], json!({"old":true}));
    assert_v2_only(&pool, "code-agent-input-processor", original_run_id).await?;
    let output_started = create_and_start(
        &mounted,
        &format!("{OUTPUT}/start?runId=shared-start-id"),
        json!({"inputData":{}}),
    )
    .await?;
    assert_v2_row_count(&pool, OUTPUT_WORKFLOW, "shared-start-id", 1).await?;
    let output_detail = get(&mounted, &format!("{OUTPUT}/runs/shared-start-id")).await?;
    assert_eq!(output_detail["result"], output_started["result"]);
    assert!(
        output_detail["steps"]
            .get("processor:factory-reply-credential")
            .is_some()
    );
    assert_eq!(get(&mounted, &detail_path).await?, original);

    let bad = json!({"phase":"input", "messages":[], "messageList":{}});
    let before = v2_storage(&pool, "code-agent-input-processor", original_run_id).await?;
    let (_fresh_pool, fresh) = router(&db.url());
    for (server, body) in [
        (
            &mounted,
            json!({"inputData":{}, "initialState":{"old":true}}),
        ),
        (&mounted, json!({"inputData":bad})),
        (&fresh, json!({"inputData":{}, "initialState":{"new":true}})),
    ] {
        let refused = request(
            server,
            Method::POST,
            &start,
            Body::from(body.to_string()),
            StatusCode::CONFLICT,
        )
        .await?;
        assert_eq!(
            refused,
            json!({"error":"Workflow run cannot be started from status success"})
        );
        assert_eq!(
            v2_storage(&pool, "code-agent-input-processor", original_run_id).await?,
            before
        );
    }
    assert_eq!(get(&mounted, &detail_path).await?, original);

    let failure = json!({"message":"checkedMessageList.makeMessageSourceChecker is not a function", "name":"TypeError"});
    let failed_start = format!("{INPUT}/start?runId=failed-start-id");
    let failed = create_and_start(
        &mounted,
        &failed_start,
        json!({"inputData":bad, "resourceId":original_owner}),
    )
    .await?;
    assert_eq!(failed["resourceId"], original_owner);
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["payload"], bad);
    assert_eq!(failed["error"], failure);
    assert_eq!(failed["steps"]["processor:task-state"]["error"], failure);
    assert!(failed["steps"].get("processor:goal-state").is_none());
    assert!(failed.get("result").is_none());
    assert!(failed.get("initialState").is_none());
    let before = v2_storage(&pool, "code-agent-input-processor", "failed-start-id").await?;
    assert_eq!(
        request(
            &mounted,
            Method::POST,
            &failed_start,
            Body::from(r#"{"inputData":{}}"#),
            StatusCode::CONFLICT,
        )
        .await?,
        json!({"error":"Workflow run cannot be started from status failed"})
    );
    assert_eq!(
        v2_storage(&pool, "code-agent-input-processor", "failed-start-id").await?,
        before
    );
    let list = get(&mounted, &format!("{INPUT}/runs?summary=true")).await?;
    assert_eq!(list["total"], 2);
    Ok(())
}

#[tokio::test]
async fn start_keeps_the_owner_and_creation_time_of_the_pending_run() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    let id = "owned-pending-run";
    post(
        &mounted,
        &format!("{INPUT}/create-run?runId={id}"),
        json!({"resourceId":"original-owner"}),
    )
    .await?;
    sqlx::query(
        r#"UPDATE public.scarlett_workflow_runs SET
        "createdAt" = '2024-05-01 02:03:04', "createdAtZ" = '2024-05-01 02:03:04Z',
        "updatedAt" = '2024-05-01 02:03:04', "updatedAtZ" = '2024-05-01 02:03:04Z'
        WHERE workflow_name = 'code-agent-input-processor' AND run_id = $1"#,
    )
    .bind(id)
    .execute(&pool)
    .await?;
    let ack = post(
        &mounted,
        &format!("{INPUT}/start?runId={id}"),
        json!({"inputData":{}, "initialState":{"new":true}, "resourceId":"ignored-by-start"}),
    )
    .await?;
    assert_eq!(ack, json!({"message":"Workflow run started"}));
    let detail = get(&mounted, &format!("{INPUT}/runs/{id}")).await?;
    assert_eq!(detail["status"], "success");
    assert_eq!(detail["result"], json!({}));
    assert_eq!(detail["payload"], json!({}));
    assert_eq!(detail["initialState"], json!({"new":true}));
    assert!(detail.get("error").is_none());
    assert_eq!(detail["resourceId"], "original-owner");
    assert_eq!(detail["createdAt"], "2024-05-01T02:03:04.000Z");
    assert_ne!(detail["updatedAt"], detail["createdAt"]);
    let list = get(&mounted, &format!("{INPUT}/runs?summary=true")).await?;
    assert_eq!(list["total"], 1);
    assert_eq!(list["runs"][0]["runId"], id);
    assert_v2_only(&pool, "code-agent-input-processor", id).await?;
    Ok(())
}

#[tokio::test]
async fn invalid_start_body_does_not_create_a_run() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    assert_no_workflow_run(&pool, OUTPUT_WORKFLOW, "invalid-start").await?;
    let invalid = request(
        &mounted,
        Method::POST,
        &format!("{OUTPUT}/start?runId=invalid-start"),
        Body::from("[]"),
        StatusCode::BAD_REQUEST,
    )
    .await?;
    assert_eq!(invalid["error"], "Invalid request body");
    let missing = request(
        &mounted,
        Method::POST,
        &format!("{OUTPUT}/start?runId=invalid-start"),
        Body::from("{}"),
        StatusCode::NOT_FOUND,
    )
    .await?;
    assert_eq!(missing, json!({"error":"Workflow run not found"}));
    assert_no_workflow_run(&pool, OUTPUT_WORKFLOW, "invalid-start").await?;
    Ok(())
}

#[tokio::test]
async fn oversized_terminal_snapshot_does_not_replace_existing_run() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    let id = "preserved-on-budget";
    let start = format!("{INPUT}/start?runId={id}");
    let detail = format!("{INPUT}/runs/{id}");
    post(
        &mounted,
        &format!("{INPUT}/create-run?runId={id}"),
        json!({}),
    )
    .await?;
    let before = get(&mounted, &detail).await?;
    assert_eq!(before["status"], "pending");
    assert_v2_only(&pool, "code-agent-input-processor", id).await?;
    let before_storage = v2_storage(&pool, "code-agent-input-processor", id).await?;
    sqlx::raw_sql(r#"
        CREATE FUNCTION pad_native_start_header() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF NEW.workflow_name = 'code-agent-input-processor' AND NEW.run_id = 'preserved-on-budget' THEN
                NEW.header := NEW.header || jsonb_build_object('padding', repeat('x', 9 * 1024 * 1024));
            END IF;
            RETURN NEW;
        END; $$;
        CREATE TRIGGER pad_native_start_header
        BEFORE INSERT OR UPDATE ON public.scarlett_workflow_runs
        FOR EACH ROW EXECUTE FUNCTION pad_native_start_header()
    "#).execute(&pool).await?;
    let failure = request(
        &mounted,
        Method::POST,
        &start,
        Body::from(r#"{"inputData":{"replacement":true}}"#),
        StatusCode::PAYLOAD_TOO_LARGE,
    )
    .await?;
    assert_eq!(
        failure,
        json!({"error":"Workflow snapshot exceeds the run read budget"})
    );
    assert_v2_only(&pool, "code-agent-input-processor", id).await?;
    assert_eq!(get(&mounted, &detail).await?, before);
    assert_eq!(
        v2_storage(&pool, "code-agent-input-processor", id).await?,
        before_storage
    );
    Ok(())
}

#[tokio::test]
async fn start_accepts_snapshot_at_detail_byte_limit_with_existing_resource_id() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    // Start runs a pending run once, so a finished run with an id of the same length gives the
    // sizes, and the limit is then set on runs that are still pending.
    let probe = "snapshot-at-read-probe";
    let id = "snapshot-at-read-limit";
    let refused_id = "snapshot-at-read-extra";
    let body = json!({"inputData":{"extra":"x".repeat(8192)}});
    create_and_start(
        &mounted,
        &format!("{OUTPUT}/start?runId={probe}"),
        body.clone(),
    )
    .await?;
    assert_v2_only(&pool, OUTPUT_WORKFLOW, probe).await?;
    let (resource_bytes, header_bytes, entry_bytes, state_bytes): (i32, i64, i64, i64) = sqlx::query_as(
        r#"WITH sizes AS (
               SELECT CASE WHEN pg_column_size(r.header) > $3::bigint THEN pg_column_size(r.header)::bigint
                           ELSE octet_length(r.header::text)::bigint END AS header_bytes,
                      COALESCE((
                          SELECT sum(CASE WHEN pg_column_size(e.payload) > $3::bigint THEN pg_column_size(e.payload)::bigint
                                          ELSE COALESCE(octet_length(e.payload::text), 0)::bigint END
                                     + COALESCE(octet_length(e.step_id), 0))
                          FROM public.scarlett_workflow_run_entries e
                          WHERE e.workflow_name = r.workflow_name AND e.run_id = r.run_id
                      ), 0)::bigint AS entry_bytes,
                      COALESCE((
                          SELECT sum(CASE WHEN pg_column_size(e.payload) > $3::bigint THEN pg_column_size(e.payload)::bigint
                                          ELSE COALESCE(octet_length(e.payload::text), 0)::bigint END
                                     + COALESCE(octet_length(e.step_id), 0))
                          FROM public.scarlett_workflow_run_entries e
                          WHERE e.workflow_name = r.workflow_name AND e.run_id = r.run_id
                            AND e.kind NOT IN ('step', 'step-patch')
                      ), 0)::bigint AS state_bytes
               FROM public.scarlett_workflow_runs r WHERE r.workflow_name = $1 AND r.run_id = $2
           )
           SELECT ($3::bigint - header_bytes - entry_bytes - state_bytes)::int,
                  header_bytes, entry_bytes, state_bytes FROM sizes"#,
    )
    .bind(OUTPUT_WORKFLOW)
    .bind(probe)
    .bind(MAX_WORKFLOW_RUN_DETAIL_BYTES)
    .fetch_one(&pool)
    .await?;
    for pending in [id, refused_id] {
        post(
            &mounted,
            &format!("{OUTPUT}/create-run?runId={pending}"),
            json!({}),
        )
        .await?;
        sqlx::query(
            r#"UPDATE public.scarlett_workflow_runs SET "resourceId" = repeat('r', $3)
               WHERE workflow_name = $1 AND run_id = $2"#,
        )
        .bind(OUTPUT_WORKFLOW)
        .bind(pending)
        .bind(resource_bytes)
        .execute(&pool)
        .await?;
    }

    let path = format!("{OUTPUT}/start?runId={id}");
    let prior_storage = v2_storage(&pool, OUTPUT_WORKFLOW, id).await?;
    assert_eq!(
        post(&mounted, &path, body.clone()).await?,
        json!({"message":"Workflow run started"}),
    );
    assert_v2_only(&pool, OUTPUT_WORKFLOW, id).await?;
    let detail = read_v2_workflow_run_detail(&pool, OUTPUT_WORKFLOW, id)
        .await?
        .ok_or("start at the byte limit was not readable")?;
    assert_eq!(detail.snapshot["value"], json!({}));
    assert_eq!(
        detail.resource_id.as_ref().map(String::len),
        Some(resource_bytes as usize)
    );
    assert_eq!(
        header_bytes + entry_bytes + state_bytes + i64::from(resource_bytes),
        MAX_WORKFLOW_RUN_DETAIL_BYTES
    );
    assert_eq!(
        prior_storage["run"]["resourceId"],
        json!("r".repeat(resource_bytes as usize))
    );
    assert_v2_only(&pool, OUTPUT_WORKFLOW, id).await?;
    drop(detail);
    let snapshot = get(&mounted, &format!("{OUTPUT}/runs/{id}")).await?;
    assert!(snapshot.get("initialState").is_none());
    assert_eq!(
        snapshot["resourceId"].as_str().map(str::len),
        Some(resource_bytes as usize)
    );

    let before = read_v2_workflow_run_detail(&pool, OUTPUT_WORKFLOW, refused_id)
        .await?
        .ok_or("pending run below the byte limit was not readable")?;
    let before_storage = v2_storage(&pool, OUTPUT_WORKFLOW, refused_id).await?;
    let mut too_large = body;
    too_large["initialState"] = json!({"extra":"x".repeat(2048)});
    let failure = request(
        &mounted,
        Method::POST,
        &format!("{OUTPUT}/start?runId={refused_id}"),
        Body::from(too_large.to_string()),
        StatusCode::PAYLOAD_TOO_LARGE,
    )
    .await?;
    assert_eq!(
        failure,
        json!({"error":"Workflow snapshot exceeds the run read budget"})
    );
    assert_eq!(
        v2_storage(&pool, OUTPUT_WORKFLOW, refused_id).await?,
        before_storage
    );
    assert_v2_only(&pool, OUTPUT_WORKFLOW, refused_id).await?;
    let after = read_v2_workflow_run_detail(&pool, OUTPUT_WORKFLOW, refused_id)
        .await?
        .ok_or("refused start left an unreadable run")?;
    assert_eq!(after.snapshot, before.snapshot);
    assert_eq!(after.resource_id, before.resource_id);
    assert_eq!(
        after.resource_id.as_ref().map(String::len),
        Some(resource_bytes as usize)
    );
    Ok(())
}

#[tokio::test]
async fn start_refuses_to_shadow_a_foreign_v2_run() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    let id = "journal-backed-output";
    JournalWrite::Checkpoint.execute(&pool, id).await?;
    let detail = format!("{OUTPUT}/runs/{id}");
    assert_v2_only(&pool, OUTPUT_WORKFLOW, id).await?;

    let before = get(&mounted, &detail).await?;
    assert_eq!(before["result"], json!({"journal":true}));
    let before_storage = v2_storage(&pool, OUTPUT_WORKFLOW, id).await?;
    for route in ["start"] {
        let start = format!("{OUTPUT}/{route}?runId={id}");
        request_bytes(
            &mounted,
            Method::POST,
            &start,
            Body::from(r#"{"inputData":{}}"#),
            StatusCode::CONFLICT,
        )
        .await?;
    }
    assert_eq!(get(&mounted, &detail).await?, before);
    assert_eq!(
        v2_storage(&pool, OUTPUT_WORKFLOW, id).await?,
        before_storage
    );
    let list = get(&mounted, &format!("{OUTPUT}/runs?summary=true")).await?;
    assert_eq!(list["total"], 1);
    assert_eq!(list["runs"][0]["runId"], id);
    assert_eq!(list["runs"][0]["storageVersion"], 2);
    Ok(())
}

#[derive(Clone, Copy)]
enum JournalWrite {
    Append,
    Checkpoint,
}

impl JournalWrite {
    async fn execute(self, pool: &PgPool, id: &str) -> TestResult {
        let header = json!({"runId":id, "status":"success", "result":{"journal":true}});
        let steps = Map::new();
        match self {
            Self::Append => {
                append_workflow_run_entries(
                    pool,
                    WorkflowAppendRequest {
                        workflow_name: OUTPUT_WORKFLOW,
                        run_id: id,
                        header: Some(AppendHeader {
                            header: header.as_object().ok_or("missing journal header object")?,
                            resource_id: None,
                            thread_id: None,
                        }),
                        steps: &steps,
                        step_patches: &Map::new(),
                        state: None,
                        state_patch: None,
                        request_context: None,
                        start_state_seq: None,
                        expected_status: None,
                        fence: None,
                    },
                )
                .await?
                .ok_or("journal append was not written")?;
            }
            Self::Checkpoint => {
                write_workflow_run_checkpoint(
                    pool,
                    WorkflowRunCheckpointRequest {
                        workflow_name: OUTPUT_WORKFLOW,
                        run_id: id,
                        resource_id: None,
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
                .ok_or("journal checkpoint was not written")?;
            }
        }
        Ok(())
    }
}

async fn pause_after_insert(pool: &PgPool, table: &str) -> TestResult {
    sqlx::raw_sql(&format!(
        "CREATE FUNCTION pause_workflow_insert() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             PERFORM pg_advisory_xact_lock(813, 48);
             RETURN NEW;
         END; $$;
         CREATE TRIGGER pause_workflow_insert AFTER INSERT ON {table}
         FOR EACH ROW EXECUTE FUNCTION pause_workflow_insert()"
    ))
    .execute(pool)
    .await?;
    Ok(())
}

async fn blocked_by(pool: &PgPool, blocker: i32) -> TestResult<i32> {
    Ok(timeout(Duration::from_secs(5), async {
        loop {
            let waiter = sqlx::query_scalar::<_, i32>(
                "SELECT pid FROM pg_stat_activity
                 WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid))",
            )
            .bind(blocker)
            .fetch_optional(pool)
            .await?;
            if let Some(waiter) = waiter {
                return Ok::<_, sqlx::Error>(waiter);
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await??)
}

async fn ordered_writes<A, B>(
    pool: &PgPool,
    first: impl Future<Output = TestResult<A>>,
    second: impl Future<Output = TestResult<B>>,
) -> TestResult<(A, B)> {
    let mut gate = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(813, 48)")
        .execute(&mut *gate)
        .await?;
    let gate_pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
        .fetch_one(&mut *gate)
        .await?;
    tokio::pin!(first, second);
    let first_pid = tokio::select! {
        result = &mut first => { result?; return Err("first write did not wait after insert".into()); }
        pid = blocked_by(pool, gate_pid) => pid?,
    };
    tokio::select! {
        result = &mut second => { result?; return Err("second write did not wait for the first transaction".into()); }
        pid = blocked_by(pool, first_pid) => { pid?; }
    }
    gate.commit().await?;
    timeout(Duration::from_secs(5), async {
        tokio::try_join!(first, second)
    })
    .await?
}

#[tokio::test]
async fn journal_insert_in_flight_wins_over_native_start() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    pause_after_insert(&pool, "public.scarlett_workflow_runs").await?;
    for (writer, id) in [
        (JournalWrite::Append, "append-first"),
        (JournalWrite::Checkpoint, "checkpoint-first"),
    ] {
        let start = format!("{OUTPUT}/start?runId={id}");
        let (_, _) = ordered_writes(&pool, writer.execute(&pool, id), async {
            request_bytes(
                &mounted,
                Method::POST,
                &start,
                Body::from(r#"{"inputData":{}}"#),
                StatusCode::CONFLICT,
            )
            .await?;
            Ok(())
        })
        .await?;
        let detail = get(&mounted, &format!("{OUTPUT}/runs/{id}")).await?;
        assert_eq!(detail["result"], json!({"journal":true}));
        assert_v2_row_count(&pool, OUTPUT_WORKFLOW, id, 1).await?;
        assert_eq!(
            v2_storage(&pool, OUTPUT_WORKFLOW, id).await?["run"]["header"]["result"],
            json!({"journal":true})
        );
    }
    Ok(())
}

#[tokio::test]
async fn native_start_in_flight_preserves_native_run_during_journal_append() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    pause_after_insert(&pool, "public.scarlett_workflow_runs").await?;
    let id = "start-first";
    let start = format!("{OUTPUT}/start?runId={id}");
    let (started, loser) = ordered_writes(
        &pool,
        create_and_start(&mounted, &start, json!({"inputData":{}})),
        async { Ok(JournalWrite::Append.execute(&pool, id).await) },
    )
    .await?;
    assert_eq!(
        loser
            .expect_err("foreign append must not modify a native processor")
            .to_string(),
        "journal append was not written"
    );
    assert_eq!(started["result"], json!({}));
    let run_path = format!("{OUTPUT}/runs/{id}");
    let before = get(&mounted, &run_path).await?;
    assert_eq!(before["status"], "success");
    assert_eq!(before["payload"], json!({}));
    assert_eq!(before["result"], started["result"]);
    let after = get(&mounted, &run_path).await?;
    assert_v2_row_count(&pool, OUTPUT_WORKFLOW, id, 1).await?;
    assert_eq!(
        after["result"], started["result"],
        "foreign journal append must not replace the native result"
    );
    assert_eq!(after["status"], "success");
    assert_eq!(after["payload"], json!({}));
    assert_v2_only(&pool, OUTPUT_WORKFLOW, id).await?;
    let native_storage = v2_storage(&pool, OUTPUT_WORKFLOW, id).await?;
    assert_eq!(native_storage["run"]["header"]["result"], started["result"]);
    let list = get(&mounted, &format!("{OUTPUT}/runs")).await?;
    assert_eq!(list["total"], 1, "both writers share one V2 run identity");
    let runs = list["runs"].as_array().ok_or("missing runs")?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["runId"], id);
    assert_eq!(runs[0]["storageVersion"], 2);
    assert_eq!(runs[0]["snapshot"]["result"], started["result"]);
    Ok(())
}

#[tokio::test]
async fn start_write_failure_leaves_previous_v2_run_untouched() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    let id = "retained-after-write-failure";
    let start = format!("{OUTPUT}/start?runId={id}");
    let detail = format!("{OUTPUT}/runs/{id}");
    post(
        &mounted,
        &format!("{OUTPUT}/create-run?runId={id}"),
        json!({"resourceId":"original-owner"}),
    )
    .await?;
    let before = get(&mounted, &detail).await?;
    assert_eq!(before["status"], "pending");
    assert_v2_only(&pool, OUTPUT_WORKFLOW, id).await?;
    let before_storage = v2_storage(&pool, OUTPUT_WORKFLOW, id).await?;
    sqlx::query("ALTER TABLE public.scarlett_workflow_runs ADD CHECK (status <> 'failed')")
        .execute(&pool)
        .await?;

    for route in [&start] {
        assert_v2_only(&pool, OUTPUT_WORKFLOW, id).await?;
        let failed = request(
            &mounted,
            Method::POST,
            route,
            Body::from(r#"{"resourceId":"new-owner"}"#),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
        .await?;
        assert_eq!(failed, json!({"error":"Error starting workflow run"}));
        assert_eq!(get(&mounted, &detail).await?, before);
        assert_eq!(
            v2_storage(&pool, OUTPUT_WORKFLOW, id).await?,
            before_storage
        );
    }
    Ok(())
}
