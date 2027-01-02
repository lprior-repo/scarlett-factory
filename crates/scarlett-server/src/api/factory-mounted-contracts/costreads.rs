use super::*;

const PROJECT: &str = "ab100000-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "ab100000-0000-4000-8000-000000000002";
const PENDING: &str = "ab100000-0000-4000-8000-000000000011";
const BINDING: &str = "ab100000-0000-4000-8000-000000000012";
const FROM: &str = "2026-01-01T00%3A00%3A00Z";
const TO: &str = "2026-01-02T00%3A00%3A00Z";

async fn project(pool: &sqlx::PgPool, id: &str) -> TestResult<()> {
    sqlx::query("INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Costs',now(),now())")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

async fn seed_run(
    pool: &sqlx::PgPool,
    project: &str,
    pending: &str,
    binding: &str,
    work_item: &str,
    ordinal: i64,
    started_at: i64,
) -> TestResult<String> {
    let run_id = format!("factory-kickoff:{pending}:{ordinal}");
    sqlx::query("INSERT INTO factory_pending_starts (id,org_id,factory_project_id,binding_id,kickoff_key,message,status,attempts,claim_generation,available_at,created_at,updated_at,work_item_generation,attempt_ordinal) VALUES ($1::uuid,'local',$2,$3,$4,'message','sent',$5,1,now(),now(),now(),1,$5)")
        .bind(pending)
        .bind(project)
        .bind(binding)
        .bind(format!("work:{work_item}"))
        .bind(i32::try_from(ordinal)?)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_open_runs (kickoff_id,binding_id,role,started_by,org_id,factory_project_id,work_item_id,session_id,thread_id,branch,started_at,end_reason,ended_at,created_at) VALUES ($1,$2,'work','local','local',$3,$4,'session','thread','main',$5,'complete',$5+1000,to_timestamp($5::float8/1000.0))")
        .bind(&run_id)
        .bind(binding)
        .bind(project)
        .bind(work_item)
        .bind(started_at)
        .execute(pool)
        .await?;
    Ok(run_id)
}

async fn ticket(
    pool: &sqlx::PgPool,
    project: &str,
    pending: &str,
    work_item: &str,
    ordinal: i64,
    call: i64,
    provider: &str,
    model: &str,
    actual: Option<i64>,
    created_at: &str,
) -> TestResult<()> {
    sqlx::query("INSERT INTO factory_work_item_funding_reservations (pending_start_id,org_id,factory_project_id,work_item_id,work_item_generation,attempt_ordinal,lease_owner,claim_generation,granted_microusd,remaining_microusd,next_call_number) VALUES ($1::uuid,'local',$2,$3,1,$4,'owner',1,1000,1000,$5+1) ON CONFLICT (pending_start_id,work_item_generation,attempt_ordinal) DO UPDATE SET next_call_number=EXCLUDED.next_call_number")
        .bind(pending)
        .bind(project)
        .bind(work_item)
        .bind(ordinal)
        .bind(call)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_work_item_funding_tickets (ticket_id,pending_start_id,org_id,factory_project_id,work_item_id,work_item_generation,attempt_ordinal,lease_owner,claim_generation,call_number,provider,model,scope,reserved_microusd,actual_microusd,status,created_at,updated_at) VALUES (gen_random_uuid(),$1::uuid,'local',$2,$3,1,$4,'owner',1,$5,$6,$7,'run',1000,$8,CASE WHEN $8::bigint IS NULL THEN 'held' ELSE 'settled' END,$9::timestamptz,$9::timestamptz)")
        .bind(pending)
        .bind(project)
        .bind(work_item)
        .bind(ordinal)
        .bind(call)
        .bind(provider)
        .bind(model)
        .bind(actual)
        .bind(created_at)
        .execute(pool)
        .await?;
    Ok(())
}

async fn get(router: &Router, project: &str, suffix: &str) -> TestResult<(StatusCode, Value)> {
    let (status, _, bytes) = raw_project(
        router,
        Method::GET,
        &format!("/web/factory/projects/{project}/costs/{suffix}"),
        Some(project),
        None,
    )
    .await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[tokio::test]
async fn cost_summary_and_models_expose_unresolved_spend_and_unknown_usage() -> TestResult<()> {
    let fx = fixture().await?;
    project(&fx.pool, PROJECT).await?;
    seed_run(
        &fx.pool,
        PROJECT,
        PENDING,
        BINDING,
        "work-item",
        1,
        1_767_225_600_000,
    )
    .await?;
    ticket(
        &fx.pool,
        PROJECT,
        PENDING,
        "work-item",
        1,
        1,
        "provider-a",
        "model-a",
        Some(125),
        "2026-01-01T01:00:00Z",
    )
    .await?;
    ticket(
        &fx.pool,
        PROJECT,
        PENDING,
        "work-item",
        1,
        2,
        "provider-a",
        "model-a",
        None,
        "2026-01-01T01:00:00Z",
    )
    .await?;
    let router = integration_router(&fx, &[]);
    let (status, body) = get(
        &router,
        PROJECT,
        &format!("summary?from={FROM}&to={TO}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["spend"], Value::Null);
    assert_eq!(body["coverage"]["pricedRuns"], 0);
    assert_eq!(body["coverage"]["totalRuns"], 1);
    assert_eq!(body["coverage"]["complete"], false);
    assert_eq!(body["limits"], json!([]));

    let (status, body) = get(
        &router,
        PROJECT,
        &format!("models?from={FROM}&to={TO}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["models"][0]["spend"], Value::Null);
    assert_eq!(body["models"][0]["coverage"]["pricedCalls"], 1);
    assert_eq!(body["models"][0]["coverage"]["totalCalls"], 2);
    assert_eq!(body["models"][0]["inputTokens"], Value::Null);
    assert_eq!(body["models"][0]["outputTokens"], Value::Null);
    assert_eq!(body["models"][0]["tier"], "unknown");
    assert_eq!(body["models"][0]["costPerOutcomePoint"], Value::Null);

    let (status, body) = get(
        &router,
        PROJECT,
        &format!("runs?from={FROM}&to={TO}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runs"][0]["runId"], format!("factory-kickoff:{PENDING}:1"));
    assert_eq!(body["runs"][0]["status"], "success");
    assert_eq!(body["runs"][0]["spend"], Value::Null);
    assert_eq!(body["runs"][0]["coverage"]["complete"], false);
    assert_eq!(body["runs"][0]["models"], json!(["model-a"]));
    Ok(())
}

#[tokio::test]
async fn empty_cost_window_is_zero_and_ticketless_run_is_not_zero_spend() -> TestResult<()> {
    let fx = fixture().await?;
    project(&fx.pool, PROJECT).await?;
    seed_run(
        &fx.pool,
        PROJECT,
        PENDING,
        BINDING,
        "work-item",
        1,
        1_767_225_600_000,
    )
    .await?;
    let router = integration_router(&fx, &[]);
    let (status, body) = get(
        &router,
        PROJECT,
        &format!("summary?from=2025-01-01T00%3A00%3A00Z&to=2025-01-02T00%3A00%3A00Z"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["spend"], json!({"microUsd":"0"}));
    assert_eq!(body["coverage"], json!({"pricedRuns":0,"totalRuns":0,"complete":true}));

    let (status, body) = get(
        &router,
        PROJECT,
        &format!("runs?from={FROM}&to={TO}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runs"][0]["spend"], Value::Null);
    assert_eq!(body["runs"][0]["coverage"], json!({"pricedCalls":0,"totalCalls":0,"complete":false}));
    assert_eq!(body["runs"][0]["models"], json!([]));
    Ok(())
}

#[tokio::test]
async fn model_and_run_cursors_page_equal_timestamps_without_duplicates() -> TestResult<()> {
    let fx = fixture().await?;
    project(&fx.pool, PROJECT).await?;
    let first = "ab100000-0000-4000-8000-000000000021";
    let second = "ab100000-0000-4000-8000-000000000022";
    let binding_one = "ab100000-0000-4000-8000-000000000023";
    let binding_two = "ab100000-0000-4000-8000-000000000024";
    seed_run(&fx.pool, PROJECT, first, binding_one, "one", 1, 1_767_225_600_000).await?;
    seed_run(&fx.pool, PROJECT, second, binding_two, "two", 1, 1_767_225_600_000).await?;
    for (pending, work, call, model) in [
        (first, "one", 1, "model-a"),
        (first, "one", 2, "model-b"),
        (second, "two", 1, "model-c"),
    ] {
        ticket(
            &fx.pool,
            PROJECT,
            pending,
            work,
            1,
            call,
            "provider",
            model,
            Some(10),
            "2026-01-01T01:00:00Z",
        )
        .await?;
    }
    let router = integration_router(&fx, &[]);
    let (status, first_page) = get(
        &router,
        PROJECT,
        &format!("models?from={FROM}&to={TO}&limit=1"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first_page["models"].as_array().map(Vec::len), Some(1));
    let cursor = first_page["nextCursor"].as_str().ok_or("missing model cursor")?;
    let (status, second_page) = get(
        &router,
        PROJECT,
        &format!("models?from={FROM}&to={TO}&limit=1&before={cursor}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(first_page["models"][0]["model"], second_page["models"][0]["model"]);

    let (status, first_page) = get(
        &router,
        PROJECT,
        &format!("runs?from={FROM}&to={TO}&limit=1"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let cursor = first_page["nextCursor"].as_str().ok_or("missing run cursor")?;
    let (status, second_page) = get(
        &router,
        PROJECT,
        &format!("runs?from={FROM}&to={TO}&limit=1&before={cursor}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(first_page["runs"][0]["runId"], second_page["runs"][0]["runId"]);
    Ok(())
}

#[tokio::test]
async fn cost_reads_reject_cross_project_noncanonical_and_malformed_queries() -> TestResult<()> {
    let fx = fixture().await?;
    project(&fx.pool, PROJECT).await?;
    project(&fx.pool, OTHER_PROJECT).await?;
    seed_run(
        &fx.pool,
        PROJECT,
        PENDING,
        BINDING,
        "work-item",
        1,
        1_767_225_600_000,
    )
    .await?;
    for call in 1..=2 {
        ticket(
            &fx.pool,
            PROJECT,
            PENDING,
            "work-item",
            1,
            call,
            "provider",
            if call == 1 { "model-a" } else { "model-b" },
            Some(10),
            "2026-01-01T01:00:00Z",
        )
        .await?;
    }
    let router = integration_router(&fx, &[]);
    let query = format!("summary?from={FROM}&to={TO}");
    let (status, _) = get(&router, OTHER_PROJECT, &query).await?;
    assert_eq!(status, StatusCode::OK);

    let (status, _, bytes) = raw_project(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/costs/{query}"),
        Some(OTHER_PROJECT),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(serde_json::from_slice::<Value>(&bytes)?["error"], "project_not_found");

    let uppercase = PROJECT.to_ascii_uppercase();
    let (status, _, _) = raw_project(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{uppercase}/costs/{query}"),
        Some(PROJECT),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    for suffix in [
        format!("summary?from={TO}&to={FROM}"),
        format!("summary?from={FROM}&from={FROM}&to={TO}"),
        format!("summary?from={FROM}&to={TO}&unknown=x"),
        format!("models?from={FROM}&to={TO}&limit=0"),
        format!("models?from={FROM}&to={TO}&limit=101"),
        format!("models?from={FROM}&to={TO}&before=not-a-cursor"),
        format!("runs?from={FROM}&to={TO}&status=unknown"),
    ] {
        let (status, body) = get(&router, PROJECT, &suffix).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{suffix}: {body}");
        assert_eq!(body["error"], "invalid_query");
    }

    let (_, first_page) = get(
        &router,
        PROJECT,
        &format!("models?from={FROM}&to={TO}&limit=1"),
    )
    .await?;
    let cursor = first_page["nextCursor"]
        .as_str()
        .ok_or("missing model cursor")?;
    let (status, _) = get(
        &router,
        PROJECT,
        &format!("models?from={FROM}&to={TO}&limit=1&provider=other&before={cursor}"),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}
