use std::{
    error::Error,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use mastra_pg::{
    workflow_guarded_append::{
        WorkflowStepCompletionGuard, WorkflowStepConflictReason, WorkflowStepPreviousGuard,
        WorkflowStepStartGuard,
    },
    workflow_legacy_results::{
        WorkflowLegacyResultsError, WorkflowLegacyResultsRequest, update_workflow_results,
    },
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};

mod support;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

async fn fixture(snapshot_type: &str) -> Result<(PgPool, String, String), Box<dyn Error>> {
    let pool = support::pool().await?;
    let suffix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let schema = format!("legacy_results_{suffix}");
    sqlx::query(&format!("CREATE SCHEMA \"{schema}\""))
        .execute(&pool)
        .await?;
    sqlx::query(&format!(
        "CREATE TABLE \"{schema}\".mastra_workflow_snapshot (
          workflow_name text NOT NULL, run_id text NOT NULL, \"resourceId\" text,
          snapshot {snapshot_type} NOT NULL, \"createdAt\" timestamptz NOT NULL DEFAULT NOW(),
          \"updatedAt\" timestamptz NOT NULL DEFAULT NOW(), \"createdAtZ\" timestamptz,
          \"updatedAtZ\" timestamptz, PRIMARY KEY (workflow_name, run_id))"
    ))
    .execute(&pool)
    .await?;
    let workflow = format!(
        "legacy-workflow-{}",
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    );
    Ok((pool, schema, workflow))
}

fn request<'a>(
    schema: &'a str,
    workflow_name: &'a str,
    run_id: &'a str,
    result: &'a Value,
    request_context: &'a Map<String, Value>,
) -> WorkflowLegacyResultsRequest<'a> {
    WorkflowLegacyResultsRequest {
        schema,
        workflow_name,
        run_id,
        step_id: "step",
        result,
        request_context,
        state: None,
        start_guard: None,
        completion_guard: None,
        fence: None,
    }
}

async fn seed_snapshot(
    pool: &PgPool,
    schema: &str,
    snapshot_type: &str,
    workflow: &str,
    run_id: &str,
    snapshot: &Value,
) -> Result<(), sqlx::Error> {
    let cast = match snapshot_type {
        "text" => "$3::text",
        "json" => "$3::json",
        _ => "$3::jsonb",
    };
    sqlx::query(&format!(
        "INSERT INTO \"{schema}\".mastra_workflow_snapshot (workflow_name, run_id, snapshot) VALUES ($1, $2, {cast})"
    ))
    .bind(workflow)
    .bind(run_id)
    .bind(snapshot.to_string())
    .execute(pool)
    .await?;
    Ok(())
}

async fn stored_snapshot(
    pool: &PgPool,
    schema: &str,
    workflow: &str,
    run_id: &str,
) -> Result<Value, sqlx::Error> {
    let row = sqlx::query(&format!(
        "SELECT snapshot::jsonb AS snapshot FROM \"{schema}\".mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2"
    ))
    .bind(workflow)
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    row.try_get("snapshot")
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn writes_exact_v1_context_state_and_request_context_for_text_json_and_jsonb()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    for snapshot_type in ["text", "json", "jsonb"] {
        let suffix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let schema = format!("legacy_results_{snapshot_type}_{suffix}");
        sqlx::query(&format!("CREATE SCHEMA \"{schema}\""))
            .execute(&pool)
            .await?;
        sqlx::query(&format!(
            "CREATE TABLE \"{schema}\".mastra_workflow_snapshot (
              workflow_name text NOT NULL, run_id text NOT NULL, \"resourceId\" text,
              snapshot {snapshot_type} NOT NULL, \"createdAt\" timestamptz NOT NULL DEFAULT NOW(),
              \"updatedAt\" timestamptz NOT NULL DEFAULT NOW(), \"createdAtZ\" timestamptz,
              \"updatedAtZ\" timestamptz, PRIMARY KEY (workflow_name, run_id))"
        ))
        .execute(&pool)
        .await?;
        let workflow = format!("legacy-{snapshot_type}-{suffix}");
        let run_id = "run";
        let before = json!({"status":"running", "requestContext":{"old":"keep"}, "context":{"step":{"status":"success","output":{"stable":1},"metadata":{"keep":true}},"untouched":7}});
        seed_snapshot(&pool, &schema, snapshot_type, &workflow, run_id, &before).await?;
        let result = json!({"status":"success","output":{"latest":2},"metadata":{"new":true}});
        let context = Map::from_iter([("new".to_owned(), json!("merged"))]);
        let mut write = request(&schema, &workflow, run_id, &result, &context);
        let state = json!({"cursor":3});
        write.state = Some(&state);
        let returned = update_workflow_results(&pool, write).await?;
        assert_eq!(returned.get("untouched"), Some(&json!(7)));
        assert_eq!(returned.get("__state"), Some(&state));
        assert_eq!(
            returned.get("step").and_then(|step| step.get("output")),
            Some(&json!({"latest":2}))
        );
        let stored = stored_snapshot(&pool, &schema, &workflow, run_id).await?;
        assert_eq!(
            stored.pointer("/requestContext"),
            Some(&json!({"old":"keep","new":"merged"}))
        );
        assert_eq!(
            stored.pointer("/context/step/metadata"),
            Some(&json!({"new":true}))
        );
        sqlx::query(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
            .execute(&pool)
            .await?;
    }
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn completed_occurrence_conflict_returns_durable_snapshot_without_mutation()
-> Result<(), Box<dyn Error>> {
    let (pool, schema, workflow) = fixture("jsonb").await?;
    let run_id = "completed";
    let stored =
        json!({"status":"success","output":{"durable":true},"metadata":{"startedBy":"event"}});
    let snapshot =
        json!({"status":"running","requestContext":{"kept":true},"context":{"step":stored}});
    seed_snapshot(&pool, &schema, "jsonb", &workflow, run_id, &snapshot).await?;
    let result = json!({"status":"success","metadata":{"startedBy":"event"}});
    let empty = Map::new();
    let mut write = request(&schema, &workflow, run_id, &result, &empty);
    write.completion_guard = Some(WorkflowStepCompletionGuard {
        event_id: "event",
        prune_only: false,
    });
    let error = update_workflow_results(&pool, write).await;
    match error {
        Err(WorkflowLegacyResultsError::Conflict(conflict)) => {
            assert_eq!(conflict.reason, WorkflowStepConflictReason::Completed);
            assert_eq!(conflict.stored_result.as_ref(), Some(&stored));
            assert_eq!(
                conflict.stored_request_context,
                Some(Map::from_iter([("kept".to_owned(), Value::Bool(true))]))
            );
            assert_eq!(conflict.stored_snapshot, Some(snapshot.clone()));
        }
        other => return Err(format!("expected completed conflict, got {other:?}").into()),
    }
    assert_eq!(
        stored_snapshot(&pool, &schema, &workflow, run_id).await?,
        snapshot
    );
    sqlx::query(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
        .execute(&pool)
        .await?;
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn concurrent_completion_allows_one_writer_and_rejects_replay() -> Result<(), Box<dyn Error>>
{
    let (pool, schema, workflow) = fixture("jsonb").await?;
    let run_id = "race";
    let initial = json!({"status":"running","context":{"step":{"status":"running","metadata":{"startedBy":"event"}}}});
    seed_snapshot(&pool, &schema, "jsonb", &workflow, run_id, &initial).await?;
    let result =
        json!({"status":"success","output":{"done":true},"metadata":{"startedBy":"event"}});
    let empty = Map::new();
    let first = async {
        let mut write = request(&schema, &workflow, run_id, &result, &empty);
        write.completion_guard = Some(WorkflowStepCompletionGuard {
            event_id: "event",
            prune_only: false,
        });
        update_workflow_results(&pool, write).await
    };
    let second = async {
        let mut write = request(&schema, &workflow, run_id, &result, &empty);
        write.completion_guard = Some(WorkflowStepCompletionGuard {
            event_id: "event",
            prune_only: false,
        });
        update_workflow_results(&pool, write).await
    };
    let (first, second) = tokio::join!(first, second);
    assert_eq!(
        [first.is_ok(), second.is_ok()]
            .into_iter()
            .filter(|won| *won)
            .count(),
        1
    );
    assert_eq!([first, second].into_iter().filter(|outcome| matches!(outcome, Err(WorkflowLegacyResultsError::Conflict(conflict)) if conflict.reason == WorkflowStepConflictReason::Completed)).count(), 1);
    let stored = stored_snapshot(&pool, &schema, &workflow, run_id).await?;
    assert_eq!(
        stored.pointer("/context/step/output/done"),
        Some(&Value::Bool(true))
    );
    sqlx::query(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
        .execute(&pool)
        .await?;
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn absent_snapshot_returns_empty_but_v2_run_is_rejected() -> Result<(), Box<dyn Error>> {
    let (pool, schema, workflow) = fixture("jsonb").await?;
    let empty = Map::new();
    let result = json!({"status":"success"});
    assert!(
        update_workflow_results(
            &pool,
            request(&schema, &workflow, "absent", &result, &empty)
        )
        .await?
        .is_empty()
    );
    let mut guarded_absent = request(&schema, &workflow, "guarded-absent", &result, &empty);
    guarded_absent.start_guard = Some(WorkflowStepStartGuard {
        event_id: "new-event",
        expected_started_by: None,
        previous_step: None,
    });
    assert!(matches!(
        update_workflow_results(&pool, guarded_absent).await,
        Err(WorkflowLegacyResultsError::Conflict(conflict)) if conflict.reason == WorkflowStepConflictReason::Missing
    ));
    let run_id = format!(
        "legacy-results-v2-{}",
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    );
    sqlx::query(
        r#"INSERT INTO public.mastra_workflow_runs
          (workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq",
           "startStateSeq", "stateShared", "stateSeq", "statePatchCount", "statePatchBytes",
           "stateBytes", "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
          VALUES ($1, $2, NULL, NULL, 'running', '{"status":"running"}', 0, 0, false, 0, 0, 0, NULL, 'legacy-test', NOW(), NOW(), NOW(), NOW())"#,
    )
    .bind(&workflow)
    .bind(&run_id)
    .execute(&pool)
    .await?;
    assert!(matches!(
        update_workflow_results(&pool, request(&schema, &workflow, &run_id, &result, &empty)).await,
        Err(WorkflowLegacyResultsError::V2Only(id)) if id == run_id
    ));
    sqlx::query("DELETE FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
        .bind(&workflow)
        .bind(&run_id)
        .execute(&pool)
        .await?;
    sqlx::query(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
        .execute(&pool)
        .await?;
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn missing_snapshot_guard_conflicts_without_mutation() -> Result<(), Box<dyn Error>> {
    let (pool, schema, workflow) = fixture("jsonb").await?;
    let result = json!({"status":"success"});
    let empty = Map::new();
    let mut write = request(&schema, &workflow, "missing", &result, &empty);
    write.completion_guard = Some(WorkflowStepCompletionGuard {
        event_id: "late",
        prune_only: false,
    });
    assert!(matches!(
        update_workflow_results(&pool, write).await,
        Err(WorkflowLegacyResultsError::Conflict(conflict)) if conflict.reason == WorkflowStepConflictReason::Missing
    ));
    sqlx::query(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
        .execute(&pool)
        .await?;
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn prune_only_preserves_context_and_prunes_only_matching_predecessor_occurrence()
-> Result<(), Box<dyn Error>> {
    let (pool, schema, workflow) = fixture("jsonb").await?;
    let run_id = "prune";
    let initial = json!({
        "requestContext":{"preserve":true},
        "context":{
            "step":{"status":"success","output":{"old":true},"metadata":{"startedBy":"current","old":true}},
            "previous":{"status":"success","output":{"old":true},"metadata":{"startedBy":"previous-event","keep":true}},
            "different":{"status":"success","metadata":{"startedBy":"other-event","keep":true}}
        }
    });
    seed_snapshot(&pool, &schema, "jsonb", &workflow, run_id, &initial).await?;
    let result = json!({"status":"success","output":{"new":true},"metadata":{"new":true}});
    let previous_result = json!({"status":"success","metadata":{"pruned":true}});
    let request_context = Map::from_iter([("ignored".to_owned(), Value::Bool(true))]);
    let mut write = request(&schema, &workflow, run_id, &result, &request_context);
    let state = json!({"ignored":true});
    write.state = Some(&state);
    write.start_guard = Some(WorkflowStepStartGuard {
        event_id: "current",
        expected_started_by: Some("current"),
        previous_step: Some(WorkflowStepPreviousGuard {
            step_id: "previous",
            event_id: "previous-event",
            result: &previous_result,
        }),
    });
    write.completion_guard = Some(WorkflowStepCompletionGuard {
        event_id: "current",
        prune_only: true,
    });
    update_workflow_results(&pool, write).await?;
    let stored = stored_snapshot(&pool, &schema, &workflow, run_id).await?;
    assert_eq!(
        stored.pointer("/requestContext"),
        Some(&json!({"preserve":true}))
    );
    assert_eq!(stored.pointer("/context/__state"), None);
    assert_eq!(
        stored.pointer("/context/step/metadata/old"),
        Some(&Value::Bool(true))
    );
    assert_eq!(
        stored.pointer("/context/step/metadata/new"),
        Some(&Value::Bool(true))
    );
    assert_eq!(
        stored.pointer("/context/step/metadata/__continuationStarted"),
        Some(&Value::Bool(true))
    );
    assert_eq!(
        stored.pointer("/context/previous/metadata/keep"),
        Some(&Value::Bool(true))
    );
    assert_eq!(
        stored.pointer("/context/previous/metadata/pruned"),
        Some(&Value::Bool(true))
    );
    assert_eq!(
        stored.pointer("/context/previous/metadata/__continuationStarted"),
        Some(&Value::Bool(true))
    );
    assert_eq!(
        stored.pointer("/context/different/metadata/__continuationStarted"),
        None
    );
    sqlx::query(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
        .execute(&pool)
        .await?;
    pool.close().await;
    Ok(())
}
