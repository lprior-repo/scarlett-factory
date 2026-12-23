use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use scarlett_runtime::workflow::engine::response;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::factory_scarlett_api_workflows::{
    INPUT_PROCESSOR_STEP_IDS, OUTPUT_PROCESSOR_STEP_IDS, processor_step_ids, run_processor_steps,
};

#[derive(Clone, Copy)]
enum ReplayRoute {
    Resume,
    Restart,
    TimeTravel,
}
impl ReplayRoute {
    fn parse(route: &str) -> Option<Self> {
        match route {
            "resume" => Some(Self::Resume),
            "restart" => Some(Self::Restart),
            "time-travel" => Some(Self::TimeTravel),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum ProcessorWorkflow {
    Input,
    Output,
}

impl ProcessorWorkflow {
    fn parse(id: &str) -> Result<Self, ReplayError> {
        match id {
            "code-agent-input-processor" => Ok(Self::Input),
            "code-agent-output-processor" => Ok(Self::Output),
            _ => Err(ReplayError::UnsupportedWorkflow),
        }
    }

    fn steps(self) -> &'static [&'static str] {
        match self {
            Self::Input => &INPUT_PROCESSOR_STEP_IDS,
            Self::Output => &OUTPUT_PROCESSOR_STEP_IDS,
        }
    }
}

#[derive(Clone, Copy)]
enum ProcessorCompletion {
    Success,
    Failed,
}

#[derive(Clone, Copy)]
enum RunState {
    Running,
    Suspended,
    Pending,
    ProcessorComplete(ProcessorCompletion),
    OtherTerminal,
}

impl RunState {
    fn read(snapshot: &Value) -> Result<Self, ReplayError> {
        match snapshot.get("status").and_then(Value::as_str) {
            Some("running" | "waiting") => Ok(Self::Running),
            Some("suspended") => Ok(Self::Suspended),
            Some("pending") => Ok(Self::Pending),
            Some("success") => Ok(Self::ProcessorComplete(ProcessorCompletion::Success)),
            Some("failed") => Ok(Self::ProcessorComplete(ProcessorCompletion::Failed)),
            Some("bailed" | "canceled" | "tripwire" | "skipped") => Ok(Self::OtherTerminal),
            _ => Err(ReplayError::InvalidCheckpoint),
        }
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum ReplayError {
    #[error("Unsupported workflow replay route")]
    UnknownRoute,
    #[error("Workflow run is not owned by the native processor executor")]
    ForeignRun,
    #[error("Workflow does not support native processor replay")]
    UnsupportedWorkflow,
    #[error("Workflow run is not in a state this replay operation supports")]
    WrongState,
    #[error("Workflow checkpoint cannot be reconstructed exactly")]
    InvalidCheckpoint,
    #[error("Expected a single top-level step ID in this workflow")]
    InvalidStep,
    #[error("Requested step is not in the persisted execution path")]
    StepNotInCheckpoint,
    #[error("Replay options cannot override the persisted processor checkpoint")]
    UnsupportedOptions,
    #[error("Native processor workflows have no resumable steps")]
    UnsupportedContinuation,
}

struct ReplayTarget<'a> {
    workflow_id: &'a str,
    run_id: &'a str,
}

struct ProcessorCheckpoint<'a> {
    steps: &'static [&'static str],
    context: &'a Map<String, Value>,
    input: Option<&'a Value>,
    snapshot: &'a Value,
    path_len: usize,
}

impl<'a> ProcessorCheckpoint<'a> {
    fn read(workflow: ProcessorWorkflow, snapshot: &'a Value) -> Result<Self, ReplayError> {
        let steps = workflow.steps();
        let graph = array(snapshot, "serializedStepGraph")?;
        let path = array(snapshot, "stepExecutionPath")?;
        let context = object(snapshot, "context")?;
        let input = context.get("input");
        if graph.len() != steps.len()
            || !graph
                .iter()
                .zip(steps)
                .all(|(node, id)| graph_step_matches(node, id))
            || path.len() > steps.len()
            || !path
                .iter()
                .zip(steps)
                .all(|(actual, expected)| actual.as_str() == Some(*expected))
            || snapshot.get("value").is_none_or(Value::is_null)
            || !["suspendedPaths", "waitingPaths", "resumeLabels"]
                .into_iter()
                .all(|key| object(snapshot, key).is_ok_and(Map::is_empty))
        {
            return Err(ReplayError::InvalidCheckpoint);
        }
        Ok(Self {
            steps,
            context,
            input,
            snapshot,
            path_len: path.len(),
        })
    }

    fn has_exact_records(&self) -> bool {
        self.context.len() == self.path_len + usize::from(self.input.is_some())
    }

    fn prefix_matches(&self, len: usize) -> bool {
        self.steps.get(..len).is_some_and(|steps| {
            steps.iter().all(|id| {
                self.context
                    .get(*id)
                    .is_some_and(|record| finished_step(record, "success", "output"))
            })
        })
    }

    fn restart_at(&self) -> Result<usize, ReplayError> {
        if self.snapshot.get("result").is_some()
            || self.snapshot.get("error").is_some()
            || !self.has_exact_records()
        {
            return Err(ReplayError::InvalidCheckpoint);
        }
        let path = self
            .steps
            .get(..self.path_len)
            .ok_or(ReplayError::InvalidCheckpoint)?;
        let active_steps = object(self.snapshot, "activeStepsPath")?;
        let active_path = array(self.snapshot, "activePaths")?;
        if active_steps.is_empty() {
            let last = self.path_len.checked_sub(1);
            if self.prefix_matches(self.path_len)
                && self.path_len < self.steps.len()
                && path_matches(active_path, last)
            {
                return Ok(self.path_len);
            }
        } else if let Some((id, prefix)) = path.split_last() {
            let next = prefix.len();
            if self.prefix_matches(next)
                && active_steps.len() == 1
                && path_matches(active_path, Some(next))
                && active_steps
                    .get(*id)
                    .and_then(Value::as_array)
                    .is_some_and(|path| path_matches(path, Some(next)))
                && self.context.get(*id).is_some_and(running_step)
            {
                return Ok(next);
            }
        }
        Err(ReplayError::InvalidCheckpoint)
    }

    fn terminal_path(&self, completion: ProcessorCompletion) -> Result<(), ReplayError> {
        let last = self
            .path_len
            .checked_sub(1)
            .ok_or(ReplayError::InvalidCheckpoint)?;
        let last_record = self
            .steps
            .get(last)
            .and_then(|id| self.context.get(*id))
            .ok_or(ReplayError::InvalidCheckpoint)?;
        let valid_end = match completion {
            ProcessorCompletion::Success => {
                self.path_len == self.steps.len()
                    && finished_step(last_record, "success", "output")
                    && self.snapshot.get("result") == last_record.get("output")
                    && self.snapshot.get("error").is_none()
            }
            ProcessorCompletion::Failed => {
                finished_step(last_record, "failed", "error")
                    && self.snapshot.get("error") == last_record.get("error")
                    && self.snapshot.get("result").is_none()
            }
        };
        if valid_end
            && self.prefix_matches(last)
            && self.has_exact_records()
            && object(self.snapshot, "activeStepsPath")?.is_empty()
            && path_matches(array(self.snapshot, "activePaths")?, Some(last))
        {
            return Ok(());
        }
        Err(ReplayError::InvalidCheckpoint)
    }
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], ReplayError> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or(ReplayError::InvalidCheckpoint)
}

fn object<'a>(value: &'a Value, key: &str) -> Result<&'a Map<String, Value>, ReplayError> {
    value
        .get(key)
        .and_then(Value::as_object)
        .ok_or(ReplayError::InvalidCheckpoint)
}

fn graph_step_matches(node: &Value, id: &str) -> bool {
    let Some(node) = node.as_object().filter(|node| node.len() == 2) else {
        return false;
    };
    let Some(step) = node.get("step").and_then(Value::as_object) else {
        return false;
    };
    node.get("type").and_then(Value::as_str) == Some("step")
        && step.get("id").and_then(Value::as_str) == Some(id)
        && step.get("component").and_then(Value::as_str) == Some("PROCESSOR")
        && step.get("canSuspend").and_then(Value::as_bool) == Some(false)
        && step.keys().all(|key| {
            matches!(
                key.as_str(),
                "id" | "component" | "canSuspend" | "description"
            )
        })
}

fn path_matches(path: &[Value], index: Option<usize>) -> bool {
    match (path, index.and_then(|index| u64::try_from(index).ok())) {
        ([], None) => true,
        ([active], Some(index)) => active.as_u64() == Some(index),
        _ => false,
    }
}

fn finished_step(record: &Value, status: &str, key: &str) -> bool {
    let other = if key == "output" { "error" } else { "output" };
    record["status"] == status
        && record.get(key).is_some()
        && record.get(other).is_none()
        && record["startedAt"].as_i64().is_some()
        && record["endedAt"].as_i64().is_some()
        && [
            "suspendPayload",
            "suspendedAt",
            "resumePayload",
            "resumedAt",
        ]
        .into_iter()
        .all(|key| record.get(key).is_none())
}

fn running_step(record: &Value) -> bool {
    record["status"] == "running"
        && record["startedAt"].as_i64().is_some()
        && [
            "endedAt",
            "output",
            "error",
            "suspendPayload",
            "suspendedAt",
            "resumePayload",
            "resumedAt",
        ]
        .into_iter()
        .all(|key| record.get(key).is_none())
}

fn step_index(step: Option<&Value>, steps: &[&str]) -> Result<usize, ReplayError> {
    let id = match step {
        Some(Value::String(id)) => id.as_str(),
        Some(Value::Array(path)) => match path.as_slice() {
            [Value::String(id)] => id.as_str(),
            _ => return Err(ReplayError::InvalidStep),
        },
        _ => return Err(ReplayError::InvalidStep),
    };
    steps
        .iter()
        .position(|step| *step == id)
        .ok_or(ReplayError::InvalidStep)
}

fn replay_options<'a>(
    body: Option<&'a Value>,
    allowed: &[&str],
) -> Result<Option<&'a Map<String, Value>>, ReplayError> {
    body.map(|body| {
        body.as_object()
            .filter(|body| body.keys().all(|key| allowed.contains(&key.as_str())))
            .ok_or(ReplayError::UnsupportedOptions)
    })
    .transpose()
}

struct ProcessorReplay<'a> {
    checkpoint: ProcessorCheckpoint<'a>,
    retained: &'static [&'static str],
    execute: &'static [&'static str],
    reply: &'static str,
}

impl<'a> ProcessorReplay<'a> {
    fn from_checkpoint(
        checkpoint: ProcessorCheckpoint<'a>,
        start: usize,
        reply: &'static str,
    ) -> Result<Self, ReplayError> {
        let (retained, execute) = checkpoint
            .steps
            .split_at_checked(start)
            .ok_or(ReplayError::InvalidCheckpoint)?;
        if execute.is_empty() {
            return Err(ReplayError::InvalidCheckpoint);
        }
        Ok(Self {
            checkpoint,
            retained,
            execute,
            reply,
        })
    }

    fn execute(self, target: ReplayTarget<'_>, now: i64, headers: &HeaderMap) -> PreparedReplay {
        let mut run = run_processor_steps(
            target.workflow_id,
            self.execute,
            self.checkpoint.input.cloned(),
            || now,
        );
        let retained_records = self
            .checkpoint
            .context
            .iter()
            .filter(|(id, _)| self.retained.contains(&id.as_str()))
            .map(|(id, record)| (id.clone(), record.clone()));
        run.steps.extend(retained_records);
        drop(run.path.splice(..0, self.retained.iter().copied()));
        let outcome = response(target.run_id, run);
        let wire = if outcome["status"] == "success" {
            json_reply(json!({"message":self.reply}), headers)
        } else {
            json_reply(outcome.clone(), headers)
        };
        PreparedReplay { outcome, wire }
    }
}
pub(super) struct ReplayPlan<'a> {
    target: ReplayTarget<'a>,
    action: ProcessorReplay<'a>,
}
impl ReplayPlan<'_> {
    pub(super) fn next_step_index(&self) -> usize {
        self.action.retained.len()
    }
    pub(super) fn execute(self, now: i64, headers: &HeaderMap) -> PreparedReplay {
        self.action.execute(self.target, now, headers)
    }
}
pub(super) struct PreparedReplay {
    pub(super) outcome: Value,
    pub(super) wire: Response,
}

pub(super) fn prepare_replay<'a>(
    route: &str,
    workflow_id: &'a str,
    run_id: &'a str,
    native: bool,
    snapshot: &'a Value,
    body: Option<&'a Value>,
) -> Result<ReplayPlan<'a>, ReplayError> {
    let route = ReplayRoute::parse(route).ok_or(ReplayError::UnknownRoute)?;
    if snapshot.get("runId").and_then(Value::as_str) != Some(run_id) {
        return Err(ReplayError::InvalidCheckpoint);
    }
    let state = RunState::read(snapshot)?;
    let target = ReplayTarget {
        workflow_id,
        run_id,
    };
    if !native {
        return Err(ReplayError::ForeignRun);
    }
    let action = plan_processor(
        route,
        ProcessorWorkflow::parse(workflow_id)?,
        state,
        snapshot,
        body,
    )?;
    Ok(ReplayPlan { target, action })
}

fn plan_processor<'a>(
    route: ReplayRoute,
    workflow: ProcessorWorkflow,
    state: RunState,
    snapshot: &'a Value,
    body: Option<&Value>,
) -> Result<ProcessorReplay<'a>, ReplayError> {
    let (checkpoint, start, reply) = match (route, state) {
        (ReplayRoute::Resume, RunState::Suspended) => {
            let body = replay_options(body, &["step", "resumeData"])?;
            if let Some(step) = body.and_then(|body| body.get("step")) {
                step_index(Some(step), workflow.steps())?;
            }
            return Err(ReplayError::UnsupportedContinuation);
        }
        (ReplayRoute::Restart, RunState::Running) => {
            replay_options(body, &[])?;
            let checkpoint = ProcessorCheckpoint::read(workflow, snapshot)?;
            let start = checkpoint.restart_at()?;
            (checkpoint, start, "Workflow run restarted")
        }
        (ReplayRoute::TimeTravel, RunState::ProcessorComplete(completion)) => {
            let body = replay_options(body, &["step"])?;
            let start = step_index(body.and_then(|body| body.get("step")), workflow.steps())?;
            let checkpoint = ProcessorCheckpoint::read(workflow, snapshot)?;
            checkpoint.terminal_path(completion)?;
            if start >= checkpoint.path_len {
                return Err(ReplayError::StepNotInCheckpoint);
            }
            (checkpoint, start, "Workflow run time travel started")
        }
        _ => return Err(ReplayError::WrongState),
    };
    ProcessorReplay::from_checkpoint(checkpoint, start, reply)
}

fn json_reply(value: Value, headers: &HeaderMap) -> Response {
    super::native_json(StatusCode::OK, value, headers)
}

pub(super) const COMPLETED_STATUSES: [&str; 5] =
    ["success", "failed", "canceled", "tripwire", "bailed"];

fn invalid_time_travel_step(headers: &HeaderMap) -> Response {
    super::native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid input", "step": "Invalid input"}),
        headers,
    )
}

/// Time travel over a run that has already reached a terminal state. The pinned Mastra
/// timeTravel() settlement reads the exact stored snapshot, replays the requested step suffix
/// through the native processor engine, and compare-and-replaces the snapshot so a concurrent
/// writer that moved the row surfaces as a conflict instead of a silent overwrite. `time-travel-stream`
/// emits the executed steps as SSE; the plain route returns the rich execution body.
pub(super) async fn completed_time_travel(
    pool: &PgPool,
    route: &str,
    workflow_id: &str,
    run_id: &str,
    body: &Value,
    now: i64,
    headers: &HeaderMap,
) -> Response {
    let Some(full_steps) = processor_step_ids(workflow_id) else {
        return super::native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": "native_route_unavailable"}),
            headers,
        );
    };
    let target_steps: Vec<String> = match body.get("step") {
        Some(Value::String(step)) => step.split('.').map(str::to_owned).collect(),
        Some(Value::Array(steps)) => steps
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => vec![],
    };
    let Some(first_step) = target_steps.first() else {
        return invalid_time_travel_step(headers);
    };
    let joined = target_steps.join(".");
    let Some(target_index) = full_steps.iter().position(|step| *step == first_step.as_str())
    else {
        return super::native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": format!(
                "Cannot time travel to step '{first_step}': the step does not exist in the current execution graph. Requested path: '{joined}'. The stored snapshot has not been modified."
            )}),
            headers,
        );
    };
    // Every nested path segment must also resolve against the graph, so a bogus tail fails
    // closed instead of being silently dropped once the first segment matches.
    for segment in &target_steps[1..] {
        if !full_steps.iter().any(|step| *step == segment.as_str()) {
            return super::native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": format!(
                    "Cannot time travel to step '{joined}': nested path segment '{segment}' does not exist in the current execution graph. The stored snapshot has not been modified."
                )}),
                headers,
            );
        }
    }
    let execution_steps = &full_steps[target_index..];

    // DB phase 1: read the exact current snapshot the settlement below compares against.
    let prior: Value = match sqlx::query_scalar::<_, Value>(
        "SELECT snapshot FROM scarlett_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => {
            return super::native_json(
                StatusCode::NOT_FOUND,
                json!({"error": format!("Snapshot not found for run {run_id}")}),
                headers,
            );
        }
        Err(_) => {
            return super::native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "Error getting workflow run"}),
                headers,
            );
        }
    };

    let prior_status = prior
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if prior_status == "running" {
        return super::native_json(
            StatusCode::CONFLICT,
            json!({
                "code": "WORKFLOW_TIME_TRAVEL_RUN_RUNNING",
                "error": "This workflow run is still running, cannot time travel"
            }),
            headers,
        );
    }

    // Pure computation only: no await between reading the exact snapshot above and the
    // compare-and-replace below, so the settlement is atomic against `prior`.
    let context = prior
        .get("context")
        .cloned()
        .unwrap_or(Value::Object(Map::new()));
    let input_data = body.get("inputData").cloned();
    // An explicit inputData replaces the stored input only for a single-step target; a nested
    // path's inputData belongs to the inner step, matching createTimeTravelExecutionParams.
    let replaces_input = target_steps.len() == 1 && input_data.is_some();
    let envelope_input = context
        .get(first_step.as_str())
        .and_then(|record| record.get("payload"))
        .cloned()
        .or_else(|| {
            if replaces_input {
                input_data.clone()
            } else {
                None
            }
        })
        .or_else(|| context.get("input").cloned())
        .unwrap_or(Value::Null);
    let execution_input = if target_index == 0 {
        envelope_input.clone()
    } else {
        let previous = full_steps[target_index - 1];
        let previous_record = context.get(previous);
        let previous_status = previous_record
            .and_then(|record| record.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("success");
        if COMPLETED_STATUSES.contains(&previous_status) {
            previous_record
                .and_then(|record| record.get("output").cloned())
                .or_else(|| input_data.clone())
                .unwrap_or(Value::Object(Map::new()))
        } else {
            Value::Null
        }
    };

    let run = run_processor_steps(workflow_id, execution_steps, Some(execution_input.clone()), || now);
    let outcome = run.outcome.clone();
    let status = if run.outcome.is_ok() { "success" } else { "failed" };

    let mut merged_steps = Map::new();
    merged_steps.insert("input".to_owned(), execution_input.clone());
    for step in &full_steps[..target_index] {
        if let Some(record) = context.get(*step) {
            merged_steps.insert((*step).to_owned(), record.clone());
        }
    }
    for step in &run.path {
        if let Some(record) = run.steps.get(*step) {
            merged_steps.insert((*step).to_owned(), record.clone());
        }
    }

    let mut execution_path: Vec<Value> = prior
        .get("stepExecutionPath")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for step in &run.path {
        execution_path.push(json!(step));
    }

    let mut updated = prior.clone();
    if let Some(map) = updated.as_object_mut() {
        map.insert("status".to_owned(), json!(status));
        map.insert("steps".to_owned(), Value::Object(merged_steps.clone()));
        map.insert(
            "stepExecutionPath".to_owned(),
            Value::Array(execution_path.clone()),
        );
        map.insert("timestamp".to_owned(), json!(now));
        match &run.outcome {
            Ok(result) => {
                map.insert("result".to_owned(), result.clone());
                map.remove("error");
            }
            Err(error) => {
                map.insert("error".to_owned(), error.clone());
                map.remove("result");
            }
        }
        // Persist the authoritative context: the execution input plus every replayed step
        // record, so the next time travel / resume reads fresh state, not the pre-travel snapshot.
        if let Some(context_map) = map.get_mut("context").and_then(Value::as_object_mut) {
            context_map.insert("input".to_owned(), execution_input.clone());
            for step in &run.path {
                if let Some(record) = run.steps.get(*step) {
                    context_map.insert((*step).to_owned(), record.clone());
                }
            }
        }
    }

    // DB phase 2: one atomic compare-and-replace against the exact snapshot just read. A
    // concurrent cancel, replay, or trigger that moved the row makes the exact `snapshot = prior`
    // predicate miss, surfaced as a conflict below.
    let settled = sqlx::query_scalar::<_, Value>(
        r#"UPDATE scarlett_workflow_snapshot
              SET snapshot = $3::jsonb,
                  "updatedAt" = now() AT TIME ZONE 'UTC',
                  "updatedAtZ" = now()
            WHERE workflow_name = $1 AND run_id = $2 AND snapshot = $4::jsonb
            RETURNING snapshot"#,
    )
    .bind(workflow_id)
    .bind(run_id)
    .bind(&updated)
    .bind(&prior)
    .fetch_optional(pool)
    .await;

    match settled {
        Ok(Some(_)) => {
            let run_value = response(run_id, run);
            if route == "time-travel-stream" {
                super::factory_scarlett_api_workflow_stream::respond_run(
                    workflow_id, run_id, &run_value, false, headers,
                )
            } else {
                let mut wire = Map::new();
                wire.insert("input".to_owned(), execution_input);
                match &outcome {
                    Ok(result) => {
                        wire.insert("result".to_owned(), result.clone());
                    }
                    Err(error) => {
                        wire.insert("error".to_owned(), error.clone());
                    }
                }
                wire.insert("runId".to_owned(), json!(run_id));
                wire.insert("status".to_owned(), json!(status));
                wire.insert("stepExecutionPath".to_owned(), Value::Array(execution_path));
                wire.insert("steps".to_owned(), Value::Object(merged_steps));
                super::native_json(StatusCode::OK, Value::Object(wire), headers)
            }
        }
        // The exact snapshot no longer matches: a concurrent writer moved the row between the
        // read and the replace. Re-read to name the status the run actually landed in.
        Ok(None) => {
            let current_status = sqlx::query_scalar::<_, String>(
                "SELECT COALESCE(snapshot->>'status', '') FROM scarlett_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
            )
            .bind(workflow_id)
            .bind(run_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            match current_status {
                Some(actual) => super::native_json(
                    StatusCode::CONFLICT,
                    json!({
                        "code": "WORKFLOW_TIME_TRAVEL_ALREADY_CLAIMED",
                        "error": format!(
                            "This workflow run was already claimed by another caller. Workflow \"{workflow_id}\" run \"{run_id}\" moved from \"{prior_status}\" to \"{actual}\" before this time travel could settle. Only one timeTravel() call may run at a time; re-read the run state before time travelling again."
                        )
                    }),
                    headers,
                ),
                None => super::native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error": format!(
                        "No snapshot found for this workflow run: {workflow_id} {run_id}"
                    )}),
                    headers,
                ),
            }
        }
        Err(_) => super::native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Error getting workflow run"}),
            headers,
        ),
    }
}

#[cfg(test)]
#[path = "factory-scarlett-api-workflow-resume-tests.rs"]
mod tests;
