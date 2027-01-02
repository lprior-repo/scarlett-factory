use axum::body::to_bytes;
use axum::extract::{Extension, Path, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use super::{
    ProjectReads, agent_lifecycle_runtime as runtime,
    request_auth::resolve_request_auth, agent_generate::approval,
    agents as agents, native_json,
};

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let body = match to_bytes(body, 4_718_592).await {
        Ok(bytes) if !bytes.is_empty() => bytes,
        Ok(_) => return agents::root_not_expected("undefined", headers),
        Err(_) => {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"}),
                headers,
            );
        }
    };
    let mut input = match serde_json::from_slice::<Value>(&body) {
        Ok(Value::Object(input)) => input,
        Ok(value) => return agents::root_not_object(&value, headers),
        Err(error) => return agents::malformed_json(&body, &error, headers),
    };
    let run_id = match input.remove("runId") {
        Some(Value::String(run_id)) => run_id,
        value => {
            let issue = agents::string_schema_issue("runId", value.as_ref()).unwrap_or_else(
                || json!({"field":"runId","message":"Invalid input: expected string"}),
            );
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[issue]}),
                headers,
            );
        }
    };
    if run_id.contains('\0') {
        return invalid("runId", "Must not contain NUL characters", headers);
    }
    let offset = match parse_offset(input.get("offset")) {
        Ok(offset) => offset,
        Err(message) => return invalid("offset", message, headers),
    };
    let offset = match headers.get("last-event-id") {
        None => offset,
        Some(value) => match value.to_str().ok().and_then(|id| id.parse::<u32>().ok()) {
            Some(last) => f64::from(last) + 1.0,
            None => return invalid("Last-Event-ID", "Expected a non-negative event index", headers),
        },
    };
    let recover = parts.uri.path().ends_with("/recover");
    if recover && run_id.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Run id is required"}),
            headers,
        );
    }
    let registered = agents::agent_is_registered(&agent_id);
    if recover && registered {
        return not_durable(headers);
    }
    let Some(tenant) = parts.extensions.get::<crate::units::session_reads::ProjectScope>().map(|scope| {
        scarlett_runtime::pg::memory_api::MemoryScope::new(scope.org_id(), scope.project_id())
    }) else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Run not found"}),
            headers,
        );
    };
    match runtime::status(&storage.pool, &agent_id, &run_id, &auth.user_id, &tenant).await {
        Ok(Some(_)) if recover => not_durable(headers),
        Ok(Some(_)) => {
            match approval::resume_uncertain(
                &storage.pool,
                &agent_id,
                &run_id,
                &auth.user_id,
                &tenant,
            )
            .await
            {
                Ok(false) => runtime::observe(
                    &storage.pool,
                    &tenant,
                    run_id,
                    &auth.user_id,
                    &agent_id,
                    offset,
                    headers,
                ),
                Ok(true) => native_json(
                    StatusCode::CONFLICT,
                    json!({"error":approval::RESUME_UNCERTAIN}),
                    headers,
                ),
                Err(error) => {
                    tracing::warn!(%error, "Could not load network approval ownership");
                    native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Error reading agent run"}),
                        headers,
                    )
                }
            }
        }
        Ok(None) if !registered && recover => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Agent with id {agent_id} not found")}),
            headers,
        ),
        Ok(None) if !registered => {
            let exists = sqlx::query_scalar::<_, bool>(
                r#"SELECT EXISTS (SELECT 1 FROM scarlett_agents
                   WHERE id=$1 AND status='published'
                     AND ("authorId"=$2 OR visibility='public'))"#,
            )
            .bind(&agent_id)
            .bind(&auth.user_id)
            .fetch_one(&storage.pool)
            .await;
            match exists {
                Ok(true) => native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":"Run not found"}),
                    headers,
                ),
                Ok(false) => native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":format!("Agent with id {agent_id} not found")}),
                    headers,
                ),
                Err(error) => {
                    tracing::warn!(%error, "Could not verify stored agent visibility");
                    native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Error reading agent run"}),
                        headers,
                    )
                }
            }
        }
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Run not found"}),
            headers,
        ),
        Err(error) => {
            tracing::warn!(%error,"Could not load stream ownership");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error reading agent run"}),
                headers,
            )
        }
    }
}

fn parse_offset(value: Option<&Value>) -> Result<f64, &'static str> {
    let Some(value) = value else {
        return Ok(0.0);
    };
    value
        .as_f64()
        .filter(|number| number.is_finite())
        .ok_or("Invalid input: expected number")
}

fn invalid(field: &str, message: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]}),
        headers,
    )
}

fn not_durable(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Agent does not support recover. Only agents on a durable or evented execution engine can recover runs."}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use super::parse_offset;
    use serde_json::json;

    #[test]
    fn offset_defaults_to_zero_and_accepts_numeric_values() {
        assert_eq!(parse_offset(None), Ok(0.0));
        assert_eq!(parse_offset(Some(&json!(0))), Ok(0.0));
        assert_eq!(parse_offset(Some(&json!(17))), Ok(17.0));
        assert_eq!(parse_offset(Some(&json!(-1))), Ok(-1.0));
        assert_eq!(parse_offset(Some(&json!(1.5))), Ok(1.5));
        assert_eq!(
            parse_offset(Some(&json!(i64::from(i32::MAX) + 1))),
            Ok(f64::from(i32::MAX) + 1.0)
        );
    }

    #[test]
    fn offset_rejects_null() {
        assert!(parse_offset(Some(&json!(null))).is_err());
    }

    #[test]
    fn offset_rejects_non_numeric_values() {
        for value in [json!("1"), json!(true), json!([]), json!({})] {
            assert!(
                parse_offset(Some(&value)).is_err(),
                "accepted offset {value}"
            );
        }
    }
}
