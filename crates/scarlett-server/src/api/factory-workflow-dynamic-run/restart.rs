use super::{MountedRun, Services, error, invalid_query, recover};
use crate::units::{ProjectReads, native_json, parity::mastra::stored_scope::StoredScope};
use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use scarlett_core::workflows::engine;
use serde_json::{Map, Value, json};

struct StoredRun {
    status: String,
    header: Value,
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
    let extensions = request.extensions().clone();
    let services = Services {
        storage,
        extensions: &extensions,
        headers,
    };
    match restart(&services, scope, workflow_id, run_id).await {
        Ok(result) if route == "restart-async" => native_json(StatusCode::OK, result, headers),
        Ok(_) => native_json(
            StatusCode::OK,
            json!({"message":"Workflow run restarted"}),
            headers,
        ),
        Err(response) => response,
    }
}

async fn restart(
    services: &Services<'_>,
    scope: &StoredScope,
    workflow_id: &str,
    run_id: &str,
) -> Result<Value, Response> {
    let headers = services.headers;
    let stored = load(services.storage, scope, workflow_id, run_id, headers).await?;
    if stored.status != "running" {
        return Err(error(
            StatusCode::CONFLICT,
            &format!(
                "Workflow run cannot be restarted from status {}",
                stored.status
            ),
            headers,
        ));
    }
    let (workflow, body) = pinned(workflow_id, &stored, headers)?;
    let run = MountedRun {
        pool: &services.storage.pool,
        workflow_id,
        workflow: &workflow,
        run_id,
        project_id: Some(scope.project_key()),
    };
    recover(services, run, &body).await
}

async fn load(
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

fn pinned(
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
