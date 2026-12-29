use super::{Execution, Services, error, native_json};
use crate::units::{factory_request_auth, factory_scarlett_api_workflows as workflows};
use axum::{
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Parent {
    workflow_id: String,
    run_id: String,
    execution_path: Vec<usize>,
    parent_workflow: Option<Box<Parent>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    step_id: String,
    execution_path: Vec<usize>,
    parent_workflow: Option<Box<Parent>>,
    step_results: BTreeMap<String, Value>,
    state: Map<String, Value>,
    request_context: Map<String, Value>,
    input: Option<Value>,
    #[serde(rename = "retryCount")]
    _retry_count: Option<usize>,
    #[serde(rename = "foreachIdx")]
    _foreach_idx: Option<usize>,
    #[serde(rename = "perStep")]
    _per_step: Option<bool>,
    validate_inputs: Option<bool>,
    format: Option<String>,
    storage_version: Option<u8>,
}

fn entry_at<'a>(graph: &'a Value, path: &[usize]) -> Option<&'a Value> {
    let (first, rest) = path.split_first()?;
    let entry = graph.as_array()?.get(*first)?;
    let entry = match (entry["type"].as_str(), rest) {
        (Some("parallel" | "conditional"), [index]) => entry["steps"].as_array()?.get(*index)?,
        (Some("parallel" | "conditional"), _) => return None,
        (_, []) => entry,
        _ => return None,
    };
    match entry["type"].as_str()? {
        "loop" | "foreach" | "step" => entry.get("step"),
        _ => Some(entry),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum LegacyGraphError {
    Forbidden,
    Pinned,
    NoGraph,
    NotFound,
}

fn legacy_graph_decision(
    row: Option<(bool, Option<Value>, Option<Value>)>,
) -> Result<Value, LegacyGraphError> {
    let Some((authorized, graph, engine)) = row else {
        return Err(LegacyGraphError::NotFound);
    };
    if !authorized {
        return Err(LegacyGraphError::Forbidden);
    }
    if engine.is_some() {
        return Err(LegacyGraphError::Pinned);
    }
    match graph {
        Some(graph) if graph.is_array() => Ok(graph),
        _ => Err(LegacyGraphError::NoGraph),
    }
}

async fn authorized_graph(
    services: &Services<'_>,
    workflow: &str,
    run: &str,
    user: &str,
) -> Result<Value, Response> {
    let headers = services.headers;
    let row = sqlx::query_as::<_, (bool, Option<Value>, Option<Value>)>(
        "SELECT (\"resourceId\" IS NULL OR \"resourceId\" = $3), \
         CASE WHEN (\"resourceId\" IS NULL OR \"resourceId\" = $3) THEN header->'serializedStepGraph' END, \
         CASE WHEN (\"resourceId\" IS NULL OR \"resourceId\" = $3) THEN header->'scarlettEngine' END \
         FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2"
    ).bind(workflow).bind(run).bind(user).fetch_optional(&services.storage.pool).await;
    match row {
        Ok(row) => match legacy_graph_decision(row) {
            Ok(graph) => Ok(graph),
            Err(LegacyGraphError::Forbidden) => Err(error(
                StatusCode::FORBIDDEN,
                "Workflow run access denied",
                headers,
            )),
            Err(LegacyGraphError::Pinned) => Err(error(
                StatusCode::CONFLICT,
                "Workflow run uses a pinned workflow engine",
                headers,
            )),
            Err(LegacyGraphError::NoGraph) => Err(error(
                StatusCode::CONFLICT,
                "Workflow run has no stored graph",
                headers,
            )),
            Err(LegacyGraphError::NotFound) => Err(error(
                StatusCode::NOT_FOUND,
                "Workflow run not found",
                headers,
            )),
        },
        Err(cause) => {
            tracing::warn!(%cause, "Could not read workflow step graph");
            Err(error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error executing workflow step",
                headers,
            ))
        }
    }
}

async fn execute(
    services: &Services<'_>,
    workflow_id: &str,
    run_id: &str,
    user: &str,
    mut step: Step,
) -> Result<Value, Response> {
    let invalid = |field| workflows::invalid_body(field, "Invalid input", services.headers);
    if !matches!(step.format.as_deref(), None | Some("legacy" | "vnext")) {
        return Err(invalid("format"));
    }
    if !matches!(step.storage_version, None | Some(1 | 2)) {
        return Err(invalid("storageVersion"));
    }
    let mut stack = vec![workflow_id.to_owned()];
    let mut parent = step.parent_workflow;
    while let Some(link) = parent {
        if stack.len() >= 32 || stack.contains(&link.workflow_id) {
            return Err(invalid("parentWorkflow"));
        }
        let graph = authorized_graph(services, &link.workflow_id, &link.run_id, user).await?;
        let Some(entry) = entry_at(&graph, &link.execution_path) else {
            return Err(invalid("parentWorkflow"));
        };
        if entry["type"] != "workflow"
            || entry["workflowId"].as_str() != stack.last().map(String::as_str)
        {
            return Err(invalid("parentWorkflow"));
        }
        stack.push(link.workflow_id);
        parent = link.parent_workflow;
    }
    stack.reverse();
    let graph = authorized_graph(services, workflow_id, run_id, user).await?;
    let entry = entry_at(&graph, &step.execution_path).ok_or_else(|| invalid("executionPath"))?;
    if entry["id"] != step.step_id || step.step_id.is_empty() {
        return Err(invalid("stepId"));
    }
    let input = step.input.unwrap_or(Value::Null);
    let init_data = step
        .step_results
        .remove("input")
        .unwrap_or_else(|| input.clone());
    for previous in step.step_results.values_mut() {
        if previous["status"] == "success" {
            *previous = previous["output"].take();
        }
    }
    step.request_context.retain(|key, _| {
        !key.starts_with("scarlett__") && !key.starts_with("__scarlett_") && key != "controller"
    });
    step.request_context
        .insert("scarlett__resourceId".into(), json!(user));
    let mut execution = Execution {
        services,
        run_id,
        init_data,
        state: Value::Object(step.state),
        request_context: Value::Object(step.request_context),
        step_results: step.step_results,
        steps: Map::new(),
        path: Vec::new(),
        stack,
    };
    let started = chrono::Utc::now().timestamp_millis();
    if step.validate_inputs != Some(false)
        && entry
            .get("inputSchema")
            .is_some_and(|schema| !super::matches_schema(&input, schema))
    {
        execution.record_failure(
            &step.step_id,
            started,
            input,
            json!({"message":"Step input does not match inputSchema"}),
        );
    } else if workflows::is_processor_workflow(workflow_id) {
        match workflows::processor_output(workflow_id, &step.step_id, Some(&input)) {
            Ok(output) => execution.record_output(&step.step_id, started, input, output),
            Err(cause) => execution.record_failure(&step.step_id, started, input, cause),
        }
    } else {
        let _ = execution
            .run_graph(std::slice::from_ref(entry), input)
            .await;
    }
    execution.steps.remove(&step.step_id).ok_or_else(|| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Step result missing",
            services.headers,
        )
    })
}

pub(in crate::units::factory_scarlett_api_workflows) async fn handle(
    storage: &super::ProjectReads,
    workflow: &str,
    run: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let Ok(auth) = factory_request_auth::resolve_request_auth(&request) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", headers);
    };
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, super::super::MAX_EXECUTION_BODY_BYTES).await else {
        return error(StatusCode::BAD_REQUEST, "Invalid body", headers);
    };
    let Ok(step) = serde_json::from_slice(&bytes) else {
        return workflows::invalid_body("root", "Invalid step execution request", headers);
    };
    let services = Services {
        storage,
        extensions: &parts.extensions,
        headers,
    };
    match execute(&services, workflow, run, &auth.user_id, step).await {
        Ok(result) => native_json(StatusCode::OK, result, headers),
        Err(response) => response,
    }
}

#[cfg(test)]
mod tests {
    use super::{LegacyGraphError, legacy_graph_decision};
    use serde_json::json;

    #[test]
    fn legacy_graph_keeps_snapshot_without_engine_marker() {
        assert_eq!(
            legacy_graph_decision(Some((true, Some(json!([])), None))).unwrap(),
            json!([])
        );
    }

    #[test]
    fn legacy_graph_rejects_known_and_unknown_engine_markers() {
        for marker in ["scarlett-v1", "future-v2"] {
            assert_eq!(
                legacy_graph_decision(Some((true, Some(json!([])), Some(json!(marker))))),
                Err(LegacyGraphError::Pinned)
            );
        }
    }

    #[test]
    fn nested_parent_pinned_engine_blocks_legacy_resolution() {
        assert_eq!(
            legacy_graph_decision(Some((true, Some(json!([])), Some(json!("scarlett-v1"))))),
            Err(LegacyGraphError::Pinned)
        );
    }

    #[test]
    fn ownership_is_checked_before_engine_marker() {
        assert_eq!(
            legacy_graph_decision(Some((false, None, Some(json!("scarlett-v1"))))),
            Err(LegacyGraphError::Forbidden)
        );
    }
}
