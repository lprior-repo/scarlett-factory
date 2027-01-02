use super::*;

const COST_PROJECT: &str = "ab100000-0000-4000-8000-000000000001";
const COST_OTHER_PROJECT: &str = "ab100000-0000-4000-8000-000000000002";
const COST_PENDING: &str = "ab100000-0000-4000-8000-000000000011";
const COST_BINDING: &str = "ab100000-0000-4000-8000-000000000012";
const FROM_DATE: &str = "2026-01-01T00%3A00%3A00Z";
const TO_DATE: &str = "2026-01-02T00%3A00%3A00Z";

async fn cost_fixture() -> TestResult<Fixture> {
    let fx = fixture().await?;
    scarlett_runtime::flow::owner::install(&fx.pool).await?;
    sqlx::raw_sql(include_str!("../../../../../../migrations/0100-api-runs.sql"))
        .execute(&fx.pool)
        .await?;
    Ok(fx)
}

async fn project(pool: &sqlx::PgPool, id: &str) -> TestResult<()> {
    sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Costs',now(),now())")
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
    sqlx::query("INSERT INTO factory_pending_starts (id,org_id,factory_project_id,binding_id,kickoff_key,message,status,attempts,claim_generation,available_at,created_at,updated_at,work_item_generation,attempt_ordinal,observed_parent) VALUES ($1::uuid,'local',$2,$3,$4,'message','sent',$5,1,now(),now(),now(),1,$5,repeat('a',40))")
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
) -> TestResult<String> {
    let ticket_id = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO factory_work_item_funding_reservations (pending_start_id,org_id,factory_project_id,work_item_id,work_item_generation,attempt_ordinal,lease_owner,claim_generation,granted_microusd,remaining_microusd,next_call_number) VALUES ($1::uuid,'local',$2,$3,1,$4,'owner',1,1000,1000,$5+1) ON CONFLICT (pending_start_id,work_item_generation,attempt_ordinal) DO UPDATE SET next_call_number=EXCLUDED.next_call_number")
        .bind(pending)
        .bind(project)
        .bind(work_item)
        .bind(ordinal)
        .bind(call)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_work_item_funding_tickets (ticket_id,pending_start_id,org_id,factory_project_id,work_item_id,work_item_generation,attempt_ordinal,lease_owner,claim_generation,call_number,provider,model,scope,reserved_microusd,actual_microusd,status,created_at,updated_at) VALUES ($10::uuid,$1::uuid,'local',$2,$3,1,$4,'owner',1,$5,$6,$7,'run',1000,$8,CASE WHEN $8::bigint IS NULL THEN 'held' ELSE 'settled' END,$9::timestamptz,$9::timestamptz)")
        .bind(pending)
        .bind(project)
        .bind(work_item)
        .bind(ordinal)
        .bind(call)
        .bind(provider)
        .bind(model)
        .bind(actual)
        .bind(created_at)
        .bind(ticket_id)
        .execute(pool)
        .await?;
    Ok(ticket_id.to_string())
}

async fn workflow(
    pool: &sqlx::PgPool,
    project: &str,
    run: &str,
    created_at: &str,
) -> TestResult<()> {
    sqlx::query("INSERT INTO flow.graph (digest,source,body) VALUES (decode(repeat('ab',32),'hex'),'source',decode('00','hex')) ON CONFLICT DO NOTHING")
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO flow.run (run_id,shard,project_id,start_key,graph_digest,engine_version,status,created_at,finished_at) VALUES ($1::uuid,0,$2,$1::text,decode(repeat('ab',32),'hex'),1,'success',$3::timestamptz,$3::timestamptz+interval '1 second')")
        .bind(run)
        .bind(project)
        .bind(created_at)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO public.scarlett_api_runs (org,project_id,run_id,request_digest,title,created_at) VALUES ('local',$2,$1::uuid,decode(repeat('ab',32),'hex'),'title',$3::timestamptz)")
        .bind(run)
        .bind(project)
        .bind(created_at)
        .execute(pool)
        .await?;
    Ok(())
}

async fn receipt(
    pool: &sqlx::PgPool,
    run: &str,
    firing: i64,
    attempt: i32,
    input: Option<i64>,
    output: Option<i64>,
    cost: Option<i64>,
    at: Option<&str>,
) -> TestResult<()> {
    sqlx::query("INSERT INTO flow.step (run_id,execution,firing,attempt,shard,queue,repeat,body,state) VALUES ($1::uuid,0,$2,$3,0,'model','safe',decode('00','hex'),'done')")
        .bind(run)
        .bind(firing)
        .bind(attempt)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO flow.model_receipt (run_id,execution,firing,attempt,provider,model,input_tokens,output_tokens,cached_input_tokens,reasoning_tokens,started_at,finished_at,cost_microusd) VALUES ($1::uuid,0,$2,$3,'provider-a','model-a',$4,$5,CASE WHEN $4::bigint IS NULL THEN NULL ELSE 2 END,CASE WHEN $4::bigint IS NULL THEN NULL ELSE 3 END,$6::timestamptz,$6::timestamptz,$7)")
        .bind(run)
        .bind(firing)
        .bind(attempt)
        .bind(input)
        .bind(output)
        .bind(at)
        .bind(cost)
        .execute(pool)
        .await?;
    Ok(())
}

async fn budget(pool: &sqlx::PgPool, project: &str, id: &str, limit: i64) -> TestResult<()> {
    sqlx::query("INSERT INTO factory_cost_budgets (id,org_id,project_id,owner_id,tier,unit,period,limit_amount) VALUES ($1::uuid,'local',$2::uuid,'local','mid','microUsd','daily',$3)")
        .bind(id)
        .bind(project)
        .bind(limit)
        .execute(pool)
        .await?;
    Ok(())
}

async fn ledger(
    pool: &sqlx::PgPool,
    project: &str,
    budget_id: &str,
    pending: &str,
    call: i64,
    external: &str,
    actual: Option<i64>,
    requested_at: &str,
) -> TestResult<()> {
    sqlx::query("INSERT INTO factory_cost_calls (id,budget_id,pending_start_id,work_item_generation,attempt_ordinal,call_number,org_id,project_id,role,tier,requested_at,expires_at,cap,state,actual,actual_at,external_reference,settled_at) VALUES (gen_random_uuid(),$1::uuid,$2::uuid,1,1,$3,'local',$4::uuid,'work','mid',$5::timestamptz,$5::timestamptz+interval '1 hour',COALESCE($6::bigint,1000),CASE WHEN $6::bigint IS NULL THEN 'reserved' ELSE 'settled' END,$6,CASE WHEN $6::bigint IS NULL THEN NULL ELSE $5::timestamptz END,$7,CASE WHEN $6::bigint IS NULL THEN NULL ELSE $5::timestamptz END)")
        .bind(budget_id)
        .bind(pending)
        .bind(call)
        .bind(project)
        .bind(requested_at)
        .bind(actual)
        .bind(external)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn routing_cost_includes_only_accepted_project_runs() -> TestResult<()> {
    let fx = cost_fixture().await?;
    project(&fx.pool, COST_PROJECT).await?;
    project(&fx.pool, COST_OTHER_PROJECT).await?;
    sqlx::query("INSERT INTO factory_routing_recommendations (id,org_id,project_id,owner_id,requested_by,role,from_provider,from_model,to_provider,to_model,reason,samples,escalation_rate) VALUES (gen_random_uuid(),'local',$1::uuid,'local','local','work','old','old','provider-a','model-a','cost',1,0)")
        .bind(COST_PROJECT).execute(&fx.pool).await?;
    for (project, run, cost) in [(COST_PROJECT,"accepted",125_i64),(COST_PROJECT,"unaccepted",900),(COST_OTHER_PROJECT,"accepted",700)] {
        sqlx::query("INSERT INTO factory_agent_calls (id,call_id,org_id,project_id,agent_id,run_id,role,tier,provider,model,requested_at,state,actual,actual_at,settled_at) VALUES (gen_random_uuid(),gen_random_uuid(),'local',$1::uuid,'agent',$2,'work','mid','provider-a','model-a',now(),'settled',$3,now(),now())")
            .bind(project).bind(run).bind(cost).execute(&fx.pool).await?;
    }
    let directory = tempfile::tempdir()?;
    let goals = directory.path().join("goals.json");
    std::fs::write(&goals, json!({"objectives":[{"id":"goal","factory_project_id":COST_PROJECT,"domain":"core","title":"Quality","since":"2026-01-01T00:00:00Z","key_results":[{"id":"quality","metric":"human_judgment"}]}]}).to_string())?;
    let router = router_for(&fx).await?.layer(axum::Extension(goals));
    let path = format!("/web/factory/projects/{COST_PROJECT}/routing-recommendations");
    let read = || async { raw_project(&router, Method::GET, &path, Some(COST_PROJECT), None).await };
    let (status, _, body) = read().await?;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let before: Value = serde_json::from_slice(&body)?;
    assert!(before["recommendations"][0]["evidence"]["costPerOutcomePoint"].is_null());
    let assessment = format!("/web/factory/projects/{COST_PROJECT}/goals/assessments");
    let request = json!({"objectiveId":"goal","keyResultId":"quality","judgment":"meets_expectation","runId":"accepted","operationId":"judgment-1"});
    let (status, _, first) = raw_project(&router, Method::POST, &assessment, Some(COST_PROJECT), Some(request.clone())).await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _, repeated) = raw_project(&router, Method::POST, &assessment, Some(COST_PROJECT), Some(request)).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&first)?, serde_json::from_slice::<Value>(&repeated)?);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_goal_assessment_history WHERE org_id='local' AND project_id=$1 AND operation_id='judgment-1'")
        .bind(COST_PROJECT).fetch_one(&fx.pool).await?;
    assert_eq!(count, 1);
    sqlx::query("INSERT INTO factory_accepted_goal_runs (org_id,project_id,objective_id,key_result_id,run_id,assessor) VALUES ('local',$1,'goal','quality','accepted','local')")
        .bind(COST_OTHER_PROJECT).execute(&fx.pool).await?;
    let (status, _, body) = read().await?;
    assert_eq!(status, StatusCode::OK);
    let after: Value = serde_json::from_slice(&body)?;
    assert_eq!(after["recommendations"][0]["evidence"]["costPerOutcomePoint"], json!({"microUsd":"125","outcomePoints":"1"}));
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
    let body = serde_json::from_slice(&bytes).map_err(|error| {
        format!("{suffix}: status {status}, invalid JSON response {bytes:?}: {error}")
    })?;
    Ok((status, body))
}

#[tokio::test]
async fn cost_summary_and_models_expose_unresolved_spend_and_unknown_usage() -> TestResult<()> {
    let fx = cost_fixture().await?;
    project(&fx.pool, COST_PROJECT).await?;
    seed_run(
        &fx.pool,
        COST_PROJECT,
        COST_PENDING,
        COST_BINDING,
        "work-item",
        1,
        1_767_225_600_000,
    )
    .await?;
    ticket(
        &fx.pool,
        COST_PROJECT,
        COST_PENDING,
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
        COST_PROJECT,
        COST_PENDING,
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
        COST_PROJECT,
        &format!("summary?from={FROM_DATE}&to={TO_DATE}"),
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
        COST_PROJECT,
        &format!("models?from={FROM_DATE}&to={TO_DATE}"),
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
        COST_PROJECT,
        &format!("runs?from={FROM_DATE}&to={TO_DATE}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runs"][0]["runId"], format!("factory-kickoff:{COST_PENDING}:1"));
    assert_eq!(body["runs"][0]["status"], "success");
    assert_eq!(body["runs"][0]["spend"], Value::Null);
    assert_eq!(body["runs"][0]["coverage"]["complete"], false);
    assert_eq!(body["runs"][0]["models"], json!(["model-a"]));
    Ok(())
}

#[tokio::test]
async fn empty_cost_window_is_zero_and_ticketless_run_is_not_zero_spend() -> TestResult<()> {
    let fx = cost_fixture().await?;
    project(&fx.pool, COST_PROJECT).await?;
    seed_run(
        &fx.pool,
        COST_PROJECT,
        COST_PENDING,
        COST_BINDING,
        "work-item",
        1,
        1_767_225_600_000,
    )
    .await?;
    let router = integration_router(&fx, &[]);
    let (status, body) = get(
        &router,
        COST_PROJECT,
        &format!("summary?from=2025-01-01T00%3A00%3A00Z&to=2025-01-02T00%3A00%3A00Z"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["spend"], json!({"microUsd":"0"}));
    assert_eq!(body["coverage"], json!({"pricedRuns":0,"totalRuns":0,"complete":true}));

    let (status, body) = get(
        &router,
        COST_PROJECT,
        &format!("runs?from={FROM_DATE}&to={TO_DATE}"),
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
    let fx = cost_fixture().await?;
    project(&fx.pool, COST_PROJECT).await?;
    let first = "ab100000-0000-4000-8000-000000000021";
    let second = "ab100000-0000-4000-8000-000000000022";
    let binding_one = "ab100000-0000-4000-8000-000000000023";
    let binding_two = "ab100000-0000-4000-8000-000000000024";
    seed_run(&fx.pool, COST_PROJECT, first, binding_one, "one", 1, 1_767_225_600_000).await?;
    seed_run(&fx.pool, COST_PROJECT, second, binding_two, "two", 1, 1_767_225_600_000).await?;
    for (pending, work, call, model) in [
        (first, "one", 1, "model-a"),
        (first, "one", 2, "model-b"),
        (second, "two", 1, "model-c"),
    ] {
        ticket(
            &fx.pool,
            COST_PROJECT,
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
        COST_PROJECT,
        &format!("models?from={FROM_DATE}&to={TO_DATE}&limit=1"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first_page["models"].as_array().map(Vec::len), Some(1));
    let cursor = first_page["nextCursor"].as_str().ok_or("missing model cursor")?;
    let (status, second_page) = get(
        &router,
        COST_PROJECT,
        &format!("models?from={FROM_DATE}&to={TO_DATE}&limit=1&before={cursor}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(first_page["models"][0]["model"], second_page["models"][0]["model"]);

    let (status, first_page) = get(
        &router,
        COST_PROJECT,
        &format!("runs?from={FROM_DATE}&to={TO_DATE}&limit=1"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let cursor = first_page["nextCursor"].as_str().ok_or("missing run cursor")?;
    let (status, second_page) = get(
        &router,
        COST_PROJECT,
        &format!("runs?from={FROM_DATE}&to={TO_DATE}&limit=1&before={cursor}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(first_page["runs"][0]["runId"], second_page["runs"][0]["runId"]);
    Ok(())
}

#[tokio::test]
async fn workflow_receipts_are_scoped_and_attempts_keep_partial_usage_visible() -> TestResult<()> {
    let fx = cost_fixture().await?;
    project(&fx.pool, COST_PROJECT).await?;
    project(&fx.pool, COST_OTHER_PROJECT).await?;
    let run = "ab100000-0000-4000-8000-000000000101";
    let other = "ab100000-0000-4000-8000-000000000102";
    workflow(&fx.pool, COST_PROJECT, run, "2026-01-01T01:00:00Z").await?;
    workflow(&fx.pool, COST_OTHER_PROJECT, other, "2026-01-01T01:00:00Z").await?;
    receipt(&fx.pool, run, 1, 0, Some(10), Some(4), Some(25), Some("2026-01-01T01:01:00Z")).await?;
    receipt(&fx.pool, run, 1, 1, None, None, None, Some("2026-01-01T01:02:00Z")).await?;
    receipt(&fx.pool, run, 2, 0, Some(7), Some(3), None, None).await?;
    receipt(&fx.pool, other, 1, 0, Some(999), Some(999), Some(999), Some("2026-01-01T01:01:00Z")).await?;
    let router = integration_router(&fx, &[]);
    let (status, body) = get(&router, COST_PROJECT, &format!("runs?from={FROM_DATE}&to={TO_DATE}")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runs"].as_array().map(Vec::len), Some(1));
    let row = &body["runs"][0];
    assert_eq!(row["runKind"], "workflow");
    assert_eq!(row["runId"], run);
    assert_eq!(row["spend"], Value::Null);
    assert_eq!(row["costBasis"], "provider");
    assert_eq!(row["usage"], json!({
        "inputTokens":"17","outputTokens":"7","cachedInputTokens":"4","reasoningTokens":"6",
        "knownCalls":2,"unknownCalls":1,"coverage":"partial"
    }));
    assert_eq!(row["providerReportedCost"], json!({
        "microUsd":"25","knownCalls":1,"unknownCalls":2,"complete":false
    }));
    let (status, body) = get(&router, COST_PROJECT, &format!("summary?from={FROM_DATE}&to={TO_DATE}")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["usage"]["knownCalls"], 1);
    assert_eq!(body["usage"]["unknownCalls"], 1);
    assert_eq!(body["providerReportedCost"]["knownCalls"], 1);
    let (status, body) = get(&router, COST_PROJECT, &format!("models?from={FROM_DATE}&to={TO_DATE}")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["models"][0]["inputTokens"], "10");
    assert_eq!(body["models"][0]["outputTokens"], "4");
    assert_eq!(body["models"][0]["usageCoverage"]["knownCalls"], 1);
    assert_eq!(body["models"][0]["providerReportedCost"]["microUsd"], "25");
    Ok(())
}

#[tokio::test]
async fn mixed_run_kinds_page_by_timestamp_kind_and_id() -> TestResult<()> {
    let fx = cost_fixture().await?;
    project(&fx.pool, COST_PROJECT).await?;
    let first = "ab100000-0000-4000-8000-000000000111";
    let second = "ab100000-0000-4000-8000-000000000112";
    let binding_one = "ab100000-0000-4000-8000-000000000113";
    let binding_two = "ab100000-0000-4000-8000-000000000114";
    seed_run(&fx.pool, COST_PROJECT, first, binding_one, "one", 1, 1_767_225_600_000).await?;
    seed_run(&fx.pool, COST_PROJECT, second, binding_two, "two", 1, 1_767_225_600_000).await?;
    let run = "ab100000-0000-4000-8000-000000000115";
    workflow(&fx.pool, COST_PROJECT, run, "2026-01-01T00:00:00Z").await?;
    let router = integration_router(&fx, &[]);
    let mut ids = Vec::new();
    let mut cursor = None;
    for _ in 0..3 {
        let suffix = match cursor.as_deref() {
            Some(cursor) => format!("runs?from={FROM_DATE}&to={TO_DATE}&limit=1&before={cursor}"),
            None => format!("runs?from={FROM_DATE}&to={TO_DATE}&limit=1"),
        };
        let (status, body) = get(&router, COST_PROJECT, &suffix).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        ids.push(body["runs"][0]["runId"].as_str().ok_or("run id")?.to_owned());
        cursor = body["nextCursor"].as_str().map(str::to_owned);
    }
    assert_eq!(ids, vec![
        format!("factory-kickoff:{first}:1"),
        format!("factory-kickoff:{second}:1"),
        run.to_owned(),
    ]);
    let (_, first_page) = get(&router, COST_PROJECT, &format!("runs?from={FROM_DATE}&to={TO_DATE}&limit=1")).await?;
    let cursor = first_page["nextCursor"].as_str().ok_or("cursor")?;
    let (status, _) = get(&router, COST_PROJECT, &format!("runs?from={FROM_DATE}&to={TO_DATE}&limit=1&runKind=workflow&before={cursor}")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = get(&router, COST_PROJECT, &format!("runs?from={FROM_DATE}&to={TO_DATE}&runKind=workflow")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runs"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["runs"][0]["runKind"], "workflow");
    Ok(())
}

#[tokio::test]
async fn budget_reservations_are_spent_once_and_remaining_accounts_for_them() -> TestResult<()> {
    let fx = cost_fixture().await?;
    project(&fx.pool, COST_PROJECT).await?;
    let budget_id = "ab100000-0000-4000-8000-000000000121";
    budget(&fx.pool, COST_PROJECT, budget_id, 1000).await?;
    ledger(&fx.pool, COST_PROJECT, budget_id, COST_PENDING, 1, "reserved-call", None, "2026-01-01T01:00:00Z").await?;
    let router = integration_router(&fx, &[]);
    let (status, body) = get(&router, COST_PROJECT, &format!("summary?from={FROM_DATE}&to={TO_DATE}")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["limits"][0]["spent"], "0");
    assert_eq!(body["limits"][0]["reserved"], "1000");
    assert_eq!(body["limits"][0]["remaining"], "0");
    assert_eq!(body["limits"][0]["state"], "exhausted");
    Ok(())
}

#[tokio::test]
async fn funding_ticket_and_matching_ledger_call_are_not_charged_twice() -> TestResult<()> {
    let fx = cost_fixture().await?;
    project(&fx.pool, COST_PROJECT).await?;
    seed_run(&fx.pool, COST_PROJECT, COST_PENDING, COST_BINDING, "work-item", 1, 1_767_225_600_000).await?;
    let ticket_id = ticket(&fx.pool, COST_PROJECT, COST_PENDING, "work-item", 1, 1, "provider", "model", Some(40), "2026-01-01T01:00:00Z").await?;
    let budget_id = "ab100000-0000-4000-8000-000000000131";
    budget(&fx.pool, COST_PROJECT, budget_id, 1000).await?;
    ledger(&fx.pool, COST_PROJECT, budget_id, COST_PENDING, 1, &ticket_id, Some(40), "2026-01-01T01:00:00Z").await?;
    workflow(&fx.pool, COST_PROJECT, &ticket_id, "2026-01-01T01:00:00Z").await?;
    let router = integration_router(&fx, &[]);
    let (status, body) = get(&router, COST_PROJECT, &format!("summary?from={FROM_DATE}&to={TO_DATE}")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["spend"], json!({"microUsd":"40"}));
    assert_eq!(body["coverage"]["totalRuns"], 1);
    Ok(())
}

#[tokio::test]
async fn listed_factory_run_has_lifetime_cost_while_totals_remain_call_time() -> TestResult<()> {
    let fx = cost_fixture().await?;
    project(&fx.pool, COST_PROJECT).await?;
    seed_run(&fx.pool, COST_PROJECT, COST_PENDING, COST_BINDING, "work-item", 1, 1_767_311_999_000).await?;
    ticket(&fx.pool, COST_PROJECT, COST_PENDING, "work-item", 1, 1, "provider", "model", Some(40), "2026-01-01T01:00:00Z").await?;
    ticket(&fx.pool, COST_PROJECT, COST_PENDING, "work-item", 1, 2, "provider", "model", Some(60), "2026-01-03T01:00:00Z").await?;
    let router = integration_router(&fx, &[]);
    let (status, body) = get(&router, COST_PROJECT, &format!("runs?from={FROM_DATE}&to={TO_DATE}")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["timeBasis"], "listed-run-lifetime");
    assert!(body["timeBasisDescription"].as_str().ok_or("time basis description")?.contains("full lifetime"));
    assert_eq!(body["runs"][0]["spend"], json!({"microUsd":"100"}));
    assert_eq!(body["runs"][0]["coverage"], json!({"pricedCalls":2,"totalCalls":2,"complete":true}));
    let (status, body) = get(&router, COST_PROJECT, &format!("summary?from={FROM_DATE}&to={TO_DATE}")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["timeBasis"], "call-time");
    assert!(body["timeBasisDescription"].as_str().ok_or("time basis description")?.contains("totals can differ"));
    assert_eq!(body["spend"], json!({"microUsd":"40"}));
    let (status, body) = get(&router, COST_PROJECT, &format!("models?from={FROM_DATE}&to={TO_DATE}")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["timeBasis"], "call-time");
    assert_eq!(body["models"][0]["spend"], json!({"microUsd":"40"}));
    assert_eq!(body["models"][0]["calls"], 1);
    Ok(())
}

#[tokio::test]
async fn cost_reads_reject_cross_project_noncanonical_and_malformed_queries() -> TestResult<()> {
    let fx = cost_fixture().await?;
    project(&fx.pool, COST_PROJECT).await?;
    project(&fx.pool, COST_OTHER_PROJECT).await?;
    seed_run(
        &fx.pool,
        COST_PROJECT,
        COST_PENDING,
        COST_BINDING,
        "work-item",
        1,
        1_767_225_600_000,
    )
    .await?;
    for call in 1..=2 {
        ticket(
            &fx.pool,
            COST_PROJECT,
            COST_PENDING,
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
    let query = format!("summary?from={FROM_DATE}&to={TO_DATE}");
    let (status, _) = get(&router, COST_OTHER_PROJECT, &query).await?;
    assert_eq!(status, StatusCode::OK);

    let (status, _, bytes) = raw_project(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{COST_PROJECT}/costs/{query}"),
        Some(COST_OTHER_PROJECT),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(serde_json::from_slice::<Value>(&bytes)?["error"], "project_not_found");

    let uppercase = COST_PROJECT.to_ascii_uppercase();
    let (status, _, _) = raw_project(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{uppercase}/costs/{query}"),
        Some(COST_PROJECT),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    for suffix in [
        format!("summary?from={TO_DATE}&to={FROM_DATE}"),
        format!("summary?from={FROM_DATE}&from={FROM_DATE}&to={TO_DATE}"),
        format!("summary?from={FROM_DATE}&to={TO_DATE}&unknown=x"),
        format!("models?from={FROM_DATE}&to={TO_DATE}&limit=0"),
        format!("models?from={FROM_DATE}&to={TO_DATE}&limit=101"),
        format!("models?from={FROM_DATE}&to={TO_DATE}&before=not-a-cursor"),
        format!("runs?from={FROM_DATE}&to={TO_DATE}&status=unknown"),
    ] {
        let (status, body) = get(&router, COST_PROJECT, &suffix).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{suffix}: {body}");
        assert_eq!(body["error"], "invalid_query");
    }

    let (_, first_page) = get(
        &router,
        COST_PROJECT,
        &format!("models?from={FROM_DATE}&to={TO_DATE}&limit=1"),
    )
    .await?;
    let cursor = first_page["nextCursor"]
        .as_str()
        .ok_or("missing model cursor")?;
    let (status, _) = get(
        &router,
        COST_PROJECT,
        &format!("models?from={FROM_DATE}&to={TO_DATE}&limit=1&provider=other&before={cursor}"),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}
