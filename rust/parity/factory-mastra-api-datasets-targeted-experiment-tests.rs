use super::super::*;
use super::*;

// Raw-body request helper for malformed JSON and origin-gate cases.
async fn raw_request(
    router: &Router,
    method: Method,
    path: &str,
    body: &str,
    origin: Option<&str>,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("content-type", "application/json");
    if let Some(origin) = origin {
        builder = builder.header("origin", origin);
    }
    let response = router
        .clone()
        .oneshot(builder.body(Body::from(body.to_owned()))?)
        .await?;
    let status = response.status();
    let data = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&data)?))
}

// seed_targeted_experiment pins datasetVersion=0; the pin test needs a
// custom version and a live item revision below it.
async fn seed_experiment_at_version(
    pool: &PgPool,
    id: &str,
    dataset_id: &str,
    version: i32,
    target_type: &str,
    target_id: &str,
    status: &str,
    total_items: i32,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        "INSERT INTO mastra_experiments(id,name,status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"datasetId\",\"datasetVersion\",\"targetType\",\"targetId\",\"createdAt\",\"startedAt\",\"updatedAt\") VALUES($1,$2,$3,$4,0,0,0,$5,$6,$7,$8,$9::text::timestamp,$9::text::timestamp,$9::text::timestamp)",
    )
    .bind(id)
    .bind(id)
    .bind(status)
    .bind(total_items)
    .bind(dataset_id)
    .bind(version)
    .bind(target_type)
    .bind(target_id)
    .bind("2026-01-01 00:00:00")
    .execute(pool)
    .await?;
    Ok(())
}

async fn results_of(
    pool: &PgPool,
    experiment_id: &str,
) -> Result<Vec<Value>, Box<dyn Error>> {
    let rows = sqlx::query_scalar::<_, Value>(
        "SELECT to_jsonb(r) FROM mastra_experiment_results r WHERE \"experimentId\"=$1 ORDER BY COALESCE(attempt,0) ASC, id ASC",
    )
    .bind(experiment_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

// Original pin selection: latest item revision valid at the experiment's
// pinned dataset version wins, not the latest revision overall.
#[tokio::test]
async fn targeted_run_pins_item_at_experiment_version_and_reads_back() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_item(
        &pool,
        "ds",
        "it-1",
        0,
        r#"{"q":"a","stepNumber":1}"#,
        None,
    )
    .await?;
    sqlx::query("UPDATE mastra_dataset_items SET \"validTo\"=2 WHERE id='it-1' AND \"datasetVersion\"=0")
        .execute(&pool)
        .await?;
    seed_item(
        &pool,
        "ds",
        "it-1",
        2,
        r#"{"q":"a","stepNumber":9}"#,
        None,
    )
    .await?;
    sqlx::query("UPDATE mastra_datasets SET version=1 WHERE id='ds'")
        .execute(&pool)
        .await?;
    seed_experiment_at_version(&pool, "e-pin", "ds", 1, "workflow", WORKFLOW_TARGET, "running", 1)
        .await?;
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-pin/items/it-1/run",
        json!({"attempt":0}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let result = &body["result"];
    assert_eq!(result["targetType"], json!("workflow"));
    assert_eq!(result["attempt"], json!(0));
    assert_eq!(result["retryCount"], json!(0));
    assert!(result["error"].is_null(), "{result}");
    // Phase mismatch runs every processor step cleanly; result is the last
    // step output (empty object), not the pinned item payload.
    assert_eq!(result["output"], json!({}), "{result}");
    assert_eq!(result["itemDatasetVersion"], json!(0), "{result}");
    assert_eq!(result["input"], json!({"q":"a","stepNumber":1}), "{result}");
    assert_eq!(body["scores"], json!([]));
    // The pinned revision, not the latest one, is what executed.
    let listed = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-pin/results",
        Value::Null,
    )
    .await?;
    assert_eq!(listed.0, StatusCode::OK);
    assert_eq!(listed.1["pagination"]["total"], json!(1));
    assert_eq!(listed.1["results"][0], *result);
    Ok(())
}

// Original upsert identity: COALESCE(attempt,0) folds legacy NULL attempts
// into attempt 0, replacing the row in place (id and createdAt preserved);
// distinct attempts get distinct rows; concurrent first writes collide on
// the unique index exactly like the original pg constraint.
#[tokio::test]
async fn targeted_run_attempt_identity_and_concurrency() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_targeted_experiment(
        &pool,
        "e-retry",
        "ds",
        "workflow",
        WORKFLOW_TARGET,
        "running",
        1,
        "2026-01-01 00:00:00",
    )
    .await?;
    seed_item(&pool, "ds", "it-1", 0, r#"{"q":"legacy-new"}"#, None).await?;
    seed_result(
        &pool,
        "legacy-row",
        "e-retry",
        "it-1",
        r#"{"q":"old"}"#,
        None,
        Some(r#"{"message":"old error"}"#),
        "2025-12-01 00:00:00",
        "2025-12-01 00:01:00",
        3,
        None,
    )
    .await?;
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-retry/items/it-1/run",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"]["attempt"], json!(0));
    assert_eq!(body["result"]["retryCount"], json!(0));
    assert!(body["result"]["error"].is_null(), "{body}");
    assert_eq!(body["result"]["input"], json!({"q":"legacy-new"}));
    let rows = results_of(&pool, "e-retry").await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["id"], json!("legacy-row"));
    assert_eq!(rows[0]["createdAt"], json!("2025-12-01T00:00:00"), "{rows:?}");
    // Repeating the same attempt replaces in place: same id, same createdAt.
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-retry/items/it-1/run",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = results_of(&pool, "e-retry").await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["id"], json!("legacy-row"));
    assert_eq!(rows[0]["createdAt"], json!("2025-12-01T00:00:00"), "{rows:?}");
    // A distinct attempt gets its own row.
    let (status, _) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-retry/items/it-1/run",
        json!({"attempt":1}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let rows = results_of(&pool, "e-retry").await?;
    assert_eq!(rows.len(), 2, "{rows:?}");
    // Concurrent writes of the same fresh attempt: the unique index lets
    // exactly one through, the loser sees the storage error like original pg.
    let (first, second) = tokio::join!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments/e-retry/items/it-1/run",
            json!({"attempt":2}),
        ),
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments/e-retry/items/it-1/run",
            json!({"attempt":2}),
        ),
    );
    let mut statuses = [first?.0, second?.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::INTERNAL_SERVER_ERROR]);
    let rows = results_of(&pool, "e-retry").await?;
    let attempt_two: Vec<&Value> = rows.iter().filter(|row| row["attempt"] == json!(2)).collect();
    assert_eq!(attempt_two.len(), 1, "{rows:?}");
    Ok(())
}

// Original finalize ordering: items with an error row across attempts count
// as succeeded when any attempt has no error; untouched items count as
// skipped; terminal experiments reject further item runs.
#[tokio::test]
async fn targeted_run_finalize_ordering_and_terminal_gate() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_targeted_experiment(
        &pool,
        "e-final",
        "ds",
        "workflow",
        WORKFLOW_TARGET,
        "running",
        2,
        "2026-01-01 00:00:00",
    )
    .await?;
    seed_item(&pool, "ds", "it-a", 0, r#"{"phase":"input"}"#, None).await?;
    seed_item(&pool, "ds", "it-b", 0, r#"{"q":"b"}"#, None).await?;
    // Attempt 0 fails inside the processor: no messages for the input phase.
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-final/items/it-a/run",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["result"]["error"]["message"],
        json!("Processor task-state requires messageList or messages for processInput phase")
    );
    assert!(body["result"]["output"].is_null(), "{body}");
    assert_eq!(body["scores"], json!([]));
    // Attempt 1 succeeds on the same item after fixing the stored input.
    sqlx::query("UPDATE mastra_dataset_items SET input='{\"q\":\"ok\"}'::jsonb WHERE id='it-a' AND \"datasetVersion\"=0")
        .execute(&pool)
        .await?;
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-final/items/it-a/run",
        json!({"attempt":1}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["result"]["error"].is_null(), "{body}");
    assert_eq!(body["result"]["attempt"], json!(1));
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-final/finalize",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], json!("completed"));
    assert_eq!(body["succeededCount"], json!(1));
    assert_eq!(body["failedCount"], json!(0));
    assert_eq!(body["skippedCount"], json!(1));
    // Terminal gate: the route-level check fires before settlement.
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-final/items/it-b/run",
        json!({}),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "{body}"
    );
    assert_eq!(
        body["error"],
        json!("Experiment e-final is already completed; no further items can be run")
    );
    Ok(())
}

#[tokio::test]
async fn targeted_run_rejections_and_target_seams() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_targeted_experiment(
        &pool,
        "e-4",
        "ds",
        "workflow",
        WORKFLOW_TARGET,
        "running",
        1,
        "2026-01-01 00:00:00",
    )
    .await?;
    seed_item(&pool, "ds", "it-4", 0, r#"{"q":"a"}"#, None).await?;
    seed_dataset(&pool, "ds-4other").await?;
    seed_targeted_experiment(
        &pool,
        "e-4other",
        "ds-4other",
        "workflow",
        WORKFLOW_TARGET,
        "running",
        1,
        "2026-01-01 00:00:00",
    )
    .await?;
    seed_targeted_experiment(
        &pool,
        "e-4ghost",
        "ds",
        "workflow",
        "ghost-workflow",
        "running",
        1,
        "2026-01-01 00:00:00",
    )
    .await?;
    seed_experiment(
        &pool,
        "e-4notarget",
        "ds",
        "no target experiment",
        "completed",
        1,
        1,
        0,
        "2026-01-01 00:00:00",
        None,
    )
    .await?;
    // Body schema rejections.
    for body in [r#"{"attempt":-1}"#, r#"{"attempt":1.5}"#, r#"{"attempt":1e20}"#] {
        let (status, _) = raw_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments/e-4/items/it-4/run",
            body,
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    let (status, _) = raw_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-4/items/it-4/run",
        "{bad json",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-4/items/it-4/run",
        json!({"requestContext":[]}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Fractional-but-integral attempt passes like original zod int().
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-4/items/it-4/run",
        json!({"attempt":1.0}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"]["attempt"], json!(1));
    // Origin gate.
    let (status, _) = raw_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-4/items/it-4/run",
        "{}",
        Some("https://evil.example"),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Dataset-scoped experiment lookup.
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-4other/items/it-4/run",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], json!("Experiment not found: e-4other"));
    // Missing item at the pinned version.
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-4/items/it-none/run",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        body["error"],
        json!("Item it-none not found in dataset ds at version 0")
    );
    // Unregistered workflow target.
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-4ghost/items/it-4/run",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        body["error"],
        json!("Target not found: workflow \"ghost-workflow\"")
    );
    // Route-level no-target check precedes the terminal-status check.
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-4notarget/items/it-4/run",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"],
        json!("Experiment e-4notarget has no target; ingest results via submitExperimentResult instead")
    );
    Ok(())
}

#[tokio::test]
async fn targeted_run_processor_failure_write_failure_and_purge() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_targeted_experiment(
        &pool,
        "e-t5",
        "ds",
        "workflow",
        WORKFLOW_TARGET,
        "running",
        3,
        "2026-01-01 00:00:00",
    )
    .await?;
    seed_item(&pool, "ds", "it-t5fail", 0, r#"{"phase":"input"}"#, None).await?;
    seed_item(&pool, "ds", "it-t5write", 0, r#"{"q":"w"}"#, None).await?;
    seed_item(&pool, "ds", "it-t5purge", 0, r#"{"q":"p"}"#, None).await?;
    // Processor failure settles as an error row with no output.
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-t5/items/it-t5fail/run",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["result"]["error"]["message"],
        json!("Processor task-state requires messageList or messages for processInput phase")
    );
    assert!(body["result"]["output"].is_null(), "{body}");
    assert_eq!(body["scores"], json!([]));
    // Storage failure on insert surfaces as the original storage error.
    sqlx::query(
        "CREATE TRIGGER fail_targeted_result_insert BEFORE INSERT ON mastra_experiment_results FOR EACH ROW EXECUTE FUNCTION fail_dataset_insert()",
    )
    .execute(&pool)
    .await?;
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-t5/items/it-t5write/run",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"], json!("Error running experiment item"));
    sqlx::query("DROP TRIGGER fail_targeted_result_insert ON mastra_experiment_results")
        .execute(&pool)
        .await?;
    let rows = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM mastra_experiment_results WHERE \"itemId\"='it-t5write'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(rows, 0);
    // Purge interleave: settle after purge keeps the row redacted.
    let (status, _) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-t5/items/it-t5purge/run",
        json!({"attempt":0}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = path_request(
        &router,
        Method::DELETE,
        "/api/datasets/ds/items/it-t5purge/purge",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-t5/items/it-t5purge/run",
        json!({"attempt":0}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = results_of(&pool, "e-t5").await?;
    let purged = rows
        .iter()
        .find(|row| row["itemId"] == json!("it-t5purge"))
        .expect("purged item row missing");
    assert!(purged["input"].is_null(), "{purged}");
    assert!(purged["output"].is_null(), "{purged}");
    assert!(purged["error"].is_null(), "{purged}");
    assert_eq!(purged["metadata"]["__purged"], json!(true), "{purged}");
    Ok(())
}

#[tokio::test]
async fn targeted_run_scorer_resolution_seams() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    // Experiment-level ids win over item and dataset.
    seed_dataset(&pool, "ds-t6exp").await?;
    seed_item(&pool, "ds-t6exp", "it-t6exp", 0, r#"{"q":"a"}"#, None).await?;
    seed_targeted_experiment(
        &pool,
        "e-t6exp",
        "ds-t6exp",
        "workflow",
        WORKFLOW_TARGET,
        "running",
        1,
        "2026-01-01 00:00:00",
    )
    .await?;
    sqlx::query("UPDATE mastra_experiments SET \"scorerIds\"='{\"ghost-exp\"}'::jsonb WHERE id='e-t6exp'")
        .execute(&pool)
        .await?;
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds-t6exp/experiments/e-t6exp/items/it-t6exp/run",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["result"]["error"]["message"],
        json!("Experiment scorer configuration references unregistered scorer IDs: ghost-exp")
    );
    assert!(body["result"]["output"].is_null(), "{body}");
    // Item-level ids apply only when the experiment defines none.
    seed_dataset(&pool, "ds-t6item").await?;
    seed_item(
        &pool,
        "ds-t6item",
        "it-t6item",
        0,
        r#"{"q":"a"}"#,
        None,
    )
    .await?;
    sqlx::query("UPDATE mastra_dataset_items SET \"scorerIds\"='[\"ghost-item\"]'::jsonb WHERE id='it-t6item' AND \"datasetId\"='ds-t6item'")
        .execute(&pool)
        .await?;
    seed_targeted_experiment(
        &pool,
        "e-t6item",
        "ds-t6item",
        "workflow",
        WORKFLOW_TARGET,
        "running",
        1,
        "2026-01-01 00:00:00",
    )
    .await?;
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds-t6item/experiments/e-t6item/items/it-t6item/run",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["result"]["error"]["message"],
        json!("Item scorer configuration references unregistered scorer IDs: ghost-item")
    );
    // Dataset-level ids are the last fallback.
    seed_dataset(&pool, "ds-t6ds").await?;
    sqlx::query("UPDATE mastra_datasets SET \"scorerIds\"='[\"ghost-ds\"]'::jsonb WHERE id='ds-t6ds'")
        .execute(&pool)
        .await?;
    seed_item(&pool, "ds-t6ds", "it-t6ds", 0, r#"{"q":"a"}"#, None).await?;
    seed_targeted_experiment(
        &pool,
        "e-t6ds",
        "ds-t6ds",
        "workflow",
        WORKFLOW_TARGET,
        "running",
        1,
        "2026-01-01 00:00:00",
    )
    .await?;
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds-t6ds/experiments/e-t6ds/items/it-t6ds/run",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["result"]["error"]["message"],
        json!("Dataset scorer configuration references unregistered scorer IDs: ghost-ds")
    );
    // An explicit empty list resolves cleanly and execution proceeds.
    seed_dataset(&pool, "ds-t6empty").await?;
    seed_item(&pool, "ds-t6empty", "it-t6empty", 0, r#"{"q":"a"}"#, None).await?;
    seed_targeted_experiment(
        &pool,
        "e-t6empty",
        "ds-t6empty",
        "workflow",
        WORKFLOW_TARGET,
        "running",
        1,
        "2026-01-01 00:00:00",
    )
    .await?;
    sqlx::query("UPDATE mastra_experiments SET \"scorerIds\"='[]'::jsonb WHERE id='e-t6empty'")
        .execute(&pool)
        .await?;
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds-t6empty/experiments/e-t6empty/items/it-t6empty/run",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["result"]["error"].is_null(), "{body}");
    assert_eq!(body["result"]["output"], json!({}));
    Ok(())
}