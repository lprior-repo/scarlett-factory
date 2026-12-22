use std::{error::Error, sync::Arc};

use scarlett_runtime::pg::{
    workflow_lifecycle::{WorkflowRunResourceScope, load_v2_workflow_run_status},
    workflow_nested_recovery::{
        NestedRunCandidate, NestedRunRecoveryError, NestedRunRecoveryOutcome::*,
        recover_nested_runs,
    },
    workflow_owner_leases::claim_run_ownership,
    workflow_run_checkpoints::{WorkflowRunCheckpointRequest, write_workflow_run_checkpoint},
    workflow_schema::initialize_public_workflow_schema,
    workflow_snapshot_compat::read_v2_workflow_run_detail,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

#[path = "support/mod.rs"]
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
        r#"INSERT INTO public.scarlett_workflow_runs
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

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn terminal_parent_cancels_only_child_with_unchanged_status_and_no_live_driver()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        initialize_public_workflow_schema(&pool).await?;
        let children = "nested-v2-children";
        let finished = "nested-v2-finished-parent";
        let active = "nested-v2-active-parent";
        for (flow, id, status) in [
            (finished, "parent", "success"),
            (active, "parent", "running"),
            (children, "live", "running"),
            (children, "raced", "suspended"),
            (children, "skip", "running"),
        ] {
            seed_v2(&pool, flow, id, status).await?;
        }
        let cancel_state = json!({"keep":"state"});
        let cancel_step = json!({"status":"success","output":7});
        let cancel_header = json!({"status":"running","other":{"keep":[1,2,3]}});
        let cancel_steps = Map::from_iter([("step".to_owned(), cancel_step.clone())]);
        write_workflow_run_checkpoint(
            &pool,
            WorkflowRunCheckpointRequest {
                workflow_name: children,
                run_id: "cancel",
                resource_id: None,
                thread_id: None,
                header: &cancel_header,
                steps: &cancel_steps,
                state: Some(&cancel_state),
                state_base: None,
                state_patch: None,
                expected_status: None,
                fence: None,
            },
        )
        .await?
        .ok_or("cancel child checkpoint missing")?;
        assert!(
            claim_run_ownership(&pool, "live", "driver", 60_000, false, None)
                .await?
                .acquired
        );
        let decisions = recover_nested_runs(
            &pool,
            "recovery",
            &[
                candidate(children, "cancel", finished, "parent"),
                candidate(children, "live", finished, "parent"),
                candidate(children, "raced", finished, "parent"),
                candidate(children, "skip", active, "parent"),
                candidate(children, "missing", finished, "parent"),
            ],
        )
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(
            decisions,
            [
                Cancelled,
                LiveDriver,
                StatusChangedOrMissing,
                Skip,
                StatusChangedOrMissing
            ]
        );
        for (id, status) in [
            ("cancel", Some("canceled")),
            ("live", Some("running")),
            ("raced", Some("suspended")),
            ("skip", Some("running")),
            ("missing", None),
        ] {
            assert_eq!(
                load_v2_workflow_run_status(
                    &pool,
                    children,
                    id,
                    WorkflowRunResourceScope::Unscoped
                )
                .await?
                .as_deref(),
                status
            );
        }
        let header: Value = sqlx::query_scalar(
            "SELECT header FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
        )
        .bind(children)
        .bind("cancel")
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            header,
            json!({"status":"canceled","other":{"keep":[1,2,3]}})
        );
        let canceled = read_v2_workflow_run_detail(&pool, children, "cancel")
            .await?
            .ok_or("canceled native child detail missing")?;
        assert_eq!(
            canceled.snapshot,
            json!({
                "status":"canceled",
                "other":{"keep":[1,2,3]},
                "context":{"step":cancel_step},
                "value":cancel_state
            })
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn a_failed_parent_lookup_does_not_block_unrelated_native_children()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        initialize_public_workflow_schema(&pool).await?;
        sqlx::query("DROP TABLE public.scarlett_workflow_snapshot")
            .execute(&pool)
            .await?;
        let parents = "recovery-parents";
        let children = "recovery-children";
        seed_v2(&pool, parents, "finished", "failed").await?;
        seed_v2(&pool, parents, "paused-for-child", "suspended").await?;
        seed_v2(&pool, children, "cancel", "running").await?;
        let decisions = recover_nested_runs(
            &pool,
            "recovery",
            &[
                candidate(children, "error-first", parents, "bad\0id"),
                candidate(children, "error-second", parents, "bad\0id"),
                candidate(children, "missing", parents, "missing"),
                candidate(children, "suspended", parents, "paused-for-child"),
                candidate(children, "cancel", parents, "finished"),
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
            load_v2_workflow_run_status(
                &pool,
                children,
                "cancel",
                WorkflowRunResourceScope::Unscoped
            )
            .await?
            .as_deref(),
            Some("canceled")
        );
        Ok(())
    })
    .await
}
