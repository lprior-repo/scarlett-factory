use super::*;
use crate::units::factory_scarlett_api_datasets::analysis::{
    output_processor::REPLY_CONTEXT,
    targeted_run::{BEFORE_SETTLEMENT, BeforeSettlement},
};
use std::{cell::RefCell, error::Error, time::Duration};

#[path = "factory-scarlett-api-datasets-targeted-scoring-tests.rs"]
mod scoring;

const EXPERIMENT: &str = "/api/datasets/ds/experiments/targeted";
const TARGET: &str = "code-agent-output-processor";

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
    let response = router
        .clone()
        .oneshot(request.body(Body::from(body.to_owned()))?)
        .await?;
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
        router,
        Method::POST,
        "/api/datasets/ds/experiments",
        json!({"id":"targeted","start":false,"targetType":"workflow","targetId":TARGET}),
    )
    .await
}

fn item_run(item: &str) -> String {
    format!("{EXPERIMENT}/items/{item}/run")
}

async fn results(router: &Router) -> TestResult<Value> {
    ok(
        router,
        Method::GET,
        &format!("{EXPERIMENT}/results"),
        Value::Null,
    )
    .await
}

async fn effects(pool: &PgPool) -> sqlx::Result<(i64, i64, i64, i64)> {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM scarlett_experiment_results),
                (SELECT count(*) FROM scarlett_scorers),
                (SELECT count(*) FROM scarlett_workflow_runs)
                    + (SELECT count(*) FROM scarlett_workflow_run_entries)
                    + (SELECT count(*) FROM scarlett_workflow_run_owners),
                (SELECT count(*) FROM scarlett_schedule_triggers)
                    + (SELECT count(*) FROM scarlett_background_tasks)
                    + (SELECT count(*) FROM factory_pending_starts)
                    + (SELECT count(*) FROM factory_deferred_decisions)",
    )
    .fetch_one(pool)
    .await
}

async fn assert_no_scoring_jobs(pool: &PgPool) -> sqlx::Result<()> {
    let has_jobs: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM scarlett_experiment_scorer_jobs)")
            .fetch_one(pool)
            .await?;
    assert!(!has_jobs, "unscored targeting enqueued a scoring job");
    Ok(())
}

async fn assert_unscored_effects(pool: &PgPool, receipts: i64) -> sqlx::Result<()> {
    assert_eq!(
        effects(pool).await?,
        (receipts, 0, 0, 0),
        "expected only experiment receipts, without scores, workflow rows or unrelated jobs"
    );
    assert_no_scoring_jobs(pool).await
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
    let (router, pool) =
        mounted_fixture_with_zone(&db, full_schema, Some("America/New_York")).await?;
    let zone: String = sqlx::query_scalar("SHOW TimeZone").fetch_one(&pool).await?;
    assert_eq!(zone, "America/New_York");
    let item = add(
        &router,
        json!({"input":{"phase":"outputStep","messages":[]}}),
    )
    .await?;
    create(&router).await?;
    let run = ok(&router, Method::POST, &item_run(&item), json!({})).await?;
    let row = &run["result"];
    let result_id = row["id"].as_str().ok_or("missing result id")?;
    let stored: (i64, i64) = sqlx::query_as(
        r#"SELECT floor(extract(epoch FROM "startedAt") * 1000)::bigint,
            floor(extract(epoch FROM "startedAtZ") * 1000)::bigint
            FROM scarlett_experiment_results WHERE id=$1"#,
    )
    .bind(result_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored.0, stored.1);
    let started = chrono::DateTime::parse_from_rfc3339(
        row["startedAt"].as_str().ok_or("missing startedAt")?,
    )?;
    assert_eq!(started.timestamp_millis(), stored.0);
    let mut txn = pool.begin().await?;
    sqlx::query("SET LOCAL TIME ZONE 'UTC'")
        .execute(&mut *txn)
        .await?;
    sqlx::query(
        r#"UPDATE scarlett_experiment_results SET
        "startedAtZ"='2026-02-10 08:00:00.123',"startedAt"='2026-02-10 07:00:00',
        "completedAtZ"=NULL,"completedAt"='2026-02-10 08:02:00.456',
        "createdAtZ"='2026-02-10 08:01:00.789' WHERE id=$1"#,
    )
    .bind(result_id)
    .execute(&mut *txn)
    .await?;
    txn.commit().await?;
    let path = format!("{EXPERIMENT}/results/{result_id}");
    let reviewed = ok(
        &router,
        Method::PATCH,
        &path,
        json!({"comment":"checked UTC"}),
    )
    .await?;
    assert_eq!(reviewed["startedAt"], "2026-02-10T08:00:00.123Z");
    assert_eq!(reviewed["completedAt"], "2026-02-10T08:02:00.456Z");
    assert_eq!(reviewed["createdAt"], "2026-02-10T08:01:00.789Z");
    assert_eq!(results(&router).await?["results"], json!([reviewed]));
    if full_schema {
        assert_unscored_effects(&pool, 1).await?;
    } else {
        assert_no_scoring_jobs(&pool).await?;
    }
    Ok(())
}

async fn concurrent_attempts(router: &Router, path: &str) -> TestResult<(Value, Value)> {
    let left_hook = Arc::new(BeforeSettlement::default());
    let right_hook = Arc::new(BeforeSettlement::default());
    let left = BEFORE_SETTLEMENT.scope(
        left_hook.clone(),
        ok(router, Method::POST, path, json!({"attempt":1})),
    );
    let right = BEFORE_SETTLEMENT.scope(
        right_hook.clone(),
        ok(router, Method::POST, path, json!({"attempt":1.0})),
    );
    let release = async {
        tokio::join!(
            left_hook.captured.notified(),
            right_hook.captured.notified()
        );
        left_hook.resume.notify_one();
        right_hook.resume.notify_one();
    };
    let (left, right, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(left, right, release)
    })
    .await?;
    Ok((left?, right?))
}

#[tokio::test]
async fn targeted_run_settlement_observes_mounted_finalize_and_purge() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    sqlx::query(
        r#"UPDATE scarlett_datasets SET "scorerIds"='["configured-default"]' WHERE id='ds'"#,
    )
    .execute(&pool)
    .await?;
    let secret = json!({"input":{"phase":"outputStep","messages":[],"text":"private marker"},
        "groundTruth":{"secret":"private marker"},"metadata":{"secret":"private marker"},"scorerIds":[]});
    let purged_item = add(&router, secret.clone()).await?;
    let finalized_item = add(&router, secret).await?;
    create(&router).await?;
    let purge = format!("/api/datasets/ds/items/{purged_item}/purge");
    let (status, settled) =
        race_after_execution(&router, &item_run(&purged_item), Method::DELETE, &purge).await?;
    assert_eq!(status, StatusCode::OK, "{settled}");
    for name in [
        "input",
        "output",
        "groundTruth",
        "error",
        "toolMockReport",
        "comment",
        "tags",
    ] {
        assert_eq!(settled["result"][name], Value::Null, "{name}");
    }
    assert_eq!(settled["result"]["metadata"]["__purged"], true);
    assert!(!settled.to_string().contains("private marker"), "{settled}");
    assert_eq!(
        results(&router).await?["results"],
        json!([settled["result"]])
    );
    let (retry, executed) = REPLY_CONTEXT
        .scope(RefCell::default(), async {
            let retry = ok(
                &router,
                Method::POST,
                &item_run(&purged_item),
                json!({"attempt":0}),
            )
            .await;
            (
                retry,
                REPLY_CONTEXT.with(|observation| observation.borrow().is_some()),
            )
        })
        .await;
    assert!(!executed);
    let retry = retry?;
    let mut expected = settled.clone();
    for timestamp in ["startedAt", "completedAt"] {
        expected["result"][timestamp] = retry["result"][timestamp].clone();
    }
    assert_eq!(retry, expected);
    let snapshot = results(&router).await?;
    assert_eq!(snapshot["results"], json!([retry["result"]]));

    let change_target = r#"UPDATE scarlett_experiments SET "targetId"=$1 WHERE id='targeted'"#;
    sqlx::query(change_target)
        .bind("unknown-processor")
        .execute(&pool)
        .await?;
    assert_eq!(
        send(&router, Method::POST, &item_run(&purged_item), "{}", None).await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Target not found: workflow \"unknown-processor\""})
        )
    );
    sqlx::query(change_target)
        .bind(TARGET)
        .execute(&pool)
        .await?;

    let finalize = format!("{EXPERIMENT}/finalize");
    let (status, late) =
        race_after_execution(&router, &item_run(&finalized_item), Method::POST, &finalize).await?;
    assert_eq!(
        (status, late),
        (
            StatusCode::CONFLICT,
            json!({"error":"Experiment targeted is already completed; no further items can be run"})
        )
    );
    assert_eq!(results(&router).await?, snapshot);
    assert_unscored_effects(&pool, 1).await?;
    Ok(())
}

#[tokio::test]
async fn targeted_run_rechecks_experiment_pin_even_if_the_same_item_is_visible() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    let item = add(
        &router,
        json!({"input":{"phase":"outputStep","messages":[]}}),
    )
    .await?;
    add(
        &router,
        json!({"input":{"phase":"outputStep","messages":[]}}),
    )
    .await?;
    assert_eq!(create(&router).await?["datasetVersion"], 2);
    let hook = Arc::new(BeforeSettlement::default());
    let path = item_run(&item);
    let run = BEFORE_SETTLEMENT.scope(hook.clone(), send(&router, Method::POST, &path, "{}", None));
    let change_pin = async {
        hook.captured.notified().await;
        let updated = sqlx::query(
            r#"UPDATE scarlett_experiments SET "datasetVersion"=1 WHERE id='targeted'"#,
        )
        .execute(&pool)
        .await;
        hook.resume.notify_one();
        updated
    };
    let (run, updated) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(run, change_pin)
    })
    .await?;
    assert_eq!(updated?.rows_affected(), 1);
    assert_eq!(
        run?,
        (
            StatusCode::CONFLICT,
            json!({"error":"Experiment or pinned dataset item changed during execution"})
        )
    );
    assert_unscored_effects(&pool, 0).await?;
    assert_eq!(
        ok(&router, Method::POST, &path, json!({})).await?["result"]["itemDatasetVersion"],
        1
    );
    assert_unscored_effects(&pool, 1).await?;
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
    sqlx::query(r#"UPDATE scarlett_experiments SET "datasetVersion"=NULL WHERE id='targeted'"#)
        .execute(&pool)
        .await?;
    let path = item_run(&item);
    let result = ok(&router, Method::POST, &path, json!({})).await?;
    assert_eq!(result["result"]["itemDatasetVersion"], 2);
    assert_eq!(result["result"]["input"], live);
    assert_eq!(result["result"]["output"]["stepNumber"], 2);
    ok(&router, Method::DELETE, &edit, Value::Null).await?;
    assert_eq!(
        send(&router, Method::POST, &path, r#"{"attempt":1}"#, None).await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":format!("Item {item} not found in dataset ds at version undefined")}),
        )
    );
    assert_eq!(
        results(&router).await?["results"],
        json!([result["result"]])
    );
    assert_unscored_effects(&pool, 1).await?;
    Ok(())
}

async fn race_after_execution(
    router: &Router,
    run: &str,
    intervening_method: Method,
    intervening_path: &str,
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
    })
    .await?;
    let (status, body) = intervened?;
    assert_eq!(status, StatusCode::OK, "{intervening_path}: {body}");
    settled
}

#[tokio::test]
async fn targeted_run_rejects_bad_requests_and_records_processor_failure() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    let invalid = add(&router, json!({"input":{"phase":"outputStep"}})).await?;
    let tripwire = add(
        &router,
        json!({"input":{
            "phase":"outputStep","messages":[],"finishReason":"content-filter",
            "providerMetadata":{"fixture":{"stopDetails":{"category":"cyber"}}}
        }}),
    )
    .await?;
    let unscored = add(
        &router,
        json!({"input":{"phase":"outputStep","messages":[]},"scorerIds":[]}),
    )
    .await?;
    let system = add(
        &router,
        json!({"input":{"phase":"outputStep","stepNumber":7,"messages":[],
        "systemMessages":[{"role":"system","content":"Pinned system instruction"}]}}),
    )
    .await?;
    assert_eq!(create(&router).await?["datasetVersion"], 4);
    ok(
        &router,
        Method::PATCH,
        &format!("/api/datasets/ds/items/{system}"),
        json!({
            "input":{"phase":"outputStep","stepNumber":7,"messages":[]}
        }),
    )
    .await?;
    assert_eq!(
        send(&router, Method::POST, &item_run(&system), "{}", None).await?,
        (
            StatusCode::NOT_IMPLEMENTED,
            json!({"error":"Native output processor requires outputStep with empty messages and systemMessages"})
        )
    );
    assert_eq!(results(&router).await?["results"], json!([]));
    let future = add(
        &router,
        json!({"input":{"phase":"outputStep","messages":[]}}),
    )
    .await?;
    let path = item_run(&invalid);
    for body in [
        "{",
        "[]",
        r#"{"attempt":-1}"#,
        r#"{"attempt":1.25}"#,
        r#"{"attempt":2147483648}"#,
        r#"{"requestContext":[]}"#,
    ] {
        assert_eq!(
            send(&router, Method::POST, &path, body, None).await?,
            (
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"})
            ),
            "{body}"
        );
    }
    assert_eq!(
        send(
            &router,
            Method::POST,
            &path,
            "{}",
            Some("https://foreign.invalid")
        )
        .await?,
        (StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"}))
    );
    sqlx::query("INSERT INTO scarlett_datasets(id,name,version,\"createdAt\",\"updatedAt\") VALUES('other','other',0,now(),now())")
        .execute(&pool).await?;
    assert_eq!(
        send(
            &router,
            Method::POST,
            &path.replacen("/ds/", "/other/", 1),
            "{}",
            None
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: targeted"})
        )
    );
    assert_eq!(
        send(&router, Method::POST, &item_run(&future), "{}", None).await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":format!("Item {future} not found in dataset ds at version 4")})
        )
    );
    for (target, status, error) in [
        (
            "ghost-processor",
            StatusCode::NOT_FOUND,
            "Target not found: workflow \"ghost-processor\"",
        ),
        (
            "code-agent-input-processor",
            StatusCode::NOT_IMPLEMENTED,
            "native_route_unavailable",
        ),
    ] {
        sqlx::query(r#"UPDATE scarlett_experiments SET "targetId"=$1 WHERE id='targeted'"#)
            .bind(target)
            .execute(&pool)
            .await?;
        assert_eq!(
            send(&router, Method::POST, &path, "{}", None).await?,
            (status, json!({"error":error}))
        );
    }
    sqlx::query(r#"UPDATE scarlett_experiments SET "targetId"=$1 WHERE id='targeted'"#)
        .bind(TARGET)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE scarlett_datasets SET "scorerIds"='["configured-scorer"]' WHERE id='ds'"#,
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        send(&router, Method::POST, &path, "{}", None).await?,
        (
            StatusCode::NOT_IMPLEMENTED,
            json!({"error":"Native targeted experiment scoring is not supported"})
        )
    );
    assert_unscored_effects(&pool, 0).await?;
    let explicit_empty = ok(&router, Method::POST, &item_run(&unscored), json!({})).await?;
    assert!(explicit_empty["result"]["output"].is_object());
    assert_eq!(explicit_empty["scores"], json!([]));
    sqlx::query(r#"UPDATE scarlett_datasets SET "scorerIds"=NULL WHERE id='ds'"#)
        .execute(&pool)
        .await?;

    for (path, message) in [
        (
            path,
            "Processor cyber-refusal-handler requires messageList or messages for processOutputStep phase",
        ),
        (item_run(&tripwire), "Workflow tripwire: continue"),
    ] {
        let failed = ok(&router, Method::POST, &path, json!({})).await?;
        assert_eq!(failed["result"]["error"], json!({"message":message}));
        assert_eq!(failed["result"]["output"], Value::Null);
        assert_eq!(failed["scores"], json!([]));
        assert!(
            results(&router).await?["results"]
                .as_array()
                .ok_or("missing rows")?
                .contains(&failed["result"])
        );
    }
    assert_unscored_effects(&pool, 3).await?;

    let before = results(&router).await?;
    sqlx::raw_sql(
        "CREATE TRIGGER failed_trial BEFORE INSERT OR UPDATE ON scarlett_experiment_results
        FOR EACH ROW EXECUTE FUNCTION fail_dataset_insert();",
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        send(
            &router,
            Method::POST,
            &item_run(&unscored),
            r#"{"attempt":2}"#,
            None
        )
        .await?,
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error running experiment item"})
        )
    );
    assert_eq!(results(&router).await?, before);
    assert_unscored_effects(&pool, 3).await?;
    Ok(())
}
