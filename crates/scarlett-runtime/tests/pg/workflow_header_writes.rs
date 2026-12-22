use std::sync::atomic::{AtomicU64, Ordering};

use scarlett_runtime::pg::workflow_header_writes::{
    WorkflowHeaderWriteError, update_workflow_run_header,
};
use scarlett_runtime::pg::workflow_owner_leases::{claim_run_ownership, release_run_ownership};
use scarlett_runtime::pg::workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError};
use serde_json::{Value, json};
use sqlx::PgPool;

#[path = "support/mod.rs"]
mod support;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
const RUNS_TABLE: &str = "\"public\".\"scarlett_workflow_runs\"";

fn run_id() -> String {
    format!(
        "header-write-{}-{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    )
}

async fn seed_run(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    stored_status: Option<&str>,
) -> Result<(), sqlx::Error> {
    let header = match stored_status {
        Some(status) => {
            json!({"workflowName": workflow_name, "runId": run_id, "status": status, "nested": {"keep": true}})
        }
        None => json!({"workflowName": workflow_name, "runId": run_id, "nested": {"keep": true}}),
    };
    sqlx::query(&format!(
        "INSERT INTO {RUNS_TABLE} \
         (workflow_name, run_id, status, header, \"lastSeq\", \"startStateSeq\", \
          \"stateShared\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \
          \"stateBytes\", \"runToken\", \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\", \"resourceId\") \
         VALUES ($1, $2, 'sql-status-must-not-guard', $3, 7, 2, false, 5, 3, 11, NULL, 'write-token', NOW(), NOW(), NOW(), NOW(), 'private-resource')"
    ))
    .bind(workflow_name)
    .bind(run_id)
    .bind(header)
    .execute(pool)
    .await
    .map(|_| ())
}

async fn cleanup(pool: &PgPool, run_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM public.scarlett_workflow_run_owners WHERE \"runId\" = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn header_update_guards_fences_expected_status_and_workflow_key()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let id = run_id();
    let flow = format!("{id}-flow");
    let other_flow = format!("{id}-other-flow");
    seed_run(&pool, &flow, &id, Some("running")).await?;
    seed_run(&pool, &other_flow, &id, Some("other-running")).await?;
    let initial = claim_run_ownership(&pool, &id, "owner-a", 60_000, false, Some(0)).await?;
    let claim = initial.record.ok_or("claim yields owner record")?;
    let matching_fence = RunWriteFence {
        run_id: &id,
        generation: claim.generation,
        owner_id: "owner-a",
    };
    let patch = serde_json::from_value::<serde_json::Map<String, Value>>(
        json!({"status": "finished", "nested": {"replace": true}, "newField": 9}),
    )?;

    assert_eq!(
        update_workflow_run_header(&pool, &flow, &id, &patch, Some(&["queued"]), None).await?,
        None,
        "mismatch is checked against header.status rather than SQL status"
    );
    assert_eq!(
        update_workflow_run_header(&pool, &flow, &id, &patch, Some(&[]), None).await?,
        None
    );
    assert_eq!(
        update_workflow_run_header(&pool, &flow, "missing", &patch, None, None).await?,
        None
    );

    let wrong_owner = RunWriteFence {
        run_id: &id,
        generation: claim.generation,
        owner_id: "owner-b",
    };
    assert!(matches!(
        update_workflow_run_header(&pool, &flow, &id, &patch, None, Some(wrong_owner)).await,
        Err(WorkflowHeaderWriteError::Fence(_))
    ));
    let wrong_run = RunWriteFence {
        run_id: "different-run",
        generation: claim.generation,
        owner_id: "owner-a",
    };
    assert!(matches!(
        update_workflow_run_header(&pool, &flow, &id, &patch, None, Some(wrong_run)).await,
        Err(WorkflowHeaderWriteError::Fence(
            WorkflowWriteFenceError::Conflict { run_id, .. }
        )) if run_id == id
    ));

    release_run_ownership(&pool, &id, claim.generation, "owner-a").await?;
    let updated = update_workflow_run_header(
        &pool,
        &flow,
        &id,
        &patch,
        Some(&["running"]),
        Some(matching_fence),
    )
    .await?
    .ok_or("matching stored header status updates")?;
    assert_eq!(
        updated,
        json!({
            "header": {"workflowName": flow, "runId": id, "status": "finished", "nested": {"replace": true}, "newField": 9},
            "lastSeq": 7, "startStateSeq": 2, "runToken": "write-token", "stateSeq": 5,
            "statePatchCount": 3, "statePatchBytes": 11, "stateBytes": null
        })
    );
    assert!(updated.get("resourceId").is_none());
    let (sql_status, timestamps_match): (String, bool) = sqlx::query_as(&format!(
        "SELECT status, \"updatedAt\" = \"updatedAtZ\" FROM {RUNS_TABLE} \
         WHERE workflow_name = $1 AND run_id = $2"
    ))
    .bind(&flow)
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(sql_status, "finished");
    assert!(timestamps_match);

    let other_header_after_fenced_update: Value = sqlx::query_scalar(
        "SELECT header FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(&other_flow)
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        other_header_after_fenced_update,
        json!({
            "workflowName": other_flow, "runId": id, "status": "other-running",
            "nested": {"keep": true}
        }),
        "updating ({flow}, {id}) must leave ({other_flow}, {id}) untouched"
    );

    let other = update_workflow_run_header(
        &pool,
        &other_flow,
        &id,
        &patch,
        Some(&["other-running"]),
        None,
    )
    .await?
    .ok_or("same run id under another workflow is independent")?;
    assert_eq!(other["header"]["workflowName"], other_flow);
    assert_eq!(other["header"]["status"], "finished");

    let missing_status_id = format!("{id}-missing-status");
    seed_run(&pool, &flow, &missing_status_id, None).await?;
    assert!(
        update_workflow_run_header(&pool, &flow, &missing_status_id, &patch, None, None)
            .await?
            .is_some()
    );
    assert_eq!(
        update_workflow_run_header(
            &pool,
            &flow,
            &missing_status_id,
            &patch,
            Some(&["running"]),
            None
        )
        .await?,
        None
    );

    let takeover =
        claim_run_ownership(&pool, &id, "owner-b", 60_000, true, Some(claim.generation)).await?;
    let newer = takeover
        .record
        .ok_or("forced takeover yields owner record")?;
    assert!(newer.generation > claim.generation);
    let stale_fence = RunWriteFence {
        run_id: &id,
        generation: claim.generation,
        owner_id: "owner-a",
    };
    assert!(matches!(
        update_workflow_run_header(&pool, &flow, &id, &patch, None, Some(stale_fence)).await,
        Err(WorkflowHeaderWriteError::Fence(_))
    ));
    cleanup(&pool, &id).await?;
    cleanup(&pool, &missing_status_id).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn valid_claim_for_another_run_never_mutates_the_target_header()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database("", |pool| async move {
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&pool).await?;
    let id = run_id();
    let sibling = format!("{id}-sibling");
    let flow = format!("{id}-flow");
    seed_run(&pool, &flow, &id, Some("running")).await?;
    seed_run(&pool, &flow, &sibling, Some("running")).await?;
    let claim = claim_run_ownership(&pool, &id, "owner-a", 60_000, false, Some(0)).await?;
    let claim = claim.record.ok_or("claim yields owner record")?;
    let fence = RunWriteFence {
        run_id: &id,
        generation: claim.generation,
        owner_id: "owner-a",
    };
    let patch = serde_json::from_value::<serde_json::Map<String, Value>>(
        json!({"status": "written-by-other-run-fence"}),
    )?;

    assert!(matches!(
        update_workflow_run_header(&pool, &flow, &sibling, &patch, None, Some(fence)).await,
        Err(WorkflowHeaderWriteError::Fence(
            WorkflowWriteFenceError::Conflict { run_id, .. }
        )) if run_id == sibling
    ));
    let sibling_header: Value = sqlx::query_scalar(
        "SELECT header FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(&flow)
    .bind(&sibling)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        sibling_header,
        json!({"workflowName": flow, "runId": sibling, "status": "running", "nested": {"keep": true}})
    );

    let updated = update_workflow_run_header(
        &pool,
        &flow,
        &id,
        &patch,
        Some(&["running"]),
        Some(fence),
    )
    .await?
    .ok_or("the same valid fence updates its own run")?;
    assert_eq!(updated["header"]["status"], json!("written-by-other-run-fence"));
    Ok(())
    }).await
}
