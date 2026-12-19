use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use scarlett_runtime::workflow::engine::response;
use serde_json::{Map, Value, json};

use super::factory_mastra_api_workflow_stream::{frame, respond, respond_run_from};
use super::factory_mastra_api_workflows::{
    INPUT_PROCESSOR_STEP_IDS, OUTPUT_PROCESSOR_STEP_IDS, run_processor_steps,
};

#[derive(Clone, Copy)]
enum Reply {
    Json,
    Stream,
    Acknowledge(&'static str),
}

#[derive(Clone, Copy)]
enum ReplayRoute {
    Resume,
    ResumeStream,
    Restart(Reply),
    TimeTravel(Reply),
}

impl ReplayRoute {
    fn parse(route: &str) -> Option<Self> {
        Some(match route {
            "resume" | "resume-async" | "resume-no-wait" => Self::Resume,
            "resume-stream" => Self::ResumeStream,
            "restart" => Self::Restart(Reply::Acknowledge("Workflow run restarted")),
            "restart-async" => Self::Restart(Reply::Json),
            "time-travel" => {
                Self::TimeTravel(Reply::Acknowledge("Workflow run time travel started"))
            }
            "time-travel-async" => Self::TimeTravel(Reply::Json),
            "time-travel-stream" => Self::TimeTravel(Reply::Stream),
            _ => return None,
        })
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
enum RunState<'a> {
    Running,
    Suspended,
    Pending,
    ProcessorComplete(ProcessorCompletion),
    OtherTerminal(&'a str),
}

impl<'a> RunState<'a> {
    fn read(snapshot: &'a Value) -> Result<Self, ReplayError> {
        match snapshot.get("status").and_then(Value::as_str) {
            Some("running" | "waiting") => Ok(Self::Running),
            Some("suspended") => Ok(Self::Suspended),
            Some("pending") => Ok(Self::Pending),
            Some("success") => Ok(Self::ProcessorComplete(ProcessorCompletion::Success)),
            Some("failed") => Ok(Self::ProcessorComplete(ProcessorCompletion::Failed)),
            Some(status @ ("bailed" | "canceled" | "tripwire" | "skipped")) => {
                Ok(Self::OtherTerminal(status))
            }
            _ => Err(ReplayError::InvalidCheckpoint),
        }
    }

    fn terminal_status(self) -> Option<&'a str> {
        match self {
            Self::ProcessorComplete(ProcessorCompletion::Success) => Some("success"),
            Self::ProcessorComplete(ProcessorCompletion::Failed) => Some("failed"),
            Self::OtherTerminal(status) => Some(status),
            Self::Running | Self::Suspended | Self::Pending => None,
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
    reply: Reply,
}

impl<'a> ProcessorReplay<'a> {
    fn from_checkpoint(
        checkpoint: ProcessorCheckpoint<'a>,
        start: usize,
        reply: Reply,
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
        let wire = match self.reply {
            Reply::Json => None,
            Reply::Stream => Some(respond_run_from(
                target.workflow_id,
                target.run_id,
                &outcome,
                self.retained.len(),
                headers,
            )),
            Reply::Acknowledge(message) if outcome["status"] == "success" => {
                Some(json_reply(json!({"message": message}), headers))
            }
            Reply::Acknowledge(_) => None,
        };
        PreparedReplay::Executed { outcome, wire }
    }
}

enum ReplayAction<'a> {
    TerminalResume(&'a str),
    TerminalRestart(&'a Value),
    Execute(ProcessorReplay<'a>),
}

pub(super) struct ReplayPlan<'a> {
    target: ReplayTarget<'a>,
    action: ReplayAction<'a>,
}

impl ReplayPlan<'_> {
    pub(super) fn next_step_index(&self) -> Option<usize> {
        match &self.action {
            ReplayAction::Execute(replay) => Some(replay.retained.len()),
            _ => None,
        }
    }

    pub(super) fn requires_checkpoint(&self) -> bool {
        matches!(self.action, ReplayAction::Execute(_))
    }

    pub(super) fn execute(self, now: i64, headers: &HeaderMap) -> PreparedReplay {
        match self.action {
            ReplayAction::TerminalResume(status) => {
                PreparedReplay::ReadOnly(terminal_resume_stream(self.target, status, headers))
            }
            ReplayAction::TerminalRestart(snapshot) => {
                PreparedReplay::ReadOnly(terminal_restart_result(self.target, snapshot, headers))
            }
            ReplayAction::Execute(replay) => replay.execute(self.target, now, headers),
        }
    }
}

pub(super) enum PreparedReplay {
    ReadOnly(Response),
    Executed {
        outcome: Value,
        wire: Option<Response>,
    },
}

impl PreparedReplay {
    pub(super) fn outcome(&self) -> Option<&Value> {
        match self {
            Self::ReadOnly(_) => None,
            Self::Executed { outcome, .. } => Some(outcome),
        }
    }

    pub(super) fn into_response(self, headers: &HeaderMap) -> Response {
        match self {
            Self::ReadOnly(wire)
            | Self::Executed {
                wire: Some(wire), ..
            } => wire,
            Self::Executed {
                outcome,
                wire: None,
            } => json_reply(outcome, headers),
        }
    }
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
    if matches!(route, ReplayRoute::ResumeStream)
        && let Some(status) = state.terminal_status()
    {
        return Ok(ReplayPlan {
            target,
            action: ReplayAction::TerminalResume(status),
        });
    }
    let action = match (route, state) {
        (
            ReplayRoute::Restart(Reply::Json),
            RunState::ProcessorComplete(ProcessorCompletion::Success),
        ) => ReplayAction::TerminalRestart(snapshot),
        _ if !native => return Err(ReplayError::ForeignRun),
        _ => ReplayAction::Execute(plan_processor(
            route,
            ProcessorWorkflow::parse(workflow_id)?,
            state,
            snapshot,
            body,
        )?),
    };
    Ok(ReplayPlan { target, action })
}

fn plan_processor<'a>(
    route: ReplayRoute,
    workflow: ProcessorWorkflow,
    state: RunState<'_>,
    snapshot: &'a Value,
    body: Option<&Value>,
) -> Result<ProcessorReplay<'a>, ReplayError> {
    let (checkpoint, start, reply) = match (route, state) {
        (ReplayRoute::Resume | ReplayRoute::ResumeStream, RunState::Suspended) => {
            let body = replay_options(body, &["step", "resumeData"])?;
            if let Some(step) = body.and_then(|body| body.get("step")) {
                step_index(Some(step), workflow.steps())?;
            }
            return Err(ReplayError::UnsupportedContinuation);
        }
        (ReplayRoute::Restart(reply), RunState::Running) => {
            replay_options(body, &[])?;
            let checkpoint = ProcessorCheckpoint::read(workflow, snapshot)?;
            let start = checkpoint.restart_at()?;
            (checkpoint, start, reply)
        }
        (ReplayRoute::TimeTravel(reply), RunState::ProcessorComplete(completion)) => {
            let body = replay_options(body, &["step"])?;
            let start = step_index(body.and_then(|body| body.get("step")), workflow.steps())?;
            let checkpoint = ProcessorCheckpoint::read(workflow, snapshot)?;
            checkpoint.terminal_path(completion)?;
            if start >= checkpoint.path_len {
                return Err(ReplayError::StepNotInCheckpoint);
            }
            (checkpoint, start, reply)
        }
        _ => return Err(ReplayError::WrongState),
    };
    ProcessorReplay::from_checkpoint(checkpoint, start, reply)
}

fn json_reply(value: Value, headers: &HeaderMap) -> Response {
    super::native_json(StatusCode::OK, value, headers)
}

fn terminal_restart_result(
    target: ReplayTarget<'_>,
    snapshot: &Value,
    headers: &HeaderMap,
) -> Response {
    let input = snapshot
        .get("context")
        .and_then(|context| context.get("input"));
    let mut result = json!({"runId": target.run_id, "status": "success", "steps": {}});
    if let Some(input) = input {
        result["input"] = input.clone();
        result["steps"]["input"] = input.clone();
    }
    if let Some(value) = snapshot.get("result") {
        result["result"] = value.clone();
    }
    json_reply(result, headers)
}

fn terminal_resume_stream(target: ReplayTarget<'_>, status: &str, headers: &HeaderMap) -> Response {
    let message = "This workflow run was not suspended";
    let ReplayTarget {
        workflow_id,
        run_id,
    } = target;
    let events = [
        json!({"type": "workflow-start", "runId": run_id, "from": "WORKFLOW", "payload": {"workflowId": workflow_id}}).to_string(),
        json!({
            "type": "workflow-finish", "runId": run_id, "from": "WORKFLOW",
            "payload": {
                "workflowStatus": "failed",
                "metadata": {
                    "errorMessage": message,
                    "error": {
                        "message": message,
                        "domain": "MASTRA_WORKFLOW",
                        "category": "USER",
                        "code": "WORKFLOW_RUN_NOT_SUSPENDED",
                        "details": {"workflowId": workflow_id, "runId": run_id, "status": status}
                    }
                },
                "output": {"usage": {}}
            }
        }).to_string(),
    ];
    respond(Body::from(frame(&events)), headers)
}

#[cfg(test)]
#[path = "factory-mastra-api-workflow-resume-tests.rs"]
mod tests;
