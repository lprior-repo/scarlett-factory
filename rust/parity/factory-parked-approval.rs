//! Native authorization and validation for parked approval answers.
use axum::body::to_bytes;

use axum::Extension;
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};

use crate::original::{self, Original};

use super::{ProjectReads, local_mutation_request, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 64 * 1024 * 1024;
const INVALID_BODY: &str =
    "Send a decision of \"approve\" or \"decline\", and optionally a reason and toolCallId.";
const SESSION: &str = "SELECT s.org_id, s.user_id, s.visibility \
FROM source_control_sessions s \
JOIN factory_project_repositories pr ON pr.id::text = s.project_repository_id \
JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id \
    AND c.factory_project_id = s.factory_project_id \
WHERE s.session_id = $1 AND c.integration_id = ANY($2::text[])";

#[derive(FromRow)]
struct Session {
    org_id: String,
    user_id: String,
    visibility: Option<String>,
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(session_id)) = path else {
        return original::proxy(State(original), request).await;
    };
    let Some(integrations) = storage
        .cold_session_integrations
        .or_else(|| matches!(&original, Original::Disabled).then_some(storage.integrations))
    else {
        return original::proxy(State(original), request).await;
    };
    let (parts, body) = request.into_parts();
    let reply = |status, error| native_json(status, json!({"error": error}), &parts.headers);
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return reply(StatusCode::BAD_REQUEST, INVALID_BODY);
    };
    let Ok(input) = serde_json::from_slice::<Value>(&bytes) else {
        return reply(StatusCode::BAD_REQUEST, INVALID_BODY);
    };
    if parse_answer(&input).is_none() {
        return reply(StatusCode::BAD_REQUEST, INVALID_BODY);
    }
    let session = match load_session(&storage.pool, &session_id, integrations).await {
        Ok(Some(session)) => session,
        Ok(None) => return reply(StatusCode::NOT_FOUND, "Session not found"),
        Err(error) => {
            eprintln!("Native parked approval session lookup failed: {error}");
            return reply(StatusCode::INTERNAL_SERVER_ERROR, "internal_error");
        }
    };
    if session.org_id != LOCAL
        || (session.visibility.as_deref() == Some("private") && session.user_id != LOCAL)
    {
        return reply(StatusCode::NOT_FOUND, "Session not found");
    }
    let error = if input.get("toolCallId").is_some() {
        "Nothing is waiting on that tool call any more: the run that asked has ended or it was already answered. Message the session with factory_signal_session if it should try again."
    } else {
        "This session is not waiting on an approval. Open it to see what it needs."
    };
    reply(StatusCode::CONFLICT, error)
}

fn parse_answer(input: &Value) -> Option<()> {
    let object = input.as_object()?;
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "decision" | "reason" | "toolCallId"))
    {
        return None;
    }
    let decision = object.get("decision")?.as_str()?;
    if !matches!(decision, "approve" | "decline") {
        return None;
    }
    if let Some(reason) = object.get("reason") {
        let reason = reason.as_str()?;
        let reason = reason.trim();
        if reason.is_empty() || reason.encode_utf16().count() > 1_000 {
            return None;
        }
    }
    if let Some(tool_call_id) = object.get("toolCallId") {
        let tool_call_id = tool_call_id.as_str()?.trim();
        if tool_call_id.is_empty() || tool_call_id.encode_utf16().count() > 200 {
            return None;
        }
    }
    Some(())
}

async fn load_session(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
) -> Result<Option<Session>, sqlx::Error> {
    sqlx::query_as::<_, Session>(SESSION)
        .bind(session_id)
        .bind(integrations)
        .fetch_optional(pool)
        .await
}

#[cfg(test)]
mod tests {
    use super::parse_answer;
    use serde_json::json;

    #[test]
    fn accepts_approval_decisions_and_optional_trimmed_fields() {
        assert!(parse_answer(&json!({"decision":"approve"})).is_some());
        assert!(
            parse_answer(&json!({"decision":"decline","reason":"  no  ","toolCallId":" call-1 "}))
                .is_some()
        );
    }

    #[test]
    fn rejects_invalid_decisions_fields_and_unknown_keys() {
        [
            json!({"decision":"yes"}),
            json!({"decision":"approve","reason":"  "}),
            json!({"decision":"decline","toolCallId":" "}),
            json!({"decision":"approve","extra":true}),
            json!({"reason":"missing decision"}),
        ]
        .iter()
        .for_each(|input| assert!(parse_answer(input).is_none()));
    }
}
