use std::sync::Arc;

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};

use crate::original::{self, Original};

use super::{
    ProjectReads, factory_mastra_api_agent_controller::Registry, local_mutation_request,
    native_json,
};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 64 * 1024 * 1024;
const INVALID_BODY: &str =
    "Send a decision of \"approve\" or \"decline\", and optionally a reason and toolCallId.";
const SESSION: &str = "SELECT s.org_id, s.user_id, s.visibility, s.factory_project_id \
FROM source_control_sessions s \
JOIN factory_project_repositories pr ON pr.id::text = s.project_repository_id \
JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id \
    AND c.factory_project_id = s.factory_project_id \
WHERE s.session_id = $1 AND c.integration_id = ANY($2::text[])";
const ACTIVE_BINDING: &str = "SELECT work_item_id FROM factory_run_bindings \
WHERE org_id = $1 AND factory_project_id = $2 AND session_id = $3 AND status = 'active'";
const DECLINE_DEFAULT: &str = "Declined from the card.";
const NOTHING_WAITING: &str =
    "This session is not waiting on an approval. Open it to see what it needs.";
const NOTHING_WAITING_ON_CALL: &str = "Nothing is waiting on that tool call any more: the run that asked has ended or it was already answered. Message the session with factory_signal_session if it should try again.";
const ALREADY_ANSWERED: &str = "That call was already answered: someone else got there first.";

#[derive(FromRow)]
struct Session {
    org_id: String,
    user_id: String,
    visibility: Option<String>,
    factory_project_id: Option<String>,
}

#[derive(Clone)]
struct Answer {
    decision: String,
    reason: Option<String>,
    tool_call_id: Option<String>,
}

#[derive(Debug, thiserror::Error)]
enum AnswerError {
    #[error("hub")]
    Hub,
    #[error(transparent)]
    Refused(#[from] Refusal),
}

#[derive(Debug, thiserror::Error)]
enum Refusal {
    #[error("{NOTHING_WAITING}")]
    NothingWaiting,
    #[error("{NOTHING_WAITING_ON_CALL}")]
    NothingWaitingOnCall,
    #[error("This session waits on {0} approvals ({1}). Name the toolCallId to answer.")]
    SeveralWaiting(usize, String),
    #[error("{ALREADY_ANSWERED}")]
    AlreadyAnswered,
    #[error("The answer was not accepted ({0}).")]
    NotAccepted(String),
    #[error(
        "The answer did not reach {0}: the session could not carry on and still waits on it. Open the session to see why."
    )]
    ResumeNotDelivered(String),
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<Registry>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return super::factory_route_registry::fallback(State(original), request).await;
    }
    if !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(session_id)) = path else {
        return original::proxy(State(original), request).await;
    };
    let Some(integrations) = storage.cold_session_integrations else {
        return original::proxy(State(original), request).await;
    };
    let (parts, body) = request.into_parts();
    let reply = |status, error: &str| native_json(status, json!({"error": error}), &parts.headers);
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return reply(StatusCode::BAD_REQUEST, INVALID_BODY);
    };
    let Some(answer) = parse_answer(&bytes) else {
        return reply(StatusCode::BAD_REQUEST, INVALID_BODY);
    };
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
    let session_id = super::hono_decode_component(&session_id).into_owned();
    let hub = match registry.parked_hub(&storage, &session_id).await {
        Ok(hub) => hub,
        Err(error) => {
            eprintln!("Native parked approval session lookup failed: {error}");
            return reply(StatusCode::INTERNAL_SERVER_ERROR, "internal_error");
        }
    };
    let answered = match hub.as_ref() {
        Some(hub) => match answer_parked(hub, &answer) {
            Ok(answered) => answered,
            Err(AnswerError::Hub) => {
                return reply(StatusCode::INTERNAL_SERVER_ERROR, "internal_error");
            }
            Err(AnswerError::Refused(refusal)) => {
                return reply(StatusCode::CONFLICT, &refusal.to_string());
            }
        },
        None => return reply(StatusCode::CONFLICT, NOTHING_WAITING),
    };
    if let Some(project_id) = session.factory_project_id.as_deref()
        && let Err(error) = record_audit(
            &storage.pool,
            &session.org_id,
            LOCAL,
            &session_id,
            project_id,
            &answer.decision,
            &answered,
        )
        .await
    {
        eprintln!("Native parked approval audit write failed: {error}");
    }
    native_json(
        StatusCode::OK,
        json!({
            "answered": answer.decision,
            "sessionId": session_id,
            "toolCallId": answered.tool_call_id,
            "toolName": answered.tool_name,
        }),
        &parts.headers,
    )
}

fn parse_answer(bytes: &[u8]) -> Option<Answer> {
    let input: Value = serde_json::from_slice(bytes).ok()?;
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
    let mut answer = Answer {
        decision: decision.to_owned(),
        reason: None,
        tool_call_id: None,
    };
    if let Some(reason) = object.get("reason") {
        let reason = trimmed(reason.as_str()?);
        if reason.is_empty() || reason.encode_utf16().count() > 1_000 {
            return None;
        }
        answer.reason = Some(reason.to_owned());
    }
    if let Some(tool_call_id) = object.get("toolCallId") {
        let tool_call_id = trimmed(tool_call_id.as_str()?);
        if tool_call_id.is_empty() || tool_call_id.encode_utf16().count() > 200 {
            return None;
        }
        answer.tool_call_id = Some(tool_call_id.to_owned());
    }
    Some(answer)
}

fn trimmed(raw: &str) -> &str {
    raw.trim_matches(super::factory_js_text::is_whitespace)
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

#[derive(Debug)]
struct Answered {
    tool_call_id: String,
    tool_name: String,
}

fn answer_parked(
    hub: &factory_turn::approval_park::ApprovalHub,
    answer: &Answer,
) -> Result<Answered, AnswerError> {
    use factory_turn::approval_park::Response as ApprovalResponse;

    let (gates, suspensions) = hub
        .with_state(|state| (state.parked(), state.pending_suspensions()))
        .map_err(|_| AnswerError::Hub)?;
    let mut waiting: Vec<(String, String, bool)> = Vec::new();
    for (call, tool, ..) in gates {
        waiting.push((call, tool, false));
    }
    for (call, tool) in suspensions {
        waiting.push((call, tool, true));
    }
    let matches: Vec<&(String, String, bool)> = waiting
        .iter()
        .filter(|(call, ..)| answer.tool_call_id.as_deref().is_none_or(|id| id == call))
        .collect();
    let Some((tool_call_id, tool_name, resumes)) = matches.first().copied() else {
        return Err(Refusal::nothing(answer.tool_call_id.as_deref()).into());
    };
    if matches.len() > 1 {
        let names = matches
            .iter()
            .map(|(call, tool, ..)| format!("{tool}: {call}"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(Refusal::SeveralWaiting(matches.len(), names).into());
    }
    let decline_reason = answer
        .reason
        .clone()
        .unwrap_or_else(|| DECLINE_DEFAULT.to_owned());
    if *resumes {
        let claim = hub
            .with_state(|state| state.claim_suspension(Some(tool_call_id), None))
            .map_err(|_| AnswerError::Hub)?;
        if claim.get("accepted").and_then(Value::as_bool) != Some(true) {
            return Err(Refusal::AlreadyAnswered.into());
        }
        let data = if answer.decision == "approve" {
            json!({"action": "approved"})
        } else {
            json!({"action": "rejected", "feedback": decline_reason})
        };
        let delivered = hub
            .respond_to_suspension(data, Some(tool_call_id), None)
            .map_err(|_| AnswerError::Hub)?;
        let _ = hub.with_state(|state| state.release_suspension_claim(Some(tool_call_id), None));
        if delivered.is_none()
            || hub
                .with_state(|state| state.has_pending_suspension(Some(tool_call_id), None))
                .unwrap_or(false)
        {
            return Err(Refusal::ResumeNotDelivered(tool_name.clone()).into());
        }
        return Ok(Answered {
            tool_call_id: tool_call_id.clone(),
            tool_name: tool_name.clone(),
        });
    }
    let result = hub
        .respond_to_approval(ApprovalResponse {
            decision: Some(answer.decision.as_str()),
            call: Some(tool_call_id),
            thread: None,
            run: None,
            decline_reason: (answer.decision == "decline").then_some(decline_reason.as_str()),
        })
        .map_err(|_| AnswerError::Hub)?;
    if result.get("accepted").and_then(Value::as_bool) != Some(true) {
        let reason = result
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        return Err(if reason == "not_pending" {
            Refusal::AlreadyAnswered.into()
        } else {
            Refusal::NotAccepted(reason).into()
        });
    }
    Ok(Answered {
        tool_call_id: tool_call_id.clone(),
        tool_name: tool_name.clone(),
    })
}

impl Refusal {
    fn nothing(tool_call_id: Option<&str>) -> Self {
        if tool_call_id.is_some() {
            Self::NothingWaitingOnCall
        } else {
            Self::NothingWaiting
        }
    }
}

async fn record_audit(
    pool: &PgPool,
    org_id: &str,
    actor_id: &str,
    session_id: &str,
    factory_project_id: &str,
    decision: &str,
    answered: &Answered,
) -> Result<(), sqlx::Error> {
    let work_item: Option<String> = sqlx::query_scalar::<_, String>(ACTIVE_BINDING)
        .bind(org_id)
        .bind(factory_project_id)
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
    let mut targets = vec![json!({"type": "session", "id": session_id})];
    if let Some(work_item) = work_item {
        targets.push(json!({"type": "work_item", "id": work_item}));
    }
    let action = if decision == "approve" {
        "factory.run.approved"
    } else {
        "factory.run.dismissed"
    };
    sqlx::query(
        "INSERT INTO audit_events (id, org_id, actor_id, actor_type, action, targets, metadata, \
         factory_project_id, project_repository_id, context, occurred_at) \
         VALUES (gen_random_uuid(), $1, $2, 'human', $3, $4, $5, $6, NULL, '{}'::jsonb, \
         date_trunc('milliseconds', statement_timestamp()))",
    )
    .bind(org_id)
    .bind(actor_id)
    .bind(action)
    .bind(Value::Array(targets))
    .bind(json!({
        "toolCallId": answered.tool_call_id,
        "toolName": answered.tool_name,
        "sessionId": session_id,
        "decision": decision,
        "cause": "web",
    }))
    .bind(factory_project_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use factory_turn::approval_park::ApprovalHub;

    fn answer(decision: &str, tool_call_id: Option<&str>, reason: Option<&str>) -> Answer {
        Answer {
            decision: decision.to_owned(),
            reason: reason.map(str::to_owned),
            tool_call_id: tool_call_id.map(str::to_owned),
        }
    }

    fn parked_hub() -> ApprovalHub {
        let hub = ApprovalHub::default();
        hub.with_state(|state| {
            state.arm(
                "call_parked",
                "create-workflow",
                "usw-parked",
                "run",
                &json!({"request":"oracle:"}),
            );
        })
        .expect("hub parks");
        hub
    }

    #[test]
    fn accepts_approval_decisions_and_optional_trimmed_fields() {
        let parsed = parse_answer(br#"{"decision":"approve"}"#).expect("valid");
        assert_eq!(parsed.decision, "approve");
        assert!(parsed.reason.is_none() && parsed.tool_call_id.is_none());
        let parsed =
            parse_answer(br#"{"decision":"decline","reason":"  no  ","toolCallId":" call-1 "}"#)
                .expect("valid");
        assert_eq!(parsed.reason.as_deref(), Some("no"));
        assert_eq!(parsed.tool_call_id.as_deref(), Some("call-1"));
    }

    #[test]
    fn rejects_invalid_decisions_fields_and_unknown_keys() {
        [
            "{not json",
            "synthetic",
            "null",
            "{}",
            r#"{"decision":"yes"}"#,
            r#"{"decision":"approve","extra":true}"#,
            r#"{"decision":"decline","reason":"  "}"#,
            r#"{"decision":"approve","toolCallId":" "}"#,
            r#"{"decision":1}"#,
            r#"{"reason":"missing decision"}"#,
        ]
        .iter()
        .for_each(|input| assert!(parse_answer(input.as_bytes()).is_none(), "{input}"));
    }

    #[test]
    fn parked_answers_match_the_recorded_original() {
        let pin: Value =
            serde_json::from_slice(include_bytes!("web-user-session-writes-original.json"))
                .expect("pin parses");
        let recorded = |name: &str| {
            let request = pin["requests"]
                .as_array()
                .expect("requests")
                .iter()
                .find(|request| request["name"] == name)
                .expect("recorded request");
            (
                u16::try_from(request["status"].as_u64().expect("status")).expect("status"),
                request["response"].clone(),
            )
        };

        let empty = ApprovalHub::default();
        let (status, body) = recorded("parkedLiveNoWaiting");
        assert_eq!(status, 409);
        match answer_parked(&empty, &answer("approve", None, None)) {
            Err(AnswerError::Refused(refusal)) => {
                assert_eq!(refusal.to_string(), body["error"])
            }
            other => panic!("expected a refusal, got {other:?}"),
        }

        let hub = parked_hub();
        let (status, body) = recorded("parkedLiveApprove");
        assert_eq!(status, 200);
        let answered = answer_parked(&hub, &answer("approve", None, None)).expect("answered");
        assert_eq!(answered.tool_call_id, "call_parked");
        assert_eq!(answered.tool_name, "create-workflow");
        let mut expected = body;
        expected["toolCallId"] = json!(answered.tool_call_id);
        assert_eq!(
            json!({"answered":"approve","sessionId":"usw-parked","toolCallId":answered.tool_call_id,"toolName":answered.tool_name}),
            expected
        );

        let (status, body) = recorded("parkedLiveApproveAgain");
        assert_eq!(status, 409);
        match answer_parked(&hub, &answer("approve", None, None)) {
            Err(AnswerError::Refused(refusal)) => {
                assert_eq!(refusal.to_string(), body["error"])
            }
            other => panic!("expected a refusal, got {other:?}"),
        }

        let hub = parked_hub();
        let (status, body) = recorded("parkedLiveUnknownToolCall");
        assert_eq!(status, 409);
        match answer_parked(&hub, &answer("approve", Some("call_unknown"), None)) {
            Err(AnswerError::Refused(refusal)) => {
                assert_eq!(refusal.to_string(), body["error"])
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn decline_and_ambiguity_are_refused_or_applied_as_recorded() {
        let hub = parked_hub();
        let answered =
            answer_parked(&hub, &answer("decline", None, Some("not now"))).expect("answered");
        assert_eq!(answered.tool_name, "create-workflow");
        assert!(
            hub.with_state(|state| {
                state
                    .decision_for("call_parked", "usw-parked", "run")
                    .is_some()
            })
            .expect("hub state")
        );

        let hub = ApprovalHub::default();
        hub.with_state(|state| {
            state.arm("call_a", "tool-a", "s", "r", &json!({}));
            state.arm("call_b", "tool-b", "s", "r", &json!({}));
        })
        .expect("hub parks");
        match answer_parked(&hub, &answer("approve", None, None)) {
            Err(AnswerError::Refused(Refusal::SeveralWaiting(count, names))) => {
                assert_eq!(count, 2);
                assert_eq!(names, "tool-a: call_a, tool-b: call_b");
            }
            other => panic!("expected an ambiguity refusal, got {other:?}"),
        }
        let answered =
            answer_parked(&hub, &answer("approve", Some("call_b"), None)).expect("answered");
        assert_eq!(answered.tool_name, "tool-b");
    }
}
