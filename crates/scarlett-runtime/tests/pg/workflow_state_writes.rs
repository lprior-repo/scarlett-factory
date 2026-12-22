use std::error::Error;

use scarlett_core::contracts::{
    workflow_checkpoint::StoredStateColumns,
    workflow_journal::StateVersion,
    workflow_state::{OwnedPatchOp, OwnedSegment},
};
use scarlett_runtime::pg::{
    workflow_owner_leases::claim_run_ownership,
    workflow_state_reads::load_workflow_run_state,
    workflow_state_writes::{
        RunWriteFence, WorkflowRunStateDraft, WorkflowStateWriteError,
        append_workflow_run_state_draft, checkpoint_state_if_due, write_state_checkpoint,
    },
};
use serde_json::{Value, json};
use sqlx::{PgPool, Row, types::Json};

#[path = "support/mod.rs"]
mod support;

const WRITE_RUN: &str = "state-write-journal";
const WRITE_WORKFLOW: &str = "state-write-workflow";
static WRITE_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn reset_run(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM public.scarlett_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(WRITE_WORKFLOW)
    .bind(WRITE_RUN)
    .execute(pool)
    .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
        .bind(WRITE_WORKFLOW)
        .bind(WRITE_RUN)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_run_owners WHERE \"runId\" = $1")
        .bind(WRITE_RUN)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_runs
            (workflow_name, run_id, status, header, "lastSeq", "startStateSeq", "stateShared",
             "stateSeq", "statePatchCount", "statePatchBytes", "stateBytes", "runToken",
             "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
            VALUES ($1, $2, 'running', '{}'::jsonb, 2, 0, false, 2, 2, 12, 20,
                    'write-fixture', '2026-01-01', '2026-01-01',
                    '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"#,
    )
    .bind(WRITE_WORKFLOW)
    .bind(WRITE_RUN)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_run_entries
            (workflow_name, run_id, seq, kind, step_id, payload)
            VALUES ($1, $2, 1, 'state', NULL, $3::jsonb),
                   ($1, $2, 2, 'state-patch', NULL, $4::jsonb)"#,
    )
    .bind(WRITE_WORKFLOW)
    .bind(WRITE_RUN)
    .bind(Json(json!({"count": 1, "keep": "initial"})))
    .bind(Json(json!([{"op":"set","path":["count"],"value":2}])))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn checkpoint_replaces_state_only_when_state_sequence_is_current()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let _guard = WRITE_TEST_LOCK.lock().await;
    reset_run(&pool).await?;
    let state = json!({"count": 2, "checkpoint": true});
    write_state_checkpoint(&pool, WRITE_WORKFLOW, WRITE_RUN, 1, &json!({"stale": true})).await?;
    let stale = sqlx::query(
        r#"SELECT "lastSeq", "stateSeq", "statePatchCount", "statePatchBytes", "stateBytes",
                  "updatedAtZ" FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2"#,
    )
    .bind(WRITE_WORKFLOW)
    .bind(WRITE_RUN)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stale.try_get::<i32, _>("lastSeq")?, 2);
    assert_eq!(stale.try_get::<i32, _>("stateSeq")?, 2);
    assert_eq!(stale.try_get::<i32, _>("statePatchCount")?, 2);
    assert_eq!(stale.try_get::<i32, _>("statePatchBytes")?, 12);
    assert_eq!(stale.try_get::<Option<i32>, _>("stateBytes")?, Some(20));
    assert_eq!(
        load_workflow_run_state(&pool, WRITE_WORKFLOW, WRITE_RUN, None, None).await?,
        Some(json!({"count": 2, "keep": "initial"}))
    );

    write_state_checkpoint(&pool, WRITE_WORKFLOW, WRITE_RUN, 2, &state).await?;
    let current = sqlx::query(
        r#"SELECT "lastSeq", "stateSeq", "statePatchCount", "statePatchBytes", "stateBytes",
                  "updatedAtZ" = '2026-01-01T00:00:00Z' AS original_timestamp
           FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2"#,
    )
    .bind(WRITE_WORKFLOW)
    .bind(WRITE_RUN)
    .fetch_one(&pool)
    .await?;
    assert_eq!(current.try_get::<i32, _>("lastSeq")?, 3);
    assert_eq!(current.try_get::<i32, _>("stateSeq")?, 3);
    assert_eq!(current.try_get::<i32, _>("statePatchCount")?, 0);
    assert_eq!(current.try_get::<i32, _>("statePatchBytes")?, 0);
    assert_eq!(current.try_get::<Option<i32>, _>("stateBytes")?, Some(29));
    assert!(current.try_get::<bool, _>("original_timestamp")?);
    assert_eq!(
        load_workflow_run_state(&pool, WRITE_WORKFLOW, WRITE_RUN, None, None).await?,
        Some(state)
    );
    reset_run(&pool).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn due_checkpoint_rebuilds_state_and_resets_patch_counters() -> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let _guard = WRITE_TEST_LOCK.lock().await;
    reset_run(&pool).await?;
    assert!(
        checkpoint_state_if_due(
            &pool,
            WRITE_WORKFLOW,
            WRITE_RUN,
            StoredStateColumns {
                state_seq: 2,
                state_patch_count: 100,
                state_patch_bytes: 12,
                state_bytes: Some(20),
            },
        )
        .await?
    );
    let run = sqlx::query(
        r#"SELECT "lastSeq", "stateSeq", "statePatchCount", "statePatchBytes", "stateBytes"
        FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2"#,
    )
    .bind(WRITE_WORKFLOW)
    .bind(WRITE_RUN)
    .fetch_one(&pool)
    .await?;
    assert_eq!(run.try_get::<i32, _>("lastSeq")?, 3);
    assert_eq!(run.try_get::<i32, _>("stateSeq")?, 3);
    assert_eq!(run.try_get::<i32, _>("statePatchCount")?, 0);
    assert_eq!(run.try_get::<i32, _>("statePatchBytes")?, 0);
    assert_eq!(run.try_get::<Option<i32>, _>("stateBytes")?, Some(28));
    assert_eq!(
        load_workflow_run_state(&pool, WRITE_WORKFLOW, WRITE_RUN, None, None).await?,
        Some(json!({"count": 2, "keep": "initial"}))
    );
    assert!(
        !checkpoint_state_if_due(
            &pool,
            WRITE_WORKFLOW,
            WRITE_RUN,
            StoredStateColumns {
                state_seq: 3,
                state_patch_count: 0,
                state_patch_bytes: 0,
                state_bytes: Some(28),
            },
        )
        .await?
    );
    reset_run(&pool).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn drafts_preserve_full_and_delta_payloads_without_changing_state_counters()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let _guard = WRITE_TEST_LOCK.lock().await;
    reset_run(&pool).await?;
    let full = json!({"nested": {"full": true}});
    let full_seq = append_workflow_run_state_draft(
        &pool,
        WRITE_WORKFLOW,
        WRITE_RUN,
        None,
        WorkflowRunStateDraft::Full { state: &full },
    )
    .await?;
    assert_eq!(full_seq, 3);
    let ops = [OwnedPatchOp::Set {
        path: vec![OwnedSegment::Key("count".to_owned())],
        value: json!(9),
    }];
    let delta_seq = append_workflow_run_state_draft(
        &pool,
        WRITE_WORKFLOW,
        WRITE_RUN,
        None,
        WorkflowRunStateDraft::Delta {
            on: &StateVersion {
                seq: 2,
                draft: false,
            },
            ops: &ops,
        },
    )
    .await?;
    assert_eq!(delta_seq, 4);
    let draft_seq = append_workflow_run_state_draft(
        &pool,
        WRITE_WORKFLOW,
        WRITE_RUN,
        None,
        WorkflowRunStateDraft::Delta {
            on: &StateVersion {
                seq: 3,
                draft: true,
            },
            ops: &[],
        },
    )
    .await?;
    assert_eq!(draft_seq, 5);

    let payloads = sqlx::query(
        r#"SELECT seq, payload FROM public.scarlett_workflow_run_entries
        WHERE workflow_name=$1 AND run_id=$2 AND kind='state-draft' ORDER BY seq"#,
    )
    .bind(WRITE_WORKFLOW)
    .bind(WRITE_RUN)
    .fetch_all(&pool)
    .await?;
    assert_eq!(payloads[0].try_get::<i32, _>("seq")?, 3);
    assert_eq!(
        payloads[0].try_get::<Json<Value>, _>("payload")?.0,
        json!({"state": full})
    );
    assert_eq!(
        payloads[1].try_get::<Json<Value>, _>("payload")?.0,
        json!({"on":{"seq":2},"ops":[{"op":"set","path":["count"],"value":9}]})
    );
    assert_eq!(
        payloads[2].try_get::<Json<Value>, _>("payload")?.0,
        json!({"on":{"seq":3,"draft":true},"ops":[]})
    );

    let run = sqlx::query(
        r#"SELECT "lastSeq", "stateShared", "stateSeq", "statePatchCount", "statePatchBytes", "stateBytes"
        FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2"#,
    )
    .bind(WRITE_WORKFLOW)
    .bind(WRITE_RUN)
    .fetch_one(&pool)
    .await?;
    assert_eq!(run.try_get::<i32, _>("lastSeq")?, 5);
    assert!(run.try_get::<bool, _>("stateShared")?);
    assert_eq!(run.try_get::<i32, _>("stateSeq")?, 2);
    assert_eq!(run.try_get::<i32, _>("statePatchCount")?, 2);
    assert_eq!(run.try_get::<i32, _>("statePatchBytes")?, 12);
    assert_eq!(run.try_get::<Option<i32>, _>("stateBytes")?, Some(20));
    assert_eq!(
        load_workflow_run_state(&pool, WRITE_WORKFLOW, WRITE_RUN, None, None).await?,
        Some(json!({"count": 2, "keep": "initial"}))
    );

    let missing = append_workflow_run_state_draft(
        &pool,
        WRITE_WORKFLOW,
        "absent-run",
        None,
        WorkflowRunStateDraft::Full { state: &full },
    )
    .await;
    assert!(matches!(
        missing,
        Err(WorkflowStateWriteError::MissingRun { .. })
    ));
    reset_run(&pool).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn draft_requires_current_explicit_owner_generation() -> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let _guard = WRITE_TEST_LOCK.lock().await;
    reset_run(&pool).await?;
    let claim = claim_run_ownership(&pool, WRITE_RUN, "writer-a", 60_000, false, None).await?;
    let generation = claim
        .record
        .ok_or_else(|| std::io::Error::other("claim returned no ownership record"))?
        .generation;
    let state = json!({"ok": true});
    let seq = append_workflow_run_state_draft(
        &pool,
        WRITE_WORKFLOW,
        WRITE_RUN,
        Some(RunWriteFence {
            run_id: WRITE_RUN,
            generation,
            owner_id: "writer-a",
        }),
        WorkflowRunStateDraft::Full { state: &state },
    )
    .await?;
    assert_eq!(seq, 3);
    let stale = append_workflow_run_state_draft(
        &pool,
        WRITE_WORKFLOW,
        WRITE_RUN,
        Some(RunWriteFence {
            run_id: WRITE_RUN,
            generation: generation + 1,
            owner_id: "writer-a",
        }),
        WorkflowRunStateDraft::Full { state: &state },
    )
    .await;
    assert!(matches!(stale, Err(WorkflowStateWriteError::Fence(_))));
    let run = sqlx::query(
        r#"SELECT "lastSeq" FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2"#,
    )
    .bind(WRITE_WORKFLOW)
    .bind(WRITE_RUN)
    .fetch_one(&pool)
    .await?;
    assert_eq!(run.try_get::<i32, _>("lastSeq")?, 3);
    reset_run(&pool).await?;
    Ok(())
}
