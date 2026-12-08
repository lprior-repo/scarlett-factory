use std::time::{SystemTime, UNIX_EPOCH};

use mastra_pg::workflow_parked_snapshot::{
    AcceptedDecision, DecisionClaim, DecisionOutcome, EXECUTION_WORKFLOW, Park, ParkError,
    accept_decision, find_parked_run, load_accepted_decision, persist_park,
};
use serde_json::{Value, json};
use sqlx::PgPool;

mod support;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const RUN: &str = "run-1";
const RESOURCE: &str = "resource-a";
const THREAD: &str = "thread-a";
const CALL: &str = "call-1";
const ACCEPTED_AT: &str = "2026-12-08T00:00:00Z";

async fn fixture(snapshot_type: &str) -> Result<(PgPool, String), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let suffix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let schema = format!("parked_{snapshot_type}_{suffix}");
    sqlx::query(&format!("CREATE SCHEMA \"{schema}\""))
        .execute(&pool)
        .await?;
    sqlx::query(&format!(
        "CREATE TABLE \"{schema}\".mastra_workflow_snapshot (
          workflow_name text NOT NULL, run_id text NOT NULL, \"resourceId\" text,
          snapshot {snapshot_type} NOT NULL, \"createdAt\" timestamptz NOT NULL,
          \"updatedAt\" timestamptz NOT NULL, \"createdAtZ\" timestamptz,
          \"updatedAtZ\" timestamptz, PRIMARY KEY (workflow_name, run_id))"
    ))
    .execute(&pool)
    .await?;
    Ok((pool, schema))
}

fn suspended_snapshot(thread: &str, call: &str) -> Value {
    json!({
        "status": "suspended",
        "requestContext": {"mastra__threadId": thread},
        "resumeLabels": {call: {"stepId": EXECUTION_WORKFLOW}},
        "context": {
            EXECUTION_WORKFLOW: {
                "status": "suspended",
                "suspendPayload": {"toolCallId": call}
            }
        }
    })
}

async fn park(
    pool: &PgPool,
    schema: &str,
    resource: &str,
    thread: &str,
    call: &str,
) -> Result<(), ParkError> {
    let execution = suspended_snapshot(thread, call);
    let agentic_loop = suspended_snapshot(thread, call);
    persist_park(
        pool,
        schema,
        &Park {
            run_id: RUN,
            resource_id: resource,
            thread_id: thread,
            tool_call_id: call,
            execution: &execution,
            agentic_loop: &agentic_loop,
        },
    )
    .await
}

fn claim<'a>(
    run_id: &'a str,
    resource_id: &'a str,
    thread_id: &'a str,
    tool_call_id: &'a str,
    decision: &'a Value,
) -> DecisionClaim<'a> {
    DecisionClaim {
        run_id,
        resource_id,
        thread_id,
        tool_call_id,
        decision,
        accepted_at: ACCEPTED_AT,
    }
}

fn accepted(decision: &Value) -> AcceptedDecision {
    AcceptedDecision {
        run_id: RUN.to_owned(),
        resource_id: RESOURCE.to_owned(),
        thread_id: THREAD.to_owned(),
        tool_call_id: CALL.to_owned(),
        decision: decision.clone(),
    }
}

async fn row_text(
    pool: &PgPool,
    schema: &str,
    workflow: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT snapshot::text FROM \"{schema}\".mastra_workflow_snapshot \
         WHERE workflow_name = $1 AND run_id = $2"
    ))
    .bind(workflow)
    .bind(RUN)
    .fetch_optional(pool)
    .await
}

async fn row_status(
    pool: &PgPool,
    schema: &str,
    workflow: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let text = row_text(pool, schema, workflow)
        .await?
        .ok_or("row is missing")?;
    let snapshot: Value = serde_json::from_str(&text)?;
    Ok(snapshot["status"].as_str().unwrap_or_default().to_owned())
}

async fn run_row_count(pool: &PgPool, schema: &str, run_id: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT count(*) FROM \"{schema}\".mastra_workflow_snapshot WHERE run_id = $1"
    ))
    .bind(run_id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn accept_moves_both_rows_and_restart_reloads_the_decision() -> TestResult {
    for snapshot_type in ["jsonb", "text"] {
        let (pool, schema) = fixture(snapshot_type).await?;
        park(&pool, &schema, RESOURCE, THREAD, CALL).await?;
        assert_eq!(load_accepted_decision(&pool, &schema, RUN).await?, None);

        let decision = json!({"approved": true});
        let outcome = accept_decision(
            &pool,
            &schema,
            claim(RUN, RESOURCE, THREAD, CALL, &decision),
        )
        .await?;
        assert_eq!(outcome, DecisionOutcome::Accepted(accepted(&decision)));
        assert_eq!(
            row_status(&pool, &schema, EXECUTION_WORKFLOW).await?,
            "running"
        );
        assert_eq!(row_status(&pool, &schema, "agentic-loop").await?, "running");

        // Restart: the only state that survives is the database. A fresh pool reads it back.
        drop(pool);
        let restarted = support::pool().await?;
        assert_eq!(
            load_accepted_decision(&restarted, &schema, RUN).await?,
            Some(accepted(&decision)),
            "{snapshot_type}: restart must reload the accepted decision"
        );
    }
    Ok(())
}

#[tokio::test]
async fn repeated_decision_replays_the_first_and_writes_nothing() -> TestResult {
    let (pool, schema) = fixture("jsonb").await?;
    park(&pool, &schema, RESOURCE, THREAD, CALL).await?;
    let first = json!({"approved": true});
    accept_decision(&pool, &schema, claim(RUN, RESOURCE, THREAD, CALL, &first)).await?;
    let loop_before = row_text(&pool, &schema, "agentic-loop").await?;
    let exec_before = row_text(&pool, &schema, EXECUTION_WORKFLOW).await?;

    let second = json!({"approved": false});
    let replay =
        accept_decision(&pool, &schema, claim(RUN, RESOURCE, THREAD, CALL, &second)).await?;
    assert_eq!(replay, DecisionOutcome::Replayed(accepted(&first)));
    assert_eq!(row_text(&pool, &schema, "agentic-loop").await?, loop_before);
    assert_eq!(
        row_text(&pool, &schema, EXECUTION_WORKFLOW).await?,
        exec_before
    );

    let other_call = accept_decision(
        &pool,
        &schema,
        claim(RUN, RESOURCE, THREAD, "call-2", &second),
    )
    .await?;
    assert_eq!(other_call, DecisionOutcome::NotParked);
    assert_eq!(row_text(&pool, &schema, "agentic-loop").await?, loop_before);
    Ok(())
}

#[tokio::test]
async fn decision_for_a_missing_run_is_not_inserted() -> TestResult {
    let (pool, schema) = fixture("jsonb").await?;
    let decision = json!({"approved": true});
    let outcome = accept_decision(
        &pool,
        &schema,
        claim("missing-run", RESOURCE, THREAD, CALL, &decision),
    )
    .await?;
    assert_eq!(outcome, DecisionOutcome::NotParked);
    assert_eq!(run_row_count(&pool, &schema, "missing-run").await?, 0);
    Ok(())
}

#[tokio::test]
async fn wrong_resource_thread_or_call_is_not_parked_and_changes_nothing() -> TestResult {
    let (pool, schema) = fixture("text").await?;
    park(&pool, &schema, RESOURCE, THREAD, CALL).await?;
    let loop_before = row_text(&pool, &schema, "agentic-loop").await?;
    let exec_before = row_text(&pool, &schema, EXECUTION_WORKFLOW).await?;
    let decision = json!({"approved": true});

    for (resource, thread, call) in [
        ("other-resource", THREAD, CALL),
        (RESOURCE, "other-thread", CALL),
        (RESOURCE, THREAD, "other-call"),
    ] {
        let outcome = accept_decision(
            &pool,
            &schema,
            claim(RUN, resource, thread, call, &decision),
        )
        .await?;
        assert_eq!(
            outcome,
            DecisionOutcome::NotParked,
            "{resource}/{thread}/{call}"
        );
    }
    assert_eq!(
        row_status(&pool, &schema, "agentic-loop").await?,
        "suspended"
    );
    assert_eq!(row_text(&pool, &schema, "agentic-loop").await?, loop_before);
    assert_eq!(
        row_text(&pool, &schema, EXECUTION_WORKFLOW).await?,
        exec_before
    );
    Ok(())
}

#[tokio::test]
async fn second_park_is_refused_and_the_first_park_survives() -> TestResult {
    let (pool, schema) = fixture("jsonb").await?;
    park(&pool, &schema, RESOURCE, THREAD, CALL).await?;
    let loop_before = row_text(&pool, &schema, "agentic-loop").await?;

    let refused = park(&pool, &schema, RESOURCE, THREAD, "call-2").await;
    assert!(
        matches!(refused, Err(ParkError::Refused)),
        "a suspended run must refuse a second park: {refused:?}"
    );
    assert_eq!(row_text(&pool, &schema, "agentic-loop").await?, loop_before);
    Ok(())
}

#[tokio::test]
async fn park_for_another_resource_is_refused_after_a_run_resumes() -> TestResult {
    let (pool, schema) = fixture("text").await?;
    park(&pool, &schema, RESOURCE, THREAD, CALL).await?;
    let decision = json!({"approved": true});
    accept_decision(
        &pool,
        &schema,
        claim(RUN, RESOURCE, THREAD, CALL, &decision),
    )
    .await?;
    let loop_before = row_text(&pool, &schema, "agentic-loop").await?;

    let refused = park(&pool, &schema, "other-resource", THREAD, "call-2").await;
    assert!(
        matches!(refused, Err(ParkError::Refused)),
        "another resource must not overwrite the run: {refused:?}"
    );
    assert_eq!(row_text(&pool, &schema, "agentic-loop").await?, loop_before);
    Ok(())
}

async fn set_status(
    pool: &PgPool,
    schema: &str,
    workflow: &str,
    status: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let text = row_text(pool, schema, workflow)
        .await?
        .ok_or("row is missing")?;
    let mut snapshot: Value = serde_json::from_str(&text)?;
    snapshot["status"] = json!(status);
    sqlx::query(&format!(
        "UPDATE \"{schema}\".mastra_workflow_snapshot SET snapshot = $1::jsonb \
         WHERE workflow_name = $2 AND run_id = $3"
    ))
    .bind(snapshot.to_string())
    .bind(workflow)
    .bind(RUN)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn running_run_is_not_reparked_for_the_call_it_already_accepted() -> TestResult {
    let (pool, schema) = fixture("jsonb").await?;
    park(&pool, &schema, RESOURCE, THREAD, CALL).await?;
    let decision = json!({"approved": true});
    accept_decision(
        &pool,
        &schema,
        claim(RUN, RESOURCE, THREAD, CALL, &decision),
    )
    .await?;
    let loop_before = row_text(&pool, &schema, "agentic-loop").await?;

    let refused = park(&pool, &schema, RESOURCE, THREAD, CALL).await;
    assert!(
        matches!(refused, Err(ParkError::Refused)),
        "a re-park of the accepted call must be refused: {refused:?}"
    );
    assert_eq!(row_text(&pool, &schema, "agentic-loop").await?, loop_before);
    Ok(())
}

#[tokio::test]
async fn completed_run_is_not_reparked() -> TestResult {
    let (pool, schema) = fixture("jsonb").await?;
    park(&pool, &schema, RESOURCE, THREAD, CALL).await?;
    let decision = json!({"approved": true});
    accept_decision(
        &pool,
        &schema,
        claim(RUN, RESOURCE, THREAD, CALL, &decision),
    )
    .await?;
    set_status(&pool, &schema, EXECUTION_WORKFLOW, "completed").await?;
    set_status(&pool, &schema, "agentic-loop", "completed").await?;
    let loop_before = row_text(&pool, &schema, "agentic-loop").await?;

    let refused = park(&pool, &schema, RESOURCE, THREAD, "call-2").await;
    assert!(
        matches!(refused, Err(ParkError::Refused)),
        "a completed run must not be parked again: {refused:?}"
    );
    assert_eq!(row_text(&pool, &schema, "agentic-loop").await?, loop_before);
    Ok(())
}

#[tokio::test]
async fn resumed_run_parks_its_next_call_and_the_old_decision_is_consumed() -> TestResult {
    let (pool, schema) = fixture("jsonb").await?;
    park(&pool, &schema, RESOURCE, THREAD, CALL).await?;
    let first = json!({"approved": true});
    accept_decision(&pool, &schema, claim(RUN, RESOURCE, THREAD, CALL, &first)).await?;

    park(&pool, &schema, RESOURCE, THREAD, "call-2").await?;
    assert_eq!(
        row_status(&pool, &schema, EXECUTION_WORKFLOW).await?,
        "suspended"
    );
    assert_eq!(
        row_status(&pool, &schema, "agentic-loop").await?,
        "suspended"
    );
    assert_eq!(
        load_accepted_decision(&pool, &schema, RUN).await?,
        None,
        "the consumed decision must not survive a restart into the next park"
    );

    let second = json!({"approved": false});
    let outcome = accept_decision(
        &pool,
        &schema,
        claim(RUN, RESOURCE, THREAD, "call-2", &second),
    )
    .await?;
    assert_eq!(
        outcome,
        DecisionOutcome::Accepted(AcceptedDecision {
            tool_call_id: "call-2".to_owned(),
            ..accepted(&second)
        })
    );
    let replay_old =
        accept_decision(&pool, &schema, claim(RUN, RESOURCE, THREAD, CALL, &first)).await?;
    assert_eq!(replay_old, DecisionOutcome::NotParked);
    Ok(())
}

#[tokio::test]
async fn half_written_park_is_not_accepted_and_is_not_completed_by_an_insert() -> TestResult {
    let (pool, schema) = fixture("jsonb").await?;
    let loop_only = suspended_snapshot(THREAD, CALL);
    sqlx::query(&format!(
        "INSERT INTO \"{schema}\".mastra_workflow_snapshot \
         (workflow_name, run_id, \"resourceId\", snapshot, \"createdAt\", \"updatedAt\") \
         VALUES ('agentic-loop', $1, $2, $3::jsonb, now(), now())"
    ))
    .bind(RUN)
    .bind(RESOURCE)
    .bind(loop_only.to_string())
    .execute(&pool)
    .await?;

    let decision = json!({"approved": true});
    let outcome = accept_decision(
        &pool,
        &schema,
        claim(RUN, RESOURCE, THREAD, CALL, &decision),
    )
    .await?;
    assert_eq!(outcome, DecisionOutcome::NotParked);
    assert_eq!(row_text(&pool, &schema, EXECUTION_WORKFLOW).await?, None);
    assert_eq!(
        row_status(&pool, &schema, "agentic-loop").await?,
        "suspended"
    );
    Ok(())
}

#[tokio::test]
async fn scoped_lookup_finds_only_the_matching_parked_call() -> TestResult {
    let (pool, schema) = fixture("jsonb").await?;
    park(&pool, &schema, RESOURCE, THREAD, CALL).await?;
    let found = find_parked_run(&pool, &schema, RESOURCE, THREAD, CALL).await?;
    assert_eq!(found.as_deref(), Some(RUN));

    for (resource, thread, call) in [
        ("other-resource", THREAD, CALL),
        (RESOURCE, "other-thread", CALL),
        (RESOURCE, THREAD, "other-call"),
    ] {
        assert_eq!(
            find_parked_run(&pool, &schema, resource, thread, call).await?,
            None,
            "{resource}/{thread}/{call} must be indistinguishable from absence"
        );
    }
    Ok(())
}

#[tokio::test]
async fn lookup_finds_an_accepted_running_call_through_a_fresh_connection() -> TestResult {
    let (pool, schema) = fixture("jsonb").await?;
    park(&pool, &schema, RESOURCE, THREAD, CALL).await?;
    let decision = json!({"approved": true});
    accept_decision(
        &pool,
        &schema,
        claim(RUN, RESOURCE, THREAD, CALL, &decision),
    )
    .await?;

    let fresh = support::pool().await?;
    assert_eq!(
        find_parked_run(&fresh, &schema, RESOURCE, THREAD, CALL)
            .await?
            .as_deref(),
        Some(RUN),
    );
    Ok(())
}

#[tokio::test]
async fn consumed_call_on_a_completed_run_is_not_found() -> TestResult {
    let (pool, schema) = fixture("jsonb").await?;
    park(&pool, &schema, RESOURCE, THREAD, CALL).await?;
    let decision = json!({"approved": true});
    accept_decision(
        &pool,
        &schema,
        claim(RUN, RESOURCE, THREAD, CALL, &decision),
    )
    .await?;
    sqlx::query(&format!(
        "UPDATE \"{schema}\".mastra_workflow_snapshot \
         SET snapshot = jsonb_set(snapshot, '{{status}}', '\"completed\"') \
         WHERE workflow_name = 'agentic-loop' AND run_id = $1"
    ))
    .bind(RUN)
    .execute(&pool)
    .await?;
    assert_eq!(
        find_parked_run(&pool, &schema, RESOURCE, THREAD, CALL).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn storage_failure_is_an_error_not_an_absent_run() -> TestResult {
    let (pool, _schema) = fixture("jsonb").await?;
    let result = find_parked_run(&pool, "no_such_schema", RESOURCE, THREAD, CALL).await;
    assert!(
        result.is_err(),
        "a failed lookup must surface, not read as 'no parked run'"
    );
    Ok(())
}

#[tokio::test]
async fn park_whose_execution_row_resumes_another_step_is_refused_and_writes_nothing() -> TestResult
{
    let (pool, schema) = fixture("text").await?;
    let mut execution = suspended_snapshot(THREAD, CALL);
    execution["resumeLabels"][CALL]["stepId"] = json!("toolCallStep");
    let agentic_loop = suspended_snapshot(THREAD, CALL);
    let result = persist_park(
        &pool,
        &schema,
        &Park {
            run_id: RUN,
            resource_id: RESOURCE,
            thread_id: THREAD,
            tool_call_id: CALL,
            execution: &execution,
            agentic_loop: &agentic_loop,
        },
    )
    .await;
    assert!(matches!(result, Err(ParkError::Invalid(_))));
    assert_eq!(run_row_count(&pool, &schema, RUN).await?, 0);
    Ok(())
}

#[tokio::test]
async fn loop_row_parked_on_its_tool_call_step_is_accepted() -> TestResult {
    let (pool, schema) = fixture("text").await?;
    let execution = suspended_snapshot(THREAD, CALL);
    let mut agentic_loop = suspended_snapshot(THREAD, CALL);
    agentic_loop["resumeLabels"][CALL] = json!({"stepId": "toolCallStep", "foreachIndex": 0});
    persist_park(
        &pool,
        &schema,
        &Park {
            run_id: RUN,
            resource_id: RESOURCE,
            thread_id: THREAD,
            tool_call_id: CALL,
            execution: &execution,
            agentic_loop: &agentic_loop,
        },
    )
    .await?;
    let decision = json!({"approved": true});
    let outcome = accept_decision(
        &pool,
        &schema,
        claim(RUN, RESOURCE, THREAD, CALL, &decision),
    )
    .await?;
    assert!(matches!(outcome, DecisionOutcome::Accepted(_)));
    Ok(())
}
