use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::future::join_all;
use serde_json::{Map, Value, json};

use super::{Execution, invoke_agent, invoke_tool};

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

    fn run_entry<'a>(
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
                                self.services.readiness.clone(),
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
                    let duration =
                        Duration::try_from_secs_f64(duration / 1000.0).map_err(|_| {
                            step_error(id, "Sleep duration is outside the supported range")
                        })?;
                    tokio::time::sleep(duration).await;
                    Ok(input)
                }
                Some("sleepUntil") => {
                    let id = entry.get("id").and_then(Value::as_str).unwrap_or_default();
                    let date = entry
                        .get("date")
                        .and_then(Value::as_str)
                        .ok_or_else(|| step_error(id, "sleepUntil requires an ISO date"))?;
                    let at = DateTime::parse_from_rfc3339(date).map_err(|error| {
                        step_error(id, &format!("Invalid sleepUntil date: {error}"))
                    })?;
                    let now = Utc::now();
                    if at > now {
                        let duration = at
                            .signed_duration_since(now)
                            .to_std()
                            .map_err(|error| step_error(id, &error.to_string()))?;
                        tokio::time::sleep(duration).await;
                    }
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
        let mut failures = Vec::new();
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
                    Err(error) => failures.push(error),
                }
                self.merge_branch(branch);
            }
        }
        if let Some(error) = failures.into_iter().next() {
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
            let mut batch_values = Vec::with_capacity(batch.len());
            let mut failures = Vec::new();
            for (result, branch) in join_all(tasks).await {
                match result {
                    Ok(value) => batch_values.push(value),
                    Err(error) => failures.push(error),
                }
                self.merge_branch(branch);
            }
            if let Some(error) = failures.into_iter().next() {
                return Err(error);
            }
            values.extend(batch_values);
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
        let raw = entry
            .get("mapConfig")
            .ok_or_else(|| step_error(id, "Mapping has no mapConfig"))?;
        let Value::String(text) = raw else {
            return Err(step_error(id, "mapConfig must be a JSON-encoded object"));
        };
        let map_config = serde_json::from_str::<Value>(text)
            .map_err(|error| step_error(id, &format!("Invalid mapConfig JSON: {error}")))?;
        let config = map_config
            .as_object()
            .ok_or_else(|| step_error(id, "mapConfig must decode to an object"))?;
        let mut mapped = Map::with_capacity(config.len());
        for (field, source) in config {
            mapped.insert(
                field.clone(),
                self.map_source(source, input)
                    .map_err(|error| step_error(id, &error))?,
            );
        }
        Ok(Value::Object(mapped))
    }

    fn map_source(&self, source: &Value, input: &Value) -> Result<Value, String> {
        if let Some(value) = source.get("value") {
            return Ok(value.clone());
        }
        if let Some(path) = source.get("requestContextPath").and_then(Value::as_str) {
            return mapping_path(Some(&self.request_context), path, "request context");
        }
        if let Some(path) = source.get("path").and_then(Value::as_str) {
            if source.get("initData").and_then(Value::as_bool) == Some(true) {
                return mapping_path(Some(&self.init_data), path, "workflow input");
            }
            if let Some(step) = source.get("step") {
                let ids: Vec<&str> = match step {
                    Value::String(id) => vec![id.as_str()],
                    Value::Array(ids) if ids.iter().all(Value::is_string) => {
                        ids.iter().filter_map(Value::as_str).collect()
                    }
                    Value::Array(_) => {
                        return Err("Step mapping source ids must all be strings".to_owned());
                    }
                    _ => {
                        return Err(
                            "Step mapping source must be a step id or array of ids".to_owned()
                        );
                    }
                };
                let Some(id) = ids.into_iter().find(|id| {
                    self.step_results
                        .get(*id)
                        .is_some_and(|result| !result.is_null())
                }) else {
                    return Err("No referenced step has produced a result".to_owned());
                };
                return mapping_path(self.step_results.get(id), path, "step result");
            }
            return Err("Path mapping must select initData or a preceding step".to_owned());
        }
        if source.get("initData").is_some()
            && source.get("initData").and_then(Value::as_bool) != Some(true)
        {
            return Err("initData mapping source must be the boolean true".to_owned());
        }
        if let Some(template) = source.get("template").and_then(Value::as_str) {
            return self.render_template(template, input);
        }
        Err("Unknown mapping source".to_owned())
    }

    fn render_template(&self, template: &str, input: &Value) -> Result<Value, String> {
        let empty = Map::new();
        let request_context = self.request_context.as_object().unwrap_or(&empty);
        scarlett_core::contracts::workflow_mapping_template::resolve_template(
            template,
            scarlett_core::contracts::workflow_mapping_template::TemplateContext {
                input_data: Some(input),
                init_data: Some(&self.init_data),
                state: Some(&self.state),
                request_context,
            },
            &self.step_results,
        )
        .map(Value::String)
        .map_err(|error| error.to_string())
    }

    fn evaluate_predicate(&self, predicate: &Value, input: &Value) -> Result<bool, Value> {
        let op = predicate
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| step_error("predicate", "Predicate has no operator"))?;
        match op {
            "and" | "or" => {
                let args = predicate["args"]
                    .as_array()
                    .ok_or_else(|| step_error("predicate", "Predicate args must be an array"))?;
                let mut result = op == "and";
                for arg in args {
                    let current = self.evaluate_predicate(arg, input)?;
                    result = if op == "and" {
                        result && current
                    } else {
                        result || current
                    };
                }
                Ok(result)
            }
            "not" => Ok(!self.evaluate_predicate(&predicate["arg"], input)?),
            "exists" | "notExists" => {
                let path = predicate
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| step_error("predicate", "Predicate path is missing"))?;
                let exists = self.predicate_path(path, input).is_some();
                Ok(if op == "exists" { exists } else { !exists })
            }
            "truthy" | "falsy" => {
                let value = self.predicate_operand(predicate.get("value"), input);
                let truth = value.as_ref().is_some_and(js_truthy);
                Ok(if op == "truthy" { truth } else { !truth })
            }
            "in" | "notIn" => {
                let value = self
                    .predicate_operand(predicate.get("value"), input)
                    .unwrap_or(Value::Null);
                let found = predicate["set"]
                    .as_array()
                    .is_some_and(|set| set.contains(&value));
                Ok(if op == "in" { found } else { !found })
            }
            "eq" | "ne" | "lt" | "lte" | "gt" | "gte" => {
                let left = predicate
                    .get("left")
                    .and_then(|item| self.predicate_operand(Some(item), input))
                    .unwrap_or(Value::Null);
                let right = predicate
                    .get("right")
                    .and_then(|item| self.predicate_operand(Some(item), input))
                    .unwrap_or(Value::Null);
                let ordering = compare_values(&left, &right);
                Ok(match op {
                    "eq" => left == right,
                    "ne" => left != right,
                    "lt" => ordering == Some(std::cmp::Ordering::Less),
                    "lte" => matches!(
                        ordering,
                        Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
                    ),
                    "gt" => ordering == Some(std::cmp::Ordering::Greater),
                    "gte" => matches!(
                        ordering,
                        Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
                    ),
                    _ => false,
                })
            }
            _ => Err(step_error(
                "predicate",
                &format!("Unsupported predicate operator {op}"),
            )),
        }
    }

    fn predicate_operand(&self, operand: Option<&Value>, input: &Value) -> Option<Value> {
        let operand = operand?;
        if let Some(path) = operand.get("path").and_then(Value::as_str) {
            self.predicate_path(path, input)
        } else {
            operand.get("literal").cloned()
        }
    }

    fn predicate_path(&self, path: &str, input: &Value) -> Option<Value> {
        let (namespace, rest) = path.split_once('.').map_or((path, ""), |pair| pair);
        match namespace {
            "initData" => predicate_path_value(Some(&self.init_data), rest),
            "inputData" => predicate_path_value(Some(input), rest),
            "state" => predicate_path_value(Some(&self.state), rest),
            "requestContext" => predicate_path_value(Some(&self.request_context), rest),
            "stepResults" => {
                let (id, rest) = rest.split_once('.').map_or((rest, ""), |pair| pair);
                predicate_path_value(self.step_results.get(id), rest)
            }
            _ => None,
        }
    }
}

fn mapping_path(root: Option<&Value>, path: &str, label: &str) -> Result<Value, String> {
    let value = scarlett_core::contracts::workflow_mapping_template::traverse_mapping_path(
        root, path, label,
    )
    .map_err(|error| error.to_string())?
    .ok_or_else(|| format!("Path {path} is missing from {label}"))?;
    Ok(match value {
        scarlett_core::contracts::workflow_mapping_template::MappingValue::Borrowed(value) => {
            value.clone()
        }
        scarlett_core::contracts::workflow_mapping_template::MappingValue::ArrayLength(length) => {
            json!(length)
        }
    })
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

fn predicate_path_value<'a>(root: Option<&'a Value>, path: &str) -> Option<Value> {
    let value = scarlett_core::contracts::workflow_mapping_template::traverse_mapping_path(
        root,
        path,
        "predicate",
    )
    .ok()??;
    Some(match value {
        scarlett_core::contracts::workflow_mapping_template::MappingValue::Borrowed(value) => {
            value.clone()
        }
        scarlett_core::contracts::workflow_mapping_template::MappingValue::ArrayLength(length) => {
            json!(length)
        }
    })
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn compare_values(left: &Value, right: &Value) -> Option<std::cmp::Ordering> {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => left.as_f64()?.partial_cmp(&right.as_f64()?),
        (Value::String(left), Value::String(right)) => Some(left.cmp(right)),
        _ => None,
    }
}

fn step_error(id: &str, message: &str) -> Value {
    json!({"message": message, "stepId": id})
}
