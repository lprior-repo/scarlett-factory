use std::time::Duration;

use chrono::Utc;
use futures_util::future::join_all;
use serde_json::{Map, Value, json};

use super::{Execution, invoke_agent, invoke_tool};
use scarlett_core::contracts::workflow_recovery::{
    MAX_TIMER_DELAY_MS, timer_duration_from_ms, timer_duration_until,
};

async fn sleep_bounded(mut duration: Duration) {
    let maximum = Duration::from_millis(MAX_TIMER_DELAY_MS as u64);
    while duration > maximum {
        tokio::time::sleep(maximum).await;
        duration -= maximum;
    }
    tokio::time::sleep(duration).await;
}

impl Execution<'_> {
    pub(super) async fn run_graph(
        &mut self,
        graph: &[Value],
        input: Value,
    ) -> Result<Value, Value> {
        let mut previous = input;
        for entry in graph {
            previous = self.run_entry(entry, previous).await?;
        }
        Ok(previous)
    }

    pub(super) fn run_entry<'a>(
        &'a mut self,
        entry: &'a Value,
        input: Value,
    ) -> futures_util::future::BoxFuture<'a, Result<Value, Value>> {
        Box::pin(async move {
            let id = entry.get("id").and_then(Value::as_str);
            let started = Utc::now().timestamp_millis();
            let input_value = input.clone();
            if let Some(id) = id.filter(|id| !id.is_empty()) {
                self.path.push(id.to_owned());
            }
            let result = self.run_entry_inner(entry, input).await;
            if let Some(id) = id.filter(|id| !id.is_empty()) {
                match &result {
                    Ok(output) => self.record_output(id, started, input_value, output.clone()),
                    Err(error) => self.record_failure(id, started, input_value, error.clone()),
                }
            }
            result
        })
    }

    fn run_entry_inner<'a>(
        &'a mut self,
        entry: &'a Value,
        input: Value,
    ) -> futures_util::future::BoxFuture<'a, Result<Value, Value>> {
        Box::pin(async move {
            match entry.get("type").and_then(Value::as_str) {
                Some("mapping") => self.map(entry, &input),
                Some("agent" | "tool" | "classifier" | "workflow") => {
                    let id = entry.get("id").and_then(Value::as_str).unwrap_or_default();
                    let output = match entry["type"].as_str() {
                        Some("agent") => match entry.get("agentId").and_then(Value::as_str) {
                            Some(agent_id) => invoke_agent(
                                self.services,
                                agent_id,
                                self.stack
                                    .last()
                                    .ok_or_else(|| step_error(id, "Missing workflow scope"))?,
                                self.run_id,
                                id,
                                &input,
                                entry.get("outputSchema"),
                                &self.request_context,
                            )
                            .await
                            .map_err(|e| step_error(id, &e.to_string()))?,
                            None => return Err(step_error(id, "Agent step has no agentId")),
                        },
                        Some("tool") => match entry.get("toolId").and_then(Value::as_str) {
                            Some(tool_id) => invoke_tool(
                                self.services.storage,
                                tool_id,
                                &input,
                                self.services.headers,
                            )
                            .await
                            .map_err(|e| step_error(id, &e.to_string()))?,
                            None => return Err(step_error(id, "Tool step has no toolId")),
                        },
                        Some("classifier") => {
                            let classifier_id = entry
                                .get("classifierId")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            return Err(step_error(
                                id,
                                &format!("Classifier {classifier_id:?} not found"),
                            ));
                        }
                        Some("workflow") => {
                            let workflow_id = entry
                                .get("workflowId")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            self.run_nested(workflow_id, id, &input)
                                .await
                                .map_err(|error| {
                                    step_error(
                                        id,
                                        &format!(
                                            "Nested workflow {workflow_id} failed: {}",
                                            error["message"].as_str().unwrap_or("unknown error")
                                        ),
                                    )
                                })?
                        }
                        _ => return Err(step_error(id, "Unsupported workflow step")),
                    };
                    Ok(output)
                }
                Some("sleep") => {
                    let id = entry.get("id").and_then(Value::as_str).unwrap_or_default();
                    let duration = entry
                        .get("duration")
                        .and_then(Value::as_f64)
                        .ok_or_else(|| step_error(id, "Sleep duration is not a number"))?;
                    let duration = timer_duration_from_ms(duration)
                        .map_err(|error| step_error(id, &error.to_string()))?;
                    sleep_bounded(duration).await;
                    Ok(input)
                }
                Some("sleepUntil") => {
                    let id = entry.get("id").and_then(Value::as_str).unwrap_or_default();
                    let date = entry
                        .get("date")
                        .and_then(Value::as_str)
                        .ok_or_else(|| step_error(id, "sleepUntil requires an ISO date"))?;
                    let duration = timer_duration_until(date, Utc::now())
                        .map_err(|error| step_error(id, &error.to_string()))?;
                    sleep_bounded(duration).await;
                    Ok(input)
                }
                Some("parallel") => self.run_parallel(entry, input).await,
                Some("foreach") => self.run_foreach(entry, input).await,
                Some("conditional") => self.run_conditional(entry, input).await,
                Some("loop") => self.run_loop(entry, input).await,
                Some(other) => Err(step_error(
                    entry.get("id").and_then(Value::as_str).unwrap_or(other),
                    &format!("Unsupported workflow graph entry type {other}"),
                )),
                None => Err(step_error(
                    "unknown",
                    "Workflow graph entry is missing its type",
                )),
            }
        })
    }

    async fn run_parallel(&mut self, entry: &Value, input: Value) -> Result<Value, Value> {
        let children = entry["steps"]
            .as_array()
            .ok_or_else(|| step_error("parallel", "Parallel steps must be an array"))?;
        let mut outputs = Map::new();
        let mut failure = None;
        for batch in scarlett_core::workflows::execution_batches(children, None) {
            let mut tasks = Vec::with_capacity(batch.len());
            for child in batch {
                let child_id = step_id(child).to_owned();
                let mut branch = self.branch();

                let input = input.clone();
                tasks.push(async move {
                    let result = branch.run_entry(child, input).await;
                    (child_id, result, branch)
                });
            }
            for (id, result, branch) in join_all(tasks).await {
                match result {
                    Ok(output) => {
                        outputs.insert(id, output);
                    }
                    Err(error) if failure.is_none() => failure = Some(error),
                    Err(_) => {}
                }
                self.merge_branch(branch);
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        let output = Value::Object(outputs);
        Ok(output)
    }

    async fn run_foreach(&mut self, entry: &Value, input: Value) -> Result<Value, Value> {
        let id = entry.get("id").and_then(Value::as_str).unwrap_or("foreach");
        let items = input
            .as_array()
            .ok_or_else(|| step_error(id, "Foreach input must be an array"))?;
        let child = entry
            .get("step")
            .ok_or_else(|| step_error(id, "Foreach step is missing"))?;
        let concurrency = entry.pointer("/opts/concurrency").and_then(Value::as_u64);
        let mut values = Vec::with_capacity(items.len());
        for batch in scarlett_core::workflows::execution_batches(items, concurrency) {
            let mut tasks = Vec::with_capacity(batch.len());
            for item in batch {
                let mut branch = self.branch();
                let item = item.clone();
                tasks.push(async move {
                    let result = branch.run_entry(child, item).await;
                    (result, branch)
                });
            }
            let mut failure = None;
            for (result, branch) in join_all(tasks).await {
                match result {
                    Ok(value) => values.push(value),
                    Err(error) if failure.is_none() => failure = Some(error),
                    Err(_) => {}
                }
                self.merge_branch(branch);
            }
            if let Some(error) = failure {
                return Err(error);
            }
        }
        let output = Value::Array(values);
        Ok(output)
    }

    async fn run_conditional(&mut self, entry: &Value, input: Value) -> Result<Value, Value> {
        let id = entry
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("conditional");
        let children = entry["steps"]
            .as_array()
            .ok_or_else(|| step_error(id, "Conditional steps must be an array"))?;
        let predicates = entry["predicates"]
            .as_array()
            .ok_or_else(|| step_error(id, "Conditional predicates must be an array"))?;
        if children.len() != predicates.len() {
            return Err(step_error(
                id,
                "Conditional steps and predicates are not aligned",
            ));
        }
        let mut outputs = Map::new();
        for (child, predicate) in children.iter().zip(predicates) {
            if self.evaluate_predicate(predicate, &input)? {
                let child_id = step_id(child).to_owned();
                let output = match self.run_entry(child, input.clone()).await {
                    Ok(output) => output,
                    Err(error) => return Err(error),
                };
                outputs.insert(child_id, output);
            }
        }
        let output = Value::Object(outputs);
        Ok(output)
    }

    async fn run_loop(&mut self, entry: &Value, input: Value) -> Result<Value, Value> {
        let id = entry.get("id").and_then(Value::as_str).unwrap_or("loop");
        let child = entry
            .get("step")
            .ok_or_else(|| step_error(id, "Loop step is missing"))?;
        let loop_type = entry
            .get("loopType")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let predicate = entry
            .get("predicate")
            .ok_or_else(|| step_error(id, "Loop predicate is missing"))?;
        let mut previous = input;
        for _ in 0..1024 {
            previous = match self.run_entry(child, previous).await {
                Ok(output) => output,
                Err(error) => return Err(error),
            };
            let matched = self.evaluate_predicate(predicate, &previous)?;
            if (loop_type == "dowhile" && !matched) || (loop_type == "dountil" && matched) {
                return Ok(previous);
            }
        }
        Err(step_error(
            id,
            "Workflow loop exceeded the 1024 iteration limit",
        ))
    }

    fn map(&self, entry: &Value, input: &Value) -> Result<Value, Value> {
        let id = entry.get("id").and_then(Value::as_str).unwrap_or("mapping");
        let context = scarlett_core::workflows::Evaluation {
            init_data: &self.init_data,
            state: &self.state,
            request_context: &self.request_context,
            step_results: &self.step_results,
        };
        scarlett_core::workflows::mapping::evaluate(context, entry, input)
            .map_err(|error| step_error(id, &error))
    }

    fn evaluate_predicate(&self, predicate: &Value, input: &Value) -> Result<bool, Value> {
        let context = scarlett_core::workflows::Evaluation {
            init_data: &self.init_data,
            state: &self.state,
            request_context: &self.request_context,
            step_results: &self.step_results,
        };
        scarlett_core::workflows::predicate::evaluate(context, predicate, input)
            .map_err(|error| step_error("predicate", &error))
    }
}

fn step_id(entry: &Value) -> &str {
    entry
        .get("id")
        .and_then(Value::as_str)
        .or_else(|| {
            entry
                .get("step")
                .and_then(|step| step.get("id"))
                .and_then(Value::as_str)
        })
        .unwrap_or("unknown")
}

fn step_error(id: &str, message: &str) -> Value {
    json!({"message": message, "stepId": id})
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
