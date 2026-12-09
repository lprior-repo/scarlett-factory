use std::borrow::Cow;

use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::{
    Original, ProjectReads, Registry, controller_not_found, native_json, original,
    plain_loopback_request, session_not_started,
};
use crate::units::{
    factory_session_model_policy as model_context,
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
    hono_query_pairs,
};

#[path = "../mastra-agent/src/tool_permissions.rs"]
mod tool_permissions;

use tool_permissions::{FACTORY_TOOLS_WITHOUT_APPROVAL, plan_factory_tool_grants};

const LOCAL: &str = "local";
const REMOVED_SCOPE: &str = "sessionScope was removed; address the session by sessionId";

pub(super) async fn handle(
    original_state: Original,
    storage: ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    request: Request,
) -> Response {
    if !matches!(original_state, Original::Disabled) {
        return original::proxy(State(original_state), request).await;
    }
    let headers = request.headers();
    if !plain_loopback_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            headers,
        );
    }
    let controller_id = hono_decode_component(controller_id);
    let session_id = hono_decode_component(session_id);
    if removed_scope(&request) {
        return removed_scope_response(headers);
    }
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    let integrations = integrations(&storage);
    let live_resource = registry.resource_for(&session_id).await;
    let live_thread = registry.thread_for(&session_id).await;
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        integrations,
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(resource)) if !resource.is_empty() => resource,
        Ok(_) => return session_not_found(headers),
        Err(error) => return storage_error(error, headers),
    };
    let thread = match current_thread(
        &storage.pool,
        &session_id,
        &resource,
        live_thread.as_deref(),
    )
    .await
    {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(error) => return storage_error(error, headers),
    };
    match read(&storage.pool, &session_id, &resource, &thread, integrations).await {
        Ok(Read::Rules(rules)) => native_json(StatusCode::OK, rules, headers),
        Ok(Read::Policy(denial)) => policy_denied(denial, headers),
        Err(error) => storage_error(error, headers),
    }
}

fn removed_scope_response(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error":"Invalid query parameters",
            "issues":[{"field":"sessionScope","message":REMOVED_SCOPE}]
        }),
        headers,
    )
}

fn policy_denied(denial: model_context::PolicyDenial, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":denial.to_string()}),
        headers,
    )
}

async fn read(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
    thread: &str,
    integrations: &[&str],
) -> Result<Read, sqlx::Error> {
    let metadata: Option<Value> = sqlx::query_scalar(
        r#"SELECT metadata FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#,
    )
    .bind(thread)
    .bind(resource)
    .fetch_optional(pool)
    .await?
    .flatten();
    let in_factory_project = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM source_control_sessions s \
         JOIN factory_project_repositories r ON r.id::text = s.project_repository_id \
         JOIN factory_project_source_control_connections c ON c.id::text = r.connection_id \
         WHERE s.session_id = $1 AND s.factory_project_id IS NOT NULL)",
    )
    .bind(session_id)
    .fetch_one(pool)
    .await?;
    let stored = metadata
        .as_ref()
        .and_then(|meta| meta.get("permissionRules"));
    if let Err(denial) = model_context::check_authority(
        pool,
        LOCAL,
        model_context::Address {
            session: session_id,
            resource,
            thread,
        },
        integrations,
    )
    .await?
    {
        return Ok(Read::Policy(denial));
    }
    Ok(Read::Rules(view(stored, in_factory_project)))
}

enum Read {
    Rules(Value),
    Policy(model_context::PolicyDenial),
}

fn integrations(storage: &ProjectReads) -> &'static [&'static str] {
    if storage.integrations.contains(&"gitlab") {
        &["github", "gitlab"][..]
    } else {
        &["github"][..]
    }
}

fn removed_scope(request: &Request) -> bool {
    hono_query_pairs(request)
        .iter()
        .any(|(key, _)| key == "sessionScope")
}

fn session_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Session not found"}),
        headers,
    )
}

fn storage_error(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller permission read failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error getting controller permissions"}),
        headers,
    )
}

async fn current_thread(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
    live_thread: Option<&str>,
) -> Result<Option<String>, sqlx::Error> {
    let bound = live_thread.unwrap_or(session_id);
    let named = sqlx::query_scalar::<_, String>(
        r#"SELECT id FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#,
    )
    .bind(bound)
    .bind(resource)
    .fetch_optional(pool)
    .await?;
    if named.is_some() {
        return Ok(named);
    }
    sqlx::query_scalar::<_, String>(
        r#"SELECT id FROM mastra_threads WHERE "resourceId" = $1
        AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
        ORDER BY "updatedAt" DESC, id DESC LIMIT 1"#,
    )
    .bind(resource)
    .fetch_optional(pool)
    .await
}

fn view(stored: Option<&Value>, in_factory_project: bool) -> Value {
    let empty_categories = Map::new();
    let categories = object(
        stored.and_then(|rules| rules.get("categories")),
        &empty_categories,
    );
    let empty_tools = Map::new();
    let stored_tools = object(stored.and_then(|rules| rules.get("tools")), &empty_tools);
    let grants = plan_factory_tool_grants(
        in_factory_project,
        categories.contains_key("mcp"),
        |name| stored_tools.contains_key(name),
        &FACTORY_TOOLS_WITHOUT_APPROVAL,
    );
    let mut tools = stored_tools.into_owned();
    for name in grants {
        tools.insert(name.to_owned(), json!("allow"));
    }
    json!({"categories": categories, "tools": tools})
}

fn object<'a>(
    source: Option<&'a Value>,
    empty: &'a Map<String, Value>,
) -> Cow<'a, Map<String, Value>> {
    match source {
        Some(Value::Object(map)) => Cow::Borrowed(map),
        _ => Cow::Borrowed(empty),
    }
}

#[cfg(test)]
mod tests {
    use super::view;
    use serde_json::Value;

    fn original() -> Value {
        let parsed: Value =
            serde_json::from_str(include_str!("rust-controller-perm-view-glm-original.json"))
                .expect("captured original baseline must parse");
        assert!(
            parsed["first"].is_array(),
            "baseline lost its first-pass rows"
        );
        parsed
    }

    fn response(section: &str, name: &str) -> Value {
        original()[section]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["name"] == name))
            .map(|row| row["body"].clone())
            .unwrap_or(Value::Null)
    }

    fn rules(sections: &[&str], id: &str) -> Option<Value> {
        sections.iter().find_map(|section| {
            original()[section]
                .as_array()?
                .iter()
                .find(|row| row["id"] == id)?
                .pointer("/metadata/permissionRules")
                .cloned()
        })
    }

    fn ordered(value: &Value) -> String {
        serde_json::to_string(value).unwrap_or_default()
    }

    fn assert_original(produced: Value, expected: &Value, name: &str) {
        assert_eq!(produced, *expected, "{name}");
        assert_eq!(ordered(&produced), ordered(expected), "{name} key order");
    }

    #[test]
    fn local_scope_reads_persisted_rules() {
        assert_original(
            view(None, false),
            &response("first", "cold_default"),
            "cold_default",
        );
        for (name, id) in [
            ("cold_changed", "perm-view-glm-custom"),
            ("cold_empty_rules", "perm-view-glm-cold-empty"),
            ("malformed_rules", "perm-view-glm-malformed"),
            ("stored_key_order", "perm-view-glm-order"),
        ] {
            assert_original(
                view(rules(&["seeded"], id).as_ref(), false),
                &response("first", name),
                name,
            );
        }
    }

    #[test]
    fn project_scope_first_read_appends_unruled_tools() {
        for (name, id) in [
            ("local_project_scope", "perm-view-glm-project"),
            ("project_partial_rules", "perm-view-glm-project-partial"),
        ] {
            assert_original(
                view(rules(&["seeded"], id).as_ref(), true),
                &response("first", name),
                name,
            );
        }
    }

    #[test]
    fn project_scope_persisted_grants_are_returned_as_stored() {
        for (name, id) in [
            ("restarted_project_scope", "perm-view-glm-project"),
            ("restarted_project_partial", "perm-view-glm-project-partial"),
        ] {
            assert_original(
                view(rules(&["persisted"], id).as_ref(), true),
                &response("restarted", name),
                name,
            );
        }
    }

    #[test]
    fn project_mcp_category_set_leaves_tools_alone() {
        assert_original(
            view(
                rules(&["seeded"], "perm-view-glm-project-mcp").as_ref(),
                true,
            ),
            &response("first", "project_mcp_category_set"),
            "project_mcp_category_set",
        );
    }
}
