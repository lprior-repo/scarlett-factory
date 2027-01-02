use super::{Execution, MountedRun, ProjectReads, Services, StartError, StartMode, StoredScope,
    begin_execution, checkpoint_execution, error, execution_header, invalid_query, lock_workflow_run_checkpoint,
    matches_schema, native_json, restart, start_mode, workflow_execution_body, workflow_stream};
use axum::{extract::Request, http::{HeaderMap, StatusCode}, response::Response};
use chrono::Utc;
use scarlett_runtime::pg::workflow_run_checkpoints::RunWriteFence;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use std::sync::Arc;

#[cfg(test)]
#[derive(Clone)]
pub(super) struct AdmissionInterrupt;

pub(in crate::units::workflows) async fn handle(
    storage: &ProjectReads, scope: &StoredScope, workflow_id: &str, requested: Option<&str>,
    route: &str, request: Request, headers: &HeaderMap,
) -> Response {
    let Some(id) = requested.filter(|id| !id.is_empty()) else {
        return invalid_query("runId", "Expected a run ID", headers);
    };
    let mut extensions = request.extensions().clone();
    extensions.insert(scope.clone());
    let services = Services { storage, extensions: &extensions, headers };
    let resume = route.starts_with("resume");
    let options = match workflow_execution_body(request, headers, resume).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let (result, retained) = match replay(&services, scope, workflow_id, id, resume, &options).await {
        Ok(result) => result,
        Err(response) => return response,
    };
    let fork = result["runId"].as_str().map_or(id, |id| id).to_owned();
    match route {
        "time-travel-stream" | "resume-stream" => {
            workflow_stream::respond_replayed(workflow_id, &fork, &result, &retained, headers)
        }
        "time-travel-async" | "resume-async" => native_json(StatusCode::OK, result, headers),
        "resume-no-wait" => native_json(StatusCode::OK, json!({"runId":fork}), headers),
        _ => {
            let message = if resume { "Workflow run resumed" } else { "Workflow run time travel started" };
            native_json(StatusCode::OK, json!({"message":message,"runId":fork}), headers)
        }
    }
}

async fn replay(
    services: &Services<'_>, scope: &StoredScope, workflow_id: &str, id: &str,
    resume: bool, options: &Value,
) -> Result<(Value, Map<String, Value>), Response> {
    replay_at_depth(services, scope, workflow_id, id, resume, options, None, 0).await
}

fn fork_id(parts: &[&str]) -> String {
    let digest = Sha256::digest(parts.join("|").as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_random_bytes(bytes).into_uuid().to_string()
}

pub(super) async fn replay_at_depth(
    services: &Services<'_>, scope: &StoredScope, workflow_id: &str, id: &str,
    resume: bool, options: &Value, given_fork: Option<&str>, depth: u8,
) -> Result<(Value, Map<String, Value>), Response> {
    let headers = services.headers;
    if depth >= 16 {
        return Err(error(StatusCode::BAD_REQUEST, "Nested workflow replay exceeds the depth limit", headers));
    }
    validate_options(options, resume).map_err(|reason| error(StatusCode::BAD_REQUEST, &reason, headers))?;
    let stored = restart::load(services.storage, scope, workflow_id, id, headers).await?;
    if !(stored.status == "suspended" || !resume && matches!(stored.status.as_str(), "success" | "failed")) {
        return Err(error(StatusCode::CONFLICT, "Workflow run cannot be replayed in this state", headers));
    }
    let (workflow, admission) = restart::pinned(workflow_id, &stored, headers)?;
    let pool = &services.storage.pool;
    let mut tx = begin_execution(pool).await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Cannot read workflow", headers))?;
    if resume {
        sqlx::query("UPDATE public.scarlett_workflow_runs SET header=jsonb_set(header,'{scarlettSuspension}',to_jsonb($4::text)) WHERE workflow_name=$1 AND run_id=$2 AND project_id=$3 AND status='suspended' AND header->>'scarlettSuspension' IS NULL")
            .bind(workflow_id).bind(id).bind(scope.project_key()).bind(uuid::Uuid::new_v4().to_string())
            .execute(&mut *tx).await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Cannot update workflow checkpoint", headers))?;
    }
    let snapshot = super::super::checked_detail(&mut tx, workflow_id, id, Some(scope.project_key())).await
        .map_err(|cause| super::checkpoint_failure(cause, "Cannot read workflow checkpoint", headers))?.snapshot;
    if snapshot["status"] != stored.status || snapshot["scarlettDigest"] != stored.header["scarlettDigest"] {
        return Err(error(StatusCode::CONFLICT, "Workflow checkpoint changed", headers));
    }
    let mut body = admission.clone();
    if let Some(context) = snapshot.get("requestContext") {
        body["requestContext"] = context.clone();
    }
    restart::merge_request_context(&mut body, options);
    let child = child_target(&workflow, &snapshot, options, resume)
        .transpose().map_err(|reason| error(StatusCode::BAD_REQUEST, reason, headers))?;
    let mut parent_options = options.clone();
    if let Some((key, _, _, _, _)) = &child {
        parent_options["step"] = json!(key);
        if let Some(fields) = parent_options.as_object_mut() {
            for field in ["inputData", "resumeData", "resumeLabel"] { fields.remove(field); }
        }
    }
    let (mut plan, retained) = prepare(&workflow, &snapshot, &parent_options, resume, &mut body)
        .map_err(|reason| error(StatusCode::BAD_REQUEST, &reason, headers))?;
    tx.commit().await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Cannot read workflow checkpoint", headers))?;
    let fork = if resume { id.to_owned() } else if let Some(fork) = given_fork { fork.to_owned() } else {
        uuid::Uuid::new_v4().to_string()
    };
    if let Some((_, instance, child_workflow, child_run, nested)) = child {
        for (name, schema) in [("initialState", "stateSchema"), ("requestContext", "requestContextSchema")] {
            if !workflow[schema].is_null() && !matches_schema(&body[name], &workflow[schema]) {
                return Err(error(StatusCode::BAD_REQUEST, "Invalid parent workflow context", headers));
            }
        }
        let nested_fork = fork_id(&[fork.as_str(), instance, child_run]);
        plan["childRequests"][instance] = json!({"workflow":child_workflow,"source":child_run,
            "fork":nested_fork,"resume":resume,"options":nested,"depth":depth + 1});
    }
    body["scarlettReplay"] = plan;
    let run = MountedRun { pool, workflow_id, workflow: &workflow, run_id: &fork, project_id: Some(scope.project_key()) };
    let (mode, expected) = if resume { (StartMode::Resume, &admission) } else { (StartMode::Fork, &body) };
    let result = start_mode(services, run, &body, expected, mode).await?;
    Ok((result, retained))
}

pub(super) fn child_result<'a>(execution: &'a Execution, instance: &str) -> Option<&'a Value> {
    execution.replay.as_deref()?["children"].get(instance)
}

fn child_target<'a>(workflow: &'a Value, snapshot: &'a Value, options: &Value, resume: bool)
    -> Option<Result<(&'a str, &'a str, &'a str, &'a str, Value), &'static str>> {
    let mut found = None;
    let mut open = 0;
    for key in snapshot["stepExecutionPath"].as_array()?.iter().filter_map(Value::as_str) {
        let record = &snapshot["context"][key];
        if resume && record["status"] != "suspended" { continue; }
        open += 1;
        let Some(child) = record["childRunId"].as_str() else { continue };
        let Some(instance) = record["instancePath"].as_str() else { continue };
        let Some(nodes) = node_path(workflow, instance) else { continue };
        if !matches_item(&nodes, instance, options["forEachIndex"].as_u64(), "foreach")
            || !matches_item(&nodes, instance, options["loopIndex"].as_u64(), "loop") { continue; }
        let Some(node) = nodes.last() else { continue };
        let mut nested = options.clone();
        if nodes.iter().any(|node| node["type"] == "foreach") {
            nested.as_object_mut()?.remove("forEachIndex");
        }
        if nodes.iter().any(|node| node["type"] == "loop") {
            nested.as_object_mut()?.remove("loopIndex");
        }
        let ids = nodes.iter().filter_map(|node| node["id"].as_str()).collect::<Vec<_>>();
        match options.get("step") {
            Some(Value::Array(path)) if path.len() >= ids.len() && path.iter().zip(&ids).all(|(name, id)| name.as_str() == Some(*id)) => {
                let rest = path.get(ids.len()..)?;
                if rest.is_empty() && !resume { continue; }
                if rest.is_empty() { nested.as_object_mut()?.remove("step"); } else { nested["step"] = json!(rest); }
            }
            Some(Value::String(name)) if resume && (name == key || node["id"] == *name) => { nested.as_object_mut()?.remove("step"); }
            Some(Value::String(name)) if resume && record["steps"].get(name).is_some() => {}
            None if resume => {}
            _ => continue,
        }
        let Some(child_workflow) = node["workflowId"].as_str() else { continue };
        if found.is_some() { return Some(Err("Ambiguous child workflow selection")); }
        found = Some((key, instance, child_workflow, child, nested));
    }
    if found.is_some() && resume && options.get("step").is_none()
        && options.get("forEachIndex").is_none() && options.get("loopIndex").is_none() && open > 1 {
        return Some(Err("Ambiguous child workflow selection"));
    }
    found.map(Ok)
}

fn node_path<'a>(workflow: &'a Value, instance: &str) -> Option<Vec<&'a Value>> {
    let mut indices = instance.split('/').map(|s| s.parse::<usize>().ok());
    let mut node = workflow.get("graph")?.get(indices.next()??)?;
    let mut nodes = vec![node];
    for index in indices {
        let index = index?;
        node = match node["type"].as_str()? {
            "foreach" | "loop" => node.get("step")?,
            _ => node.get("steps").or_else(|| node.get("graph"))?.get(index)?,
        };
        nodes.push(node);
    }
    Some(nodes)
}

fn named(nodes: &[&Value], step: &Value, key: &str, resume: bool) -> bool {
    let ids = nodes.iter().filter_map(|node| node["id"].as_str());
    match step {
        Value::String(id) => id == key || if resume { ids.into_iter().any(|name| name == id) } else { ids.last() == Some(id.as_str()) },
        Value::Array(path) if !path.is_empty() => {
            let mut ids = ids;
            path.iter().all(|part| part.as_str().is_some_and(|name| ids.next() == Some(name)))
                && (resume || ids.next().is_none())
        }
        _ => false,
    }
}

fn matches_item(nodes: &[&Value], instance: &str, index: Option<u64>, kind: &str) -> bool {
    let Some(index) = index else { return true };
    nodes.iter().zip(instance.split('/').skip(1)).any(|(node, part)| {
        node["type"] == kind && part.parse::<u64>().ok() == Some(index)
    })
}

fn payload(options: &Value, node: &Value) -> Result<Value, String> {
    let schema = &node["resumeSchema"];
    let mut data = options.get("resumeData").or_else(|| schema.get("default")).cloned().map_or_else(|| json!({}), |v| v);
    if let (Some(fields), Some(properties)) = (data.as_object_mut(), schema["properties"].as_object()) {
        for (name, property) in properties {
            if let Some(value) = property.get("default") && !fields.contains_key(name) {
                fields.insert(name.clone(), value.clone());
            }
        }
    }
    if !schema.is_null() && !matches_schema(&data, schema) {
        return Err(format!("Invalid resumeData for step {}", node["id"]));
    }
    Ok(data)
}

fn validate_options(options: &Value, resume: bool) -> Result<(), String> {
    let fields = options.as_object().ok_or("Expected replay options")?;
    for (name, value) in fields {
        let valid = match name.as_str() {
            "step" | "resumeData" => true,
            "requestContext" | "tracingOptions" => value.is_object(),
            "initialState" => !resume && value.is_object(),
            "inputData" => !resume,
            "perStep" => !resume && value.is_boolean(),
            "resumeLabel" => value.as_str().is_some_and(|s| !s.is_empty()),
            "forEachIndex" | "loopIndex" => value.is_u64(),
            "resumeAll" => resume && value.is_boolean(),
            _ => false,
        };
        if !valid { return Err(format!("Invalid replay option {name}")); }
    }
    if !resume && !fields.contains_key("step") { return Err("Missing time travel step".into()); }
    Ok(())
}

fn label<'a>(node: &'a Value, record: &'a Value) -> Option<&'a str> {
    record.get("resumeLabel").or_else(|| node.get("resumeLabel"))
        .or_else(|| record["suspendPayload"].get("resumeLabel")).and_then(Value::as_str)
}

#[derive(Debug, thiserror::Error)]
enum BulkAnswerError {
    #[error("Expected a foreach index for bulk resume")]
    MissingIndex,
    #[error("Bulk resumeData length does not match foreach input")]
    LengthMismatch,
}

fn bulk_answer<'a>(workflow: &Value, snapshot: &Value, instance: &str, items: &'a [Value]) -> Result<&'a Value, BulkAnswerError> {
    let nodes = node_path(workflow, instance).ok_or(BulkAnswerError::MissingIndex)?;
    let mut prefix = String::new();
    for (node, part) in nodes.iter().zip(instance.split('/')) {
        if !prefix.is_empty() { prefix.push('/'); }
        prefix.push_str(part);
        if node["type"] != "foreach" { continue; }
        let index = instance.strip_prefix(&prefix).and_then(|rest| rest.strip_prefix('/'))
            .and_then(|rest| rest.split('/').next()).and_then(|part| part.parse::<usize>().ok())
            .ok_or(BulkAnswerError::MissingIndex)?;
        let input = snapshot["context"].as_object().and_then(|context| context.values().find(|record| record["instancePath"] == prefix))
            .and_then(|record| record.get("input"))
            .or_else(|| (prefix == "0").then(|| &snapshot["input"]))
            .and_then(Value::as_array);
        let Some(input) = input else {
            let indices: std::collections::BTreeSet<usize> = snapshot["context"].as_object().into_iter()
                .flat_map(|context| context.values())
                .filter_map(|record| record["instancePath"].as_str())
                .filter_map(|path| path.strip_prefix(&prefix).and_then(|rest| rest.strip_prefix('/')))
                .filter_map(|rest| rest.split('/').next()?.parse().ok()).collect();
            if indices.len() != items.len() || !indices.iter().copied().eq(0..items.len()) {
                return Err(BulkAnswerError::LengthMismatch);
            }
            return items.get(index).ok_or(BulkAnswerError::LengthMismatch);
        };
        if input.len() != items.len() { return Err(BulkAnswerError::LengthMismatch); }
        return items.get(index).ok_or(BulkAnswerError::LengthMismatch);
    }
    Err(BulkAnswerError::MissingIndex)
}

fn prepare(workflow: &Value, snapshot: &Value, options: &Value, resume: bool, body: &mut Value)
    -> Result<(Value, Map<String, Value>), String> {
    validate_options(options, resume)?;
    let context = snapshot["context"].as_object().ok_or("Missing checkpoint records")?;
    let path = snapshot["stepExecutionPath"].as_array().ok_or("Missing checkpoint path")?;
    let mut selected = Vec::new();
    let mut records = Vec::new();
    for key in path.iter().filter_map(Value::as_str) {
        let record = context.get(key).ok_or("Missing step record")?;
        let instance = record["instancePath"].as_str().map(str::to_owned)
            .or_else(|| legacy_instance(workflow, key)).ok_or("Missing step instance")?;
        let nodes = node_path(workflow, &instance).ok_or("Invalid checkpoint path")?;
        let node = *nodes.last().ok_or("Missing graph entry")?;
        if (!resume || record["status"] == "suspended" && (node["type"] == "suspend" || record.get("childRunId").is_some() || record["suspendPayload"]["reason"] == "effect_outcome_uncertain"))
            && options.get("step").is_none_or(|step| named(&nodes, step, key, resume))
            && options["resumeLabel"].as_str().is_none_or(|name| label(node, record) == Some(name))
            && matches_item(&nodes, &instance, options["forEachIndex"].as_u64(), "foreach")
            && matches_item(&nodes, &instance, options["loopIndex"].as_u64(), "loop") {
            selected.push(records.len());
        }
        records.push((key, instance, record, node));
    }
    let paused = resume && snapshot["scarlettPaused"] == true && options.get("step").is_none()
        && options.get("resumeLabel").is_none() && options.get("resumeData").is_none();
    if !resume && options["forEachIndex"].is_null() && selected.len() > 1 && selected.iter().any(|i| {
        records.get(*i).and_then(|r| node_path(workflow, &r.1))
            .is_some_and(|nodes| nodes.iter().any(|node| node["type"] == "foreach"))
    }) {
        return Err(format!("Select a forEachIndex for step {}", options["step"]));
    }
    if selected.is_empty() && !paused || selected.len() > 1 && (!resume || options["resumeAll"] != true) {
        return Err(format!("Unknown, unreached or ambiguous workflow step {} (label {})", options["step"], options["resumeLabel"]));
    }
    let target = selected.first().and_then(|&index| records.get(index));
    let mut plan = json!({"source":snapshot["runId"],"revision":snapshot["scarlettSuspension"],"retained":{},"answers":{},"pending":{},"order":[]});
    if let Some((_, instance, record, node)) = target {
        plan["target"] = json!(instance);
        plan["perStep"] = json!(options["perStep"] == true);
        if let Some(input) = options.get("inputData") {
            if instance == "0" && !workflow["inputSchema"].is_null() && !matches_schema(input, &workflow["inputSchema"]) {
                return Err("Invalid inputData for workflow".into());
            }
            if !node["inputSchema"].is_null() && !matches_schema(input, &node["inputSchema"]) {
                return Err("Invalid inputData for step".into());
            }
            if instance == "0" { body["inputData"] = input.clone(); }
            plan["input"] = input.clone();
        } else if let Some(input) = record.get("input") && node["type"] != "loop" {
            plan["input"] = input.clone();
        }
    }
    if let Some(state) = options.get("initialState").or_else(|| snapshot.get("value")) {
        body["initialState"] = state.clone();
    }
    plan["context"] = body["requestContext"].clone();
    plan["state"] = body["initialState"].clone();
    let mut retained = Map::new();
    for (index, (key, instance, record, node)) in records.iter().enumerate() {
        if record["status"] == "success" && (paused || if resume {
            selected.iter().filter_map(|&index| records.get(index))
                .all(|selected| independent_or_prior(workflow, instance, &selected.1))
        } else {
            target.is_some_and(|t| independent_or_prior(workflow, instance, &t.1))
        }) {
            plan["retained"][instance.as_str()] = json!({"key":key,"record":record,"id":node["id"]});
            plan["order"].as_array_mut().ok_or("Invalid replay order")?.push(json!(instance));
            retained.insert((*key).to_owned(), Value::Null);
        }
        if record["status"] == "suspended" && resume && !selected.contains(&index)
            && let Some(child) = record.get("childRunId") {
            plan["children"][instance.as_str()] = json!({"runId":child,"status":"suspended","steps":record["steps"]});
        }
        if record["status"] == "suspended" && (node["type"] == "suspend" || record["suspendPayload"]["reason"] == "effect_outcome_uncertain") {
            plan["pending"][instance] = record["suspendPayload"].clone();
            if (resume && selected.contains(&index)) || (!resume && options.get("resumeData").is_some()
                && target.is_some_and(|t| t.1 == *instance || descendant(instance, &t.1) || !independent_or_prior(workflow, instance, &t.1))) {
                let answer = if record["suspendPayload"]["reason"] == "effect_outcome_uncertain" {
                    let data = options.get("resumeData").ok_or("An uncertain effect requires its confirmed result in resumeData")?;
                    let data = if options["resumeAll"] == true && let Some(items) = data.as_array() {
                        bulk_answer(workflow, snapshot, instance, items).map_err(|error| error.to_string())?
                    } else { data };
                    if !node["outputSchema"].is_null() && !matches_schema(data, &node["outputSchema"]) {
                        return Err(format!("Invalid effect result for step {}", node["id"]));
                    }
                    data.clone()
                } else if options["resumeAll"] == true && let Some(items) = options["resumeData"].as_array() {
                    let item = node_path(workflow, instance).and_then(|nodes| {
                        nodes.iter().zip(instance.split('/').skip(1)).find_map(|(node, part)| {
                            (node["type"] == "foreach").then(|| part.parse::<usize>().ok()).flatten()
                        })
                    }).ok_or("Expected a foreach index for bulk resume")?;
                    let data = items.get(item).ok_or("Missing item in bulk resumeData")?;
                    payload(&json!({"resumeData":data}), node)?
                } else {
                    payload(options, node)?
                };
                plan["answers"][instance.as_str()] = answer;
            }
        }
    }
    if !resume && plan["answers"].as_object().is_some_and(|answers| answers.len() > 1) {
        return Err("Multiple suspended steps match resumeData; select one step".into());
    }
    if options.get("resumeData").is_some() && plan["answers"] == json!({}) {
        return Err("No suspended step matches resumeData".into());
    }
    Ok((plan, retained))
}

fn legacy_instance(workflow: &Value, key: &str) -> Option<String> {
    for (index, node) in workflow["graph"].as_array()?.iter().enumerate() {
        if node["id"] == key { return Some(index.to_string()); }
        if let Some(child) = node["steps"].as_array().and_then(|steps| steps.iter().position(|step| step["id"] == key)) {
            return Some(format!("{index}/{child}"));
        }
    }
    None
}

fn descendant(instance: &str, parent: &str) -> bool {
    instance.strip_prefix(parent).is_some_and(|tail| tail.starts_with('/'))
}

fn independent_or_prior(workflow: &Value, instance: &str, target: &str) -> bool {
    let mut parent = String::new();
    for (left, right) in instance.split('/').zip(target.split('/')) {
        if left != right {
            return left.parse::<usize>().ok() < right.parse::<usize>().ok()
                || node_path(workflow, &parent).and_then(|nodes| nodes.last().copied())
                    .is_some_and(|node| matches!(node["type"].as_str(), Some("parallel" | "foreach")));
        }
        if !parent.is_empty() { parent.push('/'); }
        parent.push_str(left);
    }
    false
}

pub(super) fn restore_retained(execution: &mut Execution, instance: &str) {
    let Some(plan) = execution.replay.as_deref() else { return };
    let Some(order) = plan["order"].as_array() else { return };
    for path in order.iter().filter_map(Value::as_str) {
        if path != instance && !descendant(path, instance) { continue; }
        let child = &plan["retained"][path];
        let Some(child_key) = child["key"].as_str() else { continue };
        if !execution.steps.contains_key(child_key) {
            execution.path.push(child_key.to_owned());
            execution.steps.insert(child_key.to_owned(), child["record"].clone());
            execution.step_results.insert(child_key.to_owned(), child["record"]["output"].clone());
            if let Some(id) = child["id"].as_str().filter(|id| *id != child_key) {
                execution.step_results.insert(id.to_owned(), child["record"]["output"].clone());
            }
        }
    }
}

pub(super) fn before_entry(execution: &mut Execution, entry: &Value, input: &mut Value, instance: &str) -> Option<Value> {
    let plan = execution.replay.as_deref()?;
    if plan["target"] == instance && let Some(value) = plan.get("input") {
        *input = value.clone();
    }
    let cached = plan["retained"].get(instance)?;
    let key = cached["key"].as_str()?.to_owned();
    let output = cached["record"].get("output")?.clone();
    restore_retained(execution, instance);
    execution.step_results.insert(entry["id"].as_str().map_or(key.as_str(), |id| id).to_owned(), output.clone());
    Some(output)
}

pub(super) fn resume_data<'a>(execution: &'a Execution, _entry: &Value, instance: &str) -> Option<&'a Value> {
    execution.replay.as_deref()?["answers"].get(instance)
}

pub(super) fn suspend_data<'a>(execution: &'a Execution, _entry: &Value, instance: &str) -> Option<&'a Value> {
    execution.replay.as_deref()?["pending"].get(instance)
}

pub(super) fn stop_after(execution: &Execution, instance: &str) -> bool {
    execution.replay.as_deref().is_some_and(|plan| plan["perStep"] == true && plan["target"] == instance)
}

pub(super) async fn claim_resume(tx: &mut Transaction<'_, Postgres>, run: MountedRun<'_>, body: &Value, status: &str) -> Result<(), StartError> {
    if status != "suspended" { return Err(StartError::StartState(status.to_owned())); }
    let changed = sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running', header=jsonb_set(jsonb_set(header,'{status}','\"running\"'),'{scarlettReplay}',$4) WHERE workflow_name=$1 AND run_id=$2 AND project_id=$3 AND status='suspended' AND header->>'scarlettSuspension' = $5")
        .bind(run.workflow_id).bind(run.run_id).bind(run.project_id).bind(&body["scarlettReplay"])
        .bind(body["scarlettReplay"]["revision"].as_str()).execute(&mut **tx).await?;
    if changed.rows_affected() != 1 { return Err(StartError::OwnedRun); }
    Ok(())
}

pub(super) async fn load_plan(run: MountedRun<'_>, execution: &mut Execution) -> Result<(), StartError> {
    let plan: Option<Value> = sqlx::query_scalar("SELECT header->'scarlettReplay' FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2 AND project_id=$3")
        .bind(run.workflow_id).bind(run.run_id).bind(run.project_id).fetch_one(run.pool).await?;
    if let Some(plan) = plan {
        if plan["context"].is_object() { execution.request_context = plan["context"].clone(); }
        if !plan["state"].is_null() { execution.state = plan["state"].clone(); }
        execution.replay = Some(Arc::new(plan));
    }
    Ok(())
}

pub(super) async fn suspend(run: MountedRun<'_>, fence: RunWriteFence<'_>, body: &Value, digest: &str, execution: Execution) -> Result<Value, StartError> {
    let mut paths = Map::new();
    let mut labels = Map::new();
    for (key, record) in &execution.steps {
        if record["status"] != "suspended" { continue; }
        let instance = record["instancePath"].as_str().ok_or(StartError::EnginePinnedReplay)?;
        let nodes = node_path(run.workflow, instance).ok_or(StartError::EnginePinnedReplay)?;
        let node = nodes.last().ok_or(StartError::EnginePinnedReplay)?;
        if node["type"] != "suspend" && record.get("childRunId").is_none() && record["suspendPayload"]["reason"] != "effect_outcome_uncertain" { continue; }
        paths.insert(key.clone(), json!(instance));
        if let Some(name) = label(node, record) {
            labels.insert(format!("{instance}:{name}"), json!(key));
        }
    }
    let mut path = execution.path;
    let mut seen = std::collections::HashSet::new();
    path.retain(|key| execution.steps.contains_key(key) && seen.insert(key.clone()));
    let mut result = json!({"runId":run.run_id,"status":"suspended","steps":execution.steps,"stepExecutionPath":path,"input":execution.init_data,"suspendedPaths":paths,"resumeLabels":labels});
    if paths.len() == 1 && let Some(key) = paths.keys().next() {
        result["suspendPayload"] = execution.steps[key]["suspendPayload"].clone();
    }
    let mut header = execution_header(&result, Some(&execution.request_context), run.workflow, Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(digest);
    header["scarlettSuspension"] = json!(uuid::Uuid::new_v4().to_string());
    header["scarlettPaused"] = json!(paths.is_empty());
    if let Some(payload) = result.get("suspendPayload") {
        header["suspendPayload"] = payload.clone();
    }
    header["suspendedPaths"] = Value::Object(paths);
    header["resumeLabels"] = Value::Object(labels);
    let mut tx = begin_execution(run.pool).await?;
    lock_workflow_run_checkpoint(&mut tx, run.workflow_id, run.run_id, Some(fence)).await?;
    super::super::check_engine_pin(&mut tx, run, Some(digest)).await?;
    if !matches!(super::run_admission(&mut *tx, run.workflow_id, run.run_id, run.project_id, true).await?, Some((status,true)) if status == "running") {
        return Err(StartError::OwnedRun);
    }
    checkpoint_execution(&mut tx, run.workflow_id, fence, body["resourceId"].as_str(), run.project_id, &result, &header, Some(&execution.state)).await?;
    tx.commit().await?;
    Ok(result)
}

#[cfg(test)]
#[path = "workflow-timetravel-selection-tests.rs"]
mod selection_tests;

#[cfg(test)]
#[path = "workflow-timetravel-legacy-tests.rs"]
mod legacy_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{native_tests::{try_fixture, workflow, PROJECT}, start};

    async fn checked<T>(result: Result<T, Response>) -> anyhow::Result<T> {
        match result {
            Ok(value) => Ok(value),
            Err(response) => {
                let status = response.status();
                let body = axum::body::to_bytes(response.into_body(), 64 * 1024).await?;
                anyhow::bail!("workflow response {status}: {}", String::from_utf8_lossy(&body));
            }
        }
    }

    async fn insert_definition(pool: &sqlx::PgPool, id: &str, definition: &Value) -> Result<(), sqlx::Error> {
        sqlx::query(r#"INSERT INTO public.scarlett_workflow_definitions (id, description, metadata, "inputSchema", "outputSchema", "stateSchema", "requestContextSchema", graph, schedule, status, source, "createdAt", "updatedAt")
            VALUES ($1,'native integration fixture',$2,$3,$4,$5,$6,$7,$8,'active','test',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)"#)
            .bind(id).bind(&definition["metadata"]).bind(&definition["inputSchema"])
            .bind(&definition["outputSchema"]).bind(&definition["stateSchema"])
            .bind(&definition["requestContextSchema"]).bind(&definition["graph"])
            .bind(&definition["schedule"]).execute(pool).await?;
        Ok(())
    }

    #[tokio::test]
    async fn loop_iteration_fork_preserves_failed_source() -> anyhow::Result<()> {
        let id = "loop-iteration-fork";
        let graph = json!([{"id":"repeat","type":"loop","loopType":"dowhile","maxIterations":2,
            "condition":{"op":"truthy","value":{"path":"again"}},
            "step":{"id":"item","type":"sleep","duration":0}}]);
        let (_db, storage, definition) = try_fixture(id, workflow(id, json!({}), graph), "source").await?;
        let scope = StoredScope::new("org", PROJECT.parse()?, "user");
        let services = Services { storage: &storage, extensions: &Default::default(), headers: &HeaderMap::new() };
        let run = MountedRun { pool: &storage.pool, workflow_id:id, workflow:&definition, run_id:"source", project_id:Some(PROJECT) };
        let original = checked(start(&services, run, &json!({"inputData":{"again":true}}), false).await).await?;
        assert_eq!(original["status"], "failed");
        let before = checked(restart::load(&storage, &scope, id, "source", services.headers).await).await?;
        let (fork, _) = checked(replay(&services, &scope, id, "source", false,
            &json!({"step":["repeat","item"],"loopIndex":1,"inputData":{"again":false}})).await).await?;
        assert_ne!(fork["runId"], "source");
        assert_eq!(fork["status"], "success");
        assert_eq!(fork["result"], json!({"again":false}));
        assert_eq!(fork["steps"]["item@0/0"], original["steps"]["item@0/0"]);
        let after = checked(restart::load(&storage, &scope, id, "source", services.headers).await).await?;
        assert_eq!(after.header, before.header);
        Ok(())
    }

    #[tokio::test]
    async fn nested_parallel_fork_keeps_sibling_and_original_and_recomputes_suffix() -> anyhow::Result<()> {
        let id = "parallel-fork";
        let child = "parallel-fork-identity";
        let graph = json!([
            {"id":"before","type":"sleep","duration":0},
            {"id":"pair","type":"parallel","steps":[
                {"id":"left","type":"sleep","duration":0},
                {"id":"right","type":"workflow","workflowId":child,"inputSchema":{"type":["number","null"]}}
            ]},
            {"id":"after","type":"sleep","duration":0}
        ]);
        let mut definition = workflow(id, json!({}), graph);
        definition["inputSchema"] = json!({"type":"number"});
        let (_db, storage, definition) = try_fixture(id, definition, "source").await?;
        let child_definition = workflow(child, json!({}), json!([{"id":"copy","type":"sleep","duration":0}]));
        insert_definition(&storage.pool, child, &child_definition).await?;
        let scope = StoredScope::new("local", PROJECT.parse()?, "local");
        let mut extensions = axum::http::Extensions::new();
        extensions.insert(scope.clone());
        extensions.insert(crate::units::contract::principal::ApiPrincipal::local(vec![scope.project_id()], Some(scope.project_id())));
        let services = Services { storage: &storage, extensions: &extensions, headers: &HeaderMap::new() };
        let run = MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id: "source", project_id: Some(PROJECT) };
        let original = checked(start(&services, run, &json!({"inputData":37}), false).await).await?;
        assert_eq!(original["result"], json!({"left":37,"right":37}));
        let invalid = replay(&services, &scope, id, "source", false, &json!({"step":["pair","right"],"inputData":"invalid"})).await;
        assert!(matches!(&invalid, Err(response) if response.status() == StatusCode::BAD_REQUEST), "{invalid:?}");
        let (fork, _) = checked(replay(&services, &scope, id, "source", false, &json!({"step":["pair","right"],"inputData":null})).await).await?;
        assert_ne!(fork["runId"], "source");
        assert_eq!(fork["input"], 37);
        assert_eq!(fork["steps"]["before"], original["steps"]["before"]);
        assert_eq!(fork["steps"]["left"], original["steps"]["left"]);
        assert_eq!(fork["result"], json!({"left":37,"right":null}));
        let source = checked(restart::load(&storage, &scope, id, "source", services.headers).await).await?;
        assert_eq!(source.header["result"], json!({"left":37,"right":37}));
        Ok(())
    }

    #[tokio::test]
    async fn foreach_child_fork_selects_item_and_preserves_source() -> anyhow::Result<()> {
        let id = "foreach-child-parent";
        let child = "foreach-child-workflow";
        let definition = workflow(id, json!({}), json!([
            {"id":"items","type":"foreach","opts":{"concurrency":2},"step":
                {"id":"child","type":"workflow","workflowId":child}}
        ]));
        let (_db, storage, definition) = try_fixture(id, definition, "source").await?;
        let child_definition = workflow(child, json!({}), json!([
            {"id":"copy","type":"sleep","duration":0}
        ]));
        insert_definition(&storage.pool, child, &child_definition).await?;
        let scope = StoredScope::new("local", PROJECT.parse()?, "local");
        let mut extensions = axum::http::Extensions::new();
        extensions.insert(scope.clone());
        extensions.insert(crate::units::contract::principal::ApiPrincipal::local(vec![scope.project_id()], Some(scope.project_id())));
        let mut headers = HeaderMap::new();
        headers.insert("x-scarlett-project", PROJECT.parse()?);
        let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
        let run = MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id: "source", project_id: Some(PROJECT) };
        let original = checked(start(&services, run, &json!({"inputData":[1,2]}), false).await).await?;
        assert_eq!(original["result"], json!([1,2]));
        let source_before = checked(restart::load(&storage, &scope, id, "source", &headers).await).await?;
        let child_id = original["steps"]["child@0/1"]["childRunId"].as_str().ok_or_else(|| anyhow::anyhow!("missing source child"))?;
        let child_before = checked(restart::load(&storage, &scope, child, child_id, &headers).await).await?;
        let mut interrupted = extensions.clone();
        interrupted.insert(AdmissionInterrupt);
        let interrupted_services = Services { storage: &storage, extensions: &interrupted, headers: &headers };
        let response = replay_at_depth(&interrupted_services, &scope, id, "source", false,
            &json!({"step":["items","child","copy"],"forEachIndex":1,"inputData":9}), Some("interrupted-fork"), 0).await;
        assert!(response.is_err());
        let parent = checked(restart::load(&storage, &scope, id, "interrupted-fork", &headers).await).await?;
        assert_eq!(parent.status, "running");
        let child_fork = parent.header["scarlettReplay"]["childRequests"]["0/1"]["fork"].as_str().ok_or_else(|| anyhow::anyhow!("missing child intent"))?.to_owned();
        let before: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2 AND project_id=$3")
            .bind(child).bind(&child_fork).bind(PROJECT).fetch_one(&storage.pool).await?;
        assert_eq!(before, 0);
        super::super::recovery::recover_one(&storage, id, "interrupted-fork").await.map_err(anyhow::Error::msg)?;
        let parent = checked(restart::load(&storage, &scope, id, "interrupted-fork", &headers).await).await?;
        assert_eq!(parent.header["result"], json!([1,9]));
        let after: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2 AND project_id=$3")
            .bind(child).bind(&child_fork).bind(PROJECT).fetch_one(&storage.pool).await?;
        assert_eq!(after, 1);
        let (fork, _) = checked(replay(&services, &scope, id, "source", false,
            &json!({"step":["items","child","copy"],"forEachIndex":1,"inputData":9})).await).await?;
        assert_ne!(fork["runId"], "source");
        assert_eq!(fork["result"], json!([1,9]));
        assert_eq!(fork["steps"]["child@0/0"], original["steps"]["child@0/0"]);
        let (second, _) = checked(replay(&services, &scope, id, "source", false,
            &json!({"step":["items","child","copy"],"forEachIndex":1,"inputData":8})).await).await?;
        assert_ne!(second["runId"], fork["runId"]);
        assert_eq!(second["result"], json!([1,8]));
        let first = checked(restart::load(&storage, &scope, id, fork["runId"].as_str().ok_or_else(|| anyhow::anyhow!("missing fork id"))?, &headers).await).await?;
        assert_eq!(first.header["result"], json!([1,9]));
        let source = checked(restart::load(&storage, &scope, id, "source", &headers).await).await?;
        assert_eq!(source.header, source_before.header);
        let source_child = checked(restart::load(&storage, &scope, child, child_id, &headers).await).await?;
        assert_eq!(source_child.header, child_before.header);
        Ok(())
    }
    #[tokio::test]
    async fn bulk_resume_only_answers_open_items_and_preserves_their_individual_results() -> anyhow::Result<()> {
        let id = "resume-batch";
        let graph = json!([{"id":"items","type":"foreach","opts":{"concurrency":2},
            "step":{"id":"ask","type":"suspend","payload":{"question":"choose"},"resumeSchema":{"type":"number"}}}]);
        let (_db, storage, definition) = try_fixture(id, workflow(id, json!({}), graph), "batch").await?;
        let scope = StoredScope::new("org", PROJECT.parse()?, "user");
        let services = Services { storage: &storage, extensions: &Default::default(), headers: &HeaderMap::new() };
        let run = MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id: "batch", project_id: Some(PROJECT) };
        let pending = checked(start(&services, run, &json!({"inputData":[1,2,3]}), false).await).await?;
        assert_eq!(pending["steps"]["ask@0/1"]["input"], 2);
        assert!(pending["steps"].get("ask@0/2").is_none());
        let (next, _) = checked(replay(&services, &scope, id, "batch", true, &json!({"resumeAll":true,"resumeData":[10,20,999]})).await).await?;
        assert_eq!(next["status"], "suspended");
        assert_eq!(next["steps"]["ask@0/2"]["input"], 3);
        assert_eq!(next["steps"]["ask@0/2"]["status"], "suspended");
        let (done, _) = checked(replay(&services, &scope, id, "batch", true, &json!({"forEachIndex":2,"resumeData":30})).await).await?;
        assert_eq!(done["result"], json!([10,20,30]));
        Ok(())
    }

    #[tokio::test]
    async fn invalid_resume_keeps_question_open_then_applies_defaults_on_same_run() -> anyhow::Result<()> {
        let id = "resume-defaults";
        let graph = json!([{"id":"ask","type":"suspend","payload":{"question":"continue?"},"resumeLabel":"choice",
            "resumeSchema":{"type":"object","required":["approved"],"properties":{"approved":{"type":"boolean","default":false}}}},
            {"id":"after","type":"sleep","duration":0}]);
        let (_db, storage, definition) = try_fixture(id, workflow(id, json!({}), graph), "question").await?;
        let scope = StoredScope::new("org", PROJECT.parse()?, "user");
        let services = Services { storage: &storage, extensions: &Default::default(), headers: &HeaderMap::new() };
        let run = MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id: "question", project_id: Some(PROJECT) };
        let pending = checked(start(&services, run, &json!({"inputData":42}), false).await).await?;
        assert_eq!(pending["steps"]["ask"]["suspendPayload"], json!({"question":"continue?"}));
        let bad = replay(&services, &scope, id, "question", true, &json!({"resumeLabel":"choice","resumeData":false})).await;
        assert!(matches!(&bad, Err(response) if response.status() == StatusCode::BAD_REQUEST), "{bad:?}");
        let stored = checked(restart::load(&storage, &scope, id, "question", services.headers).await).await?;
        assert_eq!(stored.status, "suspended");
        let (done, _) = checked(replay(&services, &scope, id, "question", true, &json!({"resumeLabel":"choice"})).await).await?;
        assert_eq!(done["runId"], "question");
        assert_eq!(done["result"], json!({"approved":false}));
        assert_eq!(done["stepExecutionPath"], json!(["ask","after"]));
        Ok(())
    }
}
