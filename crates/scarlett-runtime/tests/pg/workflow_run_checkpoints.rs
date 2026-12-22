use std::sync::atomic::{AtomicU64, Ordering};

use scarlett_runtime::pg::workflow_run_checkpoints::{
    RunWriteFence, WorkflowRunCheckpointError, WorkflowRunCheckpointRequest,
    write_workflow_run_checkpoint, write_workflow_run_checkpoint_in_tx,
};
use serde_json::{Map, Value, json};
use sqlx::{Acquire, PgPool, Row};

#[path = "support/mod.rs"]
mod support;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn run_id(label: &str) -> String {
    format!(
        "workflow-checkpoint-{label}-{}-{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    )
}

async fn seed_run(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    last_seq: i32,
    shared: bool,
    status: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_runs
          (workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq",
           "startStateSeq", "stateShared", "stateSeq", "statePatchCount", "statePatchBytes",
           "stateBytes", "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
          VALUES ($1, $2, 'resource-old', 'thread-old', $3, $4, $5, 1, $6, 1, 0, 0,
            4, 'stable-token', NOW(), NOW(), NOW(), NOW())"#,
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(status)
    .bind(json!({"status": status, "marker": "original"}))
    .bind(last_seq)
    .bind(shared)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_entry(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    seq: i32,
    kind: &str,
    step_id: Option<&str>,
    payload: Option<Value>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.scarlett_workflow_run_entries \
         (workflow_name, run_id, seq, kind, step_id, payload) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(seq)
    .bind(kind)
    .bind(step_id)
    .bind(payload.map(sqlx::types::Json))
    .execute(pool)
    .await?;
    Ok(())
}

async fn remove_run(pool: &PgPool, workflow_name: &str, run_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM public.scarlett_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_name)
    .bind(run_id)
    .execute(pool)
    .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
        .bind(workflow_name)
        .bind(run_id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_run_owners WHERE \"runId\" = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    Ok(())
}

fn request<'a>(
    workflow_name: &'a str,
    run_id: &'a str,
    header: &'a Value,
    steps: &'a Map<String, Value>,
) -> WorkflowRunCheckpointRequest<'a> {
    WorkflowRunCheckpointRequest {
        workflow_name,
        run_id,
        resource_id: None,
        thread_id: None,
        header,
        steps,
        state: None,
        state_base: None,
        state_patch: None,
        expected_status: None,
        fence: None,
    }
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn checkpoint_advances_sequences_and_preserves_shared_state_history()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let child_id = run_id("child");
    let parent_id = run_id("parent");
    seed_run(&pool, "checkpoint-child", &child_id, 5, true, "running").await?;
    seed_run(&pool, "checkpoint-parent", &parent_id, 2, false, "running").await?;
    seed_entry(
        &pool,
        "checkpoint-child",
        &child_id,
        1,
        "state",
        None,
        Some(json!({"old": true})),
    )
    .await?;
    seed_entry(
        &pool,
        "checkpoint-child",
        &child_id,
        4,
        "state-draft",
        None,
        Some(json!({"draft": true})),
    )
    .await?;
    seed_entry(
        &pool,
        "checkpoint-child",
        &child_id,
        5,
        "step",
        Some("old-step"),
        Some(json!({"old": true})),
    )
    .await?;
    seed_entry(
        &pool,
        "checkpoint-parent",
        &parent_id,
        2,
        "state",
        None,
        Some(json!({"base": true})),
    )
    .await?;

    let header = json!({"status": "running", "workflowName": "child", "marker": "updated"});
    let steps = Map::from_iter([("new-step".to_owned(), json!({"result": 1}))]);
    let base = json!({"workflowName": "checkpoint-parent", "runId": parent_id, "seq": 2});
    let patch = json!([{"op":"set","path":["nested"],"value":"😀"}]);
    let mut write = request("checkpoint-child", &child_id, &header, &steps);
    write.state_base = Some(&base);
    write.state_patch = Some(&patch);
    let result = write_workflow_run_checkpoint(&pool, write)
        .await?
        .ok_or("checkpoint did not match")?;

    assert_eq!(result.last_seq, 8);
    assert_eq!(result.run_token, "stable-token");
    let row = sqlx::query(
        "SELECT \"lastSeq\", \"startStateSeq\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \"stateBytes\", \
                \"stateShared\", \"resourceId\", \"threadId\", header \
         FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind("checkpoint-child")
    .bind(&child_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<i32, _>("lastSeq")?, 8);
    assert_eq!(row.try_get::<i32, _>("startStateSeq")?, 8);
    assert_eq!(row.try_get::<i32, _>("stateSeq")?, 8);
    assert_eq!(row.try_get::<i32, _>("statePatchCount")?, 1);
    assert_eq!(row.try_get::<i32, _>("statePatchBytes")?, 45);
    assert_eq!(row.try_get::<Option<i32>, _>("stateBytes")?, None);
    assert!(row.try_get::<bool, _>("stateShared")?);
    assert_eq!(
        row.try_get::<Option<String>, _>("resourceId")?.as_deref(),
        Some("resource-old")
    );
    assert_eq!(row.try_get::<Option<String>, _>("threadId")?, None);
    assert_eq!(row.try_get::<Value, _>("header")?, header);

    let entries = sqlx::query(
        "SELECT seq, kind, step_id, payload FROM public.scarlett_workflow_run_entries \
         WHERE workflow_name = $1 AND run_id = $2 ORDER BY seq",
    )
    .bind("checkpoint-child")
    .bind(&child_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(entries.len(), 5);
    assert_eq!(entries[0].try_get::<String, _>("kind")?, "state");
    assert_eq!(entries[1].try_get::<String, _>("kind")?, "state-draft");
    assert_eq!(entries[2].try_get::<i32, _>("seq")?, 6);
    assert_eq!(entries[2].try_get::<String, _>("kind")?, "step");
    assert_eq!(entries[3].try_get::<i32, _>("seq")?, 7);
    assert_eq!(entries[3].try_get::<String, _>("kind")?, "state-base");
    assert_eq!(entries[4].try_get::<i32, _>("seq")?, 8);
    assert_eq!(entries[4].try_get::<String, _>("kind")?, "state-patch");
    assert_eq!(
        scarlett_runtime::pg::workflow_state_reads::load_workflow_run_state(
            &pool,
            "checkpoint-child",
            &child_id,
            None,
            None,
        )
        .await?,
        Some(json!({"base":true,"nested":"😀"})),
    );
    let parent_shared: bool = sqlx::query_scalar(
        "SELECT \"stateShared\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind("checkpoint-parent")
    .bind(&parent_id)
    .fetch_one(&pool)
    .await?;
    assert!(parent_shared);

    remove_run(&pool, "checkpoint-child", &child_id).await?;
    remove_run(&pool, "checkpoint-parent", &parent_id).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn checkpoint_rejects_wrong_status_and_base_version_without_partial_writes()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let target_id = run_id("rollback-target");
    let parent_id = run_id("rollback-parent");
    seed_run(&pool, "checkpoint-rollback", &target_id, 3, false, "paused").await?;
    seed_run(
        &pool,
        "checkpoint-rollback-parent",
        &parent_id,
        2,
        false,
        "running",
    )
    .await?;
    seed_entry(
        &pool,
        "checkpoint-rollback",
        &target_id,
        1,
        "step",
        Some("kept"),
        Some(json!({"v": 1})),
    )
    .await?;
    seed_entry(
        &pool,
        "checkpoint-rollback-parent",
        &parent_id,
        2,
        "state",
        None,
        Some(json!({"v": 2})),
    )
    .await?;
    let header = json!({"status": "running", "marker": "replacement"});
    let steps = Map::from_iter([("new".to_owned(), json!({"v": 9}))]);
    let allowed = ["running".to_owned()];
    let mut status_request = request("checkpoint-rollback", &target_id, &header, &steps);
    status_request.expected_status = Some(&allowed);
    assert!(
        write_workflow_run_checkpoint(&pool, status_request)
            .await?
            .is_none()
    );

    let invalid_base =
        json!({"workflowName": "checkpoint-rollback-parent", "runId": parent_id, "seq": 99});
    let mut base_request = request("checkpoint-rollback", &target_id, &header, &steps);
    base_request.state_base = Some(&invalid_base);
    assert!(matches!(
        write_workflow_run_checkpoint(&pool, base_request).await,
        Err(WorkflowRunCheckpointError::MissingBase { seq: 99, .. })
    ));
    let missing_base =
        json!({"workflowName": "checkpoint-missing-parent", "runId": "missing", "seq": 2});
    let mut missing_request = request("checkpoint-rollback", &target_id, &header, &steps);
    missing_request.state_base = Some(&missing_base);
    assert!(matches!(
        write_workflow_run_checkpoint(&pool, missing_request).await,
        Err(WorkflowRunCheckpointError::MissingBase { seq: 2, .. })
    ));

    let mut tx = pool.begin().await?;
    let mut caller_savepoint = tx.begin().await?;
    sqlx::query(
        "UPDATE public.scarlett_workflow_runs SET \"threadId\" = 'caller-write' \
         WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind("checkpoint-rollback")
    .bind(&target_id)
    .execute(&mut *caller_savepoint)
    .await?;
    assert!(matches!(
        write_workflow_run_checkpoint_in_tx(&mut caller_savepoint, base_request).await,
        Err(WorkflowRunCheckpointError::MissingBase { seq: 99, .. })
    ));
    caller_savepoint.commit().await?;
    tx.commit().await?;

    let row = sqlx::query(
        "SELECT \"lastSeq\", header, \"threadId\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind("checkpoint-rollback")
    .bind(&target_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<i32, _>("lastSeq")?, 3);
    assert_eq!(row.try_get::<String, _>("threadId")?, "caller-write");
    assert_eq!(
        row.try_get::<Value, _>("header")?,
        json!({"status": "paused", "marker": "original"})
    );
    let entry_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind("checkpoint-rollback")
    .bind(&target_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(entry_count, 1);
    let parent_shared: bool = sqlx::query_scalar(
        "SELECT \"stateShared\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind("checkpoint-rollback-parent")
    .bind(&parent_id)
    .fetch_one(&pool)
    .await?;
    assert!(!parent_shared);

    remove_run(&pool, "checkpoint-rollback", &target_id).await?;
    remove_run(&pool, "checkpoint-rollback-parent", &parent_id).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn checkpoint_treats_json_null_base_as_absent_and_persists_empty_state()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let id = run_id("null-base");
    seed_run(&pool, "checkpoint-null-base", &id, 3, false, "running").await?;
    let header = json!({"status": "running"});
    let steps = Map::new();
    let base = Value::Null;
    let mut write = request("checkpoint-null-base", &id, &header, &steps);
    write.state_base = Some(&base);
    let result = write_workflow_run_checkpoint(&pool, write)
        .await?
        .ok_or("checkpoint did not match")?;
    assert_eq!(result.last_seq, 4);

    let entry = sqlx::query(
        "SELECT kind, payload FROM public.scarlett_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind("checkpoint-null-base")
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(entry.try_get::<String, _>("kind")?, "state");
    assert_eq!(
        entry
            .try_get::<Option<sqlx::types::Json<Value>>, _>("payload")?
            .map(|value| value.0),
        Some(json!({}))
    );
    assert_eq!(
        scarlett_runtime::pg::workflow_state_reads::load_workflow_run_state(
            &pool,
            "checkpoint-null-base",
            &id,
            None,
            None,
        )
        .await?,
        Some(json!({})),
    );

    remove_run(&pool, "checkpoint-null-base", &id).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn checkpoint_rejects_stale_generation_fence() -> Result<(), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let id = run_id("fenced");
    seed_run(&pool, "checkpoint-fenced", &id, 3, false, "running").await?;
    sqlx::query(
        "INSERT INTO public.scarlett_workflow_run_owners (\"runId\", generation, \"ownerId\", \"leaseExpiresAt\", \"updatedAt\") \
         VALUES ($1, 12, 'owner-new', 1, 1)",
    )
    .bind(&id)
    .execute(&pool)
    .await?;
    let header = json!({"status": "running", "marker": "rejected"});
    let steps = Map::from_iter([("new".to_owned(), json!({"v": 9}))]);
    let mut fenced = request("checkpoint-fenced", &id, &header, &steps);
    fenced.fence = Some(RunWriteFence {
        run_id: &id,
        generation: 11,
        owner_id: "owner-old",
    });
    assert!(matches!(
        write_workflow_run_checkpoint(&pool, fenced).await,
        Err(WorkflowRunCheckpointError::Fence(_))
    ));
    let last_seq: i32 = sqlx::query_scalar(
        "SELECT \"lastSeq\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind("checkpoint-fenced")
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(last_seq, 3);
    remove_run(&pool, "checkpoint-fenced", &id).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn checkpoint_persists_json_null_as_a_state_payload() -> Result<(), Box<dyn std::error::Error>>
{
    let pool = support::pool().await?;
    let id = run_id("json-null");
    seed_run(&pool, "checkpoint-null", &id, 3, false, "running").await?;
    seed_entry(
        &pool,
        "checkpoint-null",
        &id,
        3,
        "step",
        Some("old"),
        Some(json!({"old": true})),
    )
    .await?;
    let header = json!({"status": "running"});
    let steps = Map::new();
    let state = Value::Null;
    let patch = json!([{"op": "set", "path": ["ignored"], "value": true}]);
    let mut write = request("checkpoint-null", &id, &header, &steps);
    write.state = Some(&state);
    write.state_patch = Some(&patch);
    let result = write_workflow_run_checkpoint(&pool, write)
        .await?
        .ok_or("checkpoint did not match")?;
    assert_eq!(result.last_seq, 4);
    let row = sqlx::query(
        "SELECT \"stateSeq\", \"statePatchCount\", \"stateBytes\" \
         FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind("checkpoint-null")
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<i32, _>("stateSeq")?, 4);
    assert_eq!(row.try_get::<i32, _>("statePatchCount")?, 0);
    assert_eq!(row.try_get::<Option<i32>, _>("stateBytes")?, Some(4));
    let entry = sqlx::query(
        "SELECT kind, payload FROM public.scarlett_workflow_run_entries \
         WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind("checkpoint-null")
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(entry.try_get::<String, _>("kind")?, "state");
    assert_eq!(
        entry
            .try_get::<Option<sqlx::types::Json<Value>>, _>("payload")?
            .map(|value| value.0),
        Some(Value::Null)
    );
    remove_run(&pool, "checkpoint-null", &id).await?;
    Ok(())
}
