use super::*;

const WORKFLOW_TARGET: &str = "code-agent-input-processor";

async fn path_request(
    router: &Router,
    method: Method,
    path: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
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
    let data = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&data)?))
}

async fn empty_body_request(
    router: &Router,
    method: Method,
    path: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("x-scarlett-project", PROJECT_ID)
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let data = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&data)?))
}
#[tokio::test]
async fn dataset_and_experiment_reads_do_not_perform_schema_ddl() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    let router = crate::units::test_app(storage);
    seed_projects(&pool).await?;
    let paths = [
        "/api/datasets",
        "/api/experiments",
        "/api/experiments/review-summary",
    ];
    for path in paths.iter().copied() {
        let (status, body) = path_request(&router, Method::GET, path, Value::Null).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{path}: {body}");
    }
    let base_tables: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_tables WHERE schemaname = current_schema() AND tablename IN ('scarlett_datasets','scarlett_dataset_items','scarlett_dataset_versions','scarlett_experiments','scarlett_experiment_results')",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(base_tables, 0);
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let projects: i64 = sqlx::query_scalar("SELECT count(*) FROM public.projects WHERE id IN ($1::uuid, $2::uuid)")
        .bind(PROJECT_ID)
        .bind(FOREIGN_PROJECT_ID)
        .fetch_one(&pool)
        .await?;
    assert_eq!(projects, 2);
    let primary_keys: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_constraint WHERE conrelid = 'public.projects'::regclass AND contype = 'p'")
        .fetch_one(&pool)
        .await?;
    assert_eq!(primary_keys, 1);
    for path in paths.iter().copied() {
        let (status, body) = path_request(&router, Method::GET, path, Value::Null).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
    let runtime_tables: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_tables WHERE schemaname = current_schema() AND tablename IN ('scarlett_dataset_run_jobs','scarlett_experiment_scorer_jobs')",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(runtime_tables, 0);
    Ok(())
}

async fn seed_dataset(pool: &PgPool, id: &str) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        "INSERT INTO scarlett_datasets(id,name,version,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES($1,$2,0,'local',$3,now(),now())",
    )
    .bind(id)
    .bind(format!("{id} name"))
    .bind(PROJECT_ID)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_item(
    pool: &PgPool,
    dataset_id: &str,
    item_id: &str,
    version: i32,
    input: &str,
    ground_truth: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        "INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",input,\"groundTruth\",\"createdAt\",\"updatedAt\") VALUES($1,$2,$3,$4::jsonb,$5::jsonb,now(),now())",
    )
    .bind(item_id)
    .bind(dataset_id)
    .bind(version)
    .bind(input)
    .bind(ground_truth)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_experiment(
    pool: &PgPool,
    id: &str,
    dataset_id: &str,
    name: &str,
    status: &str,
    total_items: i32,
    succeeded_count: i32,
    failed_count: i32,
    created_at: &str,
    completed_at: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        "INSERT INTO scarlett_experiments(id,name,status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"datasetId\",\"datasetVersion\",\"organizationId\",\"projectId\",\"createdAt\",\"startedAt\",\"completedAt\",\"updatedAt\") VALUES($1,$2,$3,$4,$5,$6,0,$7,0,'local',$10,$8::text::timestamp,$8::text::timestamp,$9::text::timestamp,$8::text::timestamp)",
    )
    .bind(id)
    .bind(name)
    .bind(status)
    .bind(total_items)
    .bind(succeeded_count)
    .bind(failed_count)
    .bind(dataset_id)
    .bind(created_at)
    .bind(completed_at)
    .bind(PROJECT_ID)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_targeted_experiment(
    pool: &PgPool,
    id: &str,
    dataset_id: &str,
    target_type: &str,
    target_id: &str,
    status: &str,
    total_items: i32,
    created_at: &str,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        "INSERT INTO scarlett_experiments(id,name,status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"datasetId\",\"datasetVersion\",\"targetType\",\"targetId\",\"organizationId\",\"projectId\",\"createdAt\",\"startedAt\",\"updatedAt\") VALUES($1,$2,$3,$4,0,0,0,$5,0,$6,$7,'local',$9,$8::text::timestamp,$8::text::timestamp,$8::text::timestamp)",
    )
    .bind(id)
    .bind(id)
    .bind(status)
    .bind(total_items)
    .bind(dataset_id)
    .bind(target_type)
    .bind(target_id)
    .bind(created_at)
    .bind(PROJECT_ID)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_result(
    pool: &PgPool,
    id: &str,
    experiment_id: &str,
    item_id: &str,
    input: &str,
    output: Option<&str>,
    error: Option<&str>,
    started_at: &str,
    completed_at: &str,
    retry_count: i32,
    attempt: Option<i32>,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        "INSERT INTO scarlett_experiment_results(id,\"experimentId\",\"itemId\",input,output,error,\"startedAt\",\"completedAt\",\"retryCount\",attempt,status,\"organizationId\",\"projectId\",\"createdAt\") VALUES($1,$2,$3,$4::jsonb,$5::jsonb,$6::jsonb,$7::text::timestamp,$8::text::timestamp,$9,$10,NULL,'local',$11,$7::text::timestamp)",
    )
    .bind(id)
    .bind(experiment_id)
    .bind(item_id)
    .bind(input)
    .bind(output)
    .bind(error)
    .bind(started_at)
    .bind(completed_at)
    .bind(retry_count)
    .bind(attempt)
    .bind(PROJECT_ID)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn dataset_experiment_create_pins_validation_and_start_contract() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    seed_item(pool, "ds", "it-1", 0, r#"{"q":"a"}"#, None).await?;
    seed_dataset(pool, "ds2").await?;

    // start defaults to true; a missing target pair is rejected before execution.
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments",
            json!({"start":true})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"targetType and targetId are required to start an experiment"})
        )
    );
    // unregistered target rejected.
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments",
            json!({"start":true,"targetType":"workflow","targetId":"ghost-workflow"})
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Target not found: workflow \"ghost-workflow\""})
        )
    );
    let (status, rejected) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments",
        json!({"start":true,"targetType":"workflow","targetId":WORKFLOW_TARGET}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert_eq!(
        rejected["error"],
        "Item it-1 has unsupported input for target workflow"
    );
    let (status, controller) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments",
        json!({"start":false,"targetType":"agent-controller","targetId":"code"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{controller}");
    assert_eq!(controller["status"], "pending");
    assert_eq!(controller["totalItems"], 1);
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments",
            json!({"start":false,"targetType":"agent-controller","targetId":"missing-controller"}),
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Target not found: agent-controller \"missing-controller\""})
        )
    );
    // target pair must be complete; start:false reaches the pair-completeness
    // branch (start:true is rejected earlier as a missing target pair).
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments",
            json!({"start":false,"targetType":"workflow"})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"targetType and targetId must be provided together (got targetType: workflow, targetId: none)"})
        )
    );
    // inverse pair: targetId without targetType fails the same branch.
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments",
            json!({"start":false,"targetId":WORKFLOW_TARGET})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":format!("targetType and targetId must be provided together (got targetType: none, targetId: {WORKFLOW_TARGET})")})
        )
    );
    // scorers require a target.
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments",
            json!({"start":false,"scorerIds":["oracle-scorer"]})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"scorers require a target: without a target Scarlett never executes or scores items; submit flat scores via submitExperimentResult instead"})
        )
    );
    // unregistered scorer rejected (scorer registry is empty).
    assert_eq!(
        path_request(&router, Method::POST, "/api/datasets/ds/experiments", json!({"start":false,"scorerIds":["oracle-scorer"],"targetType":"workflow","targetId":WORKFLOW_TARGET})).await?,
        (StatusCode::BAD_REQUEST, json!({"error":"Experiment scorers not found: oracle-scorer"}))
    );
    // body validation issues.
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments",
            json!({"start":"yes"})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"start","message":"Invalid input: expected boolean, received string"}]})
        )
    );
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments",
            json!({"targetType":"model"})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"targetType","message":"Invalid option: expected one of \"agent\"|\"agent-controller\"|\"workflow\"|\"scorer\""}]})
        )
    );
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments",
            json!({"agentModel":{"provider":"openai","modelId":"gpt-4"},"start":false})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[
                {"field":"agentModel","message":"agentModel is only supported when targetType is \"agent\" or \"agent-controller\""},
                {"field":"agentModel","message":"agentModel is not supported for create-only experiments (start: false)"}
            ]})
        )
    );
    // empty body -> root issue.
    assert_eq!(
        empty_body_request(&router, Method::POST, "/api/datasets/ds/experiments").await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"root","message":"Invalid input: expected object, received undefined"}]})
        )
    );
    // unknown dataset rejected before experiment logic.
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ghost-dataset/experiments",
            json!({"start":false})
        )
        .await?,
        (StatusCode::NOT_FOUND, json!({"error":"Dataset not found"}))
    );
    // dataset without items: start and create fail with distinct messages.
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds2/experiments",
            json!({"start":true,"targetType":"workflow","targetId":WORKFLOW_TARGET})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Cannot run experiment: dataset \"ds2\" has no items at version 0"})
        )
    );
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds2/experiments",
            json!({"start":false})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Cannot create experiment: dataset \"ds2\" has no items at version 0"})
        )
    );
    Ok(())
}

#[tokio::test]
async fn dataset_experiment_seeded_results_finalize_and_pagination() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    seed_item(pool, "ds", "it-1", 0, r#"{"q":"a"}"#, None).await?;
    seed_item(pool, "ds", "it-2", 0, r#"{"q":"b"}"#, None).await?;
    seed_experiment(
        pool,
        "e-seed",
        "ds",
        "seeded experiment",
        "running",
        3,
        0,
        0,
        "2026-01-05 00:00:00",
        None,
    )
    .await?;
    seed_result(
        pool,
        "r-ok",
        "e-seed",
        "it-1",
        r#"{"q":"a"}"#,
        Some(r#"{"answer":"ok"}"#),
        None,
        "2026-01-01 10:00:00",
        "2026-01-01 10:01:00",
        0,
        Some(0),
    )
    .await?;
    seed_result(
        pool,
        "r-fail",
        "e-seed",
        "it-2",
        r#"{"q":"b"}"#,
        None,
        Some(r#"{"message":"model timeout"}"#),
        "2026-01-01 10:05:00",
        "2026-01-01 10:06:00",
        0,
        Some(0),
    )
    .await?;
    sqlx::query("UPDATE scarlett_experiment_results SET status='needs-review',tags='[\"review\"]'::jsonb WHERE id='r-fail'")
        .execute(pool)
        .await?;

    // results ordered by startedAt; success row has no error, failure row carries it.
    let (status, listed) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-seed/results",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        listed["pagination"],
        json!({"total":2,"page":0,"perPage":10,"hasMore":false})
    );
    let results = listed["results"]
        .as_array()
        .ok_or("results must be an array")?;
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["id"], json!("r-ok"));
    assert_eq!(results[0]["experimentId"], json!("e-seed"));
    assert_eq!(results[0]["itemId"], json!("it-1"));
    assert_eq!(results[0]["input"], json!({"q":"a"}));
    assert_eq!(results[0]["output"], json!({"answer":"ok"}));
    assert_eq!(results[0]["error"], json!(null));
    assert_eq!(results[0]["startedAt"], json!("2026-01-01T10:00:00"));
    assert_eq!(results[0]["attempt"], json!(0));
    assert_eq!(results[0]["targetType"], json!(null));
    assert_eq!(results[1]["id"], json!("r-fail"));
    assert_eq!(results[1]["itemId"], json!("it-2"));
    assert_eq!(results[1]["output"], json!(null));
    assert_eq!(results[1]["error"], json!({"message":"model timeout"}));
    assert_eq!(results[1]["startedAt"], json!("2026-01-01T10:05:00"));

    // pagination slices.
    let (status, page_zero) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-seed/results?perPage=1&page=0",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{page_zero}");
    assert_eq!(
        page_zero["pagination"],
        json!({"total":2,"page":0,"perPage":1,"hasMore":true})
    );
    assert_eq!(page_zero["results"][0]["id"], json!("r-ok"));
    let (status, page_one) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-seed/results?perPage=1&page=1",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{page_one}");
    assert_eq!(
        page_one["pagination"],
        json!({"total":2,"page":1,"perPage":1,"hasMore":false})
    );
    assert_eq!(page_one["results"][0]["id"], json!("r-fail"));
    assert_eq!(page_one["results"][0]["tags"], json!(["review"]));
    assert_eq!(page_one["results"][0]["status"], json!("needs-review"));

    let (status, status_filtered) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-seed/results?status=needs-review",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{status_filtered}");
    assert_eq!(status_filtered["pagination"]["total"], json!(1));
    assert_eq!(status_filtered["results"][0]["id"], json!("r-fail"));
    let (status, tags_filtered) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-seed/results?tags=review",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{tags_filtered}");
    assert_eq!(tags_filtered["pagination"]["total"], json!(1));
    assert_eq!(tags_filtered["results"][0]["id"], json!("r-fail"));
    let (status, no_match) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-seed/results?status=reviewed",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{no_match}");
    assert_eq!(no_match["pagination"]["total"], json!(0));
    assert_eq!(no_match["results"], json!([]));

    // The API accepts perPage=0; the empty page still advertises whether rows remain.
    let (status, empty_page) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-seed/results?perPage=0&page=0",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        empty_page["pagination"],
        json!({"total":2,"page":0,"perPage":0,"hasMore":true})
    );
    assert_eq!(empty_page["results"], json!([]));

    // negative page rejected by pagination validation.
    assert_eq!(
        path_request(
            &router,
            Method::GET,
            "/api/datasets/ds/experiments/e-seed/results?page=-1",
            Value::Null
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"page","message":"Too small: expected number to be >=0"}]})
        )
    );

    // finalize counts success/failure/skip from seeded results (totalItems 3, recorded 2).
    let (status, finalized) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-seed/finalize",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{finalized}");
    assert_eq!(finalized["status"], json!("completed"));
    assert_eq!(finalized["succeededCount"], json!(1));
    assert_eq!(finalized["failedCount"], json!(1));
    assert_eq!(finalized["skippedCount"], json!(1));
    assert_eq!(finalized["name"], json!("seeded experiment"));
    assert_eq!(finalized["datasetId"], json!("ds"));

    // scoped and global detail agree.
    let (status, scoped_detail) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-seed",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{scoped_detail}");
    assert_eq!(scoped_detail["status"], json!("completed"));
    assert_eq!(scoped_detail["succeededCount"], json!(1));
    let (status, global_detail) =
        path_request(&router, Method::GET, "/api/experiments/e-seed", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{global_detail}");
    assert_eq!(global_detail["status"], json!("completed"));
    assert_eq!(global_detail["datasetId"], json!("ds"));

    // unknown experiment rejected.
    assert_eq!(
        path_request(
            &router,
            Method::GET,
            "/api/experiments/ghost-experiment",
            Value::Null
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: ghost-experiment"})
        )
    );
    // scoped experiment list reflects finalized row.
    let (status, experiment_list) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{experiment_list}");
    assert_eq!(
        experiment_list["pagination"],
        json!({"total":1,"page":0,"perPage":10,"hasMore":false})
    );
    assert_eq!(experiment_list["experiments"][0]["id"], json!("e-seed"));
    assert_eq!(
        experiment_list["experiments"][0]["status"],
        json!("completed")
    );
    Ok(())
}

#[tokio::test]
async fn dataset_experiment_api_create_patch_recreate_and_conflict() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    seed_item(pool, "ds", "it-1", 0, r#"{"q":"a"}"#, None).await?;
    seed_dataset(pool, "ds2").await?;

    // create-only experiment reflects dataset item count and pending status.
    let (status, created) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments",
        json!({"name":"api experiment","start":false}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["status"], json!("pending"));
    assert_eq!(created["startedAt"], Value::Null);
    assert_eq!(created["totalItems"], json!(1));
    assert_eq!(created["datasetVersion"], json!(0));
    assert_eq!(created["succeededCount"], json!(0));
    assert_eq!(created["failedCount"], json!(0));
    assert_eq!(created["results"], json!([]));
    let experiment_id = created["experimentId"]
        .as_str()
        .ok_or("experimentId missing")?;

    // scoped list and detail agree with create response.
    let (status, listed) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(
        listed["pagination"],
        json!({"total":1,"page":0,"perPage":10,"hasMore":false})
    );
    assert_eq!(listed["experiments"][0]["name"], json!("api experiment"));
    assert_eq!(listed["experiments"][0]["datasetId"], json!("ds"));
    let (status, detail) = path_request(
        &router,
        Method::GET,
        &format!("/api/datasets/ds/experiments/{experiment_id}"),
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["name"], json!("api experiment"));
    assert_eq!(detail["status"], json!("pending"));
    assert_eq!(detail["startedAt"], Value::Null);

    // patch updates name and metadata, leaves status untouched.
    let (status, patched) = path_request(
        &router,
        Method::PATCH,
        &format!("/api/datasets/ds/experiments/{experiment_id}"),
        json!({"name":"updated experiment","metadata":{"reviewed":true}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["name"], json!("updated experiment"));
    assert_eq!(patched["metadata"], json!({"reviewed":true}));
    assert_eq!(patched["status"], json!("pending"));

    // patch on wrong dataset rejected.
    assert_eq!(
        path_request(
            &router,
            Method::PATCH,
            &format!("/api/datasets/ds2/experiments/{experiment_id}"),
            json!({"name":"x"})
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":format!("Experiment not found: {experiment_id}")})
        )
    );

    // explicit-id create echoes existing row with hardcoded zero counts despite a seeded success result.
    let (status, first_fixed) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments",
        json!({"id":"e-fixed","name":"fixed","start":false}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{first_fixed}");
    assert_eq!(first_fixed["experimentId"], json!("e-fixed"));
    seed_result(
        pool,
        "r-fixed",
        "e-fixed",
        "it-1",
        r#"{"q":"a"}"#,
        Some(r#"{"answer":"ok"}"#),
        None,
        "2026-01-02 10:00:00",
        "2026-01-02 10:01:00",
        0,
        Some(0),
    )
    .await?;
    let (status, echo) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments",
        json!({"id":"e-fixed","start":false}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{echo}");
    assert_eq!(echo["experimentId"], json!("e-fixed"));
    assert_eq!(echo["status"], json!("running"));
    assert_eq!(echo["succeededCount"], json!(0));
    assert_eq!(echo["failedCount"], json!(0));
    assert_eq!(echo["results"], json!([]));
    assert_eq!(echo["totalItems"], json!(1));

    // conflicting id on another dataset rejected.
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds2/experiments",
            json!({"id":"e-fixed","start":false})
        )
        .await?,
        (
            StatusCode::CONFLICT,
            json!({"error":"Experiment id e-fixed already exists and does not match this experiment's dataset or target"})
        )
    );

    // dataset without items rejected on create.
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds2/experiments",
            json!({"start":false})
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Cannot create experiment: dataset \"ds2\" has no items at version 0"})
        )
    );

    // pagination validation on scoped experiment list.
    assert_eq!(
        path_request(
            &router,
            Method::GET,
            "/api/datasets/ds/experiments?page=abc",
            Value::Null
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"page","message":"Invalid input: expected number, received NaN"}]})
        )
    );
    Ok(())
}

#[tokio::test]
async fn dataset_experiment_cross_dataset_isolation() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let pool = &pool;
    seed_item(pool, "ds", "it-ds", 0, r#"{"q":"a"}"#, None).await?;
    seed_item(pool, "ds2", "it-ds2", 0, r#"{"q":"b"}"#, None).await?;
    seed_dataset(pool, "ds2").await?;
    seed_experiment(
        pool,
        "e-ds",
        "ds",
        "ds experiment",
        "running",
        1,
        0,
        0,
        "2026-01-05 00:00:00",
        None,
    )
    .await?;
    seed_experiment(
        pool,
        "e-ds2",
        "ds2",
        "ds2 experiment",
        "running",
        1,
        0,
        0,
        "2026-01-05 00:00:00",
        None,
    )
    .await?;

    // scoped reads/writes across datasets rejected.
    assert_eq!(
        path_request(
            &router,
            Method::GET,
            "/api/datasets/ds/experiments/e-ds2",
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
            "/api/datasets/ds2/experiments/e-ds",
            Value::Null
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: e-ds"})
        )
    );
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
            Method::POST,
            "/api/datasets/ds2/experiments/e-ds/results",
            json!({"itemId":"it-ds2","output":{"answer":"x"}})
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: e-ds"})
        )
    );
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds2/experiments/e-ds/finalize",
            json!({})
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: e-ds"})
        )
    );
    assert_eq!(
        path_request(
            &router,
            Method::PATCH,
            "/api/datasets/ds2/experiments/e-ds",
            json!({"name":"x"})
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: e-ds"})
        )
    );
    assert_eq!(
        path_request(
            &router,
            Method::DELETE,
            "/api/datasets/ds2/experiments/e-ds",
            Value::Null,
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: e-ds"})
        )
    );

    // scoped lists are isolated.
    let (status, ds_list) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ds_list}");
    assert_eq!(ds_list["pagination"]["total"], json!(1));
    assert_eq!(ds_list["experiments"][0]["id"], json!("e-ds"));
    assert_eq!(ds_list["experiments"][0]["datasetId"], json!("ds"));
    let (status, ds2_list) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds2/experiments",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ds2_list}");
    assert_eq!(ds2_list["pagination"]["total"], json!(1));
    assert_eq!(ds2_list["experiments"][0]["id"], json!("e-ds2"));
    assert_eq!(ds2_list["experiments"][0]["datasetId"], json!("ds2"));

    // global list carries both with dataset attribution.
    let (status, global_list) =
        path_request(&router, Method::GET, "/api/experiments", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{global_list}");
    assert_eq!(global_list["pagination"]["total"], json!(2));
    let experiments = global_list["experiments"]
        .as_array()
        .ok_or("experiments must be an array")?;
    let e_ds = experiments
        .iter()
        .find(|e| e["id"] == json!("e-ds"))
        .ok_or("e-ds missing")?;
    let e_ds2 = experiments
        .iter()
        .find(|e| e["id"] == json!("e-ds2"))
        .ok_or("e-ds2 missing")?;
    assert_eq!(e_ds["datasetId"], json!("ds"));
    assert_eq!(e_ds2["datasetId"], json!("ds2"));

    // submit on the correct dataset works and is visible scoped.
    let (status, submitted) = path_request(
        &router,
        Method::POST,
        "/api/datasets/ds/experiments/e-ds/results",
        json!({"itemId":"it-ds","output":{"answer":"ok"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{submitted}");
    assert_eq!(submitted["experimentId"], json!("e-ds"));
    assert_eq!(submitted["itemId"], json!("it-ds"));
    assert_eq!(submitted["input"], json!({"q":"a"}));
    assert_eq!(submitted["output"], json!({"answer":"ok"}));
    assert_eq!(submitted["attempt"], json!(0));
    assert_eq!(submitted["targetType"], json!(null));
    let (status, ds_results) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds/experiments/e-ds/results",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ds_results}");
    assert_eq!(ds_results["pagination"]["total"], json!(1));

    // item from another dataset rejected on submit.
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/experiments/e-ds/results",
            json!({"itemId":"it-ds2"})
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Item it-ds2 not found in dataset ds at version 0"})
        )
    );

    // scoped delete removes the experiment; scoped and global detail follow.
    assert_eq!(
        path_request(
            &router,
            Method::DELETE,
            "/api/datasets/ds/experiments/e-ds",
            Value::Null
        )
        .await?,
        (StatusCode::OK, json!({"success":true}))
    );
    assert_eq!(
        path_request(
            &router,
            Method::GET,
            "/api/datasets/ds/experiments/e-ds",
            Value::Null
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: e-ds"})
        )
    );
    assert_eq!(
        path_request(&router, Method::GET, "/api/experiments/e-ds", Value::Null).await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found: e-ds"})
        )
    );

    // global delete removes the other dataset's experiment; scoped list empties.
    assert_eq!(
        path_request(
            &router,
            Method::DELETE,
            "/api/experiments/e-ds2",
            Value::Null
        )
        .await?,
        (StatusCode::OK, json!({"success":true}))
    );
    let (status, ds2_after) = path_request(
        &router,
        Method::GET,
        "/api/datasets/ds2/experiments",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ds2_after}");
    assert_eq!(ds2_after["pagination"]["total"], json!(0));
    Ok(())
}

#[tokio::test]
async fn delete_experiment_rolls_back_every_cascade_on_late_failure() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    crate::units::observability_store::install(&pool).await?;
    seed_experiment(
        &pool,
        "e-rollback",
        "ds",
        "rollback experiment",
        "completed",
        1,
        1,
        0,
        "2026-01-05 00:00:00",
        Some("2026-01-05 00:01:00"),
    )
    .await?;
    seed_result(
        &pool,
        "r-rollback",
        "e-rollback",
        "it-rollback",
        r#"{"q":"a"}"#,
        Some(r#"{"answer":"ok"}"#),
        None,
        "2026-01-05 00:00:00",
        "2026-01-05 00:01:00",
        0,
        Some(0),
    )
    .await?;
    sqlx::query(
        r#"UPDATE scarlett_experiment_results SET "traceId"='rollback-trace' WHERE id='r-rollback'"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_ai_spans
            ("traceId","spanId",name,"spanType","isEvent","startedAt","createdAt","organizationId","userId",project_id)
            VALUES ('rollback-trace','rollback-span','Rollback span','agent_run',false,now(),now(),'local','local',$1::uuid)"#,
    )
    .bind(PROJECT_ID)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_observability_events(kind,id,payload,project_id,"timestamp")
            VALUES ('score','rollback-score',$1,($1::jsonb->>'projectId')::uuid,now())"#,
    )
    .bind(json!({"traceId":"rollback-trace","organizationId":"local","userId":"local","projectId":PROJECT_ID}))
    .execute(&pool)
    .await?;
    sqlx::raw_sql(
        "CREATE FUNCTION fail_experiment_delete() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected delete failure'; END $$; \
         CREATE TRIGGER fail_experiment_delete BEFORE DELETE ON scarlett_experiments \
         FOR EACH ROW EXECUTE FUNCTION fail_experiment_delete()",
    )
    .execute(&pool)
    .await?;

    let (status, body) = empty_body_request(
        &router,
        Method::DELETE,
        "/api/datasets/ds/experiments/e-rollback",
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    for table in ["scarlett_experiments", "scarlett_experiment_results"] {
        let count: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&pool)
            .await?;
        assert_eq!(count, 1, "{table} changed despite rollback");
    }
    let spans: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM public.scarlett_ai_spans WHERE "traceId"='rollback-trace'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(spans, 1);
    let events: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM public.scarlett_observability_events WHERE id='rollback-score'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(events, 1);
    Ok(())
}

#[tokio::test]
async fn delete_experiment_trace_cascade_isolated_by_project() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    crate::units::observability_store::install(&pool).await?;
    seed_experiment(
        &pool,
        "e-shared",
        "ds",
        "shared trace experiment",
        "running",
        1,
        0,
        0,
        "2026-01-05 00:00:00",
        None,
    )
    .await?;
    seed_result(
        &pool,
        "r-shared",
        "e-shared",
        "it-shared",
        r#"{"q":"a"}"#,
        Some(r#"{"answer":"ok"}"#),
        None,
        "2026-01-05 00:00:00",
        "2026-01-05 00:01:00",
        0,
        Some(0),
    )
    .await?;
    sqlx::query(
        r#"UPDATE scarlett_experiment_results SET "traceId"='shared-trace' WHERE id='r-shared'"#,
    )
    .execute(&pool)
    .await?;
    for (project, span_id) in [
        (PROJECT_ID, "span-local"),
        (FOREIGN_PROJECT_ID, "span-foreign"),
    ] {
        sqlx::query(
            r#"INSERT INTO public.scarlett_ai_spans
                ("traceId","spanId",name,"spanType","isEvent","startedAt","createdAt","organizationId","userId",project_id)
                VALUES ('shared-trace',$2,'Shared span','agent_run',false,now(),now(),'local','local',$1::uuid)"#,
        )
        .bind(project)
        .bind(span_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO public.scarlett_observability_events(kind,id,payload,project_id,"timestamp")
                VALUES ('score',$1,$2,($2::jsonb->>'projectId')::uuid,now())"#,
        )
        .bind(format!("shared-score-{project}"))
        .bind(json!({"traceId":"shared-trace","organizationId":"local","userId":"local","projectId":project}))
        .execute(&pool)
        .await?;
    }

    assert_eq!(
        empty_body_request(
            &router,
            Method::DELETE,
            "/api/datasets/ds/experiments/e-shared",
        )
        .await?,
        (StatusCode::OK, json!({"success":true}))
    );
    for (project, span_id, expected_spans, expected_events) in [
        (PROJECT_ID, "span-local", 0, 0),
        (FOREIGN_PROJECT_ID, "span-foreign", 1, 1),
    ] {
        let spans: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM public.scarlett_ai_spans
               WHERE "traceId"='shared-trace' AND "spanId"=$2 AND project_id=$1::uuid"#,
        )
        .bind(project)
        .bind(span_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(spans, expected_spans);
        let events: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM public.scarlett_observability_events
               WHERE kind='score' AND payload->>'traceId'='shared-trace' AND payload->>'projectId'=$1"#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        assert_eq!(events, expected_events);
    }
    let experiments: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_experiments WHERE id='e-shared'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(experiments, 0);
    Ok(())
}

#[path = "datasets-experiments-results-tests.rs"]
mod results_tests;
#[path = "datasets-experiments-scope-race-tests.rs"]
mod scope_race_tests;

#[tokio::test]
async fn dataset_experiment_compare_enforces_bounds_distinctness_and_dataset_scope()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = mounted_fixture(&db, true).await?;
    seed_dataset(&pool, "ds2").await?;

    let experiment_ids = (0..11)
        .map(|index| format!("compare-{index}"))
        .collect::<Vec<_>>();
    for id in &experiment_ids {
        seed_experiment(
            &pool,
            id,
            "ds",
            id,
            "completed",
            0,
            0,
            0,
            "2026-01-01 00:00:00",
            Some("2026-01-01 00:01:00"),
        )
        .await?;
    }
    seed_result(
        &pool,
        "result-unrequested",
        &experiment_ids[10],
        "item-unrequested",
        r#"{"q":"outside comparison"}"#,
        Some(r#"{"answer":"not selected"}"#),
        None,
        "2026-01-01 00:00:00",
        "2026-01-01 00:01:00",
        0,
        Some(0),
    )
    .await?;
    seed_experiment(
        &pool,
        "compare-other-dataset",
        "ds2",
        "other dataset",
        "completed",
        0,
        0,
        0,
        "2026-01-01 00:00:00",
        Some("2026-01-01 00:01:00"),
    )
    .await?;

    for count in [2, 10] {
        let ids = &experiment_ids[..count];
        let (status, comparison) = path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/compare",
            json!({"experimentIds":ids}),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{count}: {comparison}");
        assert_eq!(comparison["baselineId"], json!(experiment_ids[0]));
        assert_eq!(comparison["items"].as_array().map(Vec::len), Some(0));
    }

    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/compare",
            json!({"experimentIds":[experiment_ids[0]]}),
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"experimentIds","message":"Too small: expected array to have >=2 items"}]}),
        )
    );
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/compare",
            json!({"experimentIds":experiment_ids}),
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"experimentIds","message":"Too big: expected array to have <=10 items"}]}),
        )
    );
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/compare",
            json!({"experimentIds":[experiment_ids[0],experiment_ids[0]]}),
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"compareExperiments requires at least 2 distinct experiment IDs."}),
        )
    );
    assert_eq!(
        path_request(
            &router,
            Method::POST,
            "/api/datasets/ds/compare",
            json!({"experimentIds":[experiment_ids[0],"compare-other-dataset"]}),
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found in dataset"}),
        )
    );
    Ok(())
}
