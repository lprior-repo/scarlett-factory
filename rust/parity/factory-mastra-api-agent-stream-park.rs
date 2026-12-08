//! Park writer, durable acceptance and restart hydration for a tool call that suspends a run.
//!
//! The stream and session routes share this module. A parked run is one `agentic-loop` workflow
//! snapshot row in `public.mastra_workflow_snapshot`, shaped the way the original writes it
//! (`status`, `resumeLabels`, `suspendedPaths`, `context.<executionWorkflow>.suspendPayload`), so
//! the suspended-runs list and the approve, decline and send routes read it back unchanged.
//!
//! The turn owns what a snapshot holds that only a live turn knows: the step payload, the message
//! state inside `__streamState`, the serialized step graph and the request context. This module
//! records those as given and checks only the relationship it writes itself: the snapshot's
//! `toolCallId`, `toolName` and `__agentId` must match the parked call. Nothing is normalized or
//! invented here.
//!
//! Ordering: `persist_park` must return `Ok` before a suspended event leaves the process.
//! `accept_decision` flips the row from `suspended` to `running` under a compare-and-set, so an
//! approval or decline is accepted once; a storage error accepts nothing.

use mastra_pg::workflow_legacy_snapshot::{
    PersistWorkflowSnapshot, WorkflowLegacySnapshotError, load_suspended_snapshots_by_run_id,
    persist_workflow_snapshot,
};
use mastra_sessions::suspended_runs::suspended_tool_calls;
use serde_json::{Value, json};
use sqlx::PgPool;

/// The workflow whose rows a parked agent run writes and resumes from.
pub const AGENTIC_LOOP: &str = "agentic-loop";
/// The step that suspends: the execution workflow the tool call runs inside.
pub const EXECUTION_WORKFLOW: &str = "executionWorkflow";

/// The turn's view of one parked tool call: identity, resume state and what the snapshot carries.
pub struct Park<'a> {
    pub run_id: &'a str,
    pub resource_id: &'a str,
    pub agent_id: &'a str,
    pub tool_call_id: &'a str,
    pub tool_name: &'a str,
    /// The workflow input (`context.input`) as the turn holds it.
    pub input: &'a Value,
    /// The execution step's payload (`output`, `metadata`, `messageId`, `stepResult`).
    pub step_payload: &'a Value,
    /// The raw suspend payload: `toolName`, `__agentId`, `toolCallId` and the stream state.
    pub suspend_payload: &'a Value,
    pub request_context: &'a Value,
    pub step_graph: &'a Value,
    pub iteration_count: u64,
    pub started_at: &'a str,
    pub suspended_at_ms: i64,
    pub timestamp: &'a str,
}

/// Why a park could not be written, read, or accepted.
#[derive(Debug)]
pub enum ParkError {
    /// The suspend payload does not name the call the park records.
    Mismatch(&'static str),
    /// The store refused or failed the read or write.
    Store(WorkflowLegacySnapshotError),
    /// The store reported no row written for a park.
    NotWritten,
}

impl std::fmt::Display for ParkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mismatch(field) => write!(f, "suspend payload {field} does not match the parked call"),
            Self::Store(error) => write!(f, "{error}"),
            Self::NotWritten => write!(f, "park snapshot was not written"),
        }
    }
}

impl From<WorkflowLegacySnapshotError> for ParkError {
    fn from(error: WorkflowLegacySnapshotError) -> Self {
        Self::Store(error)
    }
}

/// Builds the `agentic-loop` snapshot of a park, in the original's shape.
pub fn park_snapshot(park: &Park<'_>) -> Result<Value, ParkError> {
    let payload = park.suspend_payload;
    if payload.get("toolCallId").and_then(Value::as_str) != Some(park.tool_call_id) {
        return Err(ParkError::Mismatch("toolCallId"));
    }
    if payload.get("toolName").and_then(Value::as_str) != Some(park.tool_name) {
        return Err(ParkError::Mismatch("toolName"));
    }
    if payload.get("__agentId").and_then(Value::as_str) != Some(park.agent_id) {
        return Err(ParkError::Mismatch("__agentId"));
    }
    Ok(json!({
        "runId": park.run_id,
        "value": {},
        "status": "suspended",
        "timestamp": park.timestamp,
        "activePaths": [0],
        "resumeLabels": {park.tool_call_id: {"stepId": EXECUTION_WORKFLOW}},
        "waitingPaths": {},
        "requestContext": park.request_context,
        "suspendedPaths": {EXECUTION_WORKFLOW: [0]},
        "tracingContext": {},
        "activeStepsPath": {},
        "stepExecutionPath": [],
        "serializedStepGraph": park.step_graph,
        "context": {
            "input": park.input,
            EXECUTION_WORKFLOW: {
                "status": "suspended",
                "payload": park.step_payload,
                "metadata": {"iterationCount": park.iteration_count},
                "startedAt": park.started_at,
                "suspendedAt": park.suspended_at_ms,
                "suspendPayload": payload,
            },
        },
    }))
}

/// Writes the park's snapshot. Returns only after the row is durable, so the caller may then emit
/// the suspended event.
pub async fn persist_park(
    pool: &PgPool,
    schema: &str,
    park: &Park<'_>,
    snapshot: &Value,
) -> Result<(), ParkError> {
    let written = persist_workflow_snapshot(
        pool,
        schema,
        PersistWorkflowSnapshot {
            workflow_name: AGENTIC_LOOP,
            run_id: park.run_id,
            resource_id: Some(park.resource_id),
            snapshot,
            created_at: None,
            updated_at: None,
            expected_status: None,
        },
        None,
    )
    .await?;
    if written {
        Ok(())
    } else {
        Err(ParkError::NotWritten)
    }
}

/// Finds the suspended row that parks `tool_call_id` under `run_id`, reloading it from storage.
/// Returns the row's workflow name with its snapshot, or `None` when no suspended row parks it.
#[allow(dead_code)] // Called by the stream route once the turn constructor lands (Workflows).
pub async fn find_parked(
    pool: &PgPool,
    schema: &str,
    run_id: &str,
    tool_call_id: &str,
) -> Result<Option<(String, Value)>, ParkError> {
    let rows = load_suspended_snapshots_by_run_id(pool, schema, run_id).await?;
    Ok(rows.into_iter().find(|(_, snapshot)| {
        let ids: Vec<String> = suspended_tool_calls(snapshot)
            .into_iter()
            .filter_map(|call| call.tool_call_id)
            .collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        refs.contains(&tool_call_id)
    }))
}

/// Accepts an approval or decline of a parked row: a compare-and-set from `suspended` to `running`.
/// `Ok(true)` means this call accepted it and may emit the accepted event. `Ok(false)` means the
/// row was no longer suspended (already accepted, or finished). A storage error accepts nothing.
#[allow(dead_code)] // Called by the stream route once the turn constructor lands (Workflows).
pub async fn accept_decision(
    pool: &PgPool,
    schema: &str,
    workflow_name: &str,
    run_id: &str,
    suspended: &Value,
) -> Result<bool, ParkError> {
    let mut running = suspended.clone();
    running["status"] = json!("running");
    if let Some(step) = running
        .get_mut("context")
        .and_then(|context| context.get_mut(EXECUTION_WORKFLOW))
    {
        step["status"] = json!("running");
    }
    Ok(persist_workflow_snapshot(
        pool,
        schema,
        PersistWorkflowSnapshot {
            workflow_name,
            run_id,
            resource_id: None,
            snapshot: &running,
            created_at: None,
            updated_at: None,
            expected_status: Some(vec!["suspended".to_owned()]),
        },
        None,
    )
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn park_snapshot_is_listed_as_the_parked_call() {
        let input = json!({"messageId": "m1"});
        let step_payload = json!({"steps": [], "metadata": {}});
        let suspend = json!({
            "toolName": "request_access",
            "__agentId": "code-agent",
            "toolCallId": "call_1",
        });
        let context = json!({});
        let graph = json!([]);
        let park = Park {
            run_id: "run-1",
            resource_id: "local",
            agent_id: "code-agent",
            tool_call_id: "call_1",
            tool_name: "request_access",
            input: &input,
            step_payload: &step_payload,
            suspend_payload: &suspend,
            request_context: &context,
            step_graph: &graph,
            iteration_count: 1,
            started_at: "2026-12-08T00:00:00.000Z",
            suspended_at_ms: 1,
            timestamp: "2026-12-08T00:00:01.000Z",
        };
        let snapshot = park_snapshot(&park).expect("park snapshot");
        let calls = suspended_tool_calls(&snapshot);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(calls[0].tool_name.as_deref(), Some("request_access"));
        assert!(!calls[0].requires_approval);
    }

    #[test]
    fn park_snapshot_refuses_a_suspend_payload_for_another_call() {
        let input = json!({});
        let step_payload = json!({});
        let suspend = json!({
            "toolName": "request_access",
            "__agentId": "code-agent",
            "toolCallId": "call_other",
        });
        let context = json!({});
        let graph = json!([]);
        let park = Park {
            run_id: "run-1",
            resource_id: "local",
            agent_id: "code-agent",
            tool_call_id: "call_1",
            tool_name: "request_access",
            input: &input,
            step_payload: &step_payload,
            suspend_payload: &suspend,
            request_context: &context,
            step_graph: &graph,
            iteration_count: 1,
            started_at: "t",
            suspended_at_ms: 1,
            timestamp: "t",
        };
        assert!(matches!(
            park_snapshot(&park),
            Err(ParkError::Mismatch("toolCallId"))
        ));
    }
}
