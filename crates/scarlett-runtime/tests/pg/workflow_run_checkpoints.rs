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
    seed_run_in_project(
        pool,
        workflow_name,
        run_id,
        last_seq,
        shared,
        status,
        Some("project-a"),
    )
    .await
}

async fn seed_run_in_project(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    last_seq: i32,
    shared: bool,
    status: &str,
    project_id: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_runs
          (workflow_name, run_id, "resourceId", "threadId", project_id, status, header, "lastSeq",
           "startStateSeq", "stateShared", "stateSeq", "statePatchCount", "statePatchBytes",
           "stateBytes", "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
          VALUES ($1, $2, 'resource-old', 'thread-old', $7, $3, $4, $5, 1, $6, 1, 0, 0,
            4, 'stable-token', NOW(), NOW(), NOW(), NOW())"#,
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(status)
    .bind(json!({"status": status, "marker": "original"}))
    .bind(last_seq)
    .bind(shared)
    .bind(project_id)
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
    sqlx::query(
        "DELETE FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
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
        project_id: Some("project-a"),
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
async fn checkpoint_requires_project_and_never_adopts_legacy_or_foreign_runs()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database("", |pool| async move {
        scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&pool).await?;
        let header = json!({"status":"running","marker":"incoming"});
        let steps = Map::new();
        for project_id in [None, Some("")] {
            let id = run_id("missing-project");
            let mut write = request("checkpoint-scope", &id, &header, &steps);
            write.project_id = project_id;
            assert!(matches!(
                write_workflow_run_checkpoint(&pool, write).await,
                Err(WorkflowRunCheckpointError::InvalidProject)
            ));
        }

        for (label, stored_project) in [("legacy", None), ("foreign", Some("project-b"))] {
            let id = run_id(label);
            seed_run_in_project(
                &pool,
                "checkpoint-scope",
                &id,
                3,
                false,
                "running",
                stored_project,
            )
            .await?;
            let mut write = request("checkpoint-scope", &id, &header, &steps);
            write.project_id = Some("project-a");
            assert_eq!(write_workflow_run_checkpoint(&pool, write).await?, None);
            let stored: (Option<String>, Value, i32) = sqlx::query_as(
                "SELECT project_id, header, \"lastSeq\" FROM public.scarlett_workflow_runs \
                 WHERE workflow_name = 'checkpoint-scope' AND run_id = $1",
            )
            .bind(&id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(stored.0.as_deref(), stored_project);
            assert_eq!(stored.1["marker"], "original");
            assert_eq!(stored.2, 3);
        }

        let legacy_id = run_id("legacy-incoming");
        seed_run_in_project(
            &pool,
            "checkpoint-scope",
            &legacy_id,
            3,
            false,
            "running",
            None,
        )
        .await?;
        let mut legacy_write = request("checkpoint-scope", &legacy_id, &header, &steps);
        legacy_write.project_id = None;
        assert!(matches!(
            write_workflow_run_checkpoint(&pool, legacy_write).await,
            Err(WorkflowRunCheckpointError::InvalidProject)
        ));
        let unchanged: (Option<String>, Value) = sqlx::query_as(
            "SELECT project_id, header FROM public.scarlett_workflow_runs \
             WHERE workflow_name = 'checkpoint-scope' AND run_id = $1",
        )
        .bind(&legacy_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(unchanged.0, None);
        assert_eq!(unchanged.1["marker"], "original");
        Ok(())
    })
    .await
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
async fn checkpoint_rejects_unfenced_writes_to_engine_pinned_runs()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let header =
        json!({"status": "running", "scarlettEngine": "scarlett-v1", "marker": "original"});
    let steps = Map::from_iter([("new".to_owned(), json!({"v": 9}))]);
    for (label, status) in [("running", "running"), ("canceled", "canceled")] {
        let id = run_id(label);
        seed_run(&pool, "checkpoint-pinned", &id, 3, false, status).await?;
        sqlx::query(
            "UPDATE public.scarlett_workflow_runs SET header = $3 WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind("checkpoint-pinned")
        .bind(&id)
        .bind(sqlx::types::Json(&header))
        .execute(&pool)
        .await?;
        let incoming = json!({"status": "running", "marker": "replacement"});
        let write = request("checkpoint-pinned", &id, &incoming, &steps);
        assert!(matches!(
            write_workflow_run_checkpoint(&pool, write).await,
            Err(WorkflowRunCheckpointError::PinnedRunRequiresFence)
        ));
        let row = sqlx::query(
            "SELECT \"lastSeq\", status, header FROM public.scarlett_workflow_runs \
             WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind("checkpoint-pinned")
        .bind(&id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(row.try_get::<i32, _>("lastSeq")?, 3);
        assert_eq!(row.try_get::<String, _>("status")?, status);
        assert_eq!(row.try_get::<Value, _>("header")?, header);
        remove_run(&pool, "checkpoint-pinned", &id).await?;
    }
    let legacy_id = run_id("legacy-unfenced");
    seed_run(&pool, "checkpoint-pinned", &legacy_id, 3, false, "running").await?;
    let legacy_header = json!({"status": "running", "__scarlettNativeProcessor": true});
    let legacy_write = request("checkpoint-pinned", &legacy_id, &legacy_header, &steps);
    assert!(
        write_workflow_run_checkpoint(&pool, legacy_write)
            .await?
            .is_some()
    );
    remove_run(&pool, "checkpoint-pinned", &legacy_id).await?;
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

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn checkpoint_self_base_first_write_preserves_history_for_later_writes()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let id = run_id("self-base");
    seed_run(&pool, "checkpoint-self", &id, 2, false, "running").await?;
    seed_entry(
        &pool,
        "checkpoint-self",
        &id,
        1,
        "state",
        None,
        Some(json!({"base": true})),
    )
    .await?;
    seed_entry(
        &pool,
        "checkpoint-self",
        &id,
        2,
        "step",
        Some("old-step"),
        Some(json!({"old": true})),
    )
    .await?;
    let header = json!({"status": "running"});
    let steps = Map::from_iter([("new-step".to_owned(), json!({"result": 1}))]);
    let base = json!({"workflowName": "checkpoint-self", "runId": id, "seq": 1});
    let patch = json!([{"op": "set", "path": ["nested"], "value": "ascii"}]);
    let mut first = request("checkpoint-self", &id, &header, &steps);
    first.state_base = Some(&base);
    first.state_patch = Some(&patch);
    let result = write_workflow_run_checkpoint(&pool, first)
        .await?
        .ok_or("first checkpoint did not match")?;
    assert_eq!(result.last_seq, 5);
    assert_eq!(
        scarlett_runtime::pg::workflow_state_reads::load_workflow_run_state(
            &pool,
            "checkpoint-self",
            &id,
            None,
            None,
        )
        .await?,
        Some(json!({"base": true, "nested": "ascii"})),
    );
    let shared: bool = sqlx::query_scalar(
        "SELECT \"stateShared\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind("checkpoint-self")
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert!(shared);
    let kinds: Vec<(i32, String)> = sqlx::query(
        "SELECT seq, kind FROM public.scarlett_workflow_run_entries \
         WHERE workflow_name = $1 AND run_id = $2 ORDER BY seq",
    )
    .bind("checkpoint-self")
    .bind(&id)
    .fetch_all(&pool)
    .await?
    .iter()
    .map(|row| {
        Ok((
            row.try_get::<i32, _>("seq")?,
            row.try_get::<String, _>("kind")?,
        ))
    })
    .collect::<Result<_, sqlx::Error>>()?;
    assert_eq!(
        kinds,
        vec![
            (1, "state".to_owned()),
            (3, "step".to_owned()),
            (4, "state-base".to_owned()),
            (5, "state-patch".to_owned()),
        ]
    );

    let replacement = json!({"replacement": true});
    let next_steps = Map::from_iter([("next-step".to_owned(), json!({"result": 2}))]);
    let mut second = request("checkpoint-self", &id, &header, &next_steps);
    second.state = Some(&replacement);
    let result = write_workflow_run_checkpoint(&pool, second)
        .await?
        .ok_or("second checkpoint did not match")?;
    assert_eq!(result.last_seq, 7);
    assert_eq!(
        scarlett_runtime::pg::workflow_state_reads::load_workflow_run_state(
            &pool,
            "checkpoint-self",
            &id,
            Some(1),
            None,
        )
        .await?,
        Some(json!({"base": true})),
    );
    assert_eq!(
        scarlett_runtime::pg::workflow_state_reads::load_workflow_run_state(
            &pool,
            "checkpoint-self",
            &id,
            None,
            None,
        )
        .await?,
        Some(json!({"replacement": true})),
    );
    remove_run(&pool, "checkpoint-self", &id).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn checkpoint_rejects_malformed_bases_without_writes()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let id = run_id("malformed-base");
    seed_run(&pool, "checkpoint-malformed", &id, 3, false, "running").await?;
    seed_entry(
        &pool,
        "checkpoint-malformed",
        &id,
        1,
        "step",
        Some("kept"),
        Some(json!({"v": 1})),
    )
    .await?;
    seed_entry(
        &pool,
        "checkpoint-malformed",
        &id,
        2,
        "state",
        None,
        Some(json!({"v": 2})),
    )
    .await?;
    let header = json!({"status": "running"});
    let steps = Map::from_iter([("new".to_owned(), json!({"v": 9}))]);
    let malformed = [
        json!({"workflowName": "checkpoint-malformed", "runId": id, "seq": 1, "draft": "yes"}),
        json!({"workflowName": "checkpoint-malformed", "runId": id, "seq": 1, "draft": 1}),
        json!({"workflowName": "checkpoint-malformed", "runId": id, "seq": -1}),
        json!({"workflowName": "checkpoint-malformed", "runId": id, "seq": 2147483648i64}),
        json!({"workflowName": "", "runId": id, "seq": 1}),
        json!({"workflowName": "checkpoint-malformed", "runId": "", "seq": 1}),
        json!({"workflowName": 42, "runId": id, "seq": 1}),
        json!({"workflowName": "checkpoint-malformed", "runId": id, "seq": "1"}),
    ];
    for base in &malformed {
        let mut write = request("checkpoint-malformed", &id, &header, &steps);
        write.state_base = Some(base);
        assert!(matches!(
            write_workflow_run_checkpoint(&pool, write).await,
            Err(WorkflowRunCheckpointError::InvalidBase)
        ));
    }
    let row = sqlx::query(
        "SELECT \"lastSeq\", \"stateShared\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind("checkpoint-malformed")
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<i32, _>("lastSeq")?, 3);
    assert!(!row.try_get::<bool, _>("stateShared")?);
    let entry_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind("checkpoint-malformed")
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(entry_count, 2);

    let explicit = json!({"explicit": true});
    let malformed_base =
        json!({"workflowName": "checkpoint-malformed", "runId": id, "seq": -1, "draft": "yes"});
    let mut precedence = request("checkpoint-malformed", &id, &header, &steps);
    precedence.state = Some(&explicit);
    precedence.state_base = Some(&malformed_base);
    let result = write_workflow_run_checkpoint(&pool, precedence)
        .await?
        .ok_or("explicit state did not match")?;
    assert_eq!(result.last_seq, 5);
    assert_eq!(
        scarlett_runtime::pg::workflow_state_reads::load_workflow_run_state(
            &pool,
            "checkpoint-malformed",
            &id,
            None,
            None,
        )
        .await?,
        Some(json!({"explicit": true})),
    );
    remove_run(&pool, "checkpoint-malformed", &id).await?;
    Ok(())
}
