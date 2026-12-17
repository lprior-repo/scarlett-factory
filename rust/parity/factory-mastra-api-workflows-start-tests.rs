use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    http::{Method, Request, StatusCode},
};
use mastra_pg::{
    workflow_append::{AppendHeader, WorkflowAppendRequest, append_workflow_run_entries},
    workflow_run_checkpoints::{WorkflowRunCheckpointRequest, write_workflow_run_checkpoint},
    workflow_snapshot_compat::{MAX_WORKFLOW_RUN_DETAIL_BYTES, read_workflow_run_detail},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::{error::Error, future::Future, sync::Arc, time::Duration};
use tokio::{
    sync::{Notify, watch},
    time::{sleep, timeout},
};
use tower::ServiceExt;

const INPUT: &str = "/api/workflows/code-agent-input-processor";
const OUTPUT: &str = "/api/workflows/code-agent-output-processor";
const OUTPUT_WORKFLOW: &str = "code-agent-output-processor";

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn router(url: &str) -> (PgPool, Router) {
    let storage = crate::units::factory_mastra_api_agent_controller::test_support::storage_at(url);
    let pool = storage.pool.clone();
    let (_stop, stopped) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(pool.clone(), stopped);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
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
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("content-type", "application/json")
        .body(body)?;
    let response = router.clone().oneshot(req).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    assert_eq!(status, expected, "{path}: {}", String::from_utf8_lossy(&bytes));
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

async fn post(router: &Router, path: &str, body: Value) -> TestResult<Value> {
    request(router, Method::POST, path, Body::from(body.to_string()), StatusCode::OK).await
}

async fn get(router: &Router, path: &str) -> TestResult<Value> {
    request(router, Method::GET, path, Body::empty(), StatusCode::OK).await
}

#[tokio::test]
async fn start_async_persists_processor_result_for_detail_and_list() -> TestResult {
    let (db, _pool, mounted) = mounted().await?;
    let input = json!({"phase":"outputStep","messages":[],"systemMessages":[],"stepNumber":7});
    let state = json!({"start":"state"});
    let started = post(&mounted, &format!("{OUTPUT}/start-async?runId=started-output"), json!({
        "inputData":input, "initialState":state, "resourceId":"output-owner",
        "requestContext":{"tag":"ctx", "mastra__authToken":"do-not-persist"}
    })).await?;
    assert_eq!(started["runId"], "started-output");
    assert_eq!(started["status"], "success");
    assert_eq!(started["result"]["messageList"]["messages"], json!([]));
    assert_eq!(started["result"]["stepNumber"], 7);

    let (_fresh_pool, fresh) = router(&db.url());
    let detail = get(&fresh, &format!("{OUTPUT}/runs/started-output")).await?;
    assert_eq!(detail["runId"], "started-output");
    assert_eq!(detail["workflowName"], "code-agent-output-processor");
    assert_eq!(detail["resourceId"], "output-owner");
    assert_eq!(detail["initialState"], state);
    assert_eq!(detail["status"], "success");
    assert_eq!(detail["payload"], input);
    assert_eq!(detail["result"], started["result"]);
    assert_eq!(detail["steps"]["processor:cyber-refusal-handler"]["status"], "success");
    assert_eq!(detail["steps"]["processor:factory-reply-credential"]["output"], detail["result"]);
    assert_eq!(detail["steps"].as_object().map(serde_json::Map::len), Some(2));
    assert_eq!(detail["serializedStepGraph"][1]["step"]["id"], "processor:factory-reply-credential");

    let list = get(&fresh, &format!("{OUTPUT}/runs?status=success&resourceId=output-owner")).await?;
    assert_eq!(list["total"], 1);
    let run = &list["runs"][0];
    assert_eq!(run["runId"], "started-output");
    assert_eq!(run["snapshot"]["context"]["input"], input);
    assert_eq!(run["snapshot"]["context"]["processor:factory-reply-credential"]["status"], "success");
    assert_eq!(run["snapshot"]["requestContext"], json!({"tag":"ctx"}));
    Ok(())
}

#[tokio::test]
async fn start_acknowledges_only_after_processor_result_is_observable() -> TestResult {
    let (db, _pool, mounted) = mounted().await?;
    let path = format!("{INPUT}/start?runId=prepared-input");
    let missing = request(&mounted, Method::POST, &path, Body::from("{}"), StatusCode::NOT_FOUND).await?;
    assert_eq!(missing, json!({"error":"Workflow run not found"}));
    let created = post(&mounted, &format!("{INPUT}/create-run?runId=prepared-input"), json!({})).await?;
    assert_eq!(created, json!({"runId":"prepared-input"}));
    let invalid = request(
        &mounted,
        Method::POST,
        &path,
        Body::from("[]"),
        StatusCode::BAD_REQUEST,
    )
    .await?;
    assert_eq!(invalid["error"], "Invalid request body");
    let input = json!({"phase":"input", "messages":[], "systemMessages":[{"role":"system", "content":"caller message"}]});
    let ack = post(&mounted, &path, json!({"inputData":input})).await?;
    assert_eq!(ack, json!({"message":"Workflow run started"}));

    let (_fresh_pool, fresh) = router(&db.url());
    let detail = get(&fresh, &format!("{INPUT}/runs/prepared-input")).await?;
    assert_eq!(detail["status"], "success");
    assert_eq!(detail["payload"], input);
    assert_eq!(detail["result"]["systemMessages"][0]["content"], "caller message");
    assert_eq!(detail["result"]["systemMessages"][1]["role"], "system");
    assert!(detail["result"]["systemMessages"][1]["content"]
        .as_str()
        .is_some_and(|notice| notice.starts_with("Task list state may appear in the conversation")));
    assert_eq!(detail["steps"]["processor:mastracode-account-start-notice"]["status"], "success");
    Ok(())
}

#[tokio::test]
async fn started_run_keeps_terminal_contract_across_mounted_consumers() -> TestResult {
    let (db, _pool, mounted) = mounted().await?;
    let run_id = "started-terminal-output";
    let input = json!({"phase":"outputStep", "messages":[], "stepNumber":17});
    let started = post(
        &mounted,
        &format!("{OUTPUT}/start-async?runId={run_id}"),
        json!({"inputData":input}),
    )
    .await?;
    assert_eq!(started["runId"], run_id);
    assert_eq!(started["input"], input);
    assert_eq!(started["status"], "success");
    assert_eq!(started["result"]["stepNumber"], 17);
    assert_eq!(started["result"]["messageList"]["messages"], json!([]));

    let (_fresh_pool, fresh) = router(&db.url());
    let run = format!("{OUTPUT}/runs/{run_id}");
    let before = get(&fresh, &run).await?;
    assert_eq!(before["status"], "success");
    assert_eq!(before["payload"], input);
    assert_eq!(before["result"], started["result"]);
    let path = |route| format!("{OUTPUT}/{route}?runId={run_id}");
    assert_eq!(
        request(
            &fresh,
            Method::POST,
            &path("resume-async"),
            Body::from("{}"),
            StatusCode::CONFLICT,
        )
        .await?,
        json!({"code":"WORKFLOW_RUN_NOT_SUSPENDED","error":"This workflow run was not suspended"}),
    );
    let stream = request_bytes(
        &fresh,
        Method::POST,
        &path("resume-stream"),
        Body::from("{}"),
        StatusCode::OK,
    )
    .await?;
    let events = stream
        .strip_suffix(&[0x1e])
        .ok_or("missing stream record terminator")?
        .split(|byte| *byte == 0x1e)
        .map(serde_json::from_slice::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let [start, finish] = events.as_slice() else {
        return Err("terminal resume should only emit start and finish".into());
    };
    assert_eq!(start["type"], "workflow-start");
    assert_eq!(finish["type"], "workflow-finish");
    assert_eq!(finish["payload"]["workflowStatus"], "failed");
    let error = &finish["payload"]["metadata"]["error"];
    assert_eq!(error["code"], "WORKFLOW_RUN_NOT_SUSPENDED");
    assert_eq!(
        error["details"],
        json!({"workflowId":OUTPUT_WORKFLOW,"runId":run_id,"status":"success"}),
    );
    assert_eq!(
        post(&fresh, &path("restart-async"), json!({})).await?,
        json!({
            "runId":run_id, "status":"success", "input":input,
            "steps":{"input":input}, "result":started["result"],
        }),
    );
    assert_eq!(
        post(&fresh, &format!("{run}/cancel"), json!({})).await?,
        json!({"message":"Workflow run cancelled"}),
    );
    assert_eq!(get(&fresh, &run).await?, before);
    assert_eq!(
        request(
            &fresh,
            Method::POST,
            &path("stream"),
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
        request(&fresh, Method::GET, &run, Body::empty(), StatusCode::NOT_FOUND).await?,
        json!({"error":"Workflow run not found"}),
    );
    Ok(())
}

#[tokio::test]
async fn repeated_starts_replace_existing_outcome_without_changing_identity() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    let start = format!("{INPUT}/start-async?runId=shared-start-id");
    let detail_path = format!("{INPUT}/runs/shared-start-id");
    post(&mounted, &start, json!({"inputData":{}, "initialState":{"old":true}, "resourceId":"original-owner"})).await?;
    post(&mounted, &format!("{OUTPUT}/start-async?runId=shared-start-id"), json!({"inputData":{}})).await?;
    sqlx::query(r#"UPDATE public.mastra_workflow_snapshot SET
        "createdAt" = '2024-05-01 02:03:04', "createdAtZ" = '2024-05-01 02:03:04Z',
        "updatedAt" = '2024-05-01 02:03:04', "updatedAtZ" = '2024-05-01 02:03:04Z'
        WHERE workflow_name = 'code-agent-input-processor' AND run_id = 'shared-start-id'"#)
        .execute(&pool).await?;

    let bad = json!({"phase":"input", "messages":[], "messageList":{}});
    let failure = json!({"message":"checkedMessageList.makeMessageSourceChecker is not a function", "name":"TypeError"});
    let failed = post(&mounted, &start, json!({"inputData":bad})).await?;
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["error"], failure);
    let detail = get(&mounted, &detail_path).await?;
    assert_eq!(detail["resourceId"], "original-owner");
    assert_eq!(detail["createdAt"], "2024-05-01T02:03:04.000Z");
    assert_ne!(detail["createdAt"], detail["updatedAt"]);
    assert_eq!(detail["status"], "failed");
    assert_eq!(detail["payload"], bad);
    assert_eq!(detail["error"], failure);
    assert_eq!(detail["steps"]["processor:task-state"]["error"], failure);
    assert!(detail["steps"].get("processor:goal-state").is_none());
    assert!(detail.get("result").is_none());
    assert!(detail.get("initialState").is_none());

    let ack = post(&mounted, &format!("{INPUT}/start?runId=shared-start-id"), json!({
        "inputData":{}, "initialState":{"new":true}, "resourceId":"ignored-by-start"
    })).await?;
    assert_eq!(ack, json!({"message":"Workflow run started"}));
    let detail = get(&mounted, &detail_path).await?;
    assert_eq!(detail["createdAt"], "2024-05-01T02:03:04.000Z");
    assert_eq!(detail["resourceId"], "original-owner");
    assert_eq!(detail["status"], "success");
    assert_eq!(detail["result"], json!({}));
    assert_eq!(detail["initialState"], json!({"new":true}));
    assert!(detail.get("error").is_none());
    let list = get(&mounted, &format!("{INPUT}/runs?summary=true")).await?;
    assert_eq!(list["total"], 1);
    assert_eq!(list["runs"][0]["runId"], "shared-start-id");
    let other = get(&mounted, &format!("{OUTPUT}/runs/shared-start-id")).await?;
    assert_eq!(other["status"], "success");
    assert!(other["steps"].get("processor:factory-reply-credential").is_some());
    Ok(())
}

#[tokio::test]
async fn start_async_generates_run_id_and_invalid_body_does_not_create_a_run() -> TestResult {
    let (_db, _pool, mounted) = mounted().await?;
    let invalid = request(
        &mounted, Method::POST, &format!("{OUTPUT}/start-async?runId=invalid-start"),
        Body::from("[]"), StatusCode::BAD_REQUEST,
    ).await?;
    assert_eq!(invalid["error"], "Invalid request body");
    let missing = request(
        &mounted, Method::POST, &format!("{OUTPUT}/start?runId=invalid-start"),
        Body::from("{}"), StatusCode::NOT_FOUND,
    ).await?;
    assert_eq!(missing, json!({"error":"Workflow run not found"}));
    let result = request(
        &mounted,
        Method::POST,
        &format!("{OUTPUT}/start-async"),
        Body::empty(),
        StatusCode::OK,
    )
    .await?;
    let run_id = result["runId"].as_str().ok_or("missing generated run ID")?;
    uuid::Uuid::parse_str(run_id)?;
    let detail = get(&mounted, &format!("{OUTPUT}/runs/{run_id}")).await?;
    assert_eq!(detail["runId"], run_id);
    assert_eq!(detail["status"], "failed");
    assert_eq!(detail["error"]["name"], "TypeError");
    Ok(())
}

#[tokio::test]
async fn oversized_terminal_snapshot_does_not_replace_existing_run() -> TestResult {
    let (_db, _pool, mounted) = mounted().await?;
    let id = "preserved-on-budget";
    let start = format!("{INPUT}/start-async?runId={id}");
    let detail = format!("{INPUT}/runs/{id}");
    post(&mounted, &start, json!({"inputData":{"previous":true}})).await?;
    let before = get(&mounted, &detail).await?;
    let body = json!({"inputData":{"phase":"input", "messages":[], "systemMessages":[], "extra":"x".repeat(900_000)}});
    let failure = request(
        &mounted, Method::POST, &start, Body::from(body.to_string()), StatusCode::PAYLOAD_TOO_LARGE,
    ).await?;
    assert_eq!(failure, json!({"error":"Workflow snapshot exceeds the run read budget"}));
    assert_eq!(get(&mounted, &detail).await?, before);
    Ok(())
}

#[tokio::test]
async fn start_accepts_snapshot_at_detail_byte_limit_with_existing_resource_id() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    let id = "snapshot-at-read-limit";
    let body = json!({"inputData":{"extra":"x".repeat(8192)}});
    post(
        &mounted,
        &format!("{OUTPUT}/start-async?runId={id}"),
        body.clone(),
    ).await?;
    sqlx::query(
        r#"UPDATE public.mastra_workflow_snapshot
           SET "resourceId" = repeat('r', $3 - octet_length(snapshot::text))
           WHERE workflow_name = $1 AND run_id = $2"#,
    )
    .bind(OUTPUT_WORKFLOW)
    .bind(id)
    .bind(i32::try_from(MAX_WORKFLOW_RUN_DETAIL_BYTES)?)
    .execute(&pool)
    .await?;

    let path = format!("{OUTPUT}/start?runId={id}");
    assert_eq!(
        post(&mounted, &path, body.clone()).await?,
        json!({"message":"Workflow run started"}),
    );
    let mut too_large = body;
    too_large["initialState"] = json!({"extra":"over the limit"});
    let failure = request(
        &mounted, Method::POST, &path, Body::from(too_large.to_string()), StatusCode::PAYLOAD_TOO_LARGE,
    ).await?;
    assert_eq!(failure, json!({"error":"Workflow snapshot exceeds the run read budget"}));
    let detail = read_workflow_run_detail(&pool, OUTPUT_WORKFLOW, id)
        .await?
        .ok_or("start at the byte limit was not readable")?;
    assert_eq!(detail.snapshot["value"], json!({}));
    Ok(())
}

#[tokio::test]
async fn start_refuses_to_shadow_an_existing_journal_run() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    let id = "journal-backed-output";
    JournalWrite::Checkpoint.execute(&pool, id).await?;
    let detail = format!("{OUTPUT}/runs/{id}");
    let before = get(&mounted, &detail).await?;
    assert_eq!(before["result"], json!({"journal":true}));
    for route in ["start", "start-async"] {
        let start = format!("{OUTPUT}/{route}?runId={id}");
        let failure = request(
            &mounted, Method::POST, &start, Body::from(r#"{"inputData":{}}"#), StatusCode::CONFLICT,
        ).await?;
        assert_eq!(failure, json!({"error":"Native workflow start does not support journal-backed runs"}));
    }
    assert_eq!(get(&mounted, &detail).await?, before);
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
                append_workflow_run_entries(pool, WorkflowAppendRequest {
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
                }).await?.ok_or("journal append was not written")?;
            }
            Self::Checkpoint => {
                write_workflow_run_checkpoint(pool, WorkflowRunCheckpointRequest {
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
                }).await?.ok_or("journal checkpoint was not written")?;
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
    )).execute(pool).await?;
    Ok(())
}

async fn blocked_by(pool: &PgPool, blocker: i32) -> TestResult<i32> {
    Ok(timeout(Duration::from_secs(5), async {
        loop {
            let waiter = sqlx::query_scalar::<_, i32>(
                "SELECT pid FROM pg_stat_activity
                 WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid))",
            ).bind(blocker).fetch_optional(pool).await?;
            if let Some(waiter) = waiter {
                return Ok::<_, sqlx::Error>(waiter);
            }
            sleep(Duration::from_millis(10)).await;
        }
    }).await??)
}

async fn ordered_writes<A, B>(
    pool: &PgPool,
    first: impl Future<Output = TestResult<A>>,
    second: impl Future<Output = TestResult<B>>,
) -> TestResult<(A, B)> {
    let mut gate = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(813, 48)").execute(&mut *gate).await?;
    let gate_pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()").fetch_one(&mut *gate).await?;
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
    timeout(Duration::from_secs(5), async { tokio::try_join!(first, second) }).await?
}

#[tokio::test]
async fn journal_insert_in_flight_wins_over_native_start() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    pause_after_insert(&pool, "public.mastra_workflow_runs").await?;
    for (writer, id) in [
        (JournalWrite::Append, "append-first"),
        (JournalWrite::Checkpoint, "checkpoint-first"),
    ] {
        let start = format!("{OUTPUT}/start-async?runId={id}");
        let (_, failure) = ordered_writes(
            &pool,
            writer.execute(&pool, id),
            request(
                &mounted,
                Method::POST,
                &start,
                Body::from(r#"{"inputData":{}}"#),
                StatusCode::CONFLICT,
            ),
        ).await?;
        assert_eq!(failure, json!({"error":"Native workflow start does not support journal-backed runs"}));
        let detail = get(&mounted, &format!("{OUTPUT}/runs/{id}")).await?;
        assert_eq!(detail["result"], json!({"journal":true}));
        let legacy_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM public.mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2)",
        ).bind(OUTPUT_WORKFLOW).bind(id).fetch_one(&pool).await?;
        assert!(!legacy_exists, "native start must not leave a v1 snapshot for {id}");
    }
    Ok(())
}

#[tokio::test]
async fn native_start_in_flight_commits_before_later_journal_write() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    pause_after_insert(&pool, "public.mastra_workflow_snapshot").await?;
    let id = "start-first";
    let start = format!("{OUTPUT}/start-async?runId={id}");
    let (started, ()) = ordered_writes(
        &pool,
        post(&mounted, &start, json!({"inputData":{}})),
        JournalWrite::Append.execute(&pool, id),
    ).await?;
    assert_eq!(started["result"], json!({}));
    for route in ["start", "start-async"] {
        let failure = request(
            &mounted,
            Method::POST,
            &format!("{OUTPUT}/{route}?runId={id}"),
            Body::empty(),
            StatusCode::CONFLICT,
        ).await?;
        assert_eq!(failure, json!({"error":"Native workflow start does not support journal-backed runs"}));
    }
    let list = get(&mounted, &format!("{OUTPUT}/runs")).await?;
    assert_eq!(list["total"], 2);
    let runs = list["runs"].as_array().ok_or("missing runs")?;
    let legacy = runs.iter()
        .find(|run| run.get("storageVersion").is_none())
        .ok_or("native snapshot was not retained")?;
    let journal = runs.iter()
        .find(|run| run["storageVersion"] == 2)
        .ok_or("later journal write was not retained")?;
    assert_eq!(legacy["runId"], id);
    assert_eq!(legacy["snapshot"]["result"], json!({}));
    assert_eq!(journal["runId"], id);
    assert_eq!(journal["snapshot"]["result"], json!({"journal":true}));
    Ok(())
}

#[tokio::test]
async fn start_write_failure_leaves_previous_snapshot_untouched() -> TestResult {
    let (_db, pool, mounted) = mounted().await?;
    let id = "retained-after-write-failure";
    let start = format!("{OUTPUT}/start-async?runId={id}");
    let detail = format!("{OUTPUT}/runs/{id}");
    post(&mounted, &start, json!({"inputData":{"previous":true}, "resourceId":"original-owner"})).await?;
    let before = get(&mounted, &detail).await?;
    sqlx::query("ALTER TABLE public.mastra_workflow_snapshot ADD CHECK (snapshot->>'status' <> 'failed')")
        .execute(&pool).await?;

    for route in [&start, &format!("{OUTPUT}/start?runId={id}")] {
        let failed = request(
            &mounted, Method::POST, route, Body::from(r#"{"resourceId":"new-owner"}"#),
            StatusCode::INTERNAL_SERVER_ERROR,
        ).await?;
        assert_eq!(failed, json!({"error":"Error starting workflow run"}));
        assert_eq!(get(&mounted, &detail).await?, before);
    }
    Ok(())
}
