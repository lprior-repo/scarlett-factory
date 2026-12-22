use std::{
    error::Error,
    sync::atomic::{AtomicU64, Ordering},
};

use scarlett_core::board_workflow::RunStore;
use scarlett_core::contracts::factory_board_run::{
    FACTORY_BOARD_WORKFLOW_ID, RunState, board_run_id,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;

use crate::pg::{
    workflow_execution_lease::{LeasedWorkflowRun, WorkflowLeaseRequest, with_workflow_run_lease},
    workflow_lifecycle::{WorkflowLifecycleError, delete_claimed_v2_workflow_run},
    workflow_owner_leases::WorkflowOwnerLeaseError,
    workflow_run_checkpoints::{
        WorkflowRunCheckpointError, WorkflowRunCheckpointRequest, lock_workflow_run_checkpoint,
        write_workflow_run_checkpoint_in_tx,
    },
    workflow_snapshot_compat::{
        WorkflowRunDetailError, read_v2_workflow_run_detail, read_v2_workflow_run_detail_in_tx,
    },
    workflow_state_reads::begin_read_snapshot,
    workflow_write_fence::RunWriteFence,
};

const WORKFLOW: &str = FACTORY_BOARD_WORKFLOW_ID;
const SUSPENDED: &str = "suspended";

#[derive(Debug, Error)]
pub enum FactoryBoardWorkflowError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Lease(#[from] WorkflowOwnerLeaseError),
    #[error(transparent)]
    Checkpoint(#[from] WorkflowRunCheckpointError),
    #[error(transparent)]
    Detail(#[from] WorkflowRunDetailError),
    #[error(transparent)]
    Lifecycle(#[from] WorkflowLifecycleError),
    #[error(transparent)]
    Decode(#[from] serde_json::Error),
    #[error("another driver owns this board workflow run")]
    Contended,
    #[error("this driver lost its ownership of the board workflow run before it finished")]
    OwnershipLost,
    #[error("the board workflow run already exists")]
    AlreadyExists,
    #[error("the board workflow run is not suspended")]
    NotSuspended,
    #[error("the board workflow run cannot be modified because its state is shared")]
    SharedState,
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
                let header = initial_header(&run_id, now_ms());
                let steps = Map::from_iter([
                    ("input".to_owned(), json!(input)),
                    ("phase".to_owned(), phase),
                ]);
                let mut tx = self.pool.begin().await?;
                let result = checkpoint_result(
                    &mut tx,
                    WorkflowRunCheckpointRequest {
                        workflow_name: WORKFLOW,
                        run_id: &run_id,
                        resource_id: None,
                        thread_id: None,
                        header: &header,
                        steps: &steps,
                        state: None,
                        state_base: None,
                        state_patch: None,
                        expected_status: Some(&[]),
                        fence: Some(fence),
                    },
                )
                .await?
                .ok_or(FactoryBoardWorkflowError::AlreadyExists)?;
                tx.commit().await?;
                Ok(result)
            })
            .await?;
        settled(run)
    }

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
                let stored = read_to_resume(self.pool, &run_id).await?;
                let (current, iteration) = phase_to_resume(&stored.snapshot)?;
                let resumed_at = now_ms();
                let next = apply(input_id, work_item_id, &current, fence).await?;
                let phase = suspended_phase(
                    next.as_ref().unwrap_or(&current),
                    iteration,
                    now_ms(),
                    Some(resumed_at),
                    &now_ms,
                );
                persist_resumed(self.pool, stored, phase, now_ms(), fence).await
            })
            .await?;
        settled(run)
    }

    pub async fn load(
        &self,
        work_item_id: &str,
    ) -> Result<Option<Value>, FactoryBoardWorkflowError> {
        let run_id = board_run_id(work_item_id);
        Ok(read_v2_workflow_run_detail(self.pool, WORKFLOW, &run_id)
            .await?
            .map(|run| run.snapshot))
    }

    pub async fn delete(
        &self,
        work_item_id: &str,
        owner_id: &str,
    ) -> Result<(), FactoryBoardWorkflowError> {
        let run_id = board_run_id(work_item_id);
        let run =
            with_workflow_run_lease(self.pool, lease_request(&run_id, owner_id), async |fence| {
                delete_run(self.pool, fence).await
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
        // The callback's own failure explains the outcome better; a success never survives a
        // lost lease.
        LeasedWorkflowRun::LostOwnership(Err(error)) => Err(error),
        LeasedWorkflowRun::LostOwnership(Ok(_)) => Err(FactoryBoardWorkflowError::OwnershipLost),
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

fn initial_header(run_id: &str, timestamp: u64) -> Value {
    json!({
        "runId": run_id, "status": SUSPENDED,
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

#[derive(PartialEq, Eq)]
struct BoardRunRevision {
    run_token: String,
    row_version: String,
}

struct BoardRunRow {
    status: String,
    revision: BoardRunRevision,
    thread_id: Option<String>,
    shared: bool,
}

impl BoardRunRow {
    fn require_unshared(&self) -> Result<(), FactoryBoardWorkflowError> {
        if self.shared {
            return Err(FactoryBoardWorkflowError::SharedState);
        }
        Ok(())
    }
}

struct BoardResume {
    revision: BoardRunRevision,
    snapshot: Value,
}

async fn board_run_row(
    tx: &mut Transaction<'_, Postgres>,
    run_id: &str,
    lock: bool,
) -> Result<Option<BoardRunRow>, FactoryBoardWorkflowError> {
    macro_rules! select_run {
        ($suffix:literal) => {
            concat!(
                r#"SELECT r.status, r."runToken", r.xmin::text AS revision, r."threadId",
                          r."stateShared" OR EXISTS (
                              SELECT 1 FROM public.scarlett_workflow_run_entries e
                              WHERE e.kind = 'state-base'
                                AND ((e.payload ->> 'workflowName', e.payload ->> 'runId') = ($1, $2)
                                  OR (e.workflow_name, e.run_id) = ($1, $2))
                          ) AS shared
                   FROM public.scarlett_workflow_runs r WHERE r.workflow_name = $1 AND r.run_id = $2"#,
                $suffix,
            )
        };
    }
    let sql = if lock {
        select_run!(" FOR UPDATE OF r")
    } else {
        select_run!("")
    };
    let row = sqlx::query(sql)
        .bind(WORKFLOW)
        .bind(run_id)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(BoardRunRow {
        status: row.try_get("status")?,
        revision: BoardRunRevision {
            run_token: row.try_get("runToken")?,
            row_version: row.try_get("revision")?,
        },
        thread_id: row.try_get("threadId")?,
        shared: row.try_get("shared")?,
    }))
}

async fn read_to_resume(
    pool: &PgPool,
    run_id: &str,
) -> Result<BoardResume, FactoryBoardWorkflowError> {
    let mut tx = begin_read_snapshot(pool).await?;
    let row = board_run_row(&mut tx, run_id, false)
        .await?
        .filter(|row| row.status == SUSPENDED)
        .ok_or(FactoryBoardWorkflowError::NotSuspended)?;
    row.require_unshared()?;
    let run = read_v2_workflow_run_detail_in_tx(&mut tx, WORKFLOW, run_id)
        .await?
        .ok_or(FactoryBoardWorkflowError::NotSuspended)?;
    tx.commit().await?;
    Ok(BoardResume {
        revision: row.revision,
        snapshot: run.snapshot,
    })
}

async fn persist_resumed(
    pool: &PgPool,
    stored: BoardResume,
    next: Value,
    timestamp: u64,
    fence: RunWriteFence<'_>,
) -> Result<Value, FactoryBoardWorkflowError> {
    let Value::Object(mut header) = stored.snapshot else {
        return Err(FactoryBoardWorkflowError::InvalidPhase);
    };
    let Some(Value::Object(mut steps)) = header.remove("context") else {
        return Err(FactoryBoardWorkflowError::InvalidPhase);
    };
    let state = header.remove("value");
    header.insert("timestamp".to_owned(), Value::from(timestamp));
    steps.insert("phase".to_owned(), next);
    let header = Value::Object(header);
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await?;
    lock_workflow_run_checkpoint(&mut tx, WORKFLOW, fence.run_id, Some(fence)).await?;
    let row = board_run_row(&mut tx, fence.run_id, true)
        .await?
        .filter(|row| row.status == SUSPENDED)
        .ok_or(FactoryBoardWorkflowError::NotSuspended)?;
    row.require_unshared()?;
    if row.revision != stored.revision {
        return Err(FactoryBoardWorkflowError::NotSuspended);
    }
    let expected_status = [SUSPENDED.to_owned()];
    let result = checkpoint_result(
        &mut tx,
        WorkflowRunCheckpointRequest {
            workflow_name: WORKFLOW,
            run_id: fence.run_id,
            resource_id: None,
            thread_id: row.thread_id.as_deref(),
            header: &header,
            steps: &steps,
            state: state.as_ref(),
            state_base: None,
            state_patch: None,
            expected_status: Some(&expected_status),
            fence: Some(fence),
        },
    )
    .await?
    .ok_or(FactoryBoardWorkflowError::NotSuspended)?;
    tx.commit().await?;
    Ok(result)
}

async fn checkpoint_result(
    tx: &mut Transaction<'_, Postgres>,
    request: WorkflowRunCheckpointRequest<'_>,
) -> Result<Option<Value>, FactoryBoardWorkflowError> {
    if write_workflow_run_checkpoint_in_tx(tx, request)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    let detail = read_v2_workflow_run_detail_in_tx(tx, request.workflow_name, request.run_id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    suspended_result(detail.snapshot).map(Some)
}

async fn delete_run(
    pool: &PgPool,
    fence: RunWriteFence<'_>,
) -> Result<(), FactoryBoardWorkflowError> {
    match delete_claimed_v2_workflow_run(pool, WORKFLOW, fence).await {
        Ok(_) => Ok(()),
        Err(WorkflowLifecycleError::SharedLineage { .. }) => {
            Err(FactoryBoardWorkflowError::SharedState)
        }
        Err(error) => Err(error.into()),
    }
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

    async fn resume(
        &self,
        work_item_id: &str,
        state: RunState,
    ) -> Result<(), FactoryBoardWorkflowError> {
        let input_id = format!(
            "board-input-{}",
            self.input_counter.fetch_add(1, Ordering::SeqCst)
        );
        self.workflow
            .resume(
                work_item_id,
                self.owner_id,
                &input_id,
                || self.now(),
                async move |_, _, _, _| Ok(Some(state)),
            )
            .await?;
        Ok(())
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
        let snapshot = block_on_async(self.workflow.load(item)).map_err(|e| e.to_string())?;
        Ok(snapshot.and_then(|snapshot| snapshot.pointer("/context/phase/payload").cloned()))
    }

    fn put(&self, run_id: &str, payload: Value) -> Result<(), String> {
        let item = run_item(run_id)?;
        let state = RunState::deserialize(&payload).map_err(|e| e.to_string())?;
        block_on_async(async {
            match self.workflow.load(item).await? {
                None => match self
                    .workflow
                    .start_if_missing(item, self.owner_id, &state, || self.now())
                    .await
                {
                    Ok(_) => Ok(()),
                    Err(FactoryBoardWorkflowError::AlreadyExists) => self.resume(item, state).await,
                    Err(error) => Err(error),
                },
                Some(_) => self.resume(item, state).await,
            }
        })
        .map_err(|error| error.to_string())
    }

    fn delete(&self, run_id: &str) -> Result<(), String> {
        let item = run_item(run_id)?;
        block_on_async(self.workflow.delete(item, self.owner_id)).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_lease_never_reports_success_but_keeps_the_callbacks_own_failure() {
        assert!(matches!(
            settled(LeasedWorkflowRun::LostOwnership(Ok(()))),
            Err(FactoryBoardWorkflowError::OwnershipLost)
        ));
        assert!(matches!(
            settled(LeasedWorkflowRun::LostOwnership(Err::<(), _>(
                FactoryBoardWorkflowError::NotSuspended
            ))),
            Err(FactoryBoardWorkflowError::NotSuspended)
        ));
        assert!(matches!(
            settled(LeasedWorkflowRun::Settled(Ok(()))),
            Ok(())
        ));
    }
}
