use super::{ProjectReads, error, native_json};
use crate::units::{factory_request_auth, factory_scarlett_api_workflows as workflows};
use axum::{
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Step {
    step_id: String,
    execution_path: [usize; 1],
    #[serde(default)]
    input: Value,
    #[serde(rename = "stepResults")]
    _step_results: Option<Map<String, Value>>,
    #[serde(rename = "state")]
    _state: Option<Map<String, Value>>,
    #[serde(rename = "requestContext")]
    _request_context: Option<Map<String, Value>>,
    #[serde(rename = "perStep")]
    _per_step: Option<bool>,
    #[serde(rename = "validateInputs")]
    _validate_inputs: Option<bool>,
    format: Option<String>,
    storage_version: Option<u8>,
}

pub(in crate::units::factory_scarlett_api_workflows) async fn handle(
    storage: &ProjectReads,
    workflow: &str,
    run: &str,
    project_id: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let Ok(auth) = factory_request_auth::resolve_request_auth(&request) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", headers);
    };
    let Ok(bytes) = to_bytes(request.into_body(), super::super::MAX_EXECUTION_BODY_BYTES).await
    else {
        return error(StatusCode::BAD_REQUEST, "Invalid body", headers);
    };
    let Ok(step) = serde_json::from_slice::<Step>(&bytes) else {
        return workflows::invalid_body("root", "Invalid step execution request", headers);
    };
    if !matches!(step.format.as_deref(), None | Some("vnext")) {
        return workflows::invalid_body("format", "Invalid input", headers);
    }
    if !matches!(step.storage_version, None | Some(2)) {
        return workflows::invalid_body("storageVersion", "Invalid input", headers);
    }
    let row = sqlx::query_as::<_, (bool, bool)>(
        r#"SELECT ("resourceId" IS NULL OR "resourceId"=$3),
                  (COALESCE(header->($4::text)='true'::jsonb,false)
                   AND NOT header ?| ARRAY['scarlettEngine','scarlettDigest'])
             FROM public.scarlett_workflow_runs
             WHERE workflow_name=$1 AND run_id=$2 AND project_id=$5"#,
    )
    .bind(workflow)
    .bind(run)
    .bind(&auth.user_id)
    .bind(super::super::NATIVE_ORIGIN)
    .bind(project_id)
    .fetch_optional(&storage.pool)
    .await;
    let processor = match row {
        Ok(Some((true, true))) => workflows::PROCESSORS.iter().find(|(id, _)| *id == workflow),
        Ok(Some((true, false))) => None,
        Ok(Some((false, _))) => {
            return error(StatusCode::FORBIDDEN, "Workflow run access denied", headers);
        }
        Ok(None) => return error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
        Err(cause) => {
            tracing::warn!(%cause, "Could not read processor checkpoint");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error executing workflow step",
                headers,
            );
        }
    };
    let Some((_, ids)) = processor else {
        return error(
            StatusCode::CONFLICT,
            "Only registered processors support remote step execution",
            headers,
        );
    };
    if ids.get(step.execution_path[0]).copied() != Some(step.step_id.as_str()) {
        return workflows::invalid_body("stepId", "Invalid input", headers);
    }
    let started = chrono::Utc::now().timestamp_millis();
    let outcome = workflows::processor_output(workflow, &step.step_id, Some(&step.input));
    let mut result = json!({"startedAt":started,"endedAt":chrono::Utc::now().timestamp_millis(),"input":step.input});
    match outcome {
        Ok(output) => {
            result["status"] = json!("success");
            result["output"] = output;
        }
        Err(cause) => {
            result["status"] = json!("failed");
            result["error"] = cause;
        }
    }
    native_json(StatusCode::OK, result, headers)
}
