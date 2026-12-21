use std::error::Error;

use scarlett_runtime::pg::{
    workflow_guarded_append::{
        WorkflowGuardedAppendError, WorkflowGuardedAppendRequest, WorkflowStepCompletionGuard,
        WorkflowStepConflictReason, WorkflowStepPreviousGuard, WorkflowStepStartGuard,
        append_guarded_workflow_step,
    },
    workflow_run_checkpoints::{WorkflowRunCheckpointRequest, write_workflow_run_checkpoint},
    workflow_schema::initialize_public_workflow_schema,
    workflow_snapshot_compat::read_v2_workflow_run_detail,
    workflow_step_merge::{WorkflowStepMergeRequest, merge_workflow_run_step_result},
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

#[path = "support/mod.rs"]
mod support;

const WORKFLOW: &str = "native-results";
const RUN: &str = "run";

async fn seed_run(pool: &PgPool, step: Value) -> Result<i32, Box<dyn Error>> {
    let checkpoint = write_workflow_run_checkpoint(
        pool,
        WorkflowRunCheckpointRequest {
            workflow_name: WORKFLOW,
            run_id: RUN,
            resource_id: None,
            thread_id: None,
            header: &json!({"status":"running", "requestContext":{"old":"keep"}}),
            steps: &Map::from_iter([
                ("step".to_owned(), step),
                ("untouched".to_owned(), json!(7)),
            ]),
            state: Some(&json!({"other":true})),
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("native checkpoint missing")?;
    Ok(checkpoint.last_seq)
}

async fn read_snapshot(pool: &PgPool) -> Result<Value, Box<dyn Error>> {
    Ok(read_v2_workflow_run_detail(pool, WORKFLOW, RUN)
        .await?
        .ok_or("native run missing")?
        .snapshot)
}

fn completion<'a>(
    steps: &'a Map<String, Value>,
    step_patches: &'a Map<String, Value>,
) -> WorkflowGuardedAppendRequest<'a> {
    WorkflowGuardedAppendRequest {
        workflow_name: WORKFLOW,
        run_id: RUN,
        steps,
        step_patches,
        state: None,
        state_patch: None,
        request_context: None,
        start_state_seq: None,
        expected_status: None,
        start_guard: None,
        completion_guard: Some(WorkflowStepCompletionGuard {
            event_id: "event",
            prune_only: false,
        }),
        fence: None,
    }
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn native_step_merge_persists_result_state_patch_and_request_context()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        initialize_public_workflow_schema(&pool).await?;
        seed_run(
            &pool,
            json!({"status":"success","output":{"stable":1},"metadata":{"old":true}}),
        )
        .await?;
        let result = json!({"status":"success","output":{"latest":2},"metadata":{"new":true}});
        let request_context = Map::from_iter([("new".to_owned(), json!("merged"))]);
        let patch = json!([{"op":"set","path":["cursor"],"value":3}]);
        let written = merge_workflow_run_step_result(
            &pool,
            WorkflowStepMergeRequest {
                workflow_name: WORKFLOW,
                run_id: RUN,
                step_id: "step",
                result: &result,
                request_context: Some(&request_context),
                state_patch: Some(&patch),
                fence: None,
            },
        )
        .await?
        .ok_or("native step merge did not write")?;
        assert_eq!(written.result, result);
        let stored = read_snapshot(&pool).await?;
        assert_eq!(stored.pointer("/context/step"), Some(&result));
        assert_eq!(stored.pointer("/context/untouched"), Some(&json!(7)));
        assert_eq!(stored.get("value"), Some(&json!({"other":true,"cursor":3})));
        assert_eq!(
            stored.get("requestContext"),
            Some(&json!({"old":"keep","new":"merged"}))
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn concurrent_native_completion_commits_one_delivery_and_reports_the_winner()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        initialize_public_workflow_schema(&pool).await?;
        let before = seed_run(&pool, json!({"status":"running","metadata":{"startedBy":"event"}})).await?;
        let delivery = |value| json!({"status":"success","output":value,"metadata":{"startedBy":"event"}});
        let left_result = delivery("left");
        let right_result = delivery("right");
        let left_steps = Map::from_iter([("step".to_owned(), left_result.clone())]);
        let right_steps = Map::from_iter([("step".to_owned(), right_result.clone())]);
        let empty = Map::new();
        let (left, right) = tokio::join!(
            append_guarded_workflow_step(&pool, completion(&left_steps, &empty)),
            append_guarded_workflow_step(&pool, completion(&right_steps, &empty)),
        );
        let (written, rejected, winner) = match (left, right) {
            (Ok(Some(written)), Err(WorkflowGuardedAppendError::Conflict(rejected))) => (written, rejected, left_result),
            (Err(WorkflowGuardedAppendError::Conflict(rejected)), Ok(Some(written))) => (written, rejected, right_result),
            other => return Err(format!("expected one completion and one conflict, got {other:?}").into()),
        };
        assert_eq!(written.last_seq, before + 1);
        assert_eq!(rejected.reason, WorkflowStepConflictReason::Completed);
        let stored = read_snapshot(&pool).await?;
        assert_eq!(stored.pointer("/context/step"), Some(&winner));
        assert_eq!(rejected.stored_result.as_ref(), Some(&winner));
        assert_eq!(rejected.stored_snapshot.as_ref(), Some(&stored));
        let last_seq: i32 = sqlx::query_scalar(
            "SELECT \"lastSeq\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(WORKFLOW)
        .bind(RUN)
        .fetch_one(&pool)
        .await?;
        assert_eq!(last_seq, written.last_seq);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn native_prune_only_marks_the_matching_predecessor_occurrence() -> Result<(), Box<dyn Error>>
{
    support::with_scratch_database("", |pool| async move {
        initialize_public_workflow_schema(&pool).await?;
        seed_run(
            &pool,
            json!({"status":"success","metadata":{"startedBy":"event"}}),
        )
        .await?;
        let old = json!({"status":"success","metadata":{"startedBy":"prev-event","keep":true}});
        merge_workflow_run_step_result(
            &pool,
            WorkflowStepMergeRequest {
                workflow_name: WORKFLOW,
                run_id: RUN,
                step_id: "previous",
                result: &old,
                request_context: None,
                state_patch: None,
                fence: None,
            },
        )
        .await?
        .ok_or("native predecessor missing")?;
        let steps = Map::from_iter([("step".to_owned(), json!({"status":"success"}))]);
        let empty = Map::new();
        let pruned = json!({"status":"success","metadata":{"pruned":true}});
        for predecessor in ["stale-event", "prev-event"] {
            let mut request = completion(&steps, &empty);
            request.completion_guard = Some(WorkflowStepCompletionGuard {
                event_id: "event",
                prune_only: true,
            });
            request.start_guard = Some(WorkflowStepStartGuard {
                event_id: "event",
                expected_started_by: Some("event"),
                previous_step: Some(WorkflowStepPreviousGuard {
                    step_id: "previous",
                    event_id: predecessor,
                    result: &pruned,
                }),
            });
            append_guarded_workflow_step(&pool, request)
                .await?
                .ok_or("no prune written")?;
            let previous = read_snapshot(&pool).await?;
            let expected = if predecessor == "stale-event" {
                old.clone()
            } else {
                json!({"status":"success","metadata":{
                    "startedBy":"prev-event","keep":true,"pruned":true,"__continuationStarted":true
                }})
            };
            assert_eq!(previous.pointer("/context/previous"), Some(&expected));
        }
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn native_completion_does_not_fall_back_to_a_legacy_only_run() -> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        initialize_public_workflow_schema(&pool).await?;
        let snapshot = json!({"status":"running","context":{"step":{"status":"running","metadata":{"startedBy":"event"}}}});
        sqlx::query(
            "INSERT INTO public.scarlett_workflow_snapshot (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\") VALUES ($1, $2, $3, NOW(), NOW())",
        )
        .bind(WORKFLOW)
        .bind(RUN)
        .bind(&snapshot)
        .execute(&pool)
        .await?;
        let result = json!({"status":"success","output":"new","metadata":{"startedBy":"event"}});
        let steps = Map::from_iter([("step".to_owned(), result.clone())]);
        assert!(matches!(
            append_guarded_workflow_step(&pool, completion(&steps, &Map::new())).await,
            Err(WorkflowGuardedAppendError::Conflict(conflict)) if conflict.reason == WorkflowStepConflictReason::Missing
        ));
        assert!(merge_workflow_run_step_result(
            &pool,
            WorkflowStepMergeRequest {
                workflow_name: WORKFLOW,
                run_id: RUN,
                step_id: "step",
                result: &result,
                request_context: None,
                state_patch: None,
                fence: None,
            },
        )
        .await?
        .is_none());
        assert!(read_v2_workflow_run_detail(&pool, WORKFLOW, RUN).await?.is_none());
        let stored: Value = sqlx::query_scalar(
            "SELECT snapshot FROM public.scarlett_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(WORKFLOW)
        .bind(RUN)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored, snapshot);
        Ok(())
    })
    .await
}
