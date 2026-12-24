use axum::body::to_bytes;
use axum::extract::{Extension, Path, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use super::{
    ProjectReads, factory_agent_lifecycle_runtime as runtime,
    factory_request_auth::resolve_request_auth, factory_scarlett_api_agent_generate::approval,
    factory_scarlett_api_agents as agents, native_json,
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
    let body = match to_bytes(body, 4 * 1024 * 1024).await {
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
    let Some(Value::String(run_id)) = input.remove("runId") else {
        return invalid("runId", "Expected string", headers);
    };
    if run_id.contains('\0') {
        return invalid("runId", "Must not contain NUL characters", headers);
    }
    let offset = match parse_offset(input.get("offset")) {
        Ok(offset) => offset,
        Err(message) => return invalid("offset", message, headers),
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
    match runtime::status(&storage.pool, &agent_id, &run_id, &auth.user_id).await {
        Ok(Some(_)) if recover => not_durable(headers),
        Ok(Some(_)) => {
            match approval::network_resume_pending(&storage.pool, &agent_id, &run_id, &auth.user_id)
                .await
            {
                Ok(false) => runtime::observe(
                    &storage.pool,
                    run_id,
                    &auth.user_id,
                    &agent_id,
                    offset,
                    headers,
                ),
                Ok(true) => native_json(
                    StatusCode::CONFLICT,
                    json!({"error":approval::NETWORK_RESUME_UNCERTAIN}),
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

fn parse_offset(value: Option<&Value>) -> Result<i32, &'static str> {
    let Some(value) = value else {
        return Ok(0);
    };
    let Some(number) = value.as_number() else {
        return Err("Expected an integer between 0 and 2147483647");
    };
    if let Some(number) = number.as_i64() {
        return i32::try_from(number)
            .ok()
            .filter(|offset| *offset >= 0)
            .ok_or("Expected an integer between 0 and 2147483647");
    }
    if let Some(number) = number.as_u64() {
        return i32::try_from(number).map_err(|_| "Expected an integer between 0 and 2147483647");
    }
    Err("Expected an integer between 0 and 2147483647")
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
    fn offset_defaults_to_zero_and_accepts_supported_integer_range() {
        assert_eq!(parse_offset(None), Ok(0));
        assert_eq!(parse_offset(Some(&json!(0))), Ok(0));
        assert_eq!(parse_offset(Some(&json!(17))), Ok(17));
        assert_eq!(parse_offset(Some(&json!(i32::MAX))), Ok(i32::MAX));
    }

    #[test]
    fn offset_rejects_negative_fractional_and_above_range_values() {
        for value in [
            json!(-1),
            json!(1.5),
            json!(i64::from(i32::MAX) + 1),
            json!(null),
        ] {
            assert!(
                parse_offset(Some(&value)).is_err(),
                "accepted offset {value}"
            );
        }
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
