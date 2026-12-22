use std::{
    error::Error,
    sync::{
        LazyLock,
        atomic::{AtomicU64, Ordering},
    },
};

use scarlett_runtime::pg::workflow_guarded_append::{
    WorkflowGuardedAppendError, WorkflowGuardedAppendRequest, WorkflowStepCompletionGuard,
    WorkflowStepConflictReason, WorkflowStepPreviousGuard, WorkflowStepStartGuard,
    append_guarded_workflow_step,
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row, types::Json};

#[path = "support/mod.rs"]
mod support;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

async fn seed_run(pool: &PgPool, workflow: &str, run_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_runs
          (workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq",
           "startStateSeq", "stateShared", "stateSeq", "statePatchCount", "statePatchBytes",
           "stateBytes", "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
          VALUES ($1, $2, NULL, NULL, 'running',
            '{"status":"running","requestContext":{"preserve":true}}'::jsonb,
            0, 0, false, 0, 0, 0, NULL, 'guard-token', NOW(), NOW(), NOW(), NOW())"#,
    )
    .bind(workflow)
    .bind(run_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_step(
    pool: &PgPool,
    workflow: &str,
    run_id: &str,
    step_id: &str,
    seq: i32,
    result: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.scarlett_workflow_run_entries \
         (workflow_name, run_id, seq, kind, step_id, payload) VALUES ($1, $2, $3, 'step', $4, $5)",
    )
    .bind(workflow)
    .bind(run_id)
    .bind(seq)
    .bind(step_id)
    .bind(Json(result))
    .execute(pool)
    .await?;
    sqlx::query("UPDATE public.scarlett_workflow_runs SET \"lastSeq\" = $3 WHERE workflow_name = $1 AND run_id = $2")
        .bind(workflow)
        .bind(run_id)
        .bind(seq)
        .execute(pool)
        .await?;
    Ok(())
}

async fn clear_run(pool: &PgPool, workflow: &str, run_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM public.scarlett_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow)
    .bind(run_id)
    .execute(pool)
    .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
        .bind(workflow)
        .bind(run_id)
        .execute(pool)
        .await?;
    Ok(())
}

fn request<'a>(
    workflow: &'a str,
    run_id: &'a str,
    steps: &'a Map<String, Value>,
    start_guard: Option<WorkflowStepStartGuard<'a>>,
    completion_guard: Option<WorkflowStepCompletionGuard<'a>>,
) -> WorkflowGuardedAppendRequest<'a> {
    WorkflowGuardedAppendRequest {
        workflow_name: workflow,
        run_id,
        steps,
        step_patches: &EMPTY_MAP,
        state: None,
        state_patch: None,
        request_context: None,
        start_state_seq: None,
        expected_status: None,
        start_guard,
        completion_guard,
        fence: None,
    }
}

static EMPTY_MAP: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);

fn unique_run() -> (String, String) {
    let suffix = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    (
        format!("guard-flow-{suffix}"),
        format!("guard-run-{suffix}"),
    )
}

async fn step(
    pool: &PgPool,
    workflow: &str,
    run_id: &str,
    step_id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT payload FROM public.scarlett_workflow_run_entries \
         WHERE workflow_name = $1 AND run_id = $2 AND kind = 'step' AND step_id = $3 \
         ORDER BY seq DESC LIMIT 1",
    )
    .bind(workflow)
    .bind(run_id)
    .bind(step_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| row.try_get("payload")).transpose()
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn guarded_append_rejects_zero_multiple_and_empty_step_ids() -> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let (workflow, run_id) = unique_run();
    let guard = WorkflowStepStartGuard {
        event_id: "event",
        expected_started_by: None,
        previous_step: None,
    };
    let empty = Map::new();
    assert!(matches!(
        append_guarded_workflow_step(
            &pool,
            request(&workflow, &run_id, &empty, Some(guard), None)
        )
        .await,
        Err(WorkflowGuardedAppendError::StepCount)
    ));
    let mut multiple = Map::new();
    multiple.insert("one".to_owned(), json!({"status":"running"}));
    multiple.insert("two".to_owned(), json!({"status":"running"}));
    assert!(matches!(
        append_guarded_workflow_step(
            &pool,
            request(&workflow, &run_id, &multiple, Some(guard), None)
        )
        .await,
        Err(WorkflowGuardedAppendError::StepCount)
    ));
    let mut empty_id = Map::new();
    empty_id.insert(String::new(), json!({"status":"running"}));
    assert!(matches!(
        append_guarded_workflow_step(
            &pool,
            request(&workflow, &run_id, &empty_id, Some(guard), None)
        )
        .await,
        Err(WorkflowGuardedAppendError::StepCount)
    ));
    pool.close().await;
    Ok(())
}
#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn guarded_append_serializes_claims_and_rejects_stale_completion()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let (workflow, run_id) = unique_run();
    seed_run(&pool, &workflow, &run_id).await?;
    let result_a =
        json!({"status":"success", "output":{"winner":"a"}, "metadata":{"startedBy":"event-a"}});
    let result_b =
        json!({"status":"success", "output":{"winner":"b"}, "metadata":{"startedBy":"event-b"}});
    let mut steps_a = Map::new();
    steps_a.insert("target".to_owned(), result_a);
    let mut steps_b = Map::new();
    steps_b.insert("target".to_owned(), result_b);
    let guard_a = WorkflowStepStartGuard {
        event_id: "event-a",
        expected_started_by: None,
        previous_step: None,
    };
    let guard_b = WorkflowStepStartGuard {
        event_id: "event-b",
        expected_started_by: None,
        previous_step: None,
    };
    let left = append_guarded_workflow_step(
        &pool,
        request(&workflow, &run_id, &steps_a, Some(guard_a), None),
    );
    let right = append_guarded_workflow_step(
        &pool,
        request(&workflow, &run_id, &steps_b, Some(guard_b), None),
    );
    let (left, right) = tokio::join!(left, right);
    let outcomes = [left, right];
    assert_eq!(
        outcomes
            .iter()
            .filter(|value| matches!(value, Ok(Some(_))))
            .count(),
        1
    );
    assert_eq!(outcomes.iter().filter(|value| matches!(value, Err(WorkflowGuardedAppendError::Conflict(conflict)) if conflict.reason == WorkflowStepConflictReason::Stale)).count(), 1);
    let stored = step(&pool, &workflow, &run_id, "target").await?;
    assert!(stored.is_some_and(|value| {
        value
            .pointer("/metadata/startedBy")
            .and_then(Value::as_str)
            .is_some_and(|id| id == "event-a" || id == "event-b")
    }));
    clear_run(&pool, &workflow, &run_id).await?;
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn missing_run_and_predecessor_claim_have_exact_guard_semantics() -> Result<(), Box<dyn Error>>
{
    let pool = support::pool().await?;
    let (workflow, run_id) = unique_run();
    let mut steps = Map::new();
    steps.insert(
        "target".to_owned(),
        json!({"status":"running", "metadata":{"startedBy":"next-event"}}),
    );
    let guard = WorkflowStepStartGuard {
        event_id: "next-event",
        expected_started_by: None,
        previous_step: None,
    };
    let missing = append_guarded_workflow_step(
        &pool,
        request(&workflow, &run_id, &steps, Some(guard), None),
    )
    .await;
    assert!(
        matches!(missing, Err(WorkflowGuardedAppendError::Conflict(conflict)) if conflict.reason == WorkflowStepConflictReason::Missing)
    );

    seed_run(&pool, &workflow, &run_id).await?;
    seed_step(&pool, &workflow, &run_id, "previous", 1, json!({"status":"success", "output":{"value":7}, "metadata":{"startedBy":"previous-event","keep":true}})).await?;
    let previous_result =
        json!({"status":"success", "output":{}, "metadata":{"startedBy":"previous-event"}});
    let start = WorkflowStepStartGuard {
        event_id: "next-event",
        expected_started_by: None,
        previous_step: Some(WorkflowStepPreviousGuard {
            step_id: "previous",
            event_id: "previous-event",
            result: &previous_result,
        }),
    };
    let append = append_guarded_workflow_step(
        &pool,
        request(&workflow, &run_id, &steps, Some(start), None),
    )
    .await?;
    assert!(append.is_some());
    let target = step(&pool, &workflow, &run_id, "target")
        .await?
        .ok_or("target step missing after guarded append")?;
    assert_eq!(
        target.pointer("/status"),
        Some(&Value::String("running".to_owned()))
    );
    assert_eq!(
        target.pointer("/metadata/startedBy"),
        Some(&Value::String("next-event".to_owned()))
    );
    let predecessor = step(&pool, &workflow, &run_id, "previous").await?;
    assert_eq!(
        predecessor.and_then(|value| value.pointer("/metadata/__continuationStarted").cloned()),
        Some(Value::Bool(true))
    );
    clear_run(&pool, &workflow, &run_id).await?;
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn completed_delivery_returns_stored_result_context_and_snapshot()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let (workflow, run_id) = unique_run();
    seed_run(&pool, &workflow, &run_id).await?;
    let stored = json!({"status":"success", "output":{"durable":true}, "metadata":{"startedBy":"finished-event"}});
    seed_step(&pool, &workflow, &run_id, "target", 1, stored.clone()).await?;
    let mut steps = Map::new();
    steps.insert(
        "target".to_owned(),
        json!({"status":"success", "metadata":{"startedBy":"finished-event"}}),
    );
    let completion = WorkflowStepCompletionGuard {
        event_id: "finished-event",
        prune_only: false,
    };
    let outcome = append_guarded_workflow_step(
        &pool,
        request(&workflow, &run_id, &steps, None, Some(completion)),
    )
    .await;
    match outcome {
        Err(WorkflowGuardedAppendError::Conflict(conflict)) => {
            assert_eq!(conflict.code, "WORKFLOW_STEP_CONFLICT");
            assert_eq!(conflict.reason, WorkflowStepConflictReason::Completed);
            assert_eq!(conflict.stored_result.as_ref(), Some(&stored));
            assert_eq!(
                conflict.stored_request_context,
                Some(Map::from_iter([("preserve".to_owned(), Value::Bool(true))]))
            );
            assert_eq!(
                conflict.stored_snapshot,
                Some(json!({
                    "status":"running", "requestContext":{"preserve":true},
                    "context":{"target":stored}, "value":{}
                }))
            );
        }
        other => return Err(format!("expected completed conflict, got {other:?}").into()),
    }
    let last_seq = sqlx::query_scalar::<_, i32>("SELECT \"lastSeq\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
        .bind(&workflow).bind(&run_id).fetch_one(&pool).await?;
    assert_eq!(last_seq, 1);
    clear_run(&pool, &workflow, &run_id).await?;
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn prune_only_preserves_context_and_state_and_conflict_rolls_back()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let (workflow, run_id) = unique_run();
    seed_run(&pool, &workflow, &run_id).await?;
    seed_step(&pool, &workflow, &run_id, "target", 1, json!({"status":"success", "output":{"stored":true}, "metadata":{"startedBy":"same-event","old":true}})).await?;
    let before = sqlx::query("SELECT header, \"lastSeq\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \"stateBytes\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
        .bind(&workflow).bind(&run_id).fetch_one(&pool).await?;
    let state = json!({"mutate":true});
    let context = Map::from_iter([("mutate".to_owned(), Value::Bool(true))]);
    let mut steps = Map::new();
    steps.insert(
        "target".to_owned(),
        json!({"status":"success", "output":{"result":true}, "metadata":{"new":true}}),
    );
    let mut prune_request = request(
        &workflow,
        &run_id,
        &steps,
        None,
        Some(WorkflowStepCompletionGuard {
            event_id: "same-event",
            prune_only: true,
        }),
    );
    prune_request.state = Some(&state);
    prune_request.request_context = Some(&context);
    assert!(
        append_guarded_workflow_step(&pool, prune_request)
            .await?
            .is_some()
    );
    let after = sqlx::query("SELECT header, \"lastSeq\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \"stateBytes\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
        .bind(&workflow).bind(&run_id).fetch_one(&pool).await?;
    let before_header: Json<Value> = before.try_get("header")?;
    let after_header: Json<Value> = after.try_get("header")?;
    assert_eq!(
        after_header.0.get("requestContext"),
        before_header.0.get("requestContext")
    );
    for column in [
        "stateSeq",
        "statePatchCount",
        "statePatchBytes",
        "stateBytes",
    ] {
        assert_eq!(
            after.try_get::<Option<i32>, _>(column)?,
            before.try_get::<Option<i32>, _>(column)?
        );
    }
    assert_eq!(
        after.try_get::<i32, _>("lastSeq")?,
        before.try_get::<i32, _>("lastSeq")? + 1
    );
    let pruned = step(&pool, &workflow, &run_id, "target")
        .await?
        .ok_or("step missing")?;
    assert_eq!(pruned.pointer("/metadata/old"), Some(&Value::Bool(true)));
    assert_eq!(pruned.pointer("/metadata/new"), Some(&Value::Bool(true)));
    assert_eq!(
        pruned.pointer("/metadata/__continuationStarted"),
        Some(&Value::Bool(true))
    );

    let conflict = WorkflowStepCompletionGuard {
        event_id: "late-event",
        prune_only: false,
    };
    let stale = append_guarded_workflow_step(
        &pool,
        request(&workflow, &run_id, &steps, None, Some(conflict)),
    )
    .await;
    assert!(
        matches!(stale, Err(WorkflowGuardedAppendError::Conflict(conflict)) if conflict.reason == WorkflowStepConflictReason::Stale)
    );
    let after_conflict = sqlx::query_scalar::<_, i32>("SELECT \"lastSeq\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
        .bind(&workflow).bind(&run_id).fetch_one(&pool).await?;
    assert_eq!(after_conflict, after.try_get::<i32, _>("lastSeq")?);
    let collision = after_conflict - 1;
    sqlx::query("UPDATE public.scarlett_workflow_runs SET \"lastSeq\" = $3 WHERE workflow_name = $1 AND run_id = $2")
        .bind(&workflow).bind(&run_id).bind(collision).execute(&pool).await?;
    let mut retry_steps = Map::new();
    retry_steps.insert(
        "retry".to_owned(),
        json!({"status":"running", "metadata":{"startedBy":"retry-event"}}),
    );
    let retry_guard = WorkflowStepStartGuard {
        event_id: "retry-event",
        expected_started_by: None,
        previous_step: None,
    };
    let failed = append_guarded_workflow_step(
        &pool,
        request(&workflow, &run_id, &retry_steps, Some(retry_guard), None),
    )
    .await;
    assert!(matches!(failed, Err(WorkflowGuardedAppendError::Append(_))));
    let rolled_back_seq = sqlx::query_scalar::<_, i32>("SELECT \"lastSeq\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
        .bind(&workflow).bind(&run_id).fetch_one(&pool).await?;
    assert_eq!(rolled_back_seq, collision);
    assert!(step(&pool, &workflow, &run_id, "retry").await?.is_none());
    clear_run(&pool, &workflow, &run_id).await?;
    pool.close().await;
    Ok(())
}
