use std::error::Error;

use scarlett_runtime::pg::{
    workflow_step_merge::{WorkflowStepMergeRequest, merge_workflow_run_step_result},
    workflow_write_fence::RunWriteFence,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Row, types::Json};

#[path = "support/mod.rs"]
mod support;

const MERGE_RUN: &str = "step-merge-journal";
const MERGE_WORKFLOW: &str = "step-merge-workflow";
static MERGE_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn reset_run(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM public.scarlett_workflow_run_entries WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(MERGE_WORKFLOW)
    .bind(MERGE_RUN)
    .execute(pool)
    .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2")
        .bind(MERGE_WORKFLOW)
        .bind(MERGE_RUN)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_run_owners WHERE \"runId\"=$1")
        .bind(MERGE_RUN)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_runs
           (workflow_name, run_id, status, header, "lastSeq", "startStateSeq", "stateShared",
            "stateSeq", "statePatchCount", "statePatchBytes", "stateBytes", "runToken",
            "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1,$2,'running','{}'::jsonb,2,0,false,0,0,0,NULL,'merge-fixture',
                   '2026-01-01','2026-01-01','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')"#,
    )
    .bind(MERGE_WORKFLOW)
    .bind(MERGE_RUN)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_run_entries
           (workflow_name,run_id,seq,kind,step_id,payload)
           VALUES ($1,$2,1,'step','foreach',$3::jsonb),
                  ($1,$2,2,'step-patch','foreach',$4::jsonb)"#,
    )
    .bind(MERGE_WORKFLOW)
    .bind(MERGE_RUN)
    .bind(Json(json!({"output":["first",{"__scarlett_pending__":true}],"status":"success","metadata":{"kept":true}})))
    .bind(Json(json!([{"op":"set","path":["output"],"value":[null,"replayed"]},{"op":"set","path":["metadata"],"value":{"replayed":true}}])))
    .execute(pool)
    .await?;
    Ok(())
}

fn request<'a>(step_id: &'a str, result: &'a Value) -> WorkflowStepMergeRequest<'a> {
    WorkflowStepMergeRequest {
        workflow_name: MERGE_WORKFLOW,
        run_id: MERGE_RUN,
        step_id,
        result,
        request_context: None,
        state_patch: None,
        fence: None,
    }
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn merge_uses_reconstructed_foreach_and_replay_result() -> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let _guard = MERGE_TEST_LOCK.lock().await;
    reset_run(&pool).await?;
    let update = json!({"output":["first", "second"], "status":"success"});
    let merged = merge_workflow_run_step_result(&pool, request("foreach", &update))
        .await?
        .ok_or("expected existing run")?;
    assert_eq!(merged.last_seq, 3);
    assert_eq!(merged.result["output"], json!(["first", "second"]));
    assert_eq!(merged.result["metadata"], json!({"replayed":true}));
    let row = sqlx::query(
        "SELECT kind,payload FROM public.scarlett_workflow_run_entries WHERE workflow_name=$1 AND run_id=$2 AND seq=$3",
    )
    .bind(MERGE_WORKFLOW)
    .bind(MERGE_RUN)
    .bind(merged.last_seq)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("kind")?, "step");
    assert_eq!(row.try_get::<Json<Value>, _>("payload")?.0, merged.result);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn merge_returns_none_for_missing_run_and_stale_fence_writes_nothing()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let _guard = MERGE_TEST_LOCK.lock().await;
    reset_run(&pool).await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2")
        .bind(MERGE_WORKFLOW)
        .bind(MERGE_RUN)
        .execute(&pool)
        .await?;
    assert!(
        merge_workflow_run_step_result(&pool, request("missing", &json!({"output":1})))
            .await?
            .is_none()
    );

    reset_run(&pool).await?;
    let owner = scarlett_runtime::pg::workflow_owner_leases::claim_run_ownership(
        &pool,
        MERGE_RUN,
        "merge-owner",
        60_000,
        false,
        None,
    )
    .await?;
    let before: i32 = sqlx::query_scalar(
        "SELECT \"lastSeq\" FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(MERGE_WORKFLOW)
    .bind(MERGE_RUN)
    .fetch_one(&pool)
    .await?;
    let blocked_input = json!({"output":["must-not-write"]});
    let mut fenced = request("foreach", &blocked_input);
    fenced.fence = Some(RunWriteFence {
        run_id: MERGE_RUN,
        generation: owner
            .record
            .as_ref()
            .ok_or("ownership claim missing record")?
            .generation
            + 1,
        owner_id: "merge-owner",
    });
    assert!(merge_workflow_run_step_result(&pool, fenced).await.is_err());
    let after: i32 = sqlx::query_scalar(
        "SELECT \"lastSeq\" FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(MERGE_WORKFLOW)
    .bind(MERGE_RUN)
    .fetch_one(&pool)
    .await?;
    assert_eq!(after, before);
    let entries: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_run_entries WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(MERGE_WORKFLOW)
    .bind(MERGE_RUN)
    .fetch_one(&pool)
    .await?;
    assert_eq!(entries, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn concurrent_merges_on_distinct_steps_both_persist() -> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let _guard = MERGE_TEST_LOCK.lock().await;
    reset_run(&pool).await?;
    let left_input = json!({"output":{"left":true}});
    let right_input = json!({"output":{"right":true}});
    let (left, right) = tokio::join!(
        merge_workflow_run_step_result(&pool, request("left", &left_input)),
        merge_workflow_run_step_result(&pool, request("right", &right_input)),
    );
    assert!(left?.is_some());
    assert!(right?.is_some());
    let rows = sqlx::query_scalar::<_, String>(
        "SELECT step_id FROM public.scarlett_workflow_run_entries WHERE workflow_name=$1 AND run_id=$2 AND kind='step' ORDER BY step_id",
    )
    .bind(MERGE_WORKFLOW)
    .bind(MERGE_RUN)
    .fetch_all(&pool)
    .await?;
    assert_eq!(rows, ["foreach", "left", "right"]);
    for (step_id, expected) in [("left", &left_input), ("right", &right_input)] {
        let stored = sqlx::query_scalar::<_, Json<Value>>(
            "SELECT payload FROM public.scarlett_workflow_run_entries \
             WHERE workflow_name=$1 AND run_id=$2 AND kind='step' AND step_id=$3 \
             ORDER BY seq DESC LIMIT 1",
        )
        .bind(MERGE_WORKFLOW)
        .bind(MERGE_RUN)
        .bind(step_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored.0, *expected, "wrong stored payload for {step_id}");
    }
    Ok(())
}
