use super::{
    MountedRun, Services, error, invalid_query, recover_with_admission, workflow_execution_body,
};
use crate::units::workflows::invalid_body;
use crate::units::{ProjectReads, native_json, contract::agent_api::stored_scope::StoredScope};
use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use scarlett_core::workflows::engine;
use scarlett_runtime::pg::workflow_snapshot_compat::{
    WorkflowRunDetailError, read_v2_workflow_run_detail_project,
};
use serde_json::{Map, Value, json};

pub(super) struct StoredRun {
    pub(super) status: String,
    pub(super) header: Value,
    admission: Option<Value>,
    digest: Option<String>,
}

pub(in crate::units) async fn handle(
    storage: &ProjectReads,
    scope: &StoredScope,
    workflow_id: &str,
    requested: Option<&str>,
    route: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let Some(run_id) = requested.filter(|id| !id.is_empty()) else {
        return invalid_query(
            "runId",
            "Invalid input: expected string, received undefined",
            headers,
        );
    };
    let mut extensions = request.extensions().clone();
    extensions.insert(scope.clone());
    let body = match workflow_execution_body(request, headers, true).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if let Err(response) = restart_options(&body, headers) {
        return response;
    }
    let services = Services {
        storage,
        extensions: &extensions,
        headers,
    };
    match restart(&services, scope, workflow_id, run_id, route, &body).await {
        Ok(result) if route == "restart-async" => native_json(StatusCode::OK, result, headers),
        Ok(_) => native_json(
            StatusCode::OK,
            json!({"message":"Workflow run restarted"}),
            headers,
        ),
        Err(response) => response,
    }
}

fn restart_options(body: &Value, headers: &HeaderMap) -> Result<(), Response> {
    for field in ["requestContext", "tracingOptions"] {
        if body.get(field).is_some_and(|value| !value.is_object()) {
            return Err(invalid_body(
                field,
                "Invalid input: expected object",
                headers,
            ));
        }
    }
    Ok(())
}

async fn restart(
    services: &Services<'_>,
    scope: &StoredScope,
    workflow_id: &str,
    run_id: &str,
    route: &str,
    options: &Value,
) -> Result<Value, Response> {
    let headers = services.headers;
    let stored = load(services.storage, scope, workflow_id, run_id, headers).await?;
    if matches!(stored.status.as_str(), "success" | "failed" | "tripwire") {
        if route == "restart-async" {
            return stored_result(services.storage, scope, workflow_id, run_id, headers).await;
        }
        return Err(inactive(headers));
    }
    if !matches!(stored.status.as_str(), "running" | "waiting") {
        return Err(inactive(headers));
    }
    let (workflow, admission_body) = pinned(workflow_id, &stored, headers)?;
    let extensions = execution_extensions(services, scope, &stored).await?;
    let execution = Services { extensions: &extensions, ..*services };
    let mut body = admission_body.clone();
    merge_request_context(&mut body, options);
    let run = MountedRun {
        pool: &services.storage.pool,
        workflow_id,
        workflow: &workflow,
        run_id,
        project_id: Some(scope.project_key()),
    };
    recover_with_admission(&execution, run, &body, &admission_body).await
}

async fn execution_extensions(
    services: &Services<'_>,
    scope: &StoredScope,
    stored: &StoredRun,
) -> Result<axum::http::Extensions, Response> {
    use crate::units::contract::principal::ApiPrincipal;
    let denied = || error(StatusCode::FORBIDDEN, "Workflow identity does not match the caller", services.headers);
    if services.extensions.get::<ApiPrincipal>().is_some_and(|p| p.require_user().is_err()) {
        return Err(denied());
    }
    let identity = stored.admission.as_ref().and_then(|value| value.get("executionIdentity")).ok_or_else(denied)?;
    let caller = super::recovery::admission_identity(services, Some(scope.project_key())).ok_or_else(denied)?;
    if identity["org"] != caller["org"] || identity["user"] != caller["user"] || identity["kind"] != caller["kind"] {
        return Err(denied());
    }
    let mut extensions = services.extensions.clone();
    super::recovery::restore_identity(services.storage, identity, scope.project_key(), &mut extensions)
        .await
        .map_err(|message| error(StatusCode::FORBIDDEN, &format!("Cannot restart: {message}"), services.headers))?;
    Ok(extensions)
}

fn without_live_request_keys(context: &Map<String, Value>) -> Map<String, Value> {
    const LIVE: [&str; 6] = [
        "scarlett__authToken",
        "scarlett__normalizedUser",
        "scarlett__user",
        "scarlett__userPermissions",
        "scarlett__userRoles",
        "scarlett__knowledgePrincipals",
    ];
    let aliases = [
        ("user", "scarlett__user"),
        ("userRoles", "scarlett__userRoles"),
        ("userPermissions", "scarlett__userPermissions"),
    ];
    let mut rest = context.clone();
    for (alias, key) in aliases {
        if rest.contains_key(key) {
            rest.remove(alias);
        }
    }
    for key in LIVE {
        rest.remove(key);
    }
    rest
}

fn inactive(headers: &HeaderMap) -> Response {
    error(
        StatusCode::CONFLICT,
        "This workflow run was not active",
        headers,
    )
}

pub(super) fn merge_request_context(body: &mut Value, options: &Value) {
    let stored = body
        .get("requestContext")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut context = without_live_request_keys(&stored);
    if let Some(overrides) = options.get("requestContext").and_then(Value::as_object) {
        for (key, value) in overrides {
            context.insert(key.clone(), value.clone());
        }
    }
    body["requestContext"] = Value::Object(context);
}

pub(super) async fn stored_result(
    storage: &ProjectReads,
    scope: &StoredScope,
    workflow_id: &str,
    run_id: &str,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let detail = read_v2_workflow_run_detail_project(
        &storage.pool,
        workflow_id,
        run_id,
        scope.project_key(),
        None,
    )
    .await
    .map_err(|cause| match cause {
        WorkflowRunDetailError::Budget => error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Workflow snapshot exceeds the run read budget",
            headers,
        ),
        cause => {
            tracing::warn!(%cause, "Workflow restart result lookup failed");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error restarting workflow run",
                headers,
            )
        }
    })?;
    let Some(detail) = detail else {
        return Err(error(
            StatusCode::NOT_FOUND,
            "Workflow run not found",
            headers,
        ));
    };
    Ok(workflow_result(run_id, detail.snapshot))
}

fn workflow_result(run_id: &str, snapshot: Value) -> Value {
    let mut result = Map::new();
    result.insert("runId".to_owned(), json!(run_id));
    for field in [
        "status",
        "result",
        "error",
        "tripwire",
        "stepExecutionPath",
        "resumeLabels",
    ] {
        if let Some(value) = snapshot.get(field) {
            result.insert(field.to_owned(), value.clone());
        }
    }
    let mut steps = snapshot
        .get("context")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let input = steps.shift_remove("input").unwrap_or_else(|| json!({}));
    result.insert("steps".to_owned(), Value::Object(steps));
    result.insert("input".to_owned(), input);
    if let Some(state) = snapshot
        .get("value")
        .filter(|value| value.as_object().is_some_and(|state| !state.is_empty()))
    {
        result.insert("state".to_owned(), state.clone());
    }
    Value::Object(result)
}

pub(super) async fn load(
    storage: &ProjectReads,
    scope: &StoredScope,
    workflow_id: &str,
    run_id: &str,
    headers: &HeaderMap,
) -> Result<StoredRun, Response> {
    let row = sqlx::query_as::<_, (String, Value, Option<Value>, Option<String>)>(
        "SELECT r.status, r.header, e.record, e.digest
         FROM public.scarlett_workflow_runs r
         LEFT JOIN public.scarlett_workflow_engine_events e
           ON e.workflow_name = r.workflow_name AND e.run_id = r.run_id AND e.seq = 1
         WHERE r.workflow_name = $1 AND r.run_id = $2 AND r.project_id = $3",
    )
    .bind(workflow_id)
    .bind(run_id)
    .bind(scope.project_key())
    .fetch_optional(&storage.pool)
    .await
    .map_err(|cause| {
        tracing::warn!(%cause, "Workflow restart lookup failed");
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error restarting workflow run",
            headers,
        )
    })?;
    let Some((status, header, admission, digest)) = row else {
        return Err(error(
            StatusCode::NOT_FOUND,
            "Workflow run not found",
            headers,
        ));
    };
    Ok(StoredRun {
        status,
        header,
        admission,
        digest,
    })
}

pub(super) fn pinned(
    workflow_id: &str,
    stored: &StoredRun,
    headers: &HeaderMap,
) -> Result<(Value, Value), Response> {
    let conflict = || {
        error(
            StatusCode::CONFLICT,
            "Workflow run does not match the pinned engine and definition",
            headers,
        )
    };
    let digest = stored.digest.as_deref().ok_or_else(|| conflict())?;
    if stored.header.get("scarlettEngine").and_then(Value::as_str) != Some("scarlett-v1")
        || stored.header.get("scarlettDigest").and_then(Value::as_str) != Some(digest)
    {
        return Err(conflict());
    }
    let admission = stored.admission.as_ref().ok_or_else(|| conflict())?;
    if admission.get("type").and_then(Value::as_str) != Some("admitted")
        || admission.get("version").and_then(Value::as_str) != Some("scarlett-v1")
    {
        return Err(conflict());
    }
    let graph = admission
        .get("graph")
        .and_then(Value::as_array)
        .ok_or_else(|| conflict())?;
    let mut definition = admission
        .get("pinnedDefinition")
        .and_then(Value::as_object)
        .ok_or_else(|| conflict())?
        .clone();
    definition.insert("graph".to_owned(), Value::Array(graph.clone()));
    let workflow = Value::Object(definition);
    let fingerprint = engine::fingerprint(&workflow).map_err(|_| conflict())?;
    if workflow["id"] != workflow_id || fingerprint != digest {
        return Err(conflict());
    }
    let input = admission.get("input").cloned().ok_or_else(|| conflict())?;
    let mut body = Map::new();
    body.insert("inputData".to_owned(), input);
    for field in ["initialState", "requestContext", "resourceId"] {
        if let Some(value) = admission.get(field).filter(|value| !value.is_null()) {
            body.insert(field.to_owned(), value.clone());
        }
    }
    Ok((workflow, Value::Object(body)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_options_require_objects() {
        let headers = HeaderMap::new();
        assert!(restart_options(&json!({}), &headers).is_ok());
        assert!(
            restart_options(&json!({"requestContext":{},"tracingOptions":{}}), &headers).is_ok()
        );
        assert!(restart_options(&json!({"unknown":true}), &headers).is_ok());
        for body in [
            json!({"requestContext":null}),
            json!({"requestContext":[]}),
            json!({"tracingOptions":"trace"}),
        ] {
            let response = restart_options(&body, &headers).expect_err("invalid restart option");
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
    }

    #[test]
    fn restart_context_drops_live_stored_keys_and_keeps_supplied_values() {
        let mut body = json!({"requestContext":{
            "stored":1,"shared":"old",
            "scarlett__authToken":"secret","scarlett__user":{"id":"old-user"},
            "scarlett__userRoles":["old-role"],"scarlett__knowledgePrincipals":["old-principal"],
            "user":{"id":"legacy"},"userRoles":["legacy-role"]
        },"inputData":{}});
        merge_request_context(
            &mut body,
            &json!({"requestContext":{"shared":"new","added":2}}),
        );
        assert_eq!(
            body["requestContext"],
            json!({"stored":1,"shared":"new","added":2})
        );
        assert_eq!(body["inputData"], json!({}));
        merge_request_context(&mut body, &json!({"tracingOptions":{}}));
        assert_eq!(body["requestContext"]["shared"], json!("new"));
        let mut supplied_live = json!({"requestContext":{"stored":1},"inputData":{}});
        merge_request_context(
            &mut supplied_live,
            &json!({"requestContext":{"scarlett__authToken":"**redacted**","scarlett__user":{"id":"request-user"}}}),
        );
        assert_eq!(
            supplied_live["requestContext"],
            json!({"stored":1,"scarlett__authToken":"**redacted**","scarlett__user":{"id":"request-user"}})
        );
    }

    #[test]
    fn terminal_snapshot_becomes_a_stored_workflow_result() {
        let result = workflow_result(
            "run-1",
            json!({
                "status":"success",
                "result":{"done":true},
                "stepExecutionPath":["first"],
                "resumeLabels":{"first":"label"},
                "value":{"saved":true},
                "context":{"input":{"value":1},"first":{"status":"success","output":2}}
            }),
        );
        assert_eq!(result["runId"], json!("run-1"));
        assert_eq!(result["status"], json!("success"));
        assert_eq!(result["result"], json!({"done":true}));
        assert_eq!(result["input"], json!({"value":1}));
        assert_eq!(result["steps"].get("input"), None);
        assert_eq!(result["steps"]["first"]["output"], json!(2));
        assert_eq!(result["state"], json!({"saved":true}));
        assert_eq!(result["stepExecutionPath"], json!(["first"]));
        assert_eq!(result["resumeLabels"], json!({"first":"label"}));
    }
}
