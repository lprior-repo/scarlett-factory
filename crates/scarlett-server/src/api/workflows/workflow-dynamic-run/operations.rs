use super::*;
use super::super::{StoredScope, run_with_id};
use crate::units::workflow_dynamic_invoke;
use crate::units::contract::ProjectScope;
use crate::units::run_api::{classifiers, model_routes, models::Caller};
use std::sync::Arc;

async fn replay_child(services: &Services<'_>, workflow: &str, request: &Value) -> Result<Value, Stop> {
    let scope = StoredScope::of(services.extensions).ok_or_else(|| Stop::failure("Missing child workflow project scope"))?;
    let source = request["source"].as_str().ok_or_else(|| Stop::failure("Missing child source"))?;
    let fork = request["fork"].as_str().ok_or_else(|| Stop::failure("Missing child fork"))?;
    let resume = request["resume"].as_bool().ok_or_else(|| Stop::failure("Missing child replay mode"))?;
    let depth = request["depth"].as_u64().and_then(|value| u8::try_from(value).ok())
        .ok_or_else(|| Stop::failure("Invalid child replay depth"))?;
    if request["workflow"].as_str() != Some(workflow) {
        return Err(Stop::failure("Child workflow mismatch"));
    }
    let target = if resume { source } else { fork };
    let status: Option<String> = sqlx::query_scalar("SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2 AND project_id=$3")
        .bind(workflow).bind(target).bind(scope.project_key()).fetch_optional(&services.storage.pool).await
        .map_err(|error| Stop::Storage(StartError::Database(error)))?;
    if let Some(status) = status.as_deref() {
        if matches!(status, "running" | "waiting") {
            super::super::recovery::recover_one(services.storage, workflow, target).await.map_err(Stop::failure)?;
            return Err(Stop::Sleep(Utc::now().timestamp_millis() + 1000));
        }
        if !resume || status != "suspended" {
            return super::super::restart::stored_result(services.storage, scope, workflow, target, services.headers)
                .await.map_err(|response| Stop::failure(response.status()));
        }
    }
    let (result, _) = Box::pin(timetravel::replay_at_depth(services, scope, workflow, source, resume,
        &request["options"], Some(fork), depth)).await.map_err(|response| Stop::failure(response.status()))?;
    Ok(result)
}

fn operand<'a>(value: &'a Value, input: &'a Value) -> &'a Value {
    let Some(path) = value["path"].as_str() else { return value.get("value").unwrap_or(value) };
    let path = path.strip_prefix("inputData.").unwrap_or(path);
    if matches!(path, "inputData" | "." | "") { return input; }
    path.split('.').fold(input, |v, part| &v[part])
}

fn matches(condition: &Value, input: &Value) -> bool {
    if let Some(value) = condition.as_bool() { return value; }
    let left = operand(&condition["left"], input);
    let right = operand(&condition["right"], input);
    match condition["op"].as_str() {
        Some("truthy" | "falsy") => {
            let truth = match operand(&condition["value"], input) {
                Value::Null => false,
                Value::Bool(value) => *value,
                Value::Number(value) => value.as_f64() != Some(0.0),
                Value::String(value) => !value.is_empty(),
                _ => true,
            };
            truth == (condition["op"] == "truthy")
        }
        Some("eq") => left == right,
        Some("ne") => left != right,
        op => left.as_f64().zip(right.as_f64()).is_some_and(|(a,b)| match op {
            Some("lt") => a < b,
            Some("lte") => a <= b,
            Some("gt") => a > b,
            Some("gte") => a >= b,
            _ => false,
        }),
    }
}

impl Progress<'_> {
    pub(super) async fn invoke(&self, execution: &Execution, entry: &Value, input: &Value, instance: &str) -> Result<Value, Stop> {
        let services = self.services;
        let output = match entry["type"].as_str() {
            Some("agent") => workflow_dynamic_invoke::invoke_agent(
                services, entry["agentId"].as_str().ok_or_else(|| Stop::failure("Missing agent"))?,
                self.key.workflow, self.key.run, instance, input, entry.get("outputSchema").filter(|schema| !schema.is_null()), &execution.request_context,
            ).await.map_err(Stop::failure)?,
            Some("classifier") => {
                let scope = StoredScope::of(services.extensions).ok_or_else(|| Stop::failure("Missing classifier project scope"))?;
                let caller = Caller {
                    org_id: scope.org_id().to_owned(),
                    user_id: scope.user_id().to_owned(),
                    project_id: scope.project_key().to_owned(),
                    scope: ProjectScope::new(scope.org_id().to_owned(), scope.project_id()),
                };
                let reference = entry["classifierId"].as_str().ok_or_else(|| Stop::failure("Missing classifier"))?;
                let text = input.as_str().map_or_else(|| input.to_string(), str::to_owned);
                let models = model_routes::service(Arc::new(services.storage.clone()));
                classifiers::classify_by_reference(&services.storage.pool, &models, &caller, reference, text)
                    .await.map_err(Stop::failure)?
            }
            Some("tool") => {
                let id = entry["toolId"].as_str().ok_or_else(|| Stop::failure("Missing tool"))?;
                let mut body = json!({"data":input});
                if !execution.request_context.is_null() {
                    body["requestContext"] = execution.request_context.clone();
                }
                let mut request = workflow_dynamic_invoke::request_with_body(
                    axum::http::Method::POST, &format!("/api/tools/{id}/execute"),
                    body, services.headers,
                ).map_err(Stop::failure)?;
                *request.extensions_mut() = services.extensions.clone();
                let response = crate::units::agents::execute_tool(
                    axum::Extension(services.storage.clone()), axum::extract::Path(id.to_owned()), request,
                ).await;
                let (status, value) = workflow_dynamic_invoke::response_json(response).await.map_err(Stop::failure)?;
                if !status.is_success() { return Err(Stop::failure(format!("Tool returned HTTP {status}: {value}"))); }
                value
            }
            _ => return Err(Stop::failure("Unexpected effect")),
        };
        Ok(output)
    }

    pub(super) async fn child(&self, execution: &Execution, entry: &Value, input: &Value, instance: &str, run_id: &str) -> Result<Value, Stop> {
        if let Some(result) = timetravel::child_result(execution, instance) {
            return Ok(result.clone());
        }
        let services = self.services;
        let id = entry["workflowId"].as_str().ok_or_else(|| Stop::failure("Missing workflow id"))?;
        if let Some(request) = execution.replay.as_deref().and_then(|plan| plan["childRequests"].get(instance)) {
            return replay_child(services, id, request).await;
        }
        let scope = StoredScope::of(services.extensions).ok_or_else(|| Stop::failure("Missing child workflow project scope"))?;
        if let Some(project) = services.headers.get("x-scarlett-project") {
            if project.to_str().ok() != Some(scope.project_key()) { return Err(Stop::failure("Child project mismatch")); }
        }
        if self.previous.contains_key(instance) {
            let status: Option<String> = sqlx::query_scalar("SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2 AND project_id=$3")
                .bind(id).bind(run_id).bind(scope.project_key()).fetch_optional(&services.storage.pool).await
                .map_err(|error| Stop::Storage(StartError::Database(error)))?;
            if let Some(status) = status {
                if matches!(status.as_str(), "running" | "waiting") {
                    super::super::recovery::recover_one(services.storage, id, run_id).await.map_err(Stop::failure)?;
                    return Err(Stop::Sleep(Utc::now().timestamp_millis() + 1000));
                }
                return super::super::restart::stored_result(services.storage, scope, id, run_id, services.headers)
                    .await.map_err(|response| Stop::failure(response.status()));
            }
        }
        let body = json!({"inputData":input,"requestContext":execution.request_context});
        run_with_id(services, scope, id, &body, run_id.to_owned()).await.map_err(|response| Stop::failure(response.status()))
    }
    pub(super) async fn composite(&self, execution: &mut Execution, entry: &Value, input: &Value, instance: &str, repeated: bool) -> Result<Value, Stop> {
        let children = entry["steps"].as_array().map(Vec::as_slice).unwrap_or_default();
        match entry["type"].as_str() {
            Some("sequence") => {
                let mut value = input.clone();
                for (index, child) in children.iter().enumerate() {
                    value = self.visit(execution, child, value, format!("{instance}/{index}"), repeated, None).await?;
                }
                Ok(value)
            }
            Some("conditional" | "branch") => {
                for (index, child) in children.iter().enumerate() {
                    if matches(&entry["predicates"][index], input) {
                        return self.visit(execution, child, input.clone(), format!("{instance}/{index}"), repeated, None).await;
                    }
                }
                Ok(input.clone())
            }
            Some("loop") => {
                let mut value = input.clone();
                let limit = entry["maxIterations"].as_u64().unwrap_or(100);
                for index in 0..limit {
                    value = self.visit(execution, &entry["step"], value, format!("{instance}/{index}"), true, None).await?;
                    if matches(&entry["condition"], &value) == (entry["loopType"] == "dountil") { return Ok(value); }
                }
                Err(Stop::failure(format!("Loop exceeded its iteration limit of {limit}")))
            }
            Some("parallel" | "foreach") => {
                let each = entry["type"] == "foreach";
                let items = if each { input.as_array().ok_or_else(|| Stop::failure("Expected an array for foreach"))?.as_slice() } else { children };
                let limit = if each { entry["opts"]["concurrency"].as_u64().unwrap_or(1) as usize } else { 64 };
                let mut outputs = Vec::new();
                let mut bytes = 0usize;
                for (batch, chunk) in items.chunks(limit).enumerate() {
                    let work = chunk.iter().enumerate().map(|(offset, item)| {
                        let mut branch = execution.clone();
                        branch.steps.clear();
                        branch.path.clear();
                        let path = format!("{instance}/{}", batch * limit + offset);
                        let (child, value) = if each { (&entry["step"], item) } else { (item, input) };
                        async move {
                            let result = self.visit(&mut branch, child, value.clone(), path, repeated || each, None).await;
                            (offset, branch, result)
                        }
                    });
                    let mut first_failure = None;
                    let results = if each {
                        let mut completed = stream::iter(work).buffer_unordered(limit);
                        let mut ordered = Vec::with_capacity(chunk.len());
                        while let Some((offset, branch, result)) = completed.next().await {
                            let result = match result {
                                Err(Stop::Failed(error)) => {
                                    if first_failure.is_none() { first_failure = Some(error); }
                                    None
                                }
                                other => Some(other),
                            };
                            ordered.push((offset, branch, result));
                        }
                        ordered.sort_unstable_by_key(|(offset, _, _)| *offset);
                        ordered
                    } else {
                        stream::iter(work).buffered(limit)
                            .map(|(offset, branch, result)| (offset, branch, Some(result)))
                            .collect::<Vec<_>>().await
                    };
                    let mut stopped = first_failure.map(Stop::Failed);
                    for (_, branch, result) in results {
                        for (key, record) in &branch.steps {
                            let id = record["instancePath"].as_str()
                                .and_then(|path| key.strip_suffix(&format!("@{path}")))
                                .unwrap_or(key);
                            if let Some(value) = branch.step_results.get(id) {
                                execution.step_results.insert(id.to_owned(), value.clone());
                            }
                        }
                        execution.path.extend(branch.path);
                        execution.steps.extend(branch.steps);
                        let Some(result) = result else { continue };
                        match result {
                            Ok(output) => {
                                bytes = bytes.saturating_add(serde_json::to_vec(&output).map_err(Stop::failure)?.len());
                                if bytes > super::super::super::MAX_EXECUTION_BODY_BYTES { return Err(Stop::failure("Composite output exceeds payload limit")); }
                                outputs.push(output);
                            }
                            Err(stop) => {
                                stopped = match (stopped, stop) {
                                    (Some(Stop::Storage(error)), _) | (_, Stop::Storage(error)) => Some(Stop::Storage(error)),
                                    (Some(Stop::Failed(error)), _) | (_, Stop::Failed(error)) => Some(Stop::Failed(error)),
                                    (Some(Stop::Suspended), _) | (_, Stop::Suspended) => Some(Stop::Suspended),
                                    (Some(Stop::Sleep(first)), Stop::Sleep(next)) => Some(Stop::Sleep(first.min(next))),
                                    (None, stop) => Some(stop),
                                };
                            }
                        }
                    }
                    if let Some(stop) = stopped { return Err(stop); }
                }
                if each { Ok(Value::Array(outputs)) } else {
                    let mut map = Map::new();
                    for (child, output) in children.iter().zip(outputs) {
                        let id = child["id"].as_str().ok_or_else(|| Stop::failure("Missing parallel child id"))?;
                        map.insert(id.to_owned(), output);
                    }
                    Ok(Value::Object(map))
                }
            }
            _ => Err(Stop::failure("Unknown composite operation")),
        }
    }
}
