use super::super::managed::merged_request_context;
use super::*;
use std::{error::Error, sync::Arc, time::Duration};
use tokio::{sync::watch, task::JoinHandle, time::timeout};

#[path = "datasets-controller-trial-tests.rs"]
mod controller_trials;

#[path = "datasets-experiment-await-tests.rs"]
mod completion;

const EXPERIMENT_PATH: &str = "/api/datasets/ds/experiments/managed";
const TARGET_ID: &str = "code-agent-output-processor";

const WAIT: Duration = Duration::from_secs(5);

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

struct Worker {
    stop: watch::Sender<bool>,
    task: Option<JoinHandle<u64>>,
}

impl Worker {
    fn start(pool: &PgPool) -> Self {
        Self::start_with_hook(pool, None)
    }

    fn start_with_hook(
        pool: &PgPool,
        hook: Option<Arc<crate::units::datasets::managed::ManagedBeforeSettlement>>,
    ) -> Self {
        let mut project =
            crate::units::agent_controller::test_support::storage_at("postgres://localhost/unused");
        project.pool = pool.clone();
        let runtime = crate::units::datasets::managed::ManagedDatasetRuntime::new(project);
        Self::start_runtime(runtime, hook)
    }

    fn start_runtime(
        runtime: crate::units::datasets::managed::ManagedDatasetRuntime,
        hook: Option<Arc<crate::units::datasets::managed::ManagedBeforeSettlement>>,
    ) -> Self {
        let (stop, shutdown) = watch::channel(false);
        let task = match hook {
            Some(hook) => tokio::spawn(
                crate::units::datasets::managed::MANAGED_BEFORE_SETTLEMENT
                    .scope(hook, runtime.run(shutdown)),
            ),
            None => tokio::spawn(runtime.run(shutdown)),
        };
        Self {
            stop,
            task: Some(task),
        }
    }

    async fn stop(mut self) -> TestResult {
        self.stop.send_replace(true);
        let task = self.task.take().ok_or("managed worker is absent")?;
        timeout(WAIT, task).await??;
        Ok(())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn path_request(
    router: &Router,
    method: Method,
    path: &str,
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("x-scarlett-project", PROJECT_ID)
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn add_item(router: &Router, input: Value) -> TestResult<String> {
    let (status, item) = request(router, Method::POST, "", json!({"input":input})).await?;
    assert_eq!(status, StatusCode::OK, "{item}");
    Ok(item["id"]
        .as_str()
        .ok_or("dataset item ID is missing")?
        .to_owned())
}

async fn create_managed(router: &Router, body: Value) -> TestResult<(StatusCode, Value)> {
    path_request(router, Method::POST, "/api/datasets/ds/experiments", body).await
}

async fn experiment(router: &Router) -> TestResult<Value> {
    let (status, body) = path_request(router, Method::GET, EXPERIMENT_PATH, Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body)
}

async fn results(router: &Router) -> TestResult<Value> {
    let (status, body) = path_request(
        router,
        Method::GET,
        "/api/datasets/ds/experiments/managed/results",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body)
}

async fn wait_for_settlement(pool: &PgPool, experiment_id: &str, count: i64) -> TestResult {
    timeout(WAIT, async {
        loop {
            let settled: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM scarlett_dataset_run_jobs WHERE \"experimentId\"=$1 AND status IN ('succeeded','failed')",
            )
            .bind(experiment_id)
            .fetch_one(pool)
            .await?;
            if settled == count {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(())
}

async fn setup(db: &ReplayDb) -> TestResult<(Router, PgPool)> {
    let (router, pool) = mounted_fixture(db, true).await?;
    Ok((router, pool))
}

fn supported_output(step_number: i64) -> Value {
    json!({"phase":"outputStep","messages":[],"systemMessages":[],"stepNumber":step_number})
}

fn managed_body() -> Value {
    json!({
        "id":"managed",
        "name":"managed output run",
        "start":true,
        "targetType":"workflow",
        "targetId":TARGET_ID
    })
}

#[tokio::test]
async fn pending_managed_job_blocks_deleting_its_pinned_current_revision() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    let item = add_item(&router, supported_output(7)).await?;
    let (status, admitted) = create_managed(&router, managed_body()).await?;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_dataset_run_jobs WHERE \"experimentId\"='managed' AND status='pending'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(pending, 1);

    let (status, refused) =
        request(&router, Method::DELETE, &format!("/{item}"), Value::Null).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(
        refused["error"],
        "Dataset item is pinned by an active managed experiment"
    );
    let still_live: bool = sqlx::query_scalar(
        "SELECT NOT \"isDeleted\" FROM scarlett_dataset_items WHERE id=$1 AND \"validTo\" IS NULL",
    )
    .bind(&item)
    .fetch_one(&pool)
    .await?;
    assert!(
        still_live,
        "refused delete must not mark the revision deleted"
    );

    let worker = Worker::start(&pool);
    wait_for_settlement(&pool, "managed", 1).await?;
    let settled = experiment(&router).await?;
    assert_eq!(settled["status"], "completed");
    assert_eq!(settled["succeededCount"], 1);
    assert_eq!(settled["failedCount"], 0);
    worker.stop().await?;

    let (status, deleted) =
        request(&router, Method::DELETE, &format!("/{item}"), Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["success"], true);
    Ok(())
}

#[tokio::test]
async fn unsupported_managed_input_rejects_admission_atomically() -> TestResult {
    for (id, invalid_input) in [
        (
            "unsupported-messages",
            json!({"phase":"outputStep","messages":"not-an-array"}),
        ),
        (
            "unsupported-system",
            json!({"phase":"outputStep","messages":[],"systemMessages":false}),
        ),
        (
            "unsupported-target",
            json!({"phase":"inputStep","messages":[]}),
        ),
    ] {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let (router, pool) = setup(&db).await?;
        add_item(&router, supported_output(1)).await?;
        add_item(&router, invalid_input).await?;

        let mut body = managed_body();
        body["id"] = json!(id);
        let (status, response) = create_managed(&router, body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
        let experiments: i64 =
            sqlx::query_scalar("SELECT count(*) FROM scarlett_experiments WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await?;
        let jobs: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM scarlett_dataset_run_jobs WHERE \"experimentId\"=$1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        assert_eq!((experiments, jobs), (0, 0), "{id}");
    }
    Ok(())
}

#[tokio::test]
async fn manual_run_cannot_replace_managed_result() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    let item = add_item(&router, supported_output(7)).await?;
    let (status, admitted) = create_managed(&router, managed_body()).await?;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    let worker = Worker::start(&pool);
    wait_for_settlement(&pool, "managed", 1).await?;
    let before = results(&router).await?;
    let old_result = before["results"][0].clone();

    let (manual_status, manual) = path_request(
        &router,
        Method::POST,
        &format!("{EXPERIMENT_PATH}/items/{item}/run"),
        json!({"attempt":0}),
    )
    .await?;
    assert_eq!(manual_status, StatusCode::CONFLICT, "{manual}");
    assert_eq!(
        manual["error"],
        "Managed experiment item runs are owned by the durable worker"
    );
    let after = results(&router).await?;
    assert_eq!(after, before);
    assert_eq!(after["results"][0]["id"], old_result["id"]);
    assert_eq!(after["results"][0]["output"], old_result["output"]);
    worker.stop().await?;
    Ok(())
}

#[tokio::test]
async fn expired_managed_claim_is_fenced_while_replacement_settles() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    let item = add_item(&router, supported_output(19)).await?;
    let hook = Arc::new(crate::units::datasets::managed::ManagedBeforeSettlement::default());
    let claimed = hook.claimed.notified();
    tokio::pin!(claimed);
    claimed.as_mut().enable();
    let stale_worker = Worker::start_with_hook(&pool, Some(hook.clone()));
    let (status, admitted) = create_managed(&router, managed_body()).await?;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    timeout(WAIT, &mut claimed).await?;

    sqlx::query(
        r#"UPDATE scarlett_dataset_run_jobs
           SET "claimToken"='superseded-claim', "leaseUntil"=now()-interval '1 second'
           WHERE "experimentId"='managed' AND "itemId"=$1"#,
    )
    .bind(&item)
    .execute(&pool)
    .await?;
    let replacement_worker = Worker::start(&pool);
    wait_for_settlement(&pool, "managed", 1).await?;

    let replacement: (String, i32, Option<String>) = sqlx::query_as(
        r#"SELECT status,attempt,"claimToken" FROM scarlett_dataset_run_jobs
           WHERE "experimentId"='managed' AND "itemId"=$1"#,
    )
    .bind(&item)
    .fetch_one(&pool)
    .await?;
    assert_eq!(replacement.0, "succeeded");
    assert_eq!(replacement.1, 2);
    assert_eq!(replacement.2, None);
    let before = results(&router).await?;
    let stale_settlement = hook.settled.notified();
    tokio::pin!(stale_settlement);
    stale_settlement.as_mut().enable();
    hook.resume.notify_one();
    timeout(WAIT, &mut stale_settlement).await?;
    let after = results(&router).await?;
    assert_eq!(after, before, "stale worker replaced the new claim result");
    let settled = experiment(&router).await?;
    assert_eq!(settled["status"], "completed");
    assert_eq!(settled["succeededCount"], 1);
    assert_eq!(settled["failedCount"], 0);

    stale_worker.stop().await?;
    replacement_worker.stop().await?;
    Ok(())
}

#[tokio::test]
async fn expired_managed_claim_is_reclaimed_after_runtime_restart() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    let item = add_item(&router, supported_output(19)).await?;
    let (status, admitted) = create_managed(&router, managed_body()).await?;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    sqlx::query(
        r#"UPDATE scarlett_dataset_run_jobs
           SET status='running', attempt=1, "claimToken"='dead-worker',
               "leaseUntil"=now()-interval '1 second'
           WHERE "experimentId"='managed' AND "itemId"=$1"#,
    )
    .bind(&item)
    .execute(&pool)
    .await?;

    pool.close().await;
    let reopened_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect(&db.url())
        .await?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    storage.pool = reopened_pool.clone();
    let reopened_router = crate::units::test_app(storage);
    let restarted_worker = Worker::start(&reopened_pool);
    wait_for_settlement(&reopened_pool, "managed", 1).await?;

    let job: (String, i32, Option<String>) = sqlx::query_as(
        r#"SELECT status,attempt,"claimToken" FROM scarlett_dataset_run_jobs
           WHERE "experimentId"='managed' AND "itemId"=$1"#,
    )
    .bind(&item)
    .fetch_one(&reopened_pool)
    .await?;
    assert_eq!(job, ("succeeded".to_owned(), 2, None));
    let settled = experiment(&reopened_router).await?;
    assert_eq!(settled["status"], "completed");
    assert_eq!(settled["succeededCount"], 1);
    assert_eq!(settled["failedCount"], 0);
    let rows = results(&reopened_router).await?;
    let rows = rows["results"]
        .as_array()
        .ok_or("results is not an array")?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["itemId"], item);
    assert_eq!(rows[0]["input"], supported_output(19));
    assert_eq!(rows[0]["output"]["stepNumber"], 19);

    restarted_worker.stop().await?;
    Ok(())
}

type SeenRequests = Arc<std::sync::Mutex<Vec<Value>>>;

/// A saved "Router" provider whose model fails on the word "fail" and answers
/// everything else.
async fn agent_fixture(
    db: &ReplayDb,
) -> TestResult<(Router, PgPool, SeenRequests, JoinHandle<()>)> {
    let (router, pool) = setup(db).await?;
    let seen = SeenRequests::default();
    let captured = Arc::clone(&seen);
    let app = Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| async move {
            let fails = body["messages"].to_string().contains("fail");
            let model = body["model"].clone();
            if let Ok(mut seen) = captured.lock() {
                seen.push(body);
            }
            if fails {
                return (StatusCode::SERVICE_UNAVAILABLE, axum::Json(json!({})));
            }
            (
                StatusCode::OK,
                axum::Json(json!({
                    "id":"c1","object":"chat.completion","model":model,
                    "choices":[{"index":0,"message":{"role":"assistant","content":"hello back"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":2,"completion_tokens":4,"total_tokens":6}
                })),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    crate::units::custom_provider_readiness::ensure_schema(&pool).await?;
    let key =
        crate::units::agent_controller::test_support::storage_at("postgres://localhost/unused")
            .sandbox_env_key
            .encrypt(&"fixture key")?;
    sqlx::query(
        "INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, api_key, auth_scheme, headers, models, created_at, updated_at) \
         VALUES ('00000000-0000-4000-8000-0000000000c1', 'local', 'local', 'local', 'router', 'Router', $1, $2, 'bearer', NULL, $3::jsonb, now(), now())",
    )
    .bind(base)
    .bind(key)
    .bind(json!(["fixture-model", "replacement-model"]))
    .execute(&pool)
    .await?;
    Ok((router, pool, seen, server))
}

#[tokio::test]
async fn managed_scorer_executes_the_locally_registered_metric_in_scope() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    let item = add_item(&router, json!({"output":"雪月","groundTruth":"雪日"})).await?;
    let path = "/api/datasets/ds/experiments";
    let body = json!({"id":"managed","start":true,"targetType":"scorer","targetId":"textual-difference"});
    let (status, _) = request_project(&router, Method::POST, path, body.clone(), FOREIGN_PROJECT_ID).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, admission) = create_managed(&router, body).await?;
    assert_eq!(status, StatusCode::OK, "{admission}");
    let worker = Worker::start(&pool);
    wait_for_settlement(&pool, "managed", 1).await?;
    worker.stop().await?;
    let (status, body) = path_request(&router, Method::GET, &format!("{EXPERIMENT_PATH}/results"), Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"][0]["itemId"], item);
    assert_eq!(body["results"][0]["targetType"], "scorer");
    assert_eq!(body["results"][0]["output"]["scorerId"], "textual-difference");
    assert_eq!(body["results"][0]["output"]["score"], 0.5);
    Ok(())
}

#[tokio::test]
async fn workflow_failure_is_isolated_and_restart_preserves_finished_items() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    let good = add_item(&router, json!({"phase":"input","messages":[]})).await?;
    let bad = add_item(&router, json!({"phase":"input","messages":false})).await?;
    let mut body = managed_body();
    body["targetId"] = json!("code-agent-input-processor");
    let (status, admitted) = create_managed(&router, body).await?;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    sqlx::query(
        r#"UPDATE scarlett_dataset_run_jobs SET status='running',attempt=1,
        "claimToken"='lost',"leaseUntil"=now()+interval '1 hour' WHERE "itemId"=$1"#,
    )
    .bind(&bad)
    .execute(&pool)
    .await?;
    let worker = Worker::start(&pool);
    wait_for_settlement(&pool, "managed", 1).await?;
    worker.stop().await?;
    let first = results(&router).await?;
    let row = &first["results"][0];
    assert_eq!(row["itemId"], good);
    assert_eq!(row["output"]["systemMessages"][0]["role"], "system");
    assert!(row["output"]["messageList"].is_object());
    sqlx::query(
        r#"UPDATE scarlett_dataset_run_jobs SET "leaseUntil"=now()-interval '1 second'
        WHERE "itemId"=$1"#,
    )
    .bind(&bad)
    .execute(&pool)
    .await?;
    let restarted = Worker::start(&pool);
    wait_for_settlement(&pool, "managed", 2).await?;
    restarted.stop().await?;
    let detail = experiment(&router).await?;
    assert_eq!(detail["status"], "completed");
    assert_eq!(detail["succeededCount"], 1);
    assert_eq!(detail["failedCount"], 1);
    let listed = results(&router).await?;
    let rows = listed["results"].as_array().ok_or("results absent")?;
    assert_eq!(rows.len(), 2);
    assert!(rows.contains(row));
    let failed = rows
        .iter()
        .find(|r| r["itemId"] == bad)
        .ok_or("missing failure")?;
    assert!(
        failed["error"]["message"]
            .as_str()
            .is_some_and(|s| s.contains("requires messageList"))
    );
    assert_eq!(failed["attempt"], 1);
    Ok(())
}

#[tokio::test]
async fn cancelling_claimed_items_fences_late_results_and_replay() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    add_item(&router, supported_output(8)).await?;
    let (status, admitted) = create_managed(&router, managed_body()).await?;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    let hook = Arc::new(crate::units::datasets::managed::ManagedBeforeSettlement::default());
    let worker = Worker::start_with_hook(&pool, Some(hook.clone()));
    timeout(WAIT, hook.claimed.notified()).await?;
    let (status, response) = path_request(
        &router,
        Method::POST,
        &format!("{EXPERIMENT_PATH}/cancel"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["status"], "cancelled");
    assert_eq!(response["skippedCount"], 1);
    hook.resume.notify_one();
    timeout(WAIT, hook.settled.notified()).await?;
    worker.stop().await?;
    assert_eq!(results(&router).await?["results"], json!([]));
    let (_, replay) = create_managed(&router, managed_body()).await?;
    assert_eq!(replay["status"], "cancelled");
    Ok(())
}

fn agent_body() -> Value {
    json!({
        "id":"managed","start":true,"targetType":"agent","targetId":"code-agent",
        "agentModel":{"provider":"router","modelId":"fixture-model"}
    })
}

#[tokio::test]
async fn targeted_agent_runs_the_same_item_with_each_model_override() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _pool, seen, server) = agent_fixture(&db).await?;
    let item = add_item(&router, json!({"messages":[{"role":"user","content":"Say hello"}]})).await?;
    let (status, created) = create_managed(&router, json!({
        "id":"targeted-agent", "start":false, "targetType":"agent", "targetId":"code-agent"
    })).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let path = format!("/api/datasets/ds/experiments/targeted-agent/items/{item}/run");
    for (attempt, model) in ["fixture-model", "replacement-model"].into_iter().enumerate() {
        let (status, response) = path_request(&router, Method::POST, &path, json!({
            "attempt":attempt, "agentModel":{"provider":"router","modelId":model}
        })).await?;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["result"]["output"]["text"], "hello back");
        assert_eq!(response["result"]["output"]["model"], format!("router/{model}"));
    }
    server.abort();
    let seen = seen.lock().map_err(|_| "request lock poisoned")?;
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0]["model"], "fixture-model");
    assert_eq!(seen[1]["model"], "replacement-model");
    assert_eq!(seen[0]["messages"], seen[1]["messages"]);
    Ok(())
}

#[tokio::test]
async fn agent_experiment_answers_each_item_and_records_failures() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool, seen, server) = agent_fixture(&db).await?;
    let good = add_item(
        &router,
        json!({"messages":[{"role":"user","content":"Say hello"}]}),
    )
    .await?;
    let bad = add_item(&router, json!("please fail")).await?;
    let mut body = agent_body();
    body["maxRetries"] = json!(1);
    let (status, admitted) = create_managed(&router, body).await?;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    assert_eq!(admitted["totalItems"], 2);

    let worker = Worker::start(&pool);
    wait_for_settlement(&pool, "managed", 2).await?;
    worker.stop().await?;
    server.abort();

    let settled = experiment(&router).await?;
    assert_eq!(settled["status"], "completed", "{settled}");
    assert_eq!(settled["targetType"], "agent");
    assert_eq!(settled["targetId"], "code-agent");
    assert_eq!(settled["succeededCount"], 1);
    assert_eq!(settled["failedCount"], 1);
    let listed = results(&router).await?;
    let row = |item: &str| {
        listed["results"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["itemId"] == item)
            .cloned()
            .ok_or_else(|| format!("no result for {item}: {listed}"))
    };
    let answered = row(&good)?;
    assert_eq!(answered["output"]["text"], "hello back", "{answered}");
    assert_eq!(answered["output"]["model"], "router/fixture-model");
    assert_eq!(answered["output"]["usage"]["total_tokens"], 6);
    assert_eq!(answered["error"], Value::Null);
    assert_eq!(answered["retryCount"], 0);
    let failed = row(&bad)?;
    assert_eq!(failed["output"], Value::Null, "{failed}");
    assert_eq!(
        failed["error"]["message"],
        "Model provider returned HTTP 503"
    );
    assert_eq!(failed["retryCount"], 1);
    let seen = seen.lock().map_err(|_| "request lock poisoned")?;
    assert_eq!(seen.len(), 3, "one answer, one failure and its retry");
    assert!(seen.iter().all(|body| body["model"] == "fixture-model"));
    Ok(())
}

#[tokio::test]
async fn agent_experiment_refuses_what_it_cannot_run_without_saving_anything() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool, seen, server) = agent_fixture(&db).await?;
    add_item(&router, json!("fine")).await?;
    let with = |field: &str, value: Value| {
        let mut body = agent_body();
        body[field] = value;
        body
    };
    let mut no_model = agent_body();
    no_model
        .as_object_mut()
        .ok_or("body is not an object")?
        .remove("agentModel");
    for (expected, body) in [
        (StatusCode::BAD_REQUEST, no_model),
        (StatusCode::BAD_REQUEST, with("itemTimeout", json!(0))),
        (StatusCode::BAD_REQUEST, with("maxRetries", json!(11))),
        (StatusCode::BAD_REQUEST, with("maxConcurrency", json!(-1))),
        (StatusCode::BAD_REQUEST, with("agentVersion", json!("v9"))),
        (StatusCode::NOT_FOUND, with("targetId", json!("ghost"))),
        (
            StatusCode::NOT_IMPLEMENTED,
            with("targetId", json!("workflow-builder")),
        ),
    ] {
        let (status, answer) = create_managed(&router, body.clone()).await?;
        assert_eq!(status, expected, "{body}: {answer}");
    }
    add_item(&router, json!({"question":"no text here"})).await?;
    let (status, answer) = create_managed(&router, agent_body()).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    server.abort();
    let saved: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM scarlett_experiments)+(SELECT count(*) FROM scarlett_dataset_run_jobs)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(saved, 0);
    assert!(seen.lock().map_err(|_| "request lock poisoned")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn stopping_the_server_hands_an_agent_item_back() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    crate::units::custom_provider_readiness::ensure_schema(&pool).await?;
    sqlx::query(
        "INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, auth_scheme, models, created_at, updated_at) \
         VALUES ('00000000-0000-4000-8000-0000000000c1', 'local', 'local', 'local', 'router', 'Router', $1, 'bearer', $2::jsonb, now(), now())",
    )
    .bind(format!("http://{}/v1", silent.local_addr()?))
    .bind(json!(["fixture-model"]))
    .execute(&pool)
    .await?;
    add_item(&router, json!("hello")).await?;
    let (status, admitted) = create_managed(&router, agent_body()).await?;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    let worker = Worker::start(&pool);
    // The model has been called and never answers.
    let _connection = timeout(WAIT, silent.accept()).await??;
    worker.stop().await?;
    let job: (String, Option<String>) = sqlx::query_as(
        r#"SELECT status,"claimToken" FROM scarlett_dataset_run_jobs WHERE "experimentId"='managed'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(job, ("pending".to_owned(), None));
    assert_eq!(experiment(&router).await?["status"], "running");
    Ok(())
}

#[test]
fn merged_request_context_item_overrides_experiment() {
    let merged = merged_request_context(
        Some(&json!({"tenant": "exp", "expOnly": true})),
        Some(&json!({"tenant": "item", "itemOnly": true})),
    );
    assert_eq!(
        merged.map(|context| context.0),
        Some(json!({"tenant": "item", "expOnly": true, "itemOnly": true}))
    );
    assert_eq!(
        merged_request_context(Some(&json!({"a": 1})), None).map(|context| context.0),
        Some(json!({"a": 1}))
    );
    assert_eq!(
        merged_request_context(None, Some(&json!({"b": 2}))).map(|context| context.0),
        Some(json!({"b": 2}))
    );
    assert_eq!(merged_request_context(None, None), None);
    assert_eq!(
        merged_request_context(Some(&json!([])), Some(&json!([]))),
        None
    );
}
