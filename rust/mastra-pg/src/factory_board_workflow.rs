use ::factory_board_workflow::RunStore;
use std::sync::atomic::{AtomicU64, Ordering};

use std::error::Error;

use mastra_contracts::factory_board_run::{FACTORY_BOARD_WORKFLOW_ID, RunState, board_run_id};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use thiserror::Error;

use crate::{
    WorkflowStorageVersion::V1,
    workflow_delete::{WorkflowDeleteError, delete_workflow_run_by_id},
    workflow_execution_lease::{LeasedWorkflowRun, WorkflowLeaseRequest, with_workflow_run_lease},
    workflow_legacy_snapshot::{
        PersistWorkflowSnapshot, WorkflowLegacySnapshotError, load_workflow_snapshot_v1,
        persist_workflow_snapshot,
    },
    workflow_owner_leases::WorkflowOwnerLeaseError,
    workflow_state_compat::{UpdateWorkflowState, WorkflowStateCompatError, update_workflow_state},
    workflow_write_fence::RunWriteFence,
};

const WORKFLOW: &str = FACTORY_BOARD_WORKFLOW_ID;
const SCHEMA: &str = "public";
const SUSPENDED: &str = "suspended";

#[derive(Debug, Error)]
pub enum FactoryBoardWorkflowError {
    #[error(transparent)]
    Delete(#[from] WorkflowDeleteError),
    #[error(transparent)]
    Lease(#[from] WorkflowOwnerLeaseError),
    #[error(transparent)]
    Snapshot(#[from] WorkflowLegacySnapshotError),
    #[error(transparent)]
    State(#[from] WorkflowStateCompatError),
    #[error(transparent)]
    Decode(#[from] serde_json::Error),
    #[error("another driver owns this board workflow run")]
    Contended,
    #[error("the board workflow run already exists")]
    AlreadyExists,
    #[error("the board workflow run is not suspended")]
    NotSuspended,
    #[error("the stored board workflow does not have a usable phase step")]
    InvalidPhase,
    #[error("the board input could not be applied")]
    Apply(#[source] Box<dyn Error + Send + Sync>),
}

pub struct FactoryBoardWorkflow<'a> {
    pool: &'a PgPool,
}

impl<'a> FactoryBoardWorkflow<'a> {
    pub fn new(pool: &'a PgPool) -> Self {
        Self { pool }
    }

    /// Create a missing card run and suspend before applying any input.
    /// Each drive attempt supplies a distinct ownership ID.
    pub async fn start_if_missing(
        &self,
        work_item_id: &str,
        owner_id: &str,
        input: &RunState,
        now_ms: impl Fn() -> u64,
    ) -> Result<Value, FactoryBoardWorkflowError> {
        let run_id = board_run_id(work_item_id);
        let run =
            with_workflow_run_lease(self.pool, lease_request(&run_id, owner_id), async |fence| {
                let phase = suspended_phase(input, 1, now_ms(), None, &now_ms);
                let snapshot = initial_snapshot(&run_id, input, phase, now_ms());
                let written = persist_workflow_snapshot(
                    self.pool,
                    SCHEMA,
                    PersistWorkflowSnapshot {
                        workflow_name: WORKFLOW,
                        run_id: &run_id,
                        resource_id: None,
                        snapshot: &snapshot,
                        created_at: None,
                        updated_at: None,
                        expected_status: Some(Vec::new()),
                    },
                    Some(fence),
                )
                .await?;
                if !written {
                    return Err(FactoryBoardWorkflowError::AlreadyExists);
                }
                suspended_result(snapshot)
            })
            .await?;
        settled(run)
    }

    /// Apply one locally registered input and loop back to a fresh phase suspension. A missing
    /// registration (`None`) leaves the card state unchanged. The same fence covers caller effects
    /// and the snapshot write; the callback must carry it into any related durable workflow writes.
    pub async fn resume(
        &self,
        work_item_id: &str,
        owner_id: &str,
        input_id: &str,
        now_ms: impl Fn() -> u64,
        apply: impl for<'f> AsyncFnOnce(
            &str,
            &str,
            &RunState,
            RunWriteFence<'f>,
        ) -> Result<Option<RunState>, FactoryBoardWorkflowError>,
    ) -> Result<Value, FactoryBoardWorkflowError> {
        let run_id = board_run_id(work_item_id);
        let run =
            with_workflow_run_lease(self.pool, lease_request(&run_id, owner_id), async |fence| {
                let snapshot = self
                    .load_by_run_id(&run_id)
                    .await?
                    .ok_or(FactoryBoardWorkflowError::NotSuspended)?;
                let (current, iteration) = phase_to_resume(&snapshot)?;
                let resumed_at = now_ms();
                let next = apply(input_id, work_item_id, &current, fence).await?;
                let phase = suspended_phase(
                    next.as_ref().unwrap_or(&current),
                    iteration,
                    now_ms(),
                    Some(resumed_at),
                    &now_ms,
                );
                let snapshot =
                    persist_resumed(self.pool, &run_id, snapshot, phase, now_ms(), fence).await?;
                suspended_result(snapshot)
            })
            .await?;
        settled(run)
    }

    pub async fn load(
        &self,
        work_item_id: &str,
    ) -> Result<Option<Value>, FactoryBoardWorkflowError> {
        self.load_by_run_id(&board_run_id(work_item_id)).await
    }

    async fn load_by_run_id(
        &self,
        run_id: &str,
    ) -> Result<Option<Value>, FactoryBoardWorkflowError> {
        Ok(load_workflow_snapshot_v1(self.pool, SCHEMA, WORKFLOW, run_id).await?)
    }

    /// Delete the card run only after taking its lease, so deletion cannot race another drive.
    pub async fn delete(
        &self,
        work_item_id: &str,
        owner_id: &str,
    ) -> Result<(), FactoryBoardWorkflowError> {
        let run_id = board_run_id(work_item_id);
        let run =
            with_workflow_run_lease(self.pool, lease_request(&run_id, owner_id), async |fence| {
                Ok(
                    delete_workflow_run_by_id(self.pool, WORKFLOW, &run_id, Some(V1), Some(fence))
                        .await?,
                )
            })
            .await?;
        settled(run)
    }
}

fn lease_request<'a>(run_id: &'a str, owner_id: &'a str) -> WorkflowLeaseRequest<'a> {
    WorkflowLeaseRequest {
        run_id,
        owner_id,
        lease_ttl_ms: None,
        force: false,
        back_off: false,
    }
}

fn settled<T>(
    run: LeasedWorkflowRun<Result<T, FactoryBoardWorkflowError>>,
) -> Result<T, FactoryBoardWorkflowError> {
    match run {
        LeasedWorkflowRun::Settled(result) => result,
        LeasedWorkflowRun::Contended(_) => Err(FactoryBoardWorkflowError::Contended),
    }
}

fn phase_to_resume(snapshot: &Value) -> Result<(RunState, u64), FactoryBoardWorkflowError> {
    if snapshot.get("status").and_then(Value::as_str) != Some(SUSPENDED) {
        return Err(FactoryBoardWorkflowError::NotSuspended);
    }
    let phase = snapshot
        .pointer("/context/phase")
        .ok_or(FactoryBoardWorkflowError::InvalidPhase)?;
    let payload = phase
        .get("payload")
        .ok_or(FactoryBoardWorkflowError::InvalidPhase)?;
    let iteration = phase
        .pointer("/metadata/iterationCount")
        .and_then(Value::as_u64)
        .and_then(|count| count.checked_add(1))
        .ok_or(FactoryBoardWorkflowError::InvalidPhase)?;
    Ok((RunState::deserialize(payload)?, iteration))
}

fn suspended_phase(
    payload: &RunState,
    iteration: u64,
    started_at: u64,
    resumed_at: Option<u64>,
    now_ms: &impl Fn() -> u64,
) -> Value {
    let mut phase = json!({
        "status": SUSPENDED,
        "payload": payload,
        "startedAt": started_at,
        "suspendedAt": now_ms(),
        "suspendPayload": {},
        "metadata": { "iterationCount": iteration },
    });
    if let (Value::Object(fields), Some(resumed_at)) = (&mut phase, resumed_at) {
        fields.insert("resumedAt".to_owned(), Value::from(resumed_at));
    }
    phase
}

fn initial_snapshot(run_id: &str, input: &RunState, phase: Value, timestamp: u64) -> Value {
    json!({
        "runId": run_id, "status": SUSPENDED, "value": {},
        "context": { "input": input, "phase": phase },
        "activePaths": [0], "activeStepsPath": {}, "stepExecutionPath": [],
        "serializedStepGraph": [{
            "type": "loop", "loopType": "dountil",
            "step": { "type": "step", "step": { "id": "phase", "canSuspend": true } },
            "serializedCondition": { "id": "phase-condition", "fn": "async () => false" },
        }],
        "suspendedPaths": { "phase": [0] }, "resumeLabels": {}, "waitingPaths": {},
        "requestContext": {}, "tracingContext": {}, "timestamp": timestamp,
    })
}

async fn persist_resumed(
    pool: &PgPool,
    run_id: &str,
    snapshot: Value,
    next: Value,
    timestamp: u64,
    fence: RunWriteFence<'_>,
) -> Result<Value, FactoryBoardWorkflowError> {
    let Value::Object(mut snapshot) = snapshot else {
        return Err(FactoryBoardWorkflowError::InvalidPhase);
    };
    let Some(Value::Object(mut context)) = snapshot.remove("context") else {
        return Err(FactoryBoardWorkflowError::InvalidPhase);
    };
    context.insert("phase".to_owned(), next);
    let patch = serde_json::Map::from_iter([
        ("context".to_owned(), Value::Object(context)),
        ("timestamp".to_owned(), Value::from(timestamp)),
    ]);
    let expected_status = [SUSPENDED.to_owned()];
    update_workflow_state(
        pool,
        SCHEMA,
        UpdateWorkflowState {
            workflow_name: WORKFLOW,
            run_id,
            patch: &patch,
            expected_status: Some(&expected_status),
            storage_version: Some(V1),
        },
        Some(fence),
    )
    .await?
    .ok_or(FactoryBoardWorkflowError::NotSuspended)
}

fn suspended_result(snapshot: Value) -> Result<Value, FactoryBoardWorkflowError> {
    let Value::Object(mut snapshot) = snapshot else {
        return Err(FactoryBoardWorkflowError::InvalidPhase);
    };
    let steps = snapshot
        .remove("context")
        .ok_or(FactoryBoardWorkflowError::InvalidPhase)?;
    let input = steps
        .get("input")
        .ok_or(FactoryBoardWorkflowError::InvalidPhase)?;
    let run_id = snapshot
        .remove("runId")
        .ok_or(FactoryBoardWorkflowError::InvalidPhase)?;
    Ok(json!({
        "runId": run_id, "status": SUSPENDED, "steps": steps, "input": input,
        "stepExecutionPath": [], "suspended": [["phase"]], "suspendPayload": { "phase": {} },
    }))
}

pub struct WorkflowRunStore<'a> {
    workflow: &'a FactoryBoardWorkflow<'a>,
    owner_id: &'a str,
    clock: &'a AtomicU64,
    input_counter: &'a AtomicU64,
}

impl<'a> WorkflowRunStore<'a> {
    pub fn new(
        workflow: &'a FactoryBoardWorkflow<'a>,
        owner_id: &'a str,
        clock: &'a AtomicU64,
        input_counter: &'a AtomicU64,
    ) -> Self {
        Self {
            workflow,
            owner_id,
            clock,
            input_counter,
        }
    }

    fn now(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::SeqCst)
    }
}

fn run_item(run_id: &str) -> Result<&str, String> {
    run_id
        .strip_prefix("factory-board:")
        .ok_or_else(|| format!("run id is not a board run: {run_id}"))
}

fn block_on_async<F>(future: F) -> F::Output
where
    F: Future,
{
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(future))
}

impl RunStore for WorkflowRunStore<'_> {
    fn get(&self, run_id: &str) -> Result<Option<Value>, String> {
        let item = run_item(run_id)?;
        let snapshot =
            block_on_async(self.workflow.load(item)).map_err(|e| e.to_string())?;
        Ok(snapshot.and_then(|snapshot| {
            snapshot
                .pointer("/context/phase/payload")
                .cloned()
        }))
    }

    fn put(&self, run_id: &str, payload: Value) -> Result<(), String> {
        let item = run_item(run_id)?;
        let state = RunState::deserialize(&payload).map_err(|e| e.to_string())?;
        block_on_async(async {
            match self.workflow.load(item).await.map_err(|e| e.to_string())? {
                None => {
                    self.workflow
                        .start_if_missing(item, self.owner_id, &state, || self.now())
                        .await
                        .map_err(|e| e.to_string())?;
                }
                Some(_) => {
                    let input_id = format!(
                        "board-input-{}",
                        self.input_counter.fetch_add(1, Ordering::SeqCst)
                    );
                    self.workflow
                        .resume(
                            item,
                            self.owner_id,
                            &input_id,
                            || self.now(),
                            async move |_, _, _, _| Ok(Some(state)),
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                }
            }
            Ok(())
        })
    }

    fn delete(&self, run_id: &str) -> Result<(), String> {
        let item = run_item(run_id)?;
        block_on_async(self.workflow.delete(item, self.owner_id)).map_err(|e| e.to_string())
    }
}
