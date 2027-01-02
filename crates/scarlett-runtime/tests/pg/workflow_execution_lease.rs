use std::{
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use scarlett_runtime::pg::{
    workflow_execution_lease::{
        LeasedWorkflowRun, WorkflowLeaseRequest, with_cancelable_workflow_run_lease,
        with_workflow_run_lease,
    },
    workflow_owner_leases::{claim_run_ownership, get_run_ownership},
    workflow_run_checkpoints::{
        WorkflowRunCheckpointError, WorkflowRunCheckpointRequest, write_workflow_run_checkpoint,
    },
    workflow_snapshot_compat::read_v2_workflow_run_detail,
    workflow_write_fence::WorkflowWriteFenceError,
};
use serde_json::{Map, json};
use tokio::{
    sync::Notify,
    time::{sleep, timeout},
};

#[path = "support/mod.rs"]
mod support;

const WORKFLOW: &str = "execution-lease-test";

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn cancelable_lease_drops_pending_callback_after_takeover() -> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let id = format!("execution-lease-cancel-{}", std::process::id());
    let started = Arc::new(Notify::new());
    let dropped = Arc::new(AtomicBool::new(false));
    let worker_started = started.clone();
    let worker_dropped = dropped.clone();
    let worker_pool = pool.clone();
    let worker_id = id.clone();
    let worker = tokio::spawn(async move {
        with_cancelable_workflow_run_lease(
            &worker_pool,
            WorkflowLeaseRequest {
                run_id: &worker_id,
                owner_id: "old",
                lease_ttl_ms: Some(1000.0),
                force: false,
                back_off: false,
            },
            async move |_| {
                struct DropFlag(Arc<AtomicBool>);
                impl Drop for DropFlag {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _flag = DropFlag(worker_dropped);
                worker_started.notify_one();
                std::future::pending::<()>().await;
            },
        )
        .await
    });
    timeout(Duration::from_secs(5), started.notified())
        .await
        .map_err(|_| "callback did not start before takeover timeout")?;
    let old = get_run_ownership(&pool, &id)
        .await?
        .ok_or("old claim missing")?;
    let takeover =
        claim_run_ownership(&pool, &id, "new", 60_000, true, Some(old.generation)).await?;
    assert!(takeover.acquired);
    let winner = takeover.record.ok_or("takeover missing record")?;
    let outcome = timeout(Duration::from_secs(5), worker)
        .await
        .map_err(|_| "cancelable lease worker did not stop after takeover")???;
    assert!(matches!(outcome, LeasedWorkflowRun::LostOwnership(None)));
    assert!(dropped.load(Ordering::SeqCst));
    let current = get_run_ownership(&pool, &id)
        .await?
        .ok_or("winner missing")?;
    assert_eq!(current.generation, winner.generation);
    assert_eq!(current.owner_id, "new");
    assert!(current.live);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn a_callback_finishing_with_an_expired_lease_cannot_settle() -> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let id = format!("execution-lease-expired-{}", std::process::id());
    let outcome = with_workflow_run_lease(
        &pool,
        WorkflowLeaseRequest {
            lease_ttl_ms: Some(60_000.0),
            ..request(&id, "driver")
        },
        async |fence| {
            sqlx::query(
                r#"UPDATE public.scarlett_workflow_run_owners SET "leaseExpiresAt" = 1
                   WHERE "runId" = $1 AND generation = $2 AND "ownerId" = $3"#,
            )
            .bind(fence.run_id)
            .bind(fence.generation)
            .bind(fence.owner_id)
            .execute(&pool)
            .await
            .map(|updated| (fence.generation, updated.rows_affected()))
        },
    )
    .await?;
    let LeasedWorkflowRun::LostOwnership(callback) = outcome else {
        return Err("a callback finishing after expiry must report loss".into());
    };
    let (generation, expired_rows) = callback?;
    assert_eq!(expired_rows, 1);
    let owner = get_run_ownership(&pool, &id)
        .await?
        .ok_or("expired owner record must remain")?;
    assert_eq!(owner.generation, generation);
    assert_eq!(owner.owner_id, "driver");
    assert_eq!(owner.lease_expires_at, Some(1));
    assert!(!owner.live);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn a_release_database_error_is_not_successful_settlement() -> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let id = format!("execution-lease-release-error-{}", std::process::id());
    let outcome = with_workflow_run_lease(
        &pool,
        WorkflowLeaseRequest {
            lease_ttl_ms: Some(60_000.0),
            ..request(&id, "driver")
        },
        async |_| pool.close().await,
    )
    .await;
    assert!(
        pool.is_closed(),
        "callback must have completed before release"
    );
    let error = outcome.expect_err("database error must not be reported as settlement");
    assert!(matches!(
        error
            .source()
            .and_then(|source| source.downcast_ref::<sqlx::Error>()),
        Some(sqlx::Error::PoolClosed)
    ));
    Ok(())
}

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
                project_id: Some("project-a"),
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
                        project_id: Some("project-a"),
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
                    project_id: Some("project-a"),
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
            sleep(Duration::from_millis(500)).await;
            Ok(record.generation)
        },
    )
    .await?;
    let LeasedWorkflowRun::LostOwnership(generation) = outcome else {
        return Err("completed workflow must report that it lost ownership".into());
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
