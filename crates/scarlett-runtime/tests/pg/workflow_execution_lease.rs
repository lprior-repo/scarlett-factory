use std::{error::Error, time::Duration};

use scarlett_runtime::pg::{
    workflow_execution_lease::{LeasedWorkflowRun, WorkflowLeaseRequest, with_workflow_run_lease},
    workflow_owner_leases::{claim_run_ownership, get_run_ownership},
    workflow_run_checkpoints::{
        WorkflowRunCheckpointError, WorkflowRunCheckpointRequest, write_workflow_run_checkpoint,
    },
    workflow_snapshot_compat::read_v2_workflow_run_detail,
    workflow_write_fence::WorkflowWriteFenceError,
};
use serde_json::{Map, json};
use tokio::time::{sleep, timeout};

#[path = "support/mod.rs"]
mod support;

const WORKFLOW: &str = "execution-lease-test";

fn request<'a>(run_id: &'a str, owner_id: &'a str) -> WorkflowLeaseRequest<'a> {
    WorkflowLeaseRequest {
        run_id,
        owner_id,
        lease_ttl_ms: Some(1000.0),
        force: false,
        back_off: false,
    }
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn a_workflow_renews_while_work_is_pending_then_releases_without_losing_its_write()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let id = format!("execution-lease-renew-{}", std::process::id());
    let value = json!({"status": "success", "context": {"result": {"output": 42}}});
    let settled = with_workflow_run_lease(&pool, request(&id, "driver"), async |fence| -> Result<_, Box<dyn Error>> {
        let initial = get_run_ownership(&pool, &id).await?.ok_or("run was claimed before execution")?;
        let blocked = with_workflow_run_lease(&pool, request(&id, "contender"), async |_| ()).await?;
        assert!(matches!(blocked, LeasedWorkflowRun::Contended(Some(owner)) if owner.generation == fence.generation));
        timeout(Duration::from_secs(3), async {
            loop {
                let current = get_run_ownership(&pool, &id).await?.ok_or("renewed run must still exist")?;
                if current.lease_expires_at > initial.lease_expires_at {
                    assert!(current.live);
                    assert_eq!(current.generation, fence.generation);
                    return Ok::<_, Box<dyn Error>>(());
                }
                sleep(Duration::from_millis(25)).await;
            }
        }).await??;
        let mut steps = Map::new();
        steps.insert("result".to_owned(), json!({"output": 42}));
        Ok(write_workflow_run_checkpoint(
            &pool,
            WorkflowRunCheckpointRequest {
                workflow_name: WORKFLOW,
                run_id: &id,
                resource_id: None,
                thread_id: None,
                header: &value,
                steps: &steps,
                state: None,
                state_base: None,
                state_patch: None,
                expected_status: None,
                fence: Some(fence),
            },
        ).await?.is_some())
    }).await?;
    let LeasedWorkflowRun::Settled(written) = settled else {
        return Err("workflow lease not acquired".into());
    };
    assert!(written?);
    let released = get_run_ownership(&pool, &id)
        .await?
        .ok_or("release retains the generation")?;
    assert_eq!(released.lease_expires_at, None);
    assert_eq!(
        read_v2_workflow_run_detail(&pool, WORKFLOW, &id)
            .await?
            .map(|detail| detail.snapshot),
        Some(json!({"status": "success", "context": {"result": {"output": 42}}, "value": {}}))
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn a_replaced_driver_cannot_overwrite_the_next_driver_or_release_its_lease()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let id = format!("execution-lease-takeover-{}", std::process::id());
    let current = json!({"status": "suspended", "context": {"step": {"payload": "winner"}}});
    let obsolete = json!({"status": "success", "context": {"step": {"output": "obsolete"}}});
    let outcome = with_workflow_run_lease(
        &pool,
        request(&id, "old"),
        async |fence| -> Result<_, Box<dyn Error>> {
            let takeover =
                claim_run_ownership(&pool, &id, "new", 30_000, true, Some(fence.generation))
                    .await?;
            assert!(takeover.acquired);
            let record = takeover.record.ok_or("the takeover returns its fence")?;
            let next = scarlett_runtime::pg::workflow_write_fence::RunWriteFence {
                run_id: &id,
                generation: record.generation,
                owner_id: "new",
            };
            let mut current_steps = Map::new();
            current_steps.insert("step".to_owned(), json!({"payload": "winner"}));
            assert!(
                write_workflow_run_checkpoint(
                    &pool,
                    WorkflowRunCheckpointRequest {
                        workflow_name: WORKFLOW,
                        run_id: &id,
                        resource_id: None,
                        thread_id: None,
                        header: &current,
                        steps: &current_steps,
                        state: None,
                        state_base: None,
                        state_patch: None,
                        expected_status: None,
                        fence: Some(next),
                    },
                )
                .await?
                .is_some()
            );
            let obsolete_steps = Map::new();
            let rejected = write_workflow_run_checkpoint(
                &pool,
                WorkflowRunCheckpointRequest {
                    workflow_name: WORKFLOW,
                    run_id: &id,
                    resource_id: None,
                    thread_id: None,
                    header: &obsolete,
                    steps: &obsolete_steps,
                    state: None,
                    state_base: None,
                    state_patch: None,
                    expected_status: None,
                    fence: Some(fence),
                },
            )
            .await;
            assert!(matches!(
                rejected,
                Err(WorkflowRunCheckpointError::Fence(
                    WorkflowWriteFenceError::Conflict { .. }
                ))
            ));
            Ok(record.generation)
        },
    )
    .await?;
    let LeasedWorkflowRun::Settled(generation) = outcome else {
        return Err("initial workflow lease not acquired".into());
    };
    let owner = get_run_ownership(&pool, &id)
        .await?
        .ok_or("the new driver remains the owner")?;
    assert!(owner.live);
    assert_eq!(owner.generation, generation?);
    assert_eq!(owner.owner_id, "new");
    assert_eq!(
        read_v2_workflow_run_detail(&pool, WORKFLOW, &id)
            .await?
            .map(|detail| detail.snapshot),
        Some(json!({
            "status": "suspended",
            "context": {"step": {"payload": "winner"}},
            "value": {}
        }))
    );
    Ok(())
}
