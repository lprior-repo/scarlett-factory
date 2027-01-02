use super::*;

#[tokio::test]
async fn experiment_start_admits_validations_without_claiming_execution()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    seed_item(pool, "ds", "start-item", 0, r#"{"q":"a"}"#, None).await?;
    let path = "/api/datasets/ds/experiments";
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            path,
            json!({"start":true,"targetType":"workflow","targetId":WORKFLOW_TARGET,"scorerIds":["missing-scorer"]}),
        ).await?,
        (
            StatusCode::NOT_IMPLEMENTED,
            json!({"error":"Native targeted experiment scoring is not supported"}),
        )
    );
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            path,
            json!({"start":true,"targetType":"workflow","targetId":WORKFLOW_TARGET}),
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Item start-item has unsupported input for target workflow"})
        )
    );
    let persisted: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM scarlett_experiments),(SELECT count(*) FROM scarlett_experiment_results)",
    ).fetch_one(pool).await?;
    assert_eq!(persisted, (0, 0));
    Ok(())
}

#[tokio::test]
async fn experiment_version_and_trial_never_wrap_or_silently_default() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let path = "/api/datasets/ds/experiments";
    for (body, field, message) in [
        (
            json!({"start":false,"version":4294967296_i64}),
            "version",
            "Dataset version is outside the supported 32-bit integer range",
        ),
        (
            json!({"start":false,"version":"0.25"}),
            "version",
            "Invalid input: expected int, received number",
        ),
        (
            json!({"start":false,"grouping":{"trialIndex":4294967296_i64}}),
            "grouping.trialIndex",
            "Expected a non-negative 32-bit integer",
        ),
        (
            json!({"start":false,"grouping":"invalid"}),
            "grouping",
            "Expected an object",
        ),
        (
            json!({"start":false,"grouping":{"comparisonId":42}}),
            "grouping.comparisonId",
            "Expected a non-empty string of at most 128 bytes",
        ),
        (
            json!({"start":false,"grouping":{"variantId":" "}}),
            "grouping.variantId",
            "Expected a non-empty string of at most 128 bytes",
        ),
        (
            json!({"start":false,"agentModel":"gpt-4"}),
            "agentModel",
            "Invalid input: expected object, received string",
        ),
    ] {
        assert_eq!(
            path_request(&router, Method::POST, path, body).await?,
            (
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]})
            )
        );
    }
    seed_item(&pool, "ds", "it-1", 0, r#"{"q":"a"}"#, None).await?;
    let (status, created) = path_request(&router, Method::POST, path, json!({"start":false,"version":"0","metadata":{"source":"native"}})).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["datasetVersion"], 0);
    let persisted: Vec<(Option<i32>, Value)> = sqlx::query_as(
        "SELECT \"trialIndex\",metadata FROM scarlett_experiments WHERE \"datasetId\"='ds'",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(persisted, [(None, json!({"source":"native"}))]);
    Ok(())
}

#[tokio::test]
async fn trial_protocol_is_required_and_frozen() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_item(&pool, "ds", "trial-item", 0, r#"{"q":"a"}"#, None).await?;
    let path = "/api/datasets/ds/experiments";
    let (status, rejected) = path_request(&router, Method::POST, path,
        json!({"start":false,"grouping":{"trialIndex":0}})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(rejected["issues"][0]["code"], "trial_protocol_required");
    let (status, legacy) = path_request(&router, Method::POST, path,
        json!({"id":"legacy-trial","start":false})).await?;
    assert_eq!(status, StatusCode::OK, "{legacy}");
    sqlx::query("UPDATE scarlett_experiments SET \"trialIndex\"=0 WHERE id=$1")
        .bind("legacy-trial").execute(&pool).await?;
    let (status, retried) = path_request(&router, Method::POST, path,
        json!({"id":"legacy-trial","start":false,"grouping":{"trialIndex":0}})).await?;
    assert_eq!(status, StatusCode::OK, "{retried}");
    assert_eq!(retried["experimentId"], "legacy-trial");
    let protocol = json!({"claim":"improve latency","workload":"held workload","incumbent":"baseline","intervention":"candidate","metric":"p95","guardrails":"errors","budget":"100 runs","stoppingRule":"100 samples"});
    let (status, created) = path_request(&router, Method::POST, path,
        json!({"start":false,"grouping":{"trialIndex":0},"metadata":{"trialProtocol":protocol}})).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["experimentId"].as_str().ok_or("experimentId missing")?;
    let detail_path = format!("{path}/{id}");
    let (status, _) = path_request(&router, Method::PATCH, &detail_path,
        json!({"metadata":{"trialProtocol":{"claim":"changed"}}})).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, detail) = path_request(&router, Method::GET, &detail_path, Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["metadata"]["trialProtocol"], protocol);
    Ok(())
}

#[tokio::test]
async fn dataset_experiment_result_submit_upsert_review_and_run_contracts()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    seed_item(
        pool,
        "ds",
        "it-1",
        0,
        r#"{"q":"a"}"#,
        Some(r#"{"a":"ans"}"#),
    )
    .await?;
    seed_dataset(pool, "ds2").await?;
    let (status, up) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments",
        json!({"name":"up experiment","start":false}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{up}");
    let e_up = up["experimentId"]
        .as_str()
        .ok_or("e-up missing")?
        .to_owned();
    seed_targeted_experiment(
        pool,
        "e-target",
        "ds",
        "workflow",
        WORKFLOW_TARGET,
        "running",
        1,
        "2026-01-05 00:00:00",
    )
    .await?;
    seed_experiment(
        pool,
        "e-done",
        "ds",
        "done experiment",
        "completed",
        1,
        1,
        0,
        "2026-01-05 00:00:00",
        Some("2026-01-05 00:30:00"),
    )
    .await?;
    // Canonical run-item order is no-target(400) before completed(409), so the
    // completed-run conflict only fires when the experiment carries a target.
    // e-done stays target-less to exercise the submit-409 path (its target check
    // is skipped); e-done-run carries the workflow target to exercise run-409.
    seed_targeted_experiment(
        pool,
        "e-done-run",
        "ds",
        "workflow",
        WORKFLOW_TARGET,
        "completed",
        1,
        "2026-01-05 00:00:00",
    )
    .await?;
    seed_experiment(
        pool,
        "e-other",
        "ds",
        "other experiment",
        "running",
        1,
        0,
        0,
        "2026-01-05 00:00:00",
        None,
    )
    .await?;

    // submit inserts a result sourced from the item.
    let (status, submitted) = path_request(
        &router,
        Method::POST,
        &format!("/api/datasets/ds/experiments/{e_up}/results"),
        json!({"itemId":"it-1","output":{"answer":"ok"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(submitted["experimentId"], json!(e_up));
    assert_eq!(submitted["itemId"], json!("it-1"));
    assert_eq!(submitted["input"], json!({"q":"a"}));
    assert_eq!(submitted["output"], json!({"answer":"ok"}));
    assert_eq!(submitted["groundTruth"], json!({"a":"ans"}));
    assert_eq!(submitted["error"], json!(null));
    assert_eq!(submitted["attempt"], json!(0));
    assert_eq!(submitted["targetType"], json!(null));

    // resubmitting the same item/attempt updates in place.
    let (status, updated) = path_request(
        &router,
        Method::POST,
        &format!("/api/datasets/ds/experiments/{e_up}/results"),
        json!({"itemId":"it-1","output":{"answer":"better"},
            "startedAt":"2026-01-06T08:00:00.123Z","completedAt":"2026-01-06T09:00:00.456Z"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["output"], json!({"answer":"better"}));
    let (status, listed) = path_request(
        &router,
        Method::GET,
        &format!("/api/datasets/ds/experiments/{e_up}/results"),
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["pagination"]["total"], json!(1));
    assert_eq!(listed["results"][0]["output"], json!({"answer":"better"}));

    // targeted experiment rejects flat ingestion.
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments/e-target/results",
            json!({"itemId":"it-1"})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Experiment e-target has a target (workflow \"code-agent-input-processor\"); results are produced by Scarlett, not ingested. Use runExperimentItem instead."})
        )
    );
    // completed experiment rejects further results.
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments/e-done/results",
            json!({"itemId":"it-1"})
        )
        .await?,
        (
            StatusCode::CONFLICT,
            json!({"error":"Experiment e-done is already completed; no further results can be submitted"})
        )
    );
    // unknown item rejected.
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            &format!("/api/datasets/ds/experiments/{e_up}/results"),
            json!({"itemId":"missing-item"})
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Item missing-item not found in dataset ds at version 0"})
        )
    );

    // review patch on the submitted result.
    let result_id = listed["results"][0]["id"]
        .as_str()
        .ok_or("result id missing")?
        .to_owned();
    let (status, patched) = path_request(
        &router,
        Method::PATCH,
        &format!("/api/datasets/ds/experiments/{e_up}/results/{result_id}"),
        json!({"status":"needs-review","tags":["oracle"],"comment":"review me"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["status"], json!("needs-review"));
    assert_eq!(patched["tags"], json!(["oracle"]));
    assert_eq!(patched["comment"], json!("review me"));
    assert_eq!(patched["attempt"], json!(0));
    assert_eq!(patched["targetType"], json!(null));
    assert_eq!(patched["startedAt"], "2026-01-06T08:00:00.123");
    assert_eq!(patched["completedAt"], "2026-01-06T09:00:00.456");
    let mut expected_review = listed["results"][0].clone();
    expected_review["status"] = json!("needs-review");
    expected_review["tags"] = json!(["oracle"]);
    expected_review["comment"] = json!("review me");
    assert_eq!(patched, expected_review);
    // invalid review status rejected.
    assert_eq!(
        path_request(
            &router,
            Method::PATCH,
            &format!("/api/datasets/ds/experiments/{e_up}/results/{result_id}"),
            json!({"status":"bogus"})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"status","message":"Invalid option: expected one of \"needs-review\"|\"reviewed\"|\"complete\""}]})
        )
    );

    // result belonging to another experiment on the same dataset -> update misses -> 404.
    seed_result(
        pool,
        "r-other",
        "e-other",
        "it-1",
        r#"{"q":"a"}"#,
        Some(r#"{"answer":"other"}"#),
        None,
        "2026-01-01 09:00:00",
        "2026-01-01 09:01:00",
        0,
        Some(0),
    )
    .await?;
    assert_eq!(
        path_request(
            &router,
            Method::PATCH,
            &format!("/api/datasets/ds/experiments/{e_up}/results/r-other"),
            json!({"status":"reviewed"})
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment result not found: r-other"})
        )
    );
    let other_review: (Option<String>, Option<Value>, Option<String>) = sqlx::query_as(
        "SELECT status,tags,comment FROM scarlett_experiment_results WHERE id='r-other'",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(other_review, (None, None, None));
    assert_eq!(
        path_request(
            &router,
            Method::PATCH,
            &format!("/api/datasets/ds/experiments/{e_up}/results/no-such-result"),
            json!({"comment":"missing"})
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment result not found: no-such-result"})
        )
    );
    // cross-dataset result patch rejected at the experiment lookup.
    assert_eq!(
        path_request(
            &router,
            Method::PATCH,
            &format!("/api/datasets/ds2/experiments/{e_up}/results/{result_id}"),
            json!({"status":"reviewed"})
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":format!("Experiment not found: {e_up}")})
        )
    );

    seed_result(
        pool,
        "r-target-review",
        "e-target",
        "it-1",
        r#"{"q":"a"}"#,
        Some(r#"{"answer":"targeted"}"#),
        None,
        "2026-01-05 10:00:00",
        "2026-01-05 10:01:00",
        0,
        Some(0),
    )
    .await?;
    let (status, targeted_reviewed) = path_request(
        &router,
        Method::PATCH,
        "/api/datasets/ds/experiments/e-target/results/r-target-review",
        json!({"status":"reviewed"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{targeted_reviewed}");
    assert_eq!(targeted_reviewed["status"], json!("reviewed"));
    assert_eq!(targeted_reviewed["targetType"], json!("workflow"));

    let (status, run) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-target/items/it-1/run",
        json!({"attempt":1}),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["result"]["error"]["message"], "Expected the input phase");
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            &format!("/api/datasets/ds/experiments/{e_up}/items/it-1/run"),
            json!({})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":format!("Experiment {e_up} has no target; ingest results via submitExperimentResult instead")})
        )
    );
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments/e-target/items/missing-item/run",
            json!({})
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Item missing-item not found in dataset ds at version 0"})
        )
    );
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments/e-done-run/items/it-1/run",
            json!({})
        )
        .await?,
        (
            StatusCode::CONFLICT,
            json!({"error":"Experiment e-done-run is already completed; no further items can be run"})
        )
    );
    Ok(())
}

#[tokio::test]
async fn dataset_experiment_explicit_id_retry_echoes_settled_results() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    seed_item(pool, "ds", "it-1", 0, r#"{"q":"a"}"#, None).await?;
    seed_item(pool, "ds", "it-2", 0, r#"{"q":"b"}"#, None).await?;
    seed_experiment(
        pool,
        "e-retry",
        "ds",
        "retry experiment",
        "completed",
        2,
        1,
        1,
        "2026-01-03 00:00:00",
        Some("2026-01-03 01:00:00"),
    )
    .await?;
    // The explicit-id echo requires the row's target pair to match the request.
    sqlx::query("UPDATE scarlett_experiments SET \"targetType\"='workflow',\"targetId\"=$1 WHERE id='e-retry'")
        .bind(WORKFLOW_TARGET)
        .execute(pool)
        .await?;
    seed_result(
        pool,
        "r-retry-ok",
        "e-retry",
        "it-1",
        r#"{"q":"a"}"#,
        Some(r#"{"answer":"ok"}"#),
        None,
        "2026-01-03 10:00:00",
        "2026-01-03 10:01:00",
        2,
        Some(1),
    )
    .await?;
    seed_result(
        pool,
        "r-retry-fail",
        "e-retry",
        "it-2",
        r#"{"q":"b"}"#,
        None,
        Some(r#"{"message":"model timeout"}"#),
        "2026-01-03 10:05:00",
        "2026-01-03 10:06:00",
        1,
        None,
    )
    .await?;

    // Explicit-id retry of a settled experiment. start:true would hit the native
    // start route before the explicit-id branch, so retry with start:false and
    // expect the authoritative settled shape instead of the active-row empty shape.
    let (status, echoed) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments",
        json!({"id":"e-retry","start":false,"targetType":"workflow","targetId":WORKFLOW_TARGET}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(echoed["experimentId"], json!("e-retry"));
    assert_eq!(echoed["status"], json!("completed"));
    assert_eq!(echoed["totalItems"], json!(2));
    assert_eq!(echoed["datasetVersion"], json!(0));
    assert_eq!(echoed["succeededCount"], json!(1));
    assert_eq!(echoed["failedCount"], json!(1));
    assert_eq!(echoed["startedAt"], json!("2026-01-03T00:00:00.000Z"));
    assert_eq!(echoed["completedAt"], json!("2026-01-03T01:00:00.000Z"));

    let results = echoed["results"]
        .as_array()
        .ok_or("results must be an array")?;
    assert_eq!(results.len(), 2);
    // Rows ordered by startedAt ASC; retry identity is preserved per row.
    assert_eq!(results[0]["id"], json!("r-retry-ok"));
    assert_eq!(results[0]["startedAt"], json!("2026-01-03T10:00:00"));
    assert_eq!(results[0]["retryCount"], json!(2));
    assert_eq!(results[0]["attempt"], json!(1));
    assert_eq!(results[0]["output"], json!({"answer":"ok"}));
    assert_eq!(results[0]["error"], json!(null));
    assert_eq!(results[0]["targetType"], json!("workflow"));
    assert_eq!(results[1]["id"], json!("r-retry-fail"));
    assert_eq!(results[1]["startedAt"], json!("2026-01-03T10:05:00"));
    assert_eq!(results[1]["retryCount"], json!(1));
    // NULL attempt defaults to 0 in the echo projection.
    assert_eq!(results[1]["attempt"], json!(0));
    assert_eq!(results[1]["output"], json!(null));
    assert_eq!(results[1]["error"], json!({"message":"model timeout"}));
    assert_eq!(results[1]["targetType"], json!("workflow"));
    Ok(())
}

#[tokio::test]
async fn dataset_experiment_results_list_echoes_persisted_target_type() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    seed_item(pool, "ds", "it-1", 0, r#"{"q":"a"}"#, None).await?;
    seed_item(pool, "ds", "it-2", 0, r#"{"q":"b"}"#, None).await?;
    seed_dataset(pool, "ds2").await?;
    seed_item(pool, "ds2", "it-3", 0, r#"{"q":"c"}"#, None).await?;
    seed_targeted_experiment(
        pool,
        "e-wf",
        "ds",
        "workflow",
        WORKFLOW_TARGET,
        "running",
        1,
        "2026-01-05 00:00:00",
    )
    .await?;
    seed_targeted_experiment(
        pool,
        "e-agent",
        "ds",
        "agent",
        "code-agent",
        "running",
        1,
        "2026-01-05 00:00:00",
    )
    .await?;
    seed_experiment(
        pool,
        "e-none",
        "ds",
        "targetless experiment",
        "running",
        1,
        0,
        0,
        "2026-01-05 00:00:00",
        None,
    )
    .await?;
    seed_targeted_experiment(
        pool,
        "e-ds2",
        "ds2",
        "agent",
        "code-agent",
        "running",
        1,
        "2026-01-05 00:00:00",
    )
    .await?;
    seed_result(
        pool,
        "r-wf",
        "e-wf",
        "it-1",
        r#"{"q":"a"}"#,
        Some(r#"{"answer":"wf"}"#),
        None,
        "2026-01-05 10:00:00",
        "2026-01-05 10:01:00",
        0,
        Some(0),
    )
    .await?;
    seed_result(
        pool,
        "r-agent",
        "e-agent",
        "it-2",
        r#"{"q":"b"}"#,
        Some(r#"{"answer":"agent"}"#),
        None,
        "2026-01-05 10:02:00",
        "2026-01-05 10:03:00",
        0,
        Some(0),
    )
    .await?;
    seed_result(
        pool,
        "r-none",
        "e-none",
        "it-1",
        r#"{"q":"a"}"#,
        Some(r#"{"answer":"none"}"#),
        None,
        "2026-01-05 10:04:00",
        "2026-01-05 10:05:00",
        0,
        None,
    )
    .await?;
    seed_result(
        pool,
        "r-ds2",
        "e-ds2",
        "it-3",
        r#"{"q":"c"}"#,
        Some(r#"{"answer":"ds2"}"#),
        None,
        "2026-01-05 10:06:00",
        "2026-01-05 10:07:00",
        0,
        Some(0),
    )
    .await?;
    sqlx::query(
        "UPDATE scarlett_experiment_results SET \"organizationId\"='org-private',\"projectId\"='project-private' WHERE id='r-wf'",
    )
    .execute(pool)
    .await?;
    let (status, wf) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-wf/results",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{wf}");
    assert_eq!(wf["pagination"]["total"], json!(1));
    assert_eq!(wf["results"][0]["id"], json!("r-wf"));
    assert_eq!(wf["results"][0]["experimentId"], json!("e-wf"));
    assert_eq!(wf["results"][0]["targetType"], json!("workflow"));
    assert!(wf["results"][0].get("organizationId").is_none());
    assert!(wf["results"][0].get("projectId").is_none());
    let (status, agent) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-agent/results",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{agent}");
    assert_eq!(agent["pagination"]["total"], json!(1));
    assert_eq!(agent["results"][0]["id"], json!("r-agent"));
    assert_eq!(agent["results"][0]["experimentId"], json!("e-agent"));
    assert_eq!(agent["results"][0]["targetType"], json!("agent"));
    let (status, none) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-none/results",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{none}");
    assert_eq!(none["pagination"]["total"], json!(1));
    assert_eq!(none["results"][0]["id"], json!("r-none"));
    assert_eq!(none["results"][0]["targetType"], json!(null));
    assert_eq!(
        path_request(
            &router,
            Method::GET,
            "/api/datasets/ds/experiments/e-ds2/results",
            Value::Null
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: e-ds2"})
        )
    );
    assert_eq!(
        path_request(
            &router,
            Method::GET,
            "/api/datasets/ds2/experiments/e-wf/results",
            Value::Null
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: e-wf"})
        )
    );
    let (status, ds2) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds2/experiments/e-ds2/results",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ds2}");
    assert_eq!(ds2["pagination"]["total"], json!(1));
    assert_eq!(ds2["results"][0]["id"], json!("r-ds2"));
    assert_eq!(ds2["results"][0]["targetType"], json!("agent"));
    Ok(())
}

#[tokio::test]
async fn purged_result_retries_and_reviews_stay_redacted() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_item(
        &pool,
        "ds",
        "it-purge",
        0,
        r#"{"old":"input"}"#,
        Some(r#"{"old":"truth"}"#),
    )
    .await?;
    seed_experiment(
        &pool,
        "e-purge",
        "ds",
        "purge run",
        "running",
        1,
        0,
        0,
        "2026-01-04 00:00:00",
        None,
    )
    .await?;
    let results_path = "/api/datasets/ds/experiments/e-purge/results";
    let body = json!({"itemId":"it-purge","input":{"new":"input"},"output":{"new":"output"},"groundTruth":{"new":"truth"},"error":{"message":"new error"}});
    let (status, prior) = path_request(&router, Method::POST, results_path, body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{prior}");
    assert_eq!(prior["output"], body["output"]);
    let row_path = format!(
        "{results_path}/{}",
        prior["id"].as_str().ok_or("result id missing")?
    );
    let review = json!({"status":"needs-review","tags":["private"],"comment":"private"});
    let (status, reviewed) = path_request(&router, Method::PATCH, &row_path, review).await?;
    assert_eq!(status, StatusCode::OK, "{reviewed}");
    assert_eq!(reviewed["comment"], "private");
    assert_eq!(
        empty_body_request(
            &router,
            Method::DELETE,
            "/api/datasets/ds/items/it-purge/purge"
        )
        .await?,
        (StatusCode::OK, json!({"success":true}))
    );
    let (status, purged) = empty_body_request(&router, Method::GET, results_path).await?;
    assert_eq!(status, StatusCode::OK, "{purged}");
    assert_eq!(purged["results"][0]["status"], "needs-review");
    let (status, replacement) =
        path_request(&router, Method::POST, results_path, body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{replacement}");
    assert_eq!(replacement["id"], prior["id"]);
    assert_eq!(replacement["createdAt"], prior["createdAt"]);
    assert_eq!(replacement["status"], Value::Null);
    let mut new_attempt = body;
    new_attempt["attempt"] = json!(1);
    let (status, added) = path_request(&router, Method::POST, results_path, new_attempt).await?;
    assert_eq!(status, StatusCode::OK, "{added}");
    assert_eq!(added["attempt"], 1);
    assert_ne!(added["id"], prior["id"]);
    let review = json!({"status":"complete","tags":["private"],"comment":"private"});
    let (status, reviewed) = path_request(&router, Method::PATCH, &row_path, review).await?;
    assert_eq!(status, StatusCode::OK, "{reviewed}");
    assert_eq!(reviewed["status"], "complete");
    let (status, persisted) = empty_body_request(&router, Method::GET, results_path).await?;
    assert_eq!(status, StatusCode::OK, "{persisted}");
    assert_eq!(persisted["pagination"]["total"], 2);
    let rows = persisted["results"].as_array().ok_or("missing results")?;
    assert!(
        rows.iter()
            .any(|row| row["id"] == prior["id"] && row["status"] == "complete")
    );
    for result in [&replacement, &reviewed, &added].into_iter().chain(rows) {
        for field in [
            "input",
            "output",
            "groundTruth",
            "error",
            "tags",
            "comment",
            "toolMockReport",
        ] {
            assert_eq!(result[field], Value::Null, "{field}: {result}");
        }
        assert_eq!(result["metadata"]["__purged"], true);
    }
    Ok(())
}

#[tokio::test]
async fn purging_waits_for_dataset_parent_before_scrubbing_results() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_item(&pool, "ds", "it-purge", 0, r#"{"before":true}"#, None).await?;
    seed_experiment(
        &pool,
        "e-purge",
        "ds",
        "purge run",
        "running",
        1,
        0,
        0,
        "2026-01-04 00:00:00",
        None,
    )
    .await?;
    let mut guard = pool.begin().await?;
    let blocker: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid() FROM scarlett_datasets WHERE id='ds' FOR UPDATE",
    )
    .fetch_one(&mut *guard)
    .await?;
    let purge_router = router.clone();
    let purge = tokio::spawn(async move {
        empty_body_request(
            &purge_router,
            Method::DELETE,
            "/api/datasets/ds/items/it-purge/purge",
        )
        .await
        .map_err(|error| error.to_string())
    });
    assert!(experiment_row_lock_wait(&pool, blocker).await?);
    sqlx::query(r#"INSERT INTO scarlett_experiment_results (id, "experimentId", "itemId", input, output, attempt, "retryCount", "startedAt", "completedAt", "organizationId", "projectId", "createdAt") VALUES ('r-purge', 'e-purge', 'it-purge', '{"private":true}', '{"alsoPrivate":true}', 0, 0, now(), now(), 'local', 'a1000000-0000-4000-8000-000000000011', now())"#)
        .execute(&mut *guard).await?;
    guard.commit().await?;
    assert_eq!(purge.await??, (StatusCode::OK, json!({"success":true})));
    let (status, readback) = empty_body_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-purge/results",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{readback}");
    let row = &readback["results"][0];
    assert_eq!(row["id"], "r-purge");
    assert_eq!(row["input"], Value::Null);
    assert_eq!(row["output"], Value::Null);
    assert_eq!(row["metadata"]["__purged"], true);
    Ok(())
}

async fn experiment_row_lock_wait(pool: &PgPool, blocker: i32) -> sqlx::Result<bool> {
    for _ in 0..200 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
        )
        .bind(blocker)
        .fetch_one(pool)
        .await?;
        if waiting {
            return Ok(true);
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    Ok(false)
}

#[tokio::test]
async fn experiment_row_lock_serializes_submit_ahead_of_finalize() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    seed_item(pool, "ds", "it-1", 0, r#"{"q":"a"}"#, None).await?;
    seed_experiment(
        pool,
        "e-race",
        "ds",
        "race experiment",
        "running",
        1,
        0,
        0,
        "2026-01-04 00:00:00",
        None,
    )
    .await?;

    // Hold the experiment row lock in an open transaction, then submit. The
    // submit must block on the row lock instead of racing finalize; once the
    // lock releases, the submitted result is visible to a subsequent finalize
    // and the completed counts stay consistent.
    let mut guard = pool.begin().await?;
    sqlx::query("SELECT 1 FROM scarlett_experiments WHERE id = 'e-race' FOR UPDATE")
        .execute(&mut *guard)
        .await?;
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *guard)
        .await?;
    let submit_router = router.clone();
    let submit = tokio::spawn(async move {
        path_request(
            &submit_router,
            Method::POST,
            "/api/datasets/ds/experiments/e-race/results",
            json!({"itemId":"it-1","output":{"answer":"ok"}}),
        )
        .await
        .map_err(|error| error.to_string())
    });
    assert!(
        experiment_row_lock_wait(pool, blocker).await?,
        "submit must block on the experiment row lock"
    );
    guard.commit().await?;
    let (status, _) = submit.await??;
    assert_eq!(status, StatusCode::OK);

    let (status, finalized) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-race/finalize",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{finalized}");
    assert_eq!(finalized["status"], json!("completed"));
    assert_eq!(finalized["succeededCount"], json!(1));
    assert_eq!(finalized["failedCount"], json!(0));
    assert_eq!(finalized["skippedCount"], json!(0));
    Ok(())
}

#[tokio::test]
async fn experiment_late_submit_after_finalize_rejected_on_row_lock() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    seed_item(pool, "ds", "it-1", 0, r#"{"q":"a"}"#, None).await?;
    seed_experiment(
        pool,
        "e-race",
        "ds",
        "race experiment",
        "running",
        1,
        0,
        0,
        "2026-01-04 00:00:00",
        None,
    )
    .await?;

    // Uncommitted finalize holds the row lock with status 'completed'. The
    // blocked submit must resume only after commit and reject with 409,
    // proving the settled check reads the finalized state under the row lock.
    let mut guard = pool.begin().await?;
    sqlx::query("UPDATE scarlett_experiments SET status = 'completed' WHERE id = 'e-race' AND \"datasetId\" = 'ds'")
        .execute(&mut *guard)
        .await?;
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *guard)
        .await?;
    let submit_router = router.clone();
    let submit = tokio::spawn(async move {
        path_request(
            &submit_router,
            Method::POST,
            "/api/datasets/ds/experiments/e-race/results",
            json!({"itemId":"it-1","output":{"answer":"ok"}}),
        )
        .await
        .map_err(|error| error.to_string())
    });
    assert!(
        experiment_row_lock_wait(pool, blocker).await?,
        "submit must block on the experiment row lock"
    );
    guard.commit().await?;
    let (status, body) = submit.await??;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["error"],
        json!("Experiment e-race is already completed; no further results can be submitted")
    );
    let recorded: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_experiment_results WHERE \"experimentId\" = 'e-race'",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(recorded, 0);
    Ok(())
}

#[tokio::test]
async fn experiment_comparison_rejects_foreign_dataset_results() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_dataset(&pool, "ds2").await?;
    seed_experiment(
        &pool,
        "e-local",
        "ds",
        "local experiment",
        "completed",
        1,
        1,
        0,
        "2026-01-07 00:00:00",
        Some("2026-01-07 01:00:00"),
    )
    .await?;
    seed_experiment(
        &pool,
        "e-foreign",
        "ds2",
        "foreign experiment",
        "completed",
        1,
        1,
        0,
        "2026-01-07 00:00:00",
        Some("2026-01-07 01:00:00"),
    )
    .await?;
    seed_result(
        &pool,
        "r-foreign",
        "e-foreign",
        "private-item",
        r#"{"secret":"input"}"#,
        Some(r#"{"secret":"output"}"#),
        None,
        "2026-01-07 10:00:00",
        "2026-01-07 10:01:00",
        0,
        Some(0),
    )
    .await?;

    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/compare",
            json!({"experimentIds":["e-local","e-foreign"]}),
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found in dataset"})
        )
    );
    Ok(())
}

#[tokio::test]
async fn experiment_explicit_id_echo_row_bound() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    seed_item(pool, "ds", "it-1", 0, r#"{"q":"a"}"#, None).await?;
    seed_experiment(
        pool,
        "e-bound",
        "ds",
        "bounded experiment",
        "completed",
        1,
        1,
        0,
        "2026-01-05 00:00:00",
        Some("2026-01-05 01:00:00"),
    )
    .await?;
    for index in 0..513 {
        seed_result(
            pool,
            &format!("r-bound-{index}"),
            "e-bound",
            "it-1",
            r#"{"q":"a"}"#,
            Some(r#"{"answer":"ok"}"#),
            None,
            "2026-01-05 10:00:00",
            "2026-01-05 10:01:00",
            0,
            Some(index),
        )
        .await?;
    }
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments",
        json!({"id":"e-bound","start":false}),
    )
    .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        body["error"],
        json!("Experiment e-bound has 513 results; the explicit-id echo is bounded to 512 rows")
    );
    Ok(())
}

#[tokio::test]
async fn experiment_explicit_id_echo_byte_bound() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    seed_item(pool, "ds", "it-1", 0, r#"{"q":"a"}"#, None).await?;
    seed_experiment(
        pool,
        "e-byte",
        "ds",
        "byte-bounded experiment",
        "completed",
        1,
        1,
        0,
        "2026-01-06 00:00:00",
        Some("2026-01-06 01:00:00"),
    )
    .await?;
    let huge = format!("{{\"q\":\"{}\"}}", "x".repeat(5_000_000));
    seed_result(
        pool,
        "r-byte",
        "e-byte",
        "it-1",
        &huge,
        None,
        None,
        "2026-01-06 10:00:00",
        "2026-01-06 10:01:00",
        0,
        None,
    )
    .await?;
    let (status, body) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments",
        json!({"id":"e-byte","start":false}),
    )
    .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        body["error"],
        json!("Experiment e-byte result echo exceeds the 4718592-byte bound")
    );
    Ok(())
}
