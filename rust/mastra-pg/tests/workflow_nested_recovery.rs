use std::{error::Error, sync::Arc};

use mastra_pg::{
    WorkflowStorageVersion::{V1, V2},
    workflow_header_status::load_workflow_run_status,
    workflow_legacy_snapshot::{
        PersistWorkflowSnapshot, load_workflow_snapshot_v1, persist_workflow_snapshot,
    },
    workflow_nested_recovery::{
        NestedRunCandidate, NestedRunRecoveryError, NestedRunRecoveryOutcome::*,
        recover_nested_runs,
    },
    workflow_owner_leases::claim_run_ownership,
    workflow_schema::initialize_public_workflow_schema,
};
use serde_json::{Value, json};
use sqlx::PgPool;

mod support;

fn candidate(flow: &str, run_id: &str, parent_flow: &str, parent_id: &str) -> NestedRunCandidate {
    NestedRunCandidate {
        workflow_name: flow.into(),
        run_id: run_id.into(),
        snapshot: json!({"status":"running", "parentWorkflow":{"workflowId":parent_flow,"runId":parent_id}}),
    }
}

async fn seed_v2(pool: &PgPool, flow: &str, run_id: &str, status: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO public.mastra_workflow_runs
        (workflow_name, run_id, status, header, "lastSeq", "startStateSeq", "stateShared",
         "stateSeq", "statePatchCount", "statePatchBytes", "runToken", "createdAt", "updatedAt")
        VALUES ($1, $2, $3, $4, 0, 0, false, 0, 0, 0, 'recovery-fixture', now(), now())"#,
    )
    .bind(flow)
    .bind(run_id)
    .bind(status)
    .bind(json!({"status": status, "other": {"keep": [1, 2, 3]}}))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_v1(
    pool: &PgPool,
    flow: &str,
    run_id: &str,
    snapshot: &Value,
) -> Result<(), Box<dyn Error>> {
    assert!(
        persist_workflow_snapshot(
            pool,
            "public",
            PersistWorkflowSnapshot {
                workflow_name: flow,
                run_id,
                resource_id: None,
                snapshot,
                created_at: None,
                updated_at: None,
                expected_status: None,
            },
            None
        )
        .await?
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn terminal_parent_cancels_only_child_with_unchanged_status_and_no_live_driver()
-> Result<(), Box<dyn Error>> {
    // Given two distinct parent workflows with the same run ID and children in several states.
    let pool = support::pool().await?;
    initialize_public_workflow_schema(&pool).await?;
    let children = "nested-v2-children";
    let finished = "nested-v2-finished-parent";
    let active = "nested-v2-active-parent";
    let seeded = [
        (finished, "parent", "success"),
        (active, "parent", "running"),
        (children, "nested-v2-cancel", "running"),
        (children, "nested-v2-live", "running"),
        (children, "nested-v2-raced", "suspended"),
        (children, "nested-v2-skip", "running"),
    ];
    for (flow, id, _) in seeded {
        sqlx::query("DELETE FROM public.mastra_workflow_runs WHERE workflow_name=$1 AND run_id=$2")
            .bind(flow)
            .bind(id)
            .execute(&pool)
            .await?;
        sqlx::query("DELETE FROM public.mastra_workflow_run_owners WHERE \"runId\"=$1")
            .bind(id)
            .execute(&pool)
            .await?;
    }
    for (flow, id, status) in seeded {
        seed_v2(&pool, flow, id, status).await?;
    }
    assert!(
        claim_run_ownership(&pool, "nested-v2-live", "driver", 60_000, false, None)
            .await?
            .acquired
    );
    // When recovery processes its earlier list, stale and contended cancellation must not write.
    let decisions = recover_nested_runs(
        &pool,
        Some(V2),
        "recovery",
        &[
            candidate(children, "nested-v2-cancel", finished, "parent"),
            candidate(children, "nested-v2-live", finished, "parent"),
            candidate(children, "nested-v2-raced", finished, "parent"),
            candidate(children, "nested-v2-skip", active, "parent"),
        ],
    )
    .await
    .into_iter()
    .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        decisions,
        [Cancelled, LiveDriver, StatusChangedOrMissing, Skip]
    );
    for (id, status) in [
        ("nested-v2-cancel", "canceled"),
        ("nested-v2-live", "running"),
        ("nested-v2-raced", "suspended"),
        ("nested-v2-skip", "running"),
    ] {
        assert_eq!(
            load_workflow_run_status(&pool, children, id)
                .await?
                .as_deref(),
            Some(status)
        );
    }
    let header: Value = sqlx::query_scalar(
        "SELECT header FROM public.mastra_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(children)
    .bind("nested-v2-cancel")
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        header,
        json!({"status":"canceled","other":{"keep":[1,2,3]}})
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn a_failed_parent_lookup_does_not_block_unrelated_legacy_children()
-> Result<(), Box<dyn Error>> {
    // Given a failing parent lookup, a missing parent, and readable legacy snapshots.
    let pool = support::pool().await?;
    initialize_public_workflow_schema(&pool).await?;
    let parents = "nested-v1-parents";
    let children = "nested-v1-children";
    seed_v1(
        &pool,
        parents,
        "finished",
        &json!({"status":"failed","context":{}}),
    )
    .await?;
    seed_v1(
        &pool,
        parents,
        "paused-for-child",
        &json!({"status":"suspended","context":{}}),
    )
    .await?;
    seed_v1(
        &pool,
        children,
        "nested-v1-cancel",
        &json!({"status":"running","context":{"work":1}}),
    )
    .await?;
    let decisions = recover_nested_runs(
        &pool,
        Some(V1),
        "recovery",
        &[
            candidate(children, "nested-v1-error-first", parents, "bad\0id"),
            candidate(children, "nested-v1-error-second", parents, "bad\0id"),
            candidate(children, "nested-v1-missing", parents, "missing"),
            candidate(children, "nested-v1-suspended", parents, "paused-for-child"),
            candidate(children, "nested-v1-cancel", parents, "finished"),
        ],
    )
    .await;
    let [
        Err(NestedRunRecoveryError::ParentStatus(first)),
        Err(NestedRunRecoveryError::ParentStatus(second)),
        Ok(Restart),
        Ok(Restart),
        Ok(Cancelled),
    ] = decisions.as_slice()
    else {
        return Err(format!("unexpected recovery outcomes: {decisions:?}").into());
    };
    assert!(
        Arc::ptr_eq(first, second),
        "one failed lookup is cached for siblings"
    );
    assert_eq!(
        load_workflow_snapshot_v1(&pool, "public", children, "nested-v1-cancel").await?,
        Some(json!({"status":"canceled","context":{"work":1}}))
    );
    Ok(())
}
