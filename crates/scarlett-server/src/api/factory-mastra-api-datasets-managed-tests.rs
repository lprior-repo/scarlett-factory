use super::*;
use std::{error::Error, sync::Arc, time::Duration};
use tokio::{
    sync::{Notify, watch},
    task::JoinHandle,
    time::timeout,
};

const EXPERIMENT_PATH: &str = "/api/datasets/ds/experiments/managed";
const TARGET_ID: &str = "code-agent-output-processor";
const PROCESSOR_OUTPUT: &str = include_str!(
    "../../../../rust/parity/factory-mastra-api-datasets-targeted-output.fixture.json"
);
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
        hook: Option<
            Arc<crate::units::factory_mastra_api_datasets::managed::ManagedBeforeSettlement>,
        >,
    ) -> Self {
        let runtime =
            crate::units::factory_mastra_api_datasets::managed::ManagedDatasetRuntime::new();
        let (stop, shutdown) = watch::channel(false);
        let task = match hook {
            Some(hook) => tokio::spawn(
                crate::units::factory_mastra_api_datasets::managed::MANAGED_BEFORE_SETTLEMENT
                    .scope(hook, runtime.run(pool.clone(), shutdown)),
            ),
            None => tokio::spawn(runtime.run(pool.clone(), shutdown)),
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
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("content-type", "application/json")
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
                "SELECT count(*) FROM mastra_dataset_run_jobs WHERE \"experimentId\"=$1 AND status IN ('succeeded','failed')",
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
    crate::units::factory_mastra_api_datasets::managed::ManagedDatasetRuntime::ensure_schema(&pool)
        .await?;
    Ok((router, pool))
}

fn supported_output(step_number: i64) -> Value {
    json!({"phase":"outputStep","messages":[],"systemMessages":[],"stepNumber":step_number})
}

fn tripwire_output() -> Value {
    json!({
        "phase":"outputStep",
        "messages":[],
        "systemMessages":[],
        "finishReason":"content-filter",
        "providerMetadata":{"fixture":{"stopDetails":{"category":"cyber"}}}
    })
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
async fn managed_prepare_persists_pinned_jobs_and_worker_settles_real_processor_results()
-> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    let first = add_item(&router, supported_output(7)).await?;
    let rejected_by_processor = add_item(&router, tripwire_output()).await?;

    let (status, admitted) = create_managed(&router, managed_body()).await?;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    assert_eq!(admitted["experimentId"], "managed");
    assert_eq!(admitted["datasetVersion"], 2);
    assert_eq!(admitted["totalItems"], 2);
    let current_version: i32 =
        sqlx::query_scalar("SELECT version FROM mastra_datasets WHERE id='ds'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(current_version, 2);
    assert_eq!(admitted["succeededCount"], 0);
    assert_eq!(admitted["failedCount"], 0);

    let admitted_jobs: Vec<(String, i32, Value, String)> = sqlx::query_as(
        r#"SELECT "itemId", "itemDatasetVersion", input, status
           FROM mastra_dataset_run_jobs WHERE "experimentId"='managed' ORDER BY "itemId""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(admitted_jobs.len(), 2);
    assert!(admitted_jobs.iter().all(|row| row.3 == "pending"));
    let first_job = admitted_jobs
        .iter()
        .find(|row| row.0 == first)
        .ok_or("success job was not admitted")?;
    assert_eq!(first_job.1, 1);
    assert_eq!(first_job.2, supported_output(7));
    let failing_job = admitted_jobs
        .iter()
        .find(|row| row.0 == rejected_by_processor)
        .ok_or("processor-error job was not admitted")?;
    assert_eq!(failing_job.1, 2);
    assert_eq!(failing_job.2, tripwire_output());
    assert_eq!(results(&router).await?["results"], json!([]));
    let (update_status, updated) = request(
        &router,
        Method::PATCH,
        &format!("/{first}"),
        json!({"input":supported_output(70)}),
    )
    .await?;
    assert_eq!(update_status, StatusCode::OK, "{updated}");
    let current_version: i32 =
        sqlx::query_scalar("SELECT version FROM mastra_datasets WHERE id='ds'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(current_version, 3);

    let worker = Worker::start(&pool);
    wait_for_settlement(&pool, "managed", 2).await?;
    let settled = experiment(&router).await?;
    assert_eq!(settled["status"], "completed");
    assert_eq!(settled["totalItems"], 2);
    assert_eq!(settled["succeededCount"], 1);
    assert_eq!(settled["failedCount"], 1);
    assert_eq!(settled["skippedCount"], 0);
    let rows = results(&router).await?;
    let rows = rows["results"]
        .as_array()
        .ok_or("results is not an array")?;
    assert_eq!(rows.len(), 2);
    let success = rows
        .iter()
        .find(|row| row["itemId"] == first)
        .ok_or("successful processor result was not returned")?;
    assert_eq!(success["itemDatasetVersion"], 1);
    assert_eq!(success["input"], supported_output(7));
    assert_eq!(
        success["output"],
        serde_json::from_str::<Value>(PROCESSOR_OUTPUT)?
    );
    assert_eq!(success["error"], Value::Null);
    let failure = rows
        .iter()
        .find(|row| row["itemId"] == rejected_by_processor)
        .ok_or("processor error result was not returned")?;
    assert_eq!(failure["itemDatasetVersion"], 2);
    assert_eq!(failure["input"], tripwire_output());
    assert_eq!(failure["output"], Value::Null);
    assert_eq!(failure["error"]["message"], "Workflow tripwire: continue");

    worker.stop().await?;
    Ok(())
}

#[tokio::test]
async fn pending_managed_job_blocks_deleting_its_pinned_current_revision() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    let item = add_item(&router, supported_output(7)).await?;
    let (status, admitted) = create_managed(&router, managed_body()).await?;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mastra_dataset_run_jobs WHERE \"experimentId\"='managed' AND status='pending'",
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
        "SELECT NOT \"isDeleted\" FROM mastra_dataset_items WHERE id=$1 AND \"validTo\" IS NULL",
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
            json!({"phase":"outputStep","messages":[],"systemMessages":[{"role":"system","content":"not supported"}]}),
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
            sqlx::query_scalar("SELECT count(*) FROM mastra_experiments WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await?;
        let jobs: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM mastra_dataset_run_jobs WHERE \"experimentId\"=$1",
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
    let hook = Arc::new(
        crate::units::factory_mastra_api_datasets::managed::ManagedBeforeSettlement::default(),
    );
    let claimed = hook.claimed.notified();
    tokio::pin!(claimed);
    claimed.as_mut().enable();
    let stale_worker = Worker::start_with_hook(&pool, Some(hook.clone()));
    let (status, admitted) = create_managed(&router, managed_body()).await?;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    timeout(WAIT, &mut claimed).await?;

    sqlx::query(
        r#"UPDATE mastra_dataset_run_jobs
           SET "claimToken"='superseded-claim', "leaseUntil"=now()-interval '1 second'
           WHERE "experimentId"='managed' AND "itemId"=$1"#,
    )
    .bind(&item)
    .execute(&pool)
    .await?;
    let replacement_worker = Worker::start(&pool);
    wait_for_settlement(&pool, "managed", 1).await?;

    let replacement: (String, i32, Option<String>) = sqlx::query_as(
        r#"SELECT status,attempt,"claimToken" FROM mastra_dataset_run_jobs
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
        r#"UPDATE mastra_dataset_run_jobs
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
    let mut storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    storage.pool = reopened_pool.clone();
    let (_stop, shutdown) = watch::channel(false);
    let dispatch = crate::units::DispatchRuntime::new(reopened_pool.clone(), shutdown);
    let reopened_router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        dispatch,
    );
    let restarted_worker = Worker::start(&reopened_pool);
    wait_for_settlement(&reopened_pool, "managed", 1).await?;

    let job: (String, i32, Option<String>) = sqlx::query_as(
        r#"SELECT status,attempt,"claimToken" FROM mastra_dataset_run_jobs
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
