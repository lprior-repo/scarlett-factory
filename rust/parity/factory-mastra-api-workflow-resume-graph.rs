use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};

use super::super::factory_mastra_api_workflows::{is_processor_workflow, processor_output};

pub(super) const MAX_STEPS: usize = 64;

pub(super) type EmitStep<'a> = dyn FnMut(&str, Value) + 'a;

#[derive(Default)]
pub(super) struct Options {
    pub step: Option<Vec<String>>,
    pub data: Option<Value>,
    pub request_context: Map<String, Value>,
    pub per_step: bool,
}

pub(super) struct Graph<'a> {
    workflow_id: &'a str,
    serialized: &'a Value,
    steps: Vec<&'a str>,
    pub persists: bool,
}

impl<'a> Graph<'a> {
    pub fn resolve(workflow_id: &'a str, info: &'a Value) -> Result<Self, String> {
        let persists = match workflow_id {
            id if is_processor_workflow(id) => false,
            #[cfg(test)]
            fixture::ID => true,
            _ => return Err(format!("No local resume graph for workflow \"{workflow_id}\"")),
        };
        let serialized = &info["stepGraph"];
        let steps = serialized
            .as_array()
            .filter(|steps| !steps.is_empty() && steps.len() <= MAX_STEPS)
            .and_then(|steps| {
                steps
                    .iter()
                    .map(|entry| {
                        (entry["type"] == "step")
                            .then(|| entry["step"]["id"].as_str())
                            .flatten()
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .ok_or_else(|| format!("Workflow \"{workflow_id}\" has no supported local step graph"))?;
        Ok(Self {
            workflow_id,
            serialized,
            steps,
            persists,
        })
    }

    pub fn plan(&self, snapshot: &Value, options: Options) -> Result<Plan, String> {
        let context = snapshot["context"]
            .as_object()
            .ok_or("No suspended steps found in this workflow run")?;
        let suspended = snapshot["suspendedPaths"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(id, _)| {
                context
                    .get(*id)
                    .is_some_and(|step| step["status"] == "suspended")
            })
            .map(|(id, path)| (id.as_str(), path))
            .collect::<Vec<_>>();
        let (id, path) = select_step(&suspended, options.step.as_deref())?;
        let index = path
            .as_array()
            .and_then(|path| match path.as_slice() {
                [index] => index.as_u64().and_then(|index| usize::try_from(index).ok()),
                _ => None,
            })
            .filter(|&index| self.steps.get(index) == Some(&id));
        let Some(index) = index else {
            return Err(format!(
                "Suspended step \"{id}\" does not match the registered workflow graph"
            ));
        };
        #[cfg(test)]
        if self.workflow_id == fixture::ID {
            fixture::validate_resume(options.data.as_ref())?;
        }
        let prior = &snapshot["context"][id];
        let payload = prior.get("payload").or_else(|| match index.checked_sub(1) {
            Some(previous) => self
                .steps
                .get(previous)
                .and_then(|id| context.get(*id))
                .and_then(|step| step.get("output")),
            None => context.get("input"),
        });
        Ok(Plan {
            index,
            prior: Some(Prior {
                record: prior.clone(),
                resume_data: options.data,
            }),
            payload: payload.cloned(),
            context: context.clone(),
            path: snapshot["stepExecutionPath"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
            state: snapshot
                .get("value")
                .cloned()
                .unwrap_or_else(|| json!({})),
            request_context: merge_request_context(snapshot, options.request_context),
            per_step: options.per_step,
        })
    }

    fn call(&self, id: &str, call: Call<'_>) -> Outcome {
        #[cfg(test)]
        if self.workflow_id == fixture::ID {
            return fixture::execute(id, call);
        }
        let Call { payload, .. } = call;
        if let Some(payload) = payload
            && payload.is_object()
            && payload.get("phase").is_none()
        {
            return Outcome::Success(payload.clone());
        }
        match processor_output(self.workflow_id, id, payload) {
            Ok(output) => Outcome::Success(output),
            Err(error) => Outcome::Failed(error),
        }
    }

    pub fn execute(
        &self,
        run_id: &str,
        mut plan: Plan,
        mut emit: Option<&mut EmitStep<'_>>,
    ) -> Execution<'a> {
        let mut active_index = plan.index;
        let mut outcome = Completion::Paused;
        for (index, &id) in self.steps.iter().enumerate().skip(plan.index) {
            active_index = index;
            let prior = plan.prior.take();
            if prior.is_none() {
                plan.path.push(json!(id));
            }
            let start = start_record(plan.payload.as_ref(), prior.as_ref());
            let call_id = emit.as_ref().map(|_| uuid::Uuid::new_v4().to_string());
            if let (Some(emit), Some(call_id)) = (emit.as_deref_mut(), &call_id) {
                emit("workflow-step-start", event_step(id, call_id, &start));
            }
            let (record, completion) = self.execute_step(id, &mut plan, prior.as_ref(), start);
            if let (Some(emit), Some(call_id)) = (emit.as_deref_mut(), &call_id) {
                let event = if matches!(completion, Completion::Suspended { .. }) {
                    "workflow-step-suspended"
                } else {
                    "workflow-step-result"
                };
                emit(event, event_step(id, call_id, &record));
            }
            plan.context.insert(id.to_owned(), record);
            outcome = completion;
            if !matches!(outcome, Completion::Success(_)) {
                break;
            }
            if plan.per_step {
                outcome = Completion::Paused;
                break;
            }
        }
        Execution {
            run_id: run_id.to_owned(),
            timestamp: Utc::now(),
            serialized: self.serialized,
            plan,
            active_index,
            outcome,
        }
    }

    fn execute_step(
        &self,
        id: &str,
        plan: &mut Plan,
        prior: Option<&Prior>,
        mut record: Value,
    ) -> (Value, Completion) {
        if let Some(record) = record.as_object_mut() {
            record.remove("suspendPayload");
        }
        let out = self.call(
            id,
            Call {
                payload: plan.payload.as_ref(),
                prior,
                state: &mut plan.state,
                request_context: &plan.request_context,
            },
        );
        let now = json!(Utc::now().timestamp_millis());
        let completion = match out {
            Outcome::Success(output) => {
                plan.payload = Some(output.clone());
                record["output"] = output.clone();
                record["endedAt"] = now;
                Completion::Success(output)
            }
            Outcome::Failed(error) => {
                record["error"] = error.clone();
                record["endedAt"] = now;
                Completion::Failed(error)
            }
            Outcome::Suspended(payload) => {
                record["suspendPayload"] = payload.clone();
                record["suspendedAt"] = now;
                Completion::Suspended {
                    id: id.to_owned(),
                    payload,
                }
            }
        };
        record["status"] = json!(completion.status());
        (record, completion)
    }
}

fn merge_request_context(snapshot: &Value, incoming: Map<String, Value>) -> Map<String, Value> {
    let mut merged = snapshot["requestContext"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    for (alias, key) in [
        ("user", "mastra__user"),
        ("userRoles", "mastra__userRoles"),
        ("userPermissions", "mastra__userPermissions"),
    ] {
        if merged.contains_key(key) {
            merged.remove(alias);
        }
    }
    merged.extend(incoming);
    for key in [
        "mastra__authToken",
        "mastra__normalizedUser",
        "mastra__user",
        "mastra__userRoles",
        "mastra__userPermissions",
        "mastra__knowledgePrincipals",
    ] {
        merged.remove(key);
    }
    merged
}

fn select_step<'a>(
    suspended: &[(&'a str, &'a Value)],
    step: Option<&[String]>,
) -> Result<(&'a str, &'a Value), String> {
    let Some(step) = step else {
        return match suspended {
            [] => Err("No suspended steps found in this workflow run".to_owned()),
            [only] => Ok(*only),
            many => {
                let paths = many.iter().map(|(id, _)| format!("[{id}]")).collect::<Vec<_>>().join(", ");
                Err(format!("Multiple suspended steps found: {paths}. Please specify which step to resume using the \"step\" parameter."))
            }
        };
    };
    let requested = step.first().map_or("undefined", String::as_str);
    let selected = suspended
        .iter()
        .find(|(id, _)| *id == requested)
        .copied()
        .ok_or_else(|| {
            let available = suspended
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>()
                .join(", ");
            format!("This workflow step \"{requested}\" was not suspended. Available suspended steps: [{available}]")
        })?;
    if step.len() != 1 || suspended.len() != 1 {
        return Err("Resume requires a single suspension in the local flat workflow graph".to_owned());
    }
    Ok(selected)
}

struct Prior {
    record: Value,
    resume_data: Option<Value>,
}

pub(super) struct Plan {
    index: usize,
    prior: Option<Prior>,
    payload: Option<Value>,
    context: Map<String, Value>,
    path: Vec<Value>,
    state: Value,
    request_context: Map<String, Value>,
    per_step: bool,
}

struct Call<'a> {
    payload: Option<&'a Value>,
    #[cfg_attr(not(test), allow(dead_code))]
    prior: Option<&'a Prior>,
    #[cfg_attr(not(test), allow(dead_code))]
    state: &'a mut Value,
    #[cfg_attr(not(test), allow(dead_code))]
    request_context: &'a Map<String, Value>,
}

enum Outcome {
    Success(Value),
    Failed(Value),
    #[cfg_attr(not(test), allow(dead_code))]
    Suspended(Value),
}

pub(super) enum Completion {
    Success(Value),
    Failed(Value),
    Suspended { id: String, payload: Value },
    Paused,
}

impl Completion {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Success(_) => "success",
            Self::Failed(_) => "failed",
            Self::Suspended { .. } => "suspended",
            Self::Paused => "paused",
        }
    }
}

fn start_record(payload: Option<&Value>, prior: Option<&Prior>) -> Value {
    let mut record = json!({"status": "running"});
    if let Some(payload) = payload {
        record["payload"] = payload.clone();
    }
    let now = json!(Utc::now().timestamp_millis());
    if let Some(metadata) = prior.and_then(|prior| prior.record.get("metadata")) {
        record["metadata"] = metadata.clone();
    }
    match prior.and_then(|prior| prior.resume_data.as_ref().map(|data| (prior, data))) {
        Some((prior, data)) => {
            if let Some(started) = prior.record.get("startedAt") {
                record["startedAt"] = started.clone();
            }
            record["resumedAt"] = now;
            record["resumePayload"] = data.clone();
            if let Some(payload) = prior.record.get("suspendPayload") {
                record["suspendPayload"] = payload.clone();
            }
        }
        None => record["startedAt"] = now,
    }
    record
}

fn event_step(id: &str, call_id: &str, record: &Value) -> Value {
    let mut event = record.clone();
    event["stepName"] = json!(id);
    event["id"] = json!(id);
    event["stepCallId"] = json!(call_id);
    event
}

pub(super) struct Execution<'a> {
    run_id: String,
    timestamp: DateTime<Utc>,
    serialized: &'a Value,
    plan: Plan,
    active_index: usize,
    pub outcome: Completion,
}

impl Execution<'_> {
    pub fn response(&self) -> Value {
        let mut steps = self.plan.context.clone();
        let mut previous_output = self.plan.context.get("input");
        for id in self.plan.path.iter().filter_map(Value::as_str) {
            if let Some(step) = steps.get_mut(id).and_then(Value::as_object_mut) {
                if previous_output.is_some() && step.get("payload") == previous_output {
                    step.remove("payload");
                }
                if step.get("status").and_then(Value::as_str) == Some("success") {
                    previous_output = self
                        .plan
                        .context
                        .get(id)
                        .and_then(|step| step.get("output"));
                }
            }
        }
        let mut response = json!({
            "runId": self.run_id,
            "status": self.outcome.status(),
            "stepExecutionPath": self.plan.path,
            "steps": steps,
        });
        if let Some(input) = self.plan.context.get("input") {
            response["input"] = input.clone();
        }
        match &self.outcome {
            Completion::Success(result) => response["result"] = result.clone(),
            Completion::Failed(error) => response["error"] = error.clone(),
            Completion::Suspended { id, payload } => {
                response["suspended"] = json!([[id]]);
                response["suspendPayload"] = json!({ id: payload });
            }
            Completion::Paused => {}
        }
        response
    }

    pub fn snapshot(&self, mut previous: Value) -> Value {
        if let Some(fields) = previous.as_object_mut() {
            for field in ["steps", "result", "error", "suspendPayload", "suspended"] {
                fields.remove(field);
            }
        }
        previous["runId"] = json!(self.run_id);
        previous["status"] = json!(self.outcome.status());
        previous["value"] = self.plan.state.clone();
        previous["context"] = json!(self.plan.context);
        previous["timestamp"] = json!(self.timestamp.timestamp_millis());
        previous["serializedStepGraph"] = self.serialized.clone();
        previous["stepExecutionPath"] = json!(self.plan.path);
        previous["activePaths"] = json!([self.active_index]);
        for field in ["suspendedPaths", "waitingPaths", "activeStepsPath", "resumeLabels"] {
            previous[field] = json!({});
        }
        previous["requestContext"] = json!(self.plan.request_context);
        match &self.outcome {
            Completion::Success(result) => previous["result"] = result.clone(),
            Completion::Failed(error) => previous["error"] = error.clone(),
            Completion::Suspended { id, .. } => {
                previous["suspendedPaths"] = json!({ id: [self.active_index] });
            }
            Completion::Paused => {}
        }
        previous
    }
}

#[cfg(test)]
#[path = "factory-mastra-api-workflow-resume-fixture.rs"]
pub(in super::super) mod fixture;
