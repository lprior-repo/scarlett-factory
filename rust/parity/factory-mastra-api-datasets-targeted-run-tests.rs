use super::*;
use crate::units::factory_mastra_api_datasets::analysis::{
    output_processor::REPLY_CONTEXT,
    targeted_results::{Execution, RunKey},
    targeted_run::{BEFORE_SETTLEMENT, BeforeSettlement},
};
use std::{cell::RefCell, error::Error, time::Duration};

const EXPERIMENT: &str = "/api/datasets/ds/experiments/targeted";
const TARGET: &str = "code-agent-output-processor";
const RECEIPT_OUTPUT: &str = include_str!("factory-mastra-api-datasets-targeted-output.fixture.json");

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    body: &str,
    origin: Option<&str>,
) -> TestResult<(StatusCode, Value)> {
    let mut request = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("content-type", "application/json");
    if let Some(origin) = origin {
        request = request.header("origin", origin);
    }
    let response = router.clone().oneshot(request.body(Body::from(body.to_owned()))?).await?;
    let status = response.status();
    let body = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&body)?))
}

async fn ok(router: &Router, method: Method, path: &str, body: Value) -> TestResult<Value> {
    let (status, body) = send(router, method, path, &body.to_string(), None).await?;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    Ok(body)
}

async fn add(router: &Router, body: Value) -> TestResult<String> {
    let row = ok(router, Method::POST, "/api/datasets/ds/items", body).await?;
    Ok(row["id"].as_str().ok_or("missing item id")?.to_owned())
}

async fn create(router: &Router) -> TestResult<Value> {
    ok(
        router, Method::POST, "/api/datasets/ds/experiments",
        json!({"id":"targeted","start":false,"targetType":"workflow","targetId":TARGET}),
    )
    .await
}

fn item_run(item: &str) -> String {
    format!("{EXPERIMENT}/items/{item}/run")
}

async fn results(router: &Router) -> TestResult<Value> {
    ok(router, Method::GET, &format!("{EXPERIMENT}/results"), Value::Null).await
}

async fn effects(pool: &PgPool) -> sqlx::Result<(i64, i64, i64, i64)> {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM mastra_experiment_results),
                (SELECT count(*) FROM mastra_scorers),
                (SELECT count(*) FROM mastra_workflow_snapshot),
                (SELECT count(*) FROM mastra_schedule_triggers)",
    )
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn targeted_run_executes_old_pin_and_replaces_same_attempt() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    sqlx::query(r#"UPDATE mastra_datasets SET "organizationId"='org',"projectId"='proj' WHERE id='ds'"#)
        .execute(&pool).await?;
    let input = json!({"phase":"outputStep","messages":[],"stepNumber":7,"unrecognized":"drop me"});
    let item = add(&router, json!({"input":input,"groundTruth":{"truth":"old"},"metadata":{"label":"old"}})).await?;
    let other = add(&router, json!({"input":{"phase":"outputStep","messages":[],"stepNumber":9}})).await?;
    assert_eq!(create(&router).await?["datasetVersion"], 2);
    let patch = ok(&router, Method::PATCH, &format!("/api/datasets/ds/items/{item}"), json!({
        "input":{"phase":"outputStep","messages":[],"stepNumber":11},
        "groundTruth":{"truth":"new"},"metadata":{"label":"new"}
    })).await?;
    assert_eq!(patch["datasetVersion"], 3);
    assert_eq!(results(&router).await?["results"], json!([]));

    let path = item_run(&item);
    let (status, first) = send(&router, Method::POST, &path, "", None).await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    let mut normalized = first.clone();
    let row = normalized["result"].as_object_mut().ok_or("missing result")?;
    assert!(!row["id"].as_str().ok_or("missing id")?.is_empty());
    row.insert("id".to_owned(), json!("id"));
    for name in ["startedAt", "completedAt", "createdAt"] {
        let timestamp = row[name].as_str().ok_or("missing timestamp")?;
        chrono::DateTime::parse_from_rfc3339(timestamp)?;
        row.insert(name.to_owned(), json!("time"));
    }
    let output: Value = serde_json::from_str(RECEIPT_OUTPUT)?;
    assert_eq!(normalized, json!({"scores":[],"result":{
        "id":"id","experimentId":"targeted","itemId":item,"itemDatasetVersion":1,
        "input":input,"output":output,"groundTruth":{"truth":"old"},"metadata":{"label":"old"},
        "error":null,"organizationId":"org","projectId":"proj","startedAt":"time","completedAt":"time",
        "createdAt":"time","retryCount":0,"attempt":0,"traceId":null,"status":null,"tags":null,
        "comment":null,"toolMockReport":null,"targetType":"workflow"
    }}));
    assert_eq!(results(&router).await?["results"], json!([first["result"]]));
    assert_eq!(effects(&pool).await?, (1, 0, 0, 0));
    let before_finalize = ok(&router, Method::GET, EXPERIMENT, Value::Null).await?;
    assert_eq!(before_finalize["status"], "running");
    for count in ["succeededCount", "failedCount", "skippedCount"] {
        assert_eq!(before_finalize[count], 0);
    }

    sqlx::query(r#"UPDATE mastra_experiment_results SET attempt=NULL, output=NULL,
        error='{"message":"failed previous execution"}',"retryCount"=3,"traceId"='old',
        "toolMockReport"='{"old":true}',status='reviewed',tags='["tag"]',comment='keep me'
        WHERE "experimentId"='targeted'"#).execute(&pool).await?;
    let retry = ok(&router, Method::POST, &path, json!({
        "attempt":0.0,"input":{"stepNumber":777},"targetId":"not-a-target",
        "requestContext":{"user":{"organizationId":"forged"},"stepNumber":777}
    })).await?;
    for field in ["id", "createdAt", "input", "output", "error", "attempt", "retryCount", "status", "tags", "traceId", "toolMockReport", "organizationId"] {
        assert_eq!(retry["result"][field], first["result"][field], "{field}");
    }
    assert_eq!(retry["result"]["comment"], "keep me");
    assert_eq!(results(&router).await?["results"], json!([retry["result"]]));

    let (left, right) = concurrent_attempts(&router, &path).await?;
    assert_eq!(left["result"]["id"], right["result"]["id"]);
    assert_eq!(left["result"]["createdAt"], right["result"]["createdAt"]);
    assert_ne!(left["result"]["id"], retry["result"]["id"]);
    assert_eq!(left["result"]["attempt"], 1);
    assert_eq!(effects(&pool).await?, (2, 0, 0, 0));
    let finalized = ok(&router, Method::POST, &format!("{EXPERIMENT}/finalize"), json!({})).await?;
    assert_eq!(finalized["succeededCount"], 1);
    assert_eq!(finalized["failedCount"], 0);
    assert_eq!(finalized["skippedCount"], 1);
    assert_eq!(send(&router, Method::POST, &item_run(&other), "{}", None).await?, (
        StatusCode::CONFLICT, json!({"error":"Experiment targeted is already completed; no further items can be run"})
    ));
    assert_eq!(effects(&pool).await?, (2, 0, 0, 0));
    Ok(())
}

#[tokio::test]
async fn targeted_run_uses_pinned_processor_data_and_keeps_the_same_receipt_on_review() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    sqlx::query(r#"UPDATE mastra_datasets SET "organizationId"='dataset-org',"projectId"='dataset-project' WHERE id='ds'"#)
        .execute(&pool).await?;
    let input = json!({"phase":"outputStep","messages":[],"stepNumber":7,
        "runId":"agent-run","messageId":"reply-message","unrecognized":"drop me"});
    let item = add(&router, json!({"input":input,"requestContext":{
        "workflowData":{"pinned":true},"revisionOnly":"old",
        "user":{"organizationId":"item-forgery"}
    }})).await?;
    assert_eq!(create(&router).await?["datasetVersion"], 1);
    let changed = ok(&router, Method::PATCH, &format!("/api/datasets/ds/items/{item}"), json!({
        "input":{"phase":"outputStep","messages":[],"stepNumber":8,"runId":"live-run"},
        "requestContext":{"workflowData":{"pinned":false},"revisionOnly":"live"}
    })).await?;
    assert_eq!(changed["datasetVersion"], 2);

    let (run, context) = REPLY_CONTEXT.scope(RefCell::default(), async {
        let response = ok(&router, Method::POST, &item_run(&item), json!({"requestContext":{
            "workflowData":{"caller":true},"callerOnly":"caller",
            "user":{"organizationId":"request-forgery"},"projectId":"request-project"
        }})).await;
        (response, REPLY_CONTEXT.with(RefCell::take))
    }).await;
    let observed = context.ok_or("reply processor did not receive a request context")?;
    assert_eq!(observed.data.map(Value::Object), Some(json!({
        "workflowData":{"pinned":true}, "revisionOnly":"old", "callerOnly":"caller",
        "user":{"id":"local","name":"Local user","organizationId":"local","organizationMembershipIds":[]},
        "projectId":"request-project", "factoryInteractive":true,
        "mastra__messageAuthor":{"id":"local","name":"Local user"}
    })));
    assert!(!observed.has_user);
    assert!(!observed.has_controller);

    let run = run?;
    let row = &run["result"];
    assert_eq!(row["itemDatasetVersion"], 1);
    assert_eq!(row["input"], input);
    assert_eq!(row["organizationId"], "dataset-org");
    assert_eq!(row["projectId"], "dataset-project");
    let mut expected: Value = serde_json::from_str(RECEIPT_OUTPUT)?;
    expected["runId"] = json!("agent-run");
    expected["messageId"] = json!("reply-message");
    assert_eq!(row["output"], expected);
    assert_eq!(results(&router).await?["results"], json!([row]));

    let path = format!("{EXPERIMENT}/results/{}", row["id"].as_str().ok_or("missing result id")?);
    let reviewed = ok(&router, Method::PATCH, &path, json!({"comment":"checked output"})).await?;
    let mut expected_review = (*row).clone();
    expected_review["comment"] = json!("checked output");
    assert_eq!(reviewed, expected_review);
    assert_eq!(results(&router).await?["results"], json!([reviewed]));
    assert_eq!(effects(&pool).await?, (1, 0, 0, 0));
    Ok(())
}

#[tokio::test]
async fn targeted_result_dates_are_utc_on_both_schemas() -> TestResult {
    for full_schema in [false, true] {
        check_utc_dates(full_schema).await?;
    }
    Ok(())
}

async fn check_utc_dates(full_schema: bool) -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture_with_zone(&db, full_schema, Some("America/New_York")).await?;
    let zone: String = sqlx::query_scalar("SHOW TimeZone").fetch_one(&pool).await?;
    assert_eq!(zone, "America/New_York");
    let item = add(&router, json!({"input":{"phase":"outputStep","messages":[]}})).await?;
    create(&router).await?;
    let run = ok(&router, Method::POST, &item_run(&item), json!({})).await?;
    let row = &run["result"];
    let result_id = row["id"].as_str().ok_or("missing result id")?;
    let stored: (i64, i64) = sqlx::query_as(
        r#"SELECT floor(extract(epoch FROM "startedAt") * 1000)::bigint,
            floor(extract(epoch FROM "startedAtZ") * 1000)::bigint
            FROM mastra_experiment_results WHERE id=$1"#,
    ).bind(result_id).fetch_one(&pool).await?;
    assert_eq!(stored.0, stored.1);
    let started = chrono::DateTime::parse_from_rfc3339(row["startedAt"].as_str().ok_or("missing startedAt")?)?;
    assert_eq!(started.timestamp_millis(), stored.0);
    let mut txn = pool.begin().await?;
    sqlx::query("SET LOCAL TIME ZONE 'UTC'").execute(&mut *txn).await?;
    sqlx::query(r#"UPDATE mastra_experiment_results SET
        "startedAtZ"='2026-02-10 08:00:00.123',"startedAt"='2026-02-10 07:00:00',
        "completedAtZ"=NULL,"completedAt"='2026-02-10 08:02:00.456',
        "createdAtZ"='2026-02-10 08:01:00.789' WHERE id=$1"#,
    ).bind(result_id).execute(&mut *txn).await?;
    txn.commit().await?;
    let path = format!("{EXPERIMENT}/results/{result_id}");
    let reviewed = ok(&router, Method::PATCH, &path, json!({"comment":"checked UTC"})).await?;
    assert_eq!(reviewed["startedAt"], "2026-02-10T08:00:00.123Z");
    assert_eq!(reviewed["completedAt"], "2026-02-10T08:02:00.456Z");
    assert_eq!(reviewed["createdAt"], "2026-02-10T08:01:00.789Z");
    assert_eq!(results(&router).await?["results"], json!([reviewed]));
    Ok(())
}

async fn concurrent_attempts(router: &Router, path: &str) -> TestResult<(Value, Value)> {
    let left_hook = Arc::new(BeforeSettlement::default());
    let right_hook = Arc::new(BeforeSettlement::default());
    let left = BEFORE_SETTLEMENT.scope(
        left_hook.clone(), ok(router, Method::POST, path, json!({"attempt":1})),
    );
    let right = BEFORE_SETTLEMENT.scope(
        right_hook.clone(), ok(router, Method::POST, path, json!({"attempt":1.0})),
    );
    let release = async {
        tokio::join!(left_hook.captured.notified(), right_hook.captured.notified());
        left_hook.resume.notify_one();
        right_hook.resume.notify_one();
    };
    let (left, right, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(left, right, release)
    }).await?;
    Ok((left?, right?))
}

#[tokio::test]
async fn targeted_run_settlement_observes_mounted_finalize_and_purge() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    sqlx::query(r#"UPDATE mastra_datasets SET "scorerIds"='["configured-default"]' WHERE id='ds'"#)
        .execute(&pool).await?;
    let secret = json!({"input":{"phase":"outputStep","messages":[],"text":"private marker"},
        "groundTruth":{"secret":"private marker"},"metadata":{"secret":"private marker"},"scorerIds":[]});
    let purged_item = add(&router, secret.clone()).await?;
    let finalized_item = add(&router, secret).await?;
    create(&router).await?;
    let purge = format!("/api/datasets/ds/items/{purged_item}/purge");
    let (status, settled) = race_after_execution(&router, &item_run(&purged_item), Method::DELETE, &purge).await?;
    assert_eq!(status, StatusCode::OK, "{settled}");
    for name in ["input","output","groundTruth","error","toolMockReport","comment","tags"] {
        assert_eq!(settled["result"][name], Value::Null, "{name}");
    }
    assert_eq!(settled["result"]["metadata"]["__purged"], true);
    assert!(!settled.to_string().contains("private marker"), "{settled}");
    assert_eq!(results(&router).await?["results"], json!([settled["result"]]));
    let (retry, executed) = REPLY_CONTEXT.scope(RefCell::default(), async {
        let retry = ok(&router, Method::POST, &item_run(&purged_item), json!({"attempt":0})).await;
        (retry, REPLY_CONTEXT.with(|observation| observation.borrow().is_some()))
    }).await;
    assert!(!executed);
    let retry = retry?;
    let mut expected = settled.clone();
    for timestamp in ["startedAt", "completedAt"] {
        expected["result"][timestamp] = retry["result"][timestamp].clone();
    }
    assert_eq!(retry, expected);
    let snapshot = results(&router).await?;
    assert_eq!(snapshot["results"], json!([retry["result"]]));

    let change_target = r#"UPDATE mastra_experiments SET "targetId"=$1 WHERE id='targeted'"#;
    sqlx::query(change_target).bind("unknown-processor").execute(&pool).await?;
    assert_eq!(send(&router, Method::POST, &item_run(&purged_item), "{}", None).await?, (
        StatusCode::NOT_FOUND,
        json!({"error":"Target not found: workflow \"unknown-processor\""})
    ));
    sqlx::query(change_target).bind(TARGET).execute(&pool).await?;

    let finalize = format!("{EXPERIMENT}/finalize");
    let (status, late) = race_after_execution(&router, &item_run(&finalized_item), Method::POST, &finalize).await?;
    assert_eq!((status, late), (StatusCode::CONFLICT,
        json!({"error":"Experiment targeted is already completed; no further items can be run"})));
    assert_eq!(results(&router).await?, snapshot);
    assert_eq!(effects(&pool).await?, (1, 0, 0, 0));
    Ok(())
}

#[tokio::test]
async fn targeted_run_rechecks_experiment_pin_even_if_the_same_item_is_visible() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    let item = add(&router, json!({"input":{"phase":"outputStep","messages":[]}})).await?;
    add(&router, json!({"input":{"phase":"outputStep","messages":[]}})).await?;
    assert_eq!(create(&router).await?["datasetVersion"], 2);
    let hook = Arc::new(BeforeSettlement::default());
    let path = item_run(&item);
    let run = BEFORE_SETTLEMENT.scope(hook.clone(), send(&router, Method::POST, &path, "{}", None));
    let change_pin = async {
        hook.captured.notified().await;
        let updated = sqlx::query(r#"UPDATE mastra_experiments SET "datasetVersion"=1 WHERE id='targeted'"#)
            .execute(&pool).await;
        hook.resume.notify_one();
        updated
    };
    let (run, updated) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(run, change_pin)
    }).await?;
    assert_eq!(updated?.rows_affected(), 1);
    assert_eq!(run?, (StatusCode::CONFLICT,
        json!({"error":"Experiment or pinned dataset item changed during execution"})));
    assert_eq!(effects(&pool).await?, (0, 0, 0, 0));
    assert_eq!(ok(&router, Method::POST, &path, json!({})).await?["result"]["itemDatasetVersion"], 1);
    Ok(())
}

#[tokio::test]
async fn targeted_run_legacy_null_pin_uses_only_the_live_revision() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    let first = json!({"phase":"outputStep","messages":[],"stepNumber":1});
    let live = json!({"phase":"outputStep","messages":[],"stepNumber":2});
    let item = add(&router, json!({"input":first})).await?;
    let edit = format!("/api/datasets/ds/items/{item}");
    create(&router).await?;
    ok(&router, Method::PATCH, &edit, json!({"input":live})).await?;
    sqlx::query(r#"UPDATE mastra_experiments SET "datasetVersion"=NULL WHERE id='targeted'"#)
        .execute(&pool).await?;
    let path = item_run(&item);
    let result = ok(&router, Method::POST, &path, json!({})).await?;
    assert_eq!(result["result"]["itemDatasetVersion"], 2);
    assert_eq!(result["result"]["input"], live);
    assert_eq!(result["result"]["output"]["stepNumber"], 2);
    ok(&router, Method::DELETE, &edit, Value::Null).await?;
    assert_eq!(send(&router, Method::POST, &path, r#"{"attempt":1}"#, None).await?, (
        StatusCode::NOT_FOUND, json!({"error":format!("Item {item} not found in dataset ds at version undefined")}),
    ));
    assert_eq!(results(&router).await?["results"], json!([result["result"]]));
    Ok(())
}

async fn race_after_execution(
    router: &Router, run: &str, intervening_method: Method, intervening_path: &str,
) -> TestResult<(StatusCode, Value)> {
    let hook = Arc::new(BeforeSettlement::default());
    let run = BEFORE_SETTLEMENT.scope(hook.clone(), send(router, Method::POST, run, "{}", None));
    let intervene = async {
        hook.captured.notified().await;
        let response = send(router, intervening_method, intervening_path, "{}", None).await;
        hook.resume.notify_one();
        response
    };
    let (settled, intervened) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(run, intervene)
    }).await?;
    let (status, body) = intervened?;
    assert_eq!(status, StatusCode::OK, "{intervening_path}: {body}");
    settled
}

#[tokio::test]
async fn targeted_result_settlement_admits_one_durable_job_per_exact_attempt() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    let item = add(&router, json!({"input":{"phase":"outputStep","messages":[]}})).await?;
    create(&router).await?;
    sqlx::query(r#"UPDATE mastra_experiments SET "scorerIds"='["score-a","score-b"]',"scorerVersions"='{"score-a":"v1"}' WHERE id='targeted'"#)
        .execute(&pool)
        .await?;
    sqlx::query("DROP TABLE mastra_experiment_scorer_jobs")
        .execute(&pool)
        .await?;
    sqlx::query("DROP INDEX mastra_experiment_results_scorer_job_fk_idx")
        .execute(&pool)
        .await?;
    let claim_index_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('mastra_experiment_scorer_jobs_claim_idx') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await?;
    if claim_index_exists {
        sqlx::query("DROP INDEX mastra_experiment_scorer_jobs_claim_idx")
            .execute(&pool)
            .await?;
    }
    assert_eq!(results(&router).await?["results"], json!([]));
    let table_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('mastra_experiment_scorer_jobs') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert!(table_exists, "dataset readiness must migrate the durable scorer-job table");
    let claim_index_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('mastra_experiment_scorer_jobs_claim_idx') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert!(claim_index_exists, "dataset readiness must install the pending-job claim index");
    let result_index_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('mastra_experiment_results_scorer_job_fk_idx') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert!(result_index_exists, "dataset readiness must install the scorer-job result identity index");

    let key = RunKey { dataset: "ds", experiment: "targeted", item: &item };
    let execution = || Execution {
        started_at: chrono::Utc::now(),
        completed_at: chrono::Utc::now(),
        outcome: Some(Ok(json!({"value":"processor output"}))),
    };
    let mut result_ids = Vec::new();
    let mut attempt_results = std::collections::HashMap::new();
    for attempt in [0, 0, 1] {
        let capture = targeted_results::capture(&pool, key).await?;
        let capture = match capture {
            Ok(capture) => capture,
            Err(rejection) => return Err(format!("unexpected targeted-result rejection: {rejection:?}").into()),
        };
        let result = targeted_results::settle(&pool, key, attempt, capture, execution()).await?;
        let result = match result {
            Ok(result) => result,
            Err(rejection) => return Err(format!("unexpected targeted-result rejection: {rejection:?}").into()),
        };
        let id = result["id"].as_str().ok_or("missing result id")?.to_owned();
        result_ids.push(id.clone());
        attempt_results.entry(attempt).or_insert(id);
    }
    assert_eq!(result_ids[0], result_ids[1], "same exact attempt reuses its result");
    assert_ne!(result_ids[0], result_ids[2], "distinct attempts persist distinct results");

    let jobs: Vec<(String, i32, String, Value, Option<Value>, String)> = sqlx::query_as(
        r#"SELECT "resultId",attempt,"itemId","scorerIds","scorerVersions",status
           FROM mastra_experiment_scorer_jobs WHERE "experimentId"='targeted'
           ORDER BY attempt"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(jobs.len(), 2);
    for (index, (result_id, attempt, job_item, scorer_ids, scorer_versions, status)) in
        jobs.into_iter().enumerate()
    {
        assert_eq!(attempt, index as i32);
        assert_eq!(job_item, item);
        assert_eq!(result_id, attempt_results[&attempt]);
        assert_eq!(scorer_ids, json!(["score-a", "score-b"]));
        assert_eq!(scorer_versions, Some(json!({"score-a":"v1"})));
        assert_eq!(status, "pending");
    }

    sqlx::raw_sql(
        r#"CREATE FUNCTION reject_scorer_job_insert() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'scorer admission unavailable'; END;
           $$ LANGUAGE plpgsql;
           CREATE TRIGGER reject_scorer_job BEFORE INSERT ON mastra_experiment_scorer_jobs
           FOR EACH ROW EXECUTE FUNCTION reject_scorer_job_insert();"#,
    )
    .execute(&pool)
    .await?;
    let capture = targeted_results::capture(&pool, key).await?;
    let capture = match capture {
        Ok(capture) => capture,
        Err(rejection) => return Err(format!("unexpected targeted-result rejection: {rejection:?}").into()),
    };
    assert!(
        targeted_results::settle(&pool, key, 2, capture, execution())
            .await
            .is_err(),
        "failed durable admission must fail result settlement"
    );
    let (result_count, job_count): (i64, i64) = sqlx::query_as(
        r#"SELECT (SELECT count(*) FROM mastra_experiment_results WHERE "experimentId"='targeted'),
                  (SELECT count(*) FROM mastra_experiment_scorer_jobs WHERE "experimentId"='targeted')"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((result_count, job_count), (2, 2));
    Ok(())
}

#[tokio::test]
async fn targeted_run_rejects_bad_requests_and_records_processor_failure() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    let invalid = add(&router, json!({"input":{"phase":"outputStep"}})).await?;
    let tripwire = add(&router, json!({"input":{
        "phase":"outputStep","messages":[],"finishReason":"content-filter",
        "providerMetadata":{"fixture":{"stopDetails":{"category":"cyber"}}}
    }})).await?;
    let unscored = add(&router, json!({"input":{"phase":"outputStep","messages":[]},"scorerIds":[]})).await?;
    let system = add(&router, json!({"input":{"phase":"outputStep","stepNumber":7,"messages":[],
        "systemMessages":[{"role":"system","content":"Pinned system instruction"}]}})).await?;
    assert_eq!(create(&router).await?["datasetVersion"], 4);
    ok(&router, Method::PATCH, &format!("/api/datasets/ds/items/{system}"), json!({
        "input":{"phase":"outputStep","stepNumber":7,"messages":[]}
    })).await?;
    assert_eq!(send(&router, Method::POST, &item_run(&system), "{}", None).await?, (
        StatusCode::NOT_IMPLEMENTED,
        json!({"error":"Native output processor requires outputStep with empty messages and systemMessages"})
    ));
    assert_eq!(results(&router).await?["results"], json!([]));
    let future = add(&router, json!({"input":{"phase":"outputStep","messages":[]}})).await?;
    let path = item_run(&invalid);
    for body in ["{", "[]", r#"{"attempt":-1}"#, r#"{"attempt":1.25}"#, r#"{"attempt":2147483648}"#, r#"{"requestContext":[]}"#] {
        assert_eq!(send(&router, Method::POST, &path, body, None).await?,
            (StatusCode::BAD_REQUEST,json!({"error":"Invalid request body"})), "{body}");
    }
    assert_eq!(send(&router, Method::POST, &path, "{}", Some("https://foreign.invalid")).await?,
        (StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"})));
    sqlx::query("INSERT INTO mastra_datasets(id,name,version,\"createdAt\",\"updatedAt\") VALUES('other','other',0,now(),now())")
        .execute(&pool).await?;
    assert_eq!(send(&router, Method::POST, &path.replacen("/ds/", "/other/", 1), "{}", None).await?,
        (StatusCode::NOT_FOUND, json!({"error":"Experiment not found: targeted"})));
    assert_eq!(send(&router, Method::POST, &item_run(&future), "{}", None).await?,
        (StatusCode::NOT_FOUND, json!({"error":format!("Item {future} not found in dataset ds at version 4")})));
    for (target, status, error) in [
        ("ghost-processor",StatusCode::NOT_FOUND,"Target not found: workflow \"ghost-processor\""),
        ("code-agent-input-processor",StatusCode::NOT_IMPLEMENTED,"native_route_unavailable"),
    ] {
        sqlx::query(r#"UPDATE mastra_experiments SET "targetId"=$1 WHERE id='targeted'"#).bind(target).execute(&pool).await?;
        assert_eq!(send(&router, Method::POST, &path, "{}", None).await?, (status,json!({"error":error})));
    }
    sqlx::query(r#"UPDATE mastra_experiments SET "targetId"=$1 WHERE id='targeted'"#).bind(TARGET).execute(&pool).await?;
    sqlx::query(r#"UPDATE mastra_datasets SET "scorerIds"='["configured-scorer"]' WHERE id='ds'"#).execute(&pool).await?;
    let scored = ok(&router, Method::POST, &path, json!({})).await?;
    assert_eq!(scored["scores"], json!([]), "admission stays pending without a stored judge gateway");
    assert_eq!(effects(&pool).await?, (1, 0, 0, 0));
    let pending_jobs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mastra_experiment_scorer_jobs WHERE \"experimentId\"='targeted' AND status='pending'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(pending_jobs, 1);
    let explicit_empty = ok(&router, Method::POST, &item_run(&unscored), json!({})).await?;
    assert!(explicit_empty["result"]["output"].is_object());
    assert_eq!(explicit_empty["scores"], json!([]));
    sqlx::query(r#"UPDATE mastra_datasets SET "scorerIds"=NULL WHERE id='ds'"#).execute(&pool).await?;

    for (path, message) in [(path, "Processor cyber-refusal-handler requires messageList or messages for processOutputStep phase"),
        (item_run(&tripwire), "Workflow tripwire: continue")] {
        let failed = ok(&router, Method::POST, &path, json!({})).await?;
        assert_eq!(failed["result"]["error"], json!({"message":message}));
        assert_eq!(failed["result"]["output"], Value::Null);
        assert_eq!(failed["scores"], json!([]));
        assert!(results(&router).await?["results"].as_array().ok_or("missing rows")?.contains(&failed["result"]));
    }
    assert_eq!(effects(&pool).await?, (3, 0, 0, 0));

    let before = results(&router).await?;
    sqlx::raw_sql("CREATE TRIGGER failed_trial BEFORE INSERT OR UPDATE ON mastra_experiment_results
        FOR EACH ROW EXECUTE FUNCTION fail_dataset_insert();").execute(&pool).await?;
    assert_eq!(send(&router, Method::POST, &item_run(&unscored), r#"{"attempt":2}"#, None).await?,
        (StatusCode::INTERNAL_SERVER_ERROR,json!({"error":"Error running experiment item"})));
    assert_eq!(results(&router).await?, before);
    assert_eq!(effects(&pool).await?, (3, 0, 0, 0));
    Ok(())
}

type JudgeCalls = std::sync::Arc<std::sync::Mutex<Vec<Value>>>;

async fn judge_handler(
    axum::extract::State(calls): axum::extract::State<JudgeCalls>,
    axum::Json(body): axum::Json<Value>,
) -> axum::Json<Value> {
    calls.lock().unwrap().push(body);
    axum::Json(json!({
        "choices":[{"message":{"content":json!({"score":0.73,"reason":"Faithful final answer."}).to_string()},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":21,"completion_tokens":11,"total_tokens":32}
    }))
}

#[tokio::test]
async fn targeted_run_scores_admitted_items_through_the_stored_judge() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    let calls: JudgeCalls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let app = axum::Router::new().route("/v1/chat/completions", axum::routing::post(judge_handler))
        .with_state(calls.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let router = router.layer(axum::Extension(
        crate::units::factory_stored_judge_runtime::StoredJudgeConfig::gateway(&base, "targeted-judge-key")?,
    ));
    sqlx::query(
        r#"INSERT INTO mastra_scorer_definitions (id,status,"activeVersionId","authorId","organizationId","projectId","createdAt","updatedAt")
           VALUES ('judge-live','published','ver-targeted-judge','local','local',NULL,now(),now())"#,
    ).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO mastra_scorer_definition_versions (id,"scorerDefinitionId","versionNumber",name,type,model,instructions,"createdAt")
           VALUES ('ver-targeted-judge','judge-live',1,'Targeted output judge','llm-judge','{"provider":"mastra","name":"openai/fixture-judge"}','Judge the targeted experiment output against its input.',now())"#,
    ).execute(&pool).await?;
    let item = add(&router, json!({"input":{"phase":"outputStep","messages":[]}})).await?;
    create(&router).await?;
    sqlx::query(r#"UPDATE mastra_experiments SET "scorerIds"='["judge-live"]' WHERE id='targeted'"#)
        .execute(&pool).await?;
    let body = ok(&router, Method::POST, &item_run(&item), json!({})).await?;
    let scores = body["scores"].as_array().ok_or("missing scores")?;
    assert_eq!(scores.len(), 1);
    assert_eq!(scores[0]["scorerId"], json!("judge-live"));
    assert_eq!(scores[0]["score"], json!(0.73));
    assert_eq!(scores[0]["reason"], json!("Faithful final answer."));
    let row: (String, String, String, String, String, String, f64, String, String) = sqlx::query_as(
        r#"SELECT "runId","entityId","userId","organizationId",source,"entityType",score,"datasetId","datasetItemId"
           FROM mastra_scorers WHERE "runId"='targeted'"#,
    ).fetch_one(&pool).await?;
    assert_eq!(row.0, "targeted");
    assert_eq!(row.1, item);
    assert_eq!(row.2, "local");
    assert_eq!(row.3, "local");
    assert_eq!(row.4, "EVAL");
    assert_eq!(row.5, "DATASET_ITEM");
    assert_eq!(row.6, 0.73);
    assert_eq!(row.7, "ds");
    assert_eq!(row.8, item);
    let job_status: String = sqlx::query_scalar(
        r#"SELECT status FROM mastra_experiment_scorer_jobs WHERE "experimentId"='targeted'"#,
    ).fetch_one(&pool).await?;
    assert_eq!(job_status, "completed");
    let calls_guard = calls.lock().unwrap();
    assert_eq!(calls_guard.len(), 1);
    let prompt = calls_guard[0]["messages"][1]["content"]
        .as_str().ok_or("missing judge prompt")?;
    assert!(prompt.contains("outputStep"), "judge prompt must carry item input: {prompt}");
    drop(calls_guard);
    server.abort();
    Ok(())
}
