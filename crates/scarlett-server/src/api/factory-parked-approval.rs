use axum::body::to_bytes;

use axum::Extension;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};

use super::{
    ProjectReads, factory_audit_write, factory_route_registry,
    factory_scarlett_api_agent_controller::Registry, local_mutation_request, native_json,
};
use std::sync::Arc;

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 64 * 1024 * 1024;
const INVALID_BODY: &str =
    "Send a decision of \"approve\" or \"decline\", and optionally a reason and toolCallId.";
const SESSION: &str = "SELECT s.org_id, s.user_id, s.visibility, s.factory_project_id, \
    (SELECT b.work_item_id FROM factory_run_bindings b \
     WHERE b.org_id=s.org_id AND b.factory_project_id=s.factory_project_id \
       AND b.session_id=s.session_id AND b.status='active') AS work_item_id \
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
    factory_project_id: Option<String>,
    work_item_id: Option<String>,
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<Registry>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return factory_route_registry::not_found(request.headers());
    }
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    let Ok(Path(session_id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Session not found"}),
            request.headers(),
        );
    };
    let (parts, body) = request.into_parts();
    let reply = |status, error| native_json(status, json!({"error": error}), &parts.headers);
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return reply(StatusCode::BAD_REQUEST, INVALID_BODY);
    };
    let Ok(input) = serde_json::from_slice::<Value>(&bytes) else {
        return reply(StatusCode::BAD_REQUEST, INVALID_BODY);
    };
    let Some(answer) = parse_answer(&input) else {
        return reply(StatusCode::BAD_REQUEST, INVALID_BODY);
    };
    let session = match load_session(&storage.pool, &session_id, storage.integrations).await {
        Ok(Some(session)) => session,
        Ok(None) => return reply(StatusCode::NOT_FOUND, "Session not found"),
        Err(error) => {
            tracing::error!("Native parked approval session lookup failed: {error}");
            return reply(StatusCode::INTERNAL_SERVER_ERROR, "internal_error");
        }
    };
    if session.org_id != LOCAL
        || (session.visibility.as_deref() == Some("private") && session.user_id != LOCAL)
    {
        return reply(StatusCode::NOT_FOUND, "Session not found");
    }
    let decline = (answer.decision == "decline")
        .then_some(answer.reason.unwrap_or("Declined from the card."));
    let (call, tool) = match registry
        .answer_parked(
            &storage,
            parts
                .extensions
                .get::<Arc<super::factory_scarlett_api_agent_controller::TurnRuntime>>()
                .map(Arc::as_ref),
            &session_id,
            answer.call,
            decline,
        )
        .await
    {
        Ok(Some(answered)) => answered,
        Ok(None) => {
            let error = if answer.call.is_some() {
                "Nothing is waiting on that tool call any more: the run that asked has ended or it was already answered. Message the session with factory_signal_session if it should try again."
            } else {
                "This session is not waiting on an approval. Open it to see what it needs."
            };
            return reply(StatusCode::CONFLICT, error);
        }
        Err((status, message)) => {
            return native_json(status, json!({"error":message}), &parts.headers);
        }
    };
    let mut targets = vec![json!({"type":"session","id":session_id})];
    if let Some(item) = session.work_item_id {
        targets.push(json!({"type":"work_item","id":item}));
    }
    let event = factory_audit_write::Event {
        org: &session.org_id,
        actor: LOCAL,
        project: session.factory_project_id.as_deref(),
        action: if decline.is_some() {
            "factory.run.dismissed"
        } else {
            "factory.run.approved"
        },
        targets: Value::Array(targets),
        metadata: json!({"toolCallId":call,"toolName":tool,"sessionId":session_id,"decision":answer.decision,"cause":"web"}),
    };
    if let Err(error) = factory_audit_write::record_org(&storage.pool, event, &parts.headers).await
    {
        tracing::error!(%error, "Recording parked approval failed");
        return reply(StatusCode::INTERNAL_SERVER_ERROR, "internal_error");
    }
    native_json(
        StatusCode::OK,
        json!({"answered":answer.decision,"sessionId":session_id,"toolCallId":call,"toolName":tool}),
        &parts.headers,
    )
}

struct Answer<'a> {
    decision: &'a str,
    call: Option<&'a str>,
    reason: Option<&'a str>,
}

fn parse_answer(input: &Value) -> Option<Answer<'_>> {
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
    let optional = |key: &str, max| match object.get(key) {
        None => Some(None),
        Some(value) => {
            let text = value.as_str()?.trim();
            (!text.is_empty() && text.encode_utf16().count() <= max).then_some(Some(text))
        }
    };
    Some(Answer {
        decision,
        call: optional("toolCallId", 200)?,
        reason: optional("reason", 1000)?,
    })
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
