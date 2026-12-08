//! Durable park, guarded acceptance and restart reload for a run suspended on a tool call.
//!
//! A parked run is two rows of `mastra_workflow_snapshot` under one `run_id`: the
//! `executionWorkflow` row that suspends and the `agentic-loop` row that resumes from it. Both
//! rows are read under `FOR UPDATE` and written in one transaction.
//!
//! `persist_park` writes a new park only when the run has no rows, or when its rows are running
//! and carry an accepted decision for a different tool call (a run resuming to its next call).
//! A suspended, completed, or same-call row is refused and nothing is written.
//!
//! `accept_decision` never inserts. It locks both rows, checks the resource, thread and tool call
//! it was given, then updates both rows in the same transaction, guarded by the exact snapshot
//! text it read. The `agentic-loop` row records the accepted decision, so `load_accepted_decision`
//! can re-drive the run after a restart.

use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;

use crate::{
    workflow_json::{WorkflowJsonError, encode_pg_json},
    workflow_legacy_snapshot::{
        WorkflowLegacySnapshotError, decode_snapshot, qualified_table, snapshot_column_type,
    },
};

/// The outer workflow a parked agent run resumes from.
pub const AGENTIC_LOOP_WORKFLOW: &str = "agentic-loop";
/// The workflow that suspends inside the loop: the execution step the tool call runs in.
pub const EXECUTION_WORKFLOW: &str = "executionWorkflow";

#[derive(Debug, Error)]
pub enum ParkError {
    /// The rows given do not describe a park of the named tool call.
    #[error("park rejected: {0}")]
    Invalid(&'static str),
    /// The run already has a suspended park, belongs to another resource or thread, or has
    /// finished. Nothing was written.
    #[error("park refused: the run is not resumable for this call")]
    Refused,
    /// The rows changed between the locked read and the write. Nothing was accepted.
    #[error("decision refused: the parked rows changed before they were written")]
    Stale,
    #[error("PostgreSQL parked snapshot operation failed")]
    Database(#[from] sqlx::Error),
    #[error("parked snapshot JSON could not be decoded")]
    Decode(#[from] serde_json::Error),
    #[error(transparent)]
    Encode(#[from] WorkflowJsonError),
    #[error(transparent)]
    Store(#[from] WorkflowLegacySnapshotError),
}

/// The two rows of one park, as the turn built them.
pub struct Park<'a> {
    pub run_id: &'a str,
    pub resource_id: &'a str,
    pub thread_id: &'a str,
    pub tool_call_id: &'a str,
    /// The `executionWorkflow` row: suspended, its `suspendPayload.toolCallId` is the parked call.
    pub execution: &'a Value,
    /// The `agentic-loop` row: suspended, its `requestContext` carries the thread.
    pub agentic_loop: &'a Value,
}

/// Who asks to decide a parked tool call, and with what. The resource and thread are the
/// authenticated caller's; a row parked for any other resource or thread is not acceptable.
pub struct DecisionClaim<'a> {
    pub run_id: &'a str,
    pub resource_id: &'a str,
    pub thread_id: &'a str,
    pub tool_call_id: &'a str,
    pub decision: &'a Value,
    pub accepted_at: &'a str,
}

/// A decision a parked run accepted, read back from the `agentic-loop` row.
#[derive(Debug, Clone, PartialEq)]
pub struct AcceptedDecision {
    pub run_id: String,
    pub resource_id: String,
    pub thread_id: String,
    pub tool_call_id: String,
    pub decision: Value,
}

#[derive(Debug, PartialEq)]
pub enum DecisionOutcome {
    /// This call moved the parked run to `running` and recorded its decision, atomically.
    Accepted(AcceptedDecision),
    /// The run already accepted this tool call. The first recorded decision wins.
    Replayed(AcceptedDecision),
    /// No suspended run parks this call for this resource and thread. Nothing was written.
    NotParked,
}

/// One locked `mastra_workflow_snapshot` row: its resource, its exact stored text, and its
/// decoded snapshot. The text is the version the write is guarded by.
struct LockedRow {
    resource: Option<String>,
    text: String,
    snapshot: Value,
}

#[derive(Default)]
struct LockedRows {
    execution: Option<LockedRow>,
    agentic_loop: Option<LockedRow>,
}

/// Writes both rows of a park in one transaction. Returns only after commit.
pub async fn persist_park(pool: &PgPool, schema: &str, park: &Park<'_>) -> Result<(), ParkError> {
    validate_park(park)?;
    let snapshot_type = snapshot_column_type(pool, schema).await?;
    let table = qualified_table(schema, "mastra_workflow_snapshot");
    let mut tx = pool.begin().await?;
    let locked = lock_rows(&mut tx, &table, park.run_id).await?;
    match (locked.execution, locked.agentic_loop) {
        (None, None) => {
            insert_park(&mut tx, &table, &snapshot_type, park).await?;
        }
        (Some(execution), Some(agentic_loop)) => {
            if !may_repark(&execution, &agentic_loop, park) {
                return Err(ParkError::Refused);
            }
            replace_rows(
                &mut tx,
                &table,
                &snapshot_type,
                park.run_id,
                park.resource_id,
                [
                    (EXECUTION_WORKFLOW, execution.text.as_str(), park.execution),
                    (
                        AGENTIC_LOOP_WORKFLOW,
                        agentic_loop.text.as_str(),
                        park.agentic_loop,
                    ),
                ],
            )
            .await?;
        }
        _ => return Err(ParkError::Refused),
    }
    tx.commit().await?;
    Ok(())
}

/// Accepts a decision for a parked call. Under row locks, both rows move from `suspended` to
/// `running` and the `agentic-loop` row records the decision, in one transaction. Nothing is
/// inserted: a missing row, a different resource or thread, or a call that is not parked returns
/// `NotParked` and writes nothing.
pub async fn accept_decision(
    pool: &PgPool,
    schema: &str,
    claim: DecisionClaim<'_>,
) -> Result<DecisionOutcome, ParkError> {
    let table = qualified_table(schema, "mastra_workflow_snapshot");
    let snapshot_type = snapshot_column_type(pool, schema).await?;
    let mut tx = pool.begin().await?;
    let locked = lock_rows(&mut tx, &table, claim.run_id).await?;
    let (Some(execution), Some(agentic_loop)) = (locked.execution, locked.agentic_loop) else {
        return Ok(DecisionOutcome::NotParked);
    };
    if execution.resource.as_deref() != Some(claim.resource_id)
        || agentic_loop.resource.as_deref() != Some(claim.resource_id)
        || thread_id(&agentic_loop.snapshot) != Some(claim.thread_id)
    {
        return Ok(DecisionOutcome::NotParked);
    }

    if status_of(&agentic_loop.snapshot) == Some("running") {
        return Ok(
            match recorded_decision(claim.run_id, claim.resource_id, &agentic_loop.snapshot) {
                Some(recorded) if recorded.tool_call_id == claim.tool_call_id => {
                    DecisionOutcome::Replayed(recorded)
                }
                _ => DecisionOutcome::NotParked,
            },
        );
    }
    if !(parks_call(&agentic_loop.snapshot, claim.tool_call_id)
        && parks_call(&execution.snapshot, claim.tool_call_id)
        && resumes_execution_step(&execution.snapshot, claim.tool_call_id))
    {
        return Ok(DecisionOutcome::NotParked);
    }

    let LockedRow {
        text: execution_text,
        snapshot: mut running_execution,
        ..
    } = execution;
    let LockedRow {
        text: loop_text,
        snapshot: mut running_loop,
        ..
    } = agentic_loop;
    mark_running(&mut running_execution, claim.tool_call_id);
    mark_running(&mut running_loop, claim.tool_call_id);
    running_loop["decision"] = json!({
        "toolCallId": claim.tool_call_id,
        "threadId": claim.thread_id,
        "resourceId": claim.resource_id,
        "decision": claim.decision,
        "acceptedAt": claim.accepted_at,
    });

    replace_rows(
        &mut tx,
        &table,
        &snapshot_type,
        claim.run_id,
        claim.resource_id,
        [
            (
                EXECUTION_WORKFLOW,
                execution_text.as_str(),
                &running_execution,
            ),
            (AGENTIC_LOOP_WORKFLOW, loop_text.as_str(), &running_loop),
        ],
    )
    .await?;
    tx.commit().await?;
    Ok(DecisionOutcome::Accepted(AcceptedDecision {
        run_id: claim.run_id.to_owned(),
        resource_id: claim.resource_id.to_owned(),
        thread_id: claim.thread_id.to_owned(),
        tool_call_id: claim.tool_call_id.to_owned(),
        decision: claim.decision.clone(),
    }))
}

/// The run that parks `tool_call_id` for this resource and thread, found by its durable rows.
/// Serves an approval that arrives without a run id, including after a restart.
///
/// A suspended run parks the call in its `resumeLabels`; a run already accepting it records the
/// call in its `decision`. Both forms are matched here, and the thread and resource must match.
/// Two candidate runs for one call fail closed as `Refused`; `accept_decision` still locks and
/// re-checks the chosen run before it writes.
pub async fn find_parked_run(
    pool: &PgPool,
    schema: &str,
    resource_id: &str,
    thread_id: &str,
    tool_call_id: &str,
) -> Result<Option<String>, ParkError> {
    let table = qualified_table(schema, "mastra_workflow_snapshot");
    // The call id as a quoted JSON string: a plain substring filter, so no LIKE escaping.
    let needle = serde_json::to_string(tool_call_id)?;
    let rows = sqlx::query(&format!(
        "SELECT run_id, snapshot::text AS snapshot FROM {table} \
         WHERE workflow_name = $1 AND \"resourceId\" = $2 AND strpos(snapshot::text, $3) > 0"
    ))
    .bind(AGENTIC_LOOP_WORKFLOW)
    .bind(resource_id)
    .bind(&needle)
    .fetch_all(pool)
    .await?;

    let mut found: Option<String> = None;
    for row in rows {
        let run_id: String = row.try_get("run_id")?;
        let snapshot = decode_snapshot(&row.try_get::<String, _>("snapshot")?)?;
        if thread_id_matches(&snapshot, thread_id)
            && names_call(&snapshot, &run_id, resource_id, tool_call_id)
        {
            if found.replace(run_id).is_some() {
                return Err(ParkError::Refused);
            }
        }
    }
    Ok(found)
}

fn thread_id_matches(snapshot: &Value, expected: &str) -> bool {
    self::thread_id(snapshot) == Some(expected)
}

/// Whether this `agentic-loop` snapshot is the current holder of `tool_call_id`: a suspended run
/// that parks it, or a running run whose current recorded decision is for it. A completed run, or
/// a run that has moved on to another call, never matches; its consumed decision is history.
fn names_call(snapshot: &Value, run_id: &str, resource_id: &str, tool_call_id: &str) -> bool {
    match status_of(snapshot) {
        Some("suspended") => parks_call(snapshot, tool_call_id),
        Some("running") => recorded_decision(run_id, resource_id, snapshot)
            .is_some_and(|recorded| recorded.tool_call_id == tool_call_id),
        _ => false,
    }
}

/// The decision a run accepted and is re-driving: a `running` `agentic-loop` row that carries it.
/// Restart calls this to resume the run with the recorded decision.
pub async fn load_accepted_decision(
    pool: &PgPool,
    schema: &str,
    run_id: &str,
) -> Result<Option<AcceptedDecision>, ParkError> {
    let table = qualified_table(schema, "mastra_workflow_snapshot");
    let row = sqlx::query(&format!(
        "SELECT \"resourceId\" AS resource_id, snapshot::text AS snapshot FROM {table} \
         WHERE workflow_name = $1 AND run_id = $2"
    ))
    .bind(AGENTIC_LOOP_WORKFLOW)
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let resource: Option<String> = row.try_get("resource_id")?;
    let snapshot = decode_snapshot(&row.try_get::<String, _>("snapshot")?)?;
    Ok(if status_of(&snapshot) == Some("running") {
        recorded_decision(run_id, &resource.unwrap_or_default(), &snapshot)
    } else {
        None
    })
}

/// Reads both rows of `run_id` under `FOR UPDATE`. The locks last until the transaction ends.
async fn lock_rows(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    run_id: &str,
) -> Result<LockedRows, ParkError> {
    let rows = sqlx::query(&format!(
        "SELECT workflow_name, \"resourceId\" AS resource_id, snapshot::text AS snapshot \
         FROM {table} WHERE run_id = $1 AND workflow_name = ANY($2::text[]) FOR UPDATE"
    ))
    .bind(run_id)
    .bind(vec![
        AGENTIC_LOOP_WORKFLOW.to_owned(),
        EXECUTION_WORKFLOW.to_owned(),
    ])
    .fetch_all(&mut **tx)
    .await?;

    let mut locked = LockedRows::default();
    for row in rows {
        let name: String = row.try_get("workflow_name")?;
        let resource: Option<String> = row.try_get("resource_id")?;
        let text: String = row.try_get("snapshot")?;
        let snapshot = decode_snapshot(&text)?;
        let slot = if name == AGENTIC_LOOP_WORKFLOW {
            &mut locked.agentic_loop
        } else {
            &mut locked.execution
        };
        *slot = Some(LockedRow {
            resource,
            text,
            snapshot,
        });
    }
    Ok(locked)
}

async fn insert_park(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    snapshot_type: &str,
    park: &Park<'_>,
) -> Result<(), ParkError> {
    let query = format!(
        "INSERT INTO {table} \
         (workflow_name, run_id, \"resourceId\", snapshot, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") \
         VALUES ($1, $2, $3, {cast}, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP) \
         ON CONFLICT (workflow_name, run_id) DO NOTHING \
         RETURNING 1 AS written",
        cast = snapshot_cast(snapshot_type),
    );
    // The execution row first; the agentic-loop row last, so a reader that sees the loop row sees
    // the execution row it resumes from.
    for (workflow_name, snapshot) in [
        (EXECUTION_WORKFLOW, park.execution),
        (AGENTIC_LOOP_WORKFLOW, park.agentic_loop),
    ] {
        let encoded = encode_pg_json(snapshot)?;
        let inserted = sqlx::query(&query)
            .bind(workflow_name)
            .bind(park.run_id)
            .bind(park.resource_id)
            .bind(&encoded)
            .fetch_optional(&mut **tx)
            .await?;
        if inserted.is_none() {
            return Err(ParkError::Refused);
        }
    }
    Ok(())
}

/// Replaces both rows, each guarded by the resource and the exact text read under lock.
async fn replace_rows(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    snapshot_type: &str,
    run_id: &str,
    resource_id: &str,
    writes: [(&str, &str, &Value); 2],
) -> Result<(), ParkError> {
    let update = format!(
        "UPDATE {table} SET snapshot = {cast}, \"updatedAt\" = CURRENT_TIMESTAMP, \
         \"updatedAtZ\" = CURRENT_TIMESTAMP \
         WHERE workflow_name = $1 AND run_id = $2 AND \"resourceId\" IS NOT DISTINCT FROM $3 \
           AND snapshot::text = $5",
        cast = snapshot_cast(snapshot_type),
    );
    for (workflow_name, read_text, next) in writes {
        let encoded = encode_pg_json(next)?;
        let changed = sqlx::query(&update)
            .bind(workflow_name)
            .bind(run_id)
            .bind(resource_id)
            .bind(&encoded)
            .bind(read_text)
            .execute(&mut **tx)
            .await?;
        if changed.rows_affected() != 1 {
            return Err(ParkError::Stale);
        }
    }
    Ok(())
}

/// A second park may replace the rows only when the run is resuming from an accepted decision
/// for a different tool call, on the same resource and thread.
fn may_repark(execution: &LockedRow, agentic_loop: &LockedRow, park: &Park<'_>) -> bool {
    execution.resource.as_deref() == Some(park.resource_id)
        && agentic_loop.resource.as_deref() == Some(park.resource_id)
        && thread_id(&agentic_loop.snapshot) == Some(park.thread_id)
        && status_of(&execution.snapshot) == Some("running")
        && status_of(&agentic_loop.snapshot) == Some("running")
        && recorded_decision(park.run_id, park.resource_id, &agentic_loop.snapshot)
            .is_some_and(|recorded| recorded.tool_call_id != park.tool_call_id)
}

fn validate_park(park: &Park<'_>) -> Result<(), ParkError> {
    for snapshot in [park.execution, park.agentic_loop] {
        if status_of(snapshot) != Some("suspended") {
            return Err(ParkError::Invalid("a parked row must be suspended"));
        }
        if !parks_call(snapshot, park.tool_call_id) {
            return Err(ParkError::Invalid("a parked row must resume the tool call"));
        }
    }
    if !resumes_execution_step(park.execution, park.tool_call_id) {
        return Err(ParkError::Invalid(
            "the execution row must resume the tool call through the execution step",
        ));
    }
    let suspended_call = park
        .execution
        .get("context")
        .and_then(|context| context.get(EXECUTION_WORKFLOW))
        .and_then(|step| step.get("suspendPayload"))
        .and_then(|payload| payload.get("toolCallId"))
        .and_then(Value::as_str);
    if suspended_call != Some(park.tool_call_id) {
        return Err(ParkError::Invalid("suspendPayload names another tool call"));
    }
    if thread_id(park.agentic_loop) != Some(park.thread_id) {
        return Err(ParkError::Invalid("requestContext names another thread"));
    }
    Ok(())
}

fn parks_call(snapshot: &Value, tool_call_id: &str) -> bool {
    status_of(snapshot) == Some("suspended")
        && snapshot
            .get("resumeLabels")
            .and_then(|labels| labels.get(tool_call_id))
            .is_some()
}

/// The execution row resumes a call through `EXECUTION_WORKFLOW`; the agentic loop row resumes it
/// through its own tool-call step, so only this row is pinned to the execution step.
fn resumes_execution_step(snapshot: &Value, tool_call_id: &str) -> bool {
    snapshot["resumeLabels"][tool_call_id]["stepId"].as_str() == Some(EXECUTION_WORKFLOW)
}

fn recorded_decision(
    run_id: &str,
    resource_id: &str,
    snapshot: &Value,
) -> Option<AcceptedDecision> {
    let recorded = snapshot.get("decision")?;
    Some(AcceptedDecision {
        run_id: run_id.to_owned(),
        resource_id: resource_id.to_owned(),
        thread_id: recorded.get("threadId")?.as_str()?.to_owned(),
        tool_call_id: recorded.get("toolCallId")?.as_str()?.to_owned(),
        decision: recorded.get("decision")?.clone(),
    })
}

fn status_of(snapshot: &Value) -> Option<&str> {
    snapshot.get("status")?.as_str()
}

fn thread_id(snapshot: &Value) -> Option<&str> {
    snapshot
        .get("requestContext")?
        .get("mastra__threadId")?
        .as_str()
}

fn snapshot_cast(snapshot_type: &str) -> &'static str {
    match snapshot_type {
        "jsonb" => "$4::jsonb",
        "json" => "$4::json",
        _ => "$4::text",
    }
}

/// Moves a parked snapshot and the step that resumes `tool_call_id` from `suspended` to `running`.
fn mark_running(snapshot: &mut Value, tool_call_id: &str) {
    snapshot["status"] = json!("running");
    let step_id = snapshot["resumeLabels"][tool_call_id]["stepId"]
        .as_str()
        .map(str::to_owned);
    let context = snapshot.get_mut("context");
    if let Some(step) = step_id.and_then(|step_id| context?.get_mut(step_id.as_str())) {
        step["status"] = json!("running");
    }
}
