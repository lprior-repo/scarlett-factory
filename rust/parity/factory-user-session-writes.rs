use std::sync::Arc;

use axum::Extension;
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};
use sqlx::{FromRow, PgPool};

use crate::original::{self, Original};

use super::{ProjectReads, factory_mastra_api_agent_controller::Registry, native_json};

const LOCAL: &str = "local";
const NO_SANDBOX: &str = "This session has no sandbox to start.";
const SESSION: &str = "SELECT s.org_id, s.user_id, s.visibility, s.factory_project_id \
FROM source_control_sessions s \
JOIN factory_project_repositories pr ON pr.id::text = s.project_repository_id \
JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id \
    AND c.factory_project_id = s.factory_project_id \
WHERE s.session_id = $1 AND c.integration_id = ANY($2::text[])";
const FACTORY_TOOLS_WITHOUT_APPROVAL: [&str; 22] = [
    "factory_list_work_items",
    "factory_inspect_work_item",
    "factory_list_attention",
    "factory_list_audit_events",
    "factory_create_work_item",
    "factory_update_work_item",
    "factory_transition_work_item",
    "factory_retry_decision",
    "factory_dismiss_decision",
    "factory_resolve_proposal",
    "factory_subscribe_work_item",
    "factory_unsubscribe_work_item",
    "factory_signal_session",
    "factory_message_origin",
    "factory_list_side_sessions",
    "factory_subscribe_session",
    "factory_unsubscribe_session",
    "factory_start_session",
    "factory_answer_approval",
    "factory_switch_session_model",
    "factory_recreate_sandbox",
    "factory_sandbox_port_url",
];

#[derive(FromRow)]
struct Session {
    org_id: String,
    user_id: String,
    visibility: Option<String>,
    factory_project_id: Option<String>,
}

pub(super) async fn sandbox_start(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<Registry>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return super::factory_route_registry::fallback(State(original), request).await;
    }
    if !super::local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(session_id)) = path else {
        return original::proxy(State(original), request).await;
    };
    let Some(integrations) = storage.cold_session_integrations else {
        return original::proxy(State(original), request).await;
    };
    let headers = request.headers().clone();
    let session = match load_session(&storage.pool, &session_id, integrations).await {
        Ok(Some(session)) => session,
        Ok(None) => return not_found(&headers),
        Err(error) => {
            eprintln!("Native sandbox start session lookup failed: {error}");
            return internal_error(&headers);
        }
    };
    if session.org_id != LOCAL
        || (session.visibility.as_deref() == Some("private") && session.user_id != LOCAL)
    {
        return not_found(&headers);
    }
    let session_id = super::hono_decode_component(&session_id).into_owned();
    match open_conversation(&storage.pool, &registry, &session, &session_id).await {
        Ok(()) => native_json(StatusCode::CONFLICT, json!({"error": NO_SANDBOX}), &headers),
        Err(error) => {
            eprintln!(
                "[Factory Sessions] Failed to start session sandbox: session {session_id}: {error}"
            );
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": error.to_string()}),
                &headers,
            )
        }
    }
}

fn not_found(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Session not found"}),
        headers,
    )
}

fn internal_error(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "Internal server error"}),
        headers,
    )
}

fn thread_metadata(session: &Session, model_id: &str) -> Map<String, Value> {
    let mut metadata = Map::new();
    metadata.insert("ownerId".to_owned(), json!(session.user_id));
    metadata.insert("createdBy".to_owned(), json!(session.user_id));
    metadata.insert("currentModeId".to_owned(), json!("build"));
    metadata.insert("currentModelId".to_owned(), json!(model_id));
    if let Some(project_id) = session.factory_project_id.as_deref()
        && !project_id.is_empty()
    {
        let tools = FACTORY_TOOLS_WITHOUT_APPROVAL
            .iter()
            .map(|tool| (tool.to_string(), json!("allow")))
            .collect::<Map<String, Value>>();
        let mut rules = Map::new();
        rules.insert("tools".to_owned(), Value::Object(tools));
        rules.insert("categories".to_owned(), json!({}));
        metadata.insert("permissionRules".to_owned(), Value::Object(rules));
    }
    metadata.insert("modelPersistenceVersion".to_owned(), json!(2));
    metadata
}

fn conversation_resource(session: &Session) -> String {
    match session.factory_project_id.as_deref() {
        Some(project)
            if !project.is_empty() && session.visibility.as_deref() != Some("private") =>
        {
            project.to_owned()
        }
        _ => session.user_id.clone(),
    }
}

async fn open_conversation(
    pool: &PgPool,
    registry: &Registry,
    session: &Session,
    session_id: &str,
) -> Result<(), sqlx::Error> {
    let resource = conversation_resource(session);
    let metadata = thread_metadata(session, registry.build_model());
    registry
        .open_conversation(pool, session_id, &resource, metadata)
        .await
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
    use super::*;

    fn session(visibility: Option<&str>, project: Option<&str>) -> Session {
        Session {
            org_id: "local".to_owned(),
            user_id: "local".to_owned(),
            visibility: visibility.map(str::to_owned),
            factory_project_id: project.map(str::to_owned),
        }
    }

    #[test]
    fn recorded_thread_metadata_is_reproduced() {
        let pin: Value =
            serde_json::from_slice(include_bytes!("web-user-session-writes-original.json"))
                .expect("pin parses");
        let pinned_metadata = |id: &str| {
            let prefix = format!("mastra_threads|({id},");
            let line = pin["after"]
                .as_str()
                .expect("after rows")
                .lines()
                .find(|line| line.starts_with(&prefix))
                .unwrap_or_else(|| panic!("pinned thread row {id}"));
            let start = line.find(",\"\",\"{").expect("metadata start") + 5;
            let end = line.rfind("}\",\"TS\"").expect("metadata end");
            let quoted = &line[start..=end];
            serde_json::from_str::<Value>(&quoted.replace("\"\"", "\""))
                .expect("pinned metadata parses")
        };
        let model = "openai/gpt-5.6-sol";
        for (id, visibility) in [
            ("usw-cold", Some("org")),
            ("usw-cold-private", Some("private")),
        ] {
            let session = session(visibility, Some("a1000000-0000-4000-8000-000000000012"));
            assert_eq!(
                Value::Object(thread_metadata(&session, model)),
                pinned_metadata(id),
                "{id}"
            );
        }
        assert_eq!(
            conversation_resource(&session(Some("org"), Some("project"))),
            "project"
        );
        assert_eq!(
            conversation_resource(&session(Some("private"), Some("project"))),
            "local"
        );
        assert_eq!(conversation_resource(&session(Some("org"), None)), "local");
    }

    #[test]
    fn sessions_without_a_project_get_no_permission_rules() {
        let metadata = thread_metadata(&session(Some("org"), None), "m");
        assert!(metadata.get("permissionRules").is_none());
        assert_eq!(metadata["currentModelId"], "m");
    }
}
