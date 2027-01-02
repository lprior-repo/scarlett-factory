use super::{Execution, Services, StartError, StartMode, timetravel};
use scarlett_runtime::{pg::workflow_run_checkpoints::RunWriteFence, workflow::journal};
use futures_util::{StreamExt, future::LocalBoxFuture, stream};
use std::collections::HashMap;
use tokio::sync::Mutex;

#[path = "operations.rs"]
mod operations;
use chrono::Utc;
use scarlett_core::{
    contracts::workflow_recovery::{
        MAX_TIMER_DELAY_MS, timer_duration_from_ms, timer_duration_until,
    },
    workflows::{Evaluation, mapping},
};
use serde_json::{Map, Value, json};
use std::time::Duration;

async fn sleep_bounded(mut duration: Duration) {
    let chunk = Duration::from_millis(MAX_TIMER_DELAY_MS as u64);
    while !duration.is_zero() {
        let delay = duration.min(chunk);
        tokio::time::sleep(delay).await;
        duration -= delay;
    }
}

async fn wait(entry: &Value) -> Result<i64, String> {
    let started = Utc::now();
    let delay = match entry["type"].as_str() {
        Some("sleep") => {
            timer_duration_from_ms(entry["duration"].as_f64().ok_or("Invalid duration")?)
        }
        Some("sleepUntil") => {
            timer_duration_until(entry["date"].as_str().ok_or("Invalid date")?, started)
        }
        _ => return Err("Expected a timer".to_owned()),
    }
    .map_err(|cause| cause.to_string())?;
    sleep_bounded(delay).await;
    Ok(Utc::now().timestamp_millis())
}

impl Execution {
    async fn run_leaf(&mut self, entry: &Value, input: Value) -> Result<Value, Value> {
        let id = entry["id"].as_str();
        if let Some(id) = id {
            self.path.push(id.to_owned());
        }
        let started = Utc::now().timestamp_millis();
        let result = match entry["type"].as_str() {
            Some("mapping") => mapping::evaluate(
                Evaluation {
                    init_data: &self.init_data,
                    state: &self.state,
                    request_context: &self.request_context,
                    step_results: &self.step_results,
                },
                entry,
                &input,
            ),
            Some("sleep" | "sleepUntil") => wait(entry).await.map(|_| input.clone()),
            _ => Err("Unsupported workflow operation".into()),
        }
        .map_err(|message| json!({"message":message,"stepId":id}));
        if let Some(id) = id {
            match &result {
                Ok(output) => {
                    self.record_output(id, started, Utc::now().timestamp_millis(), &input, output)
                }
                Err(error) => self.record_failure(id, started, input, error.clone()),
            }
        }
        result
    }
}

pub(super) enum Stop {
    Failed(Value),
    Suspended,
    Storage(StartError),
    Sleep(i64),
}

impl Stop {
    fn failure(message: impl ToString) -> Self {
        Self::Failed(json!({"message":message.to_string()}))
    }
}

pub(super) struct Progress<'a> {
    services: &'a Services<'a>,
    key: journal::RunKey<'a>,
    fence: RunWriteFence<'a>,
    previous: HashMap<&'a str, &'a Value>,
    records: &'a [Value],
    index: usize,
    next: Mutex<i32>,
    mode: StartMode,
}

pub(super) fn restore(execution: &mut Execution, event: &Value, step: &Value) {
    let (Some(id), Some(key)) = (event["id"].as_str(), event["key"].as_str()) else { return };
    execution.step_results.insert(id.to_owned(), step["output"].clone());
    execution.steps.insert(key.to_owned(), step.clone());
    if !execution.path.iter().any(|item| item == key) {
        execution.path.push(key.to_owned());
    }
}

impl<'a> Progress<'a> {
    pub(super) fn new(
        services: &'a Services<'a>, key: journal::RunKey<'a>, fence: RunWriteFence<'a>,
        records: &'a [Value], index: usize, sequence: i32, mode: StartMode,
    ) -> Self {
        let previous = records.iter().filter(|event| event["type"] == "progress" && event["index"] == index)
            .filter_map(|event| Some((event["instancePath"].as_str()?, event))).collect();
        Self { services, key, fence, previous, records, index, next: Mutex::new(sequence), mode }
    }

    pub(super) fn sequence(mut self) -> i32 {
        *self.next.get_mut()
    }

    async fn append(&self, record: Value) -> Result<(), Stop> {
        let mut next = self.next.lock().await;
        if *next as usize >= journal::MAX_RECORDS {
            return Err(Stop::failure("Workflow journal capacity exceeded"));
        }
        journal::append(&self.services.storage.pool, self.key, self.fence, *next, &record)
            .await.map_err(|error| Stop::Storage(StartError::Database(error)))?;
        *next += 1;
        Ok(())
    }

    pub(super) async fn execute(&self, execution: &mut Execution, entry: &Value, input: Value, instance: String, started: i64) -> Result<Value, Stop> {
        self.visit(execution, entry, input, instance, false, Some(started)).await
    }

    fn visit<'b>(&'b self, execution: &'b mut Execution, entry: &'b Value, mut input: Value, instance: String, repeated: bool, root: Option<i64>) -> LocalBoxFuture<'b, Result<Value, Stop>> {
        Box::pin(async move {
            let prior = self.previous.get(instance.as_str()).copied();
            if let Some(event) = prior.filter(|event| event.get("step").is_some()) {
                timetravel::restore_retained(execution, &instance);
                let prefix = format!("{instance}/");
                for descendant in self.records.iter().filter(|record| {
                    record["type"] == "progress" && record["index"] == self.index
                        && record["instancePath"].as_str().is_some_and(|path| path.starts_with(&prefix))
                        && record.get("step").is_some()
                }) {
                    restore(execution, descendant, &descendant["step"]);
                }
                restore(execution, event, &event["step"]);
                return Ok(event["step"]["output"].clone());
            }
            if root.is_none() && let Some(output) = timetravel::before_entry(execution, entry, &mut input, &instance) {
                return Ok(output);
            }
            let started = prior.and_then(|record| record["startedAtMs"].as_i64()).or(root).unwrap_or_else(|| Utc::now().timestamp_millis());
            let id = entry["id"].as_str();
            let key = id.map(|id| if repeated { format!("{id}@{instance}") } else { id.to_owned() });
            let kind = entry["type"].as_str().ok_or_else(|| Stop::failure("Missing operation"))?;
            if prior.is_some() && matches!(kind, "agent" | "tool" | "classifier") && timetravel::resume_data(execution, entry, &instance).is_none() {
                let key = key.clone().ok_or_else(|| Stop::failure("Missing operation id"))?;
                execution.path.push(key.clone());
                execution.steps.insert(key, json!({"status":"suspended","startedAt":started,"input":input,"suspendPayload":{"reason":"effect_outcome_uncertain"},"instancePath":instance}));
                return Err(Stop::Suspended);
            }
            let effect = matches!(kind, "agent" | "tool" | "classifier" | "workflow");
            let timer = matches!(kind, "sleep" | "sleepUntil");
            if root.is_some() && (timer || kind == "mapping") {
                let anchored = super::durable_timer::anchored_entry(entry, started, Utc::now().timestamp_millis()).map_err(Stop::failure)?;
                let output = execution.run_leaf(&anchored, input).await.map_err(Stop::Failed)?;
                if let (Some(id), Some(key)) = (id, key) {
                    execution.steps[&key]["instancePath"] = json!(instance);
                    self.append(json!({"type":"progress","index":self.index,"instancePath":instance,"startedAtMs":started,"id":id,"key":key,"step":execution.steps[&key]})).await?;
                }
                return Ok(output);
            }
            let mut child_id = (kind == "workflow").then(|| prior.and_then(|event| event["childRunId"].as_str()).map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned));
            let (entry, timer_date) = if timer {
                let recorded = prior.and_then(|record| record["date"].as_str());
                super::durable_timer::fixed_timer(entry, recorded, &input, execution)
            } else {
                (std::borrow::Cow::Borrowed(entry), None)
            };
            let entry = entry.as_ref();
            if prior.is_none() && (effect || timer) {
                let mut event = json!({"type":"progress","index":self.index,"instancePath":instance,"startedAtMs":started,"id":id,"key":key,"childRunId":child_id});
                if let Some(date) = timer_date {
                    event["date"] = json!(date);
                }
                self.append(event).await?;
            }
            if let Some(key) = &key { execution.path.push(key.clone()); }
            let result = if entry.get("inputSchema").is_some_and(|schema| !crate::units::json_schema::matches_schema(&input, schema)) {
                Err(Stop::failure("Step input does not match inputSchema"))
            } else { match kind {
                "mapping" => mapping::evaluate(Evaluation { init_data: &execution.init_data, state: &execution.state, request_context: &execution.request_context, step_results: &execution.step_results }, entry, &input).map_err(Stop::failure),
                "sleep" | "sleepUntil" => {
                    let now = Utc::now().timestamp_millis();
                    if self.mode == StartMode::Recover && let Some(wake) = super::durable_timer::wake_at(entry, started, now).map_err(Stop::failure)? {
                        return Err(Stop::Sleep(wake));
                    }
                    let anchored = super::durable_timer::anchored_entry(entry, started, now).map_err(Stop::failure)?;
                    wait(&anchored).await.map(|_| input.clone()).map_err(Stop::failure)
                }
                "suspend" => {
                    if let Some(data) = timetravel::resume_data(execution, entry, &instance) {
                        if entry.get("resumeSchema").is_some_and(|schema| !crate::units::json_schema::matches_schema(data, schema)) {
                            return Err(Stop::failure("Resume input does not match resumeSchema"));
                        }
                        Ok(data.clone())
                    } else {
                        let payload = timetravel::suspend_data(execution, entry, &instance).unwrap_or(&entry["payload"]);
                        if entry.get("suspendSchema").is_some_and(|schema| !crate::units::json_schema::matches_schema(payload, schema)) {
                            return Err(Stop::failure("Suspension payload does not match suspendSchema"));
                        }
                        let record = json!({"status":"suspended","startedAt":started,"input":input,"suspendPayload":payload,"instancePath":instance});
                        execution.steps.insert(key.ok_or_else(|| Stop::failure("Missing suspension id"))?, record);
                        return Err(Stop::Suspended);
                    }
                }
                "workflow" => {
                    let child = self.child(execution, entry, &input, &instance, child_id.as_deref().ok_or_else(|| Stop::failure("Missing child id"))?).await;
                    match child {
                        Ok(snapshot) => {
                            if let Some(actual) = snapshot["runId"].as_str() { child_id = Some(actual.to_owned()); }
                            match snapshot["status"].as_str() {
                                Some("success") => Ok(snapshot["result"].clone()),
                                Some("suspended" | "paused") => {
                                    let record = json!({"status":"suspended","startedAt":started,"input":input,"childRunId":child_id,"steps":snapshot["steps"],"suspendPayload":snapshot["suspendPayload"],"instancePath":instance});
                                    execution.steps.insert(key.ok_or_else(|| Stop::failure("Missing workflow id"))?, record);
                                    return Err(Stop::Suspended);
                                }
                                _ => Err(Stop::failure("Child workflow failed")),
                            }
                        }
                        Err(stop) => Err(stop),
                    }
                }
                "agent" | "tool" | "classifier" => {
                    if let Some(output) = timetravel::resume_data(execution, entry, &instance) {
                        Ok(output.clone())
                    } else {
                        self.invoke(execution, entry, &input, &instance).await
                    }
                }
                _ => self.composite(execution, entry, &input, &instance, repeated).await,
            }};
            let result = result.and_then(|output| {
                if entry.get("outputSchema").is_some_and(|schema| !schema.is_null() && !crate::units::json_schema::matches_schema(&output, schema)) {
                    Err(Stop::failure("Step output does not match outputSchema"))
                } else {
                    Ok(output)
                }
            });
            let output = match result {
                Ok(value) => value,
                Err(Stop::Failed(mut error)) => {
                    if let Some(key) = key {
                        error["stepId"] = json!(id);
                        execution.record_failure(&key, started, input, error.clone());
                        execution.steps[&key]["instancePath"] = json!(instance);
                        if let Some(child) = child_id { execution.steps[&key]["childRunId"] = json!(child); }
                    }
                    return Err(Stop::Failed(error));
                }
                Err(stop) => return Err(stop),
            };
            if let (Some(id), Some(key)) = (id, key) {
                let mut step = json!({"status":"success","startedAt":started,"endedAt":Utc::now().timestamp_millis(),"input":input,"output":output,"instancePath":instance});
                if let Some(child) = child_id { step["childRunId"] = json!(child); }
                if root.is_none() || effect || kind == "suspend" {
                    self.append(json!({"type":"progress","index":self.index,"instancePath":instance,"startedAtMs":started,"id":id,"key":key,"step":step})).await?;
                }
                execution.steps.insert(key, step);
                execution.step_results.insert(id.to_owned(), output.clone());
                if root.is_none() && timetravel::stop_after(execution, &instance) { return Err(Stop::Suspended); }
            }
            Ok(output)
        })
    }
}
#[cfg(test)]
mod timer_tests {
    use super::{MAX_TIMER_DELAY_MS, sleep_bounded};
    use std::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn bounded_sleep_preserves_remainder_across_chunks() {
        let wait = Duration::from_millis(MAX_TIMER_DELAY_MS as u64 + 10);
        let started = tokio::time::Instant::now();
        sleep_bounded(wait).await;
        assert_eq!(started.elapsed(), wait);
    }
}
