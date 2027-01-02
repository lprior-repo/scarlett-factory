use std::{borrow::Cow, collections::BTreeSet};

use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::{
    ProjectReads, Registry, controller_not_found, native_json, plain_loopback_request,
    session_not_started,
};
use crate::units::{
    factory_session_model_policy as model_context,
    factory_session_reads::{guarded_session_resource_for_request, own_thread_for_request},
    hono_decode_component, hono_query_pairs,
};

use scarlett_runtime::agents::tool_permissions::{
    FACTORY_TOOLS_WITHOUT_APPROVAL, plan_factory_tool_grants,
};

const LOCAL: &str = "local";
const REMOVED_SCOPE: &str = "sessionScope was removed; address the session by sessionId";

pub(super) async fn handle(
    storage: ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    request: Request,
    scope: Option<&crate::units::parity::ProjectScope>,
) -> Response {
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
    let integrations = storage.integrations;
    let live_resource = registry.resource_for(&session_id).await;
    let live_thread = registry.thread_for(&session_id).await;
    let resource = match guarded_session_resource_for_request(
        &storage.pool,
        &session_id,
        integrations,
        live_resource.as_deref(),
        scope,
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
        scope,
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
    let hub = match registry.session_hub_in(&storage, &session_id, scope).await {
        Ok(hub) => hub,
        Err(error) => return storage_error(error, headers),
    };
    match read(
        &storage.pool,
        &session_id,
        &resource,
        &thread,
        integrations,
        hub.as_deref(),
    )
    .await
    {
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
    hub: Option<&scarlett_runtime::turn::approval_park::ApprovalHub>,
) -> Result<Read, sqlx::Error> {
    let metadata: Option<Value> = sqlx::query_scalar(
        r#"SELECT metadata FROM scarlett_threads WHERE id = $1 AND "resourceId" = $2"#,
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
    let mut rules = view(stored, in_factory_project);
    let saved = super::turn::tool_grants::list(pool, resource, thread).await?;
    let mut categories = saved
        .into_iter()
        .map(|grant| grant.category)
        .collect::<BTreeSet<_>>();
    let tools = hub.map_or_else(BTreeSet::new, |hub| {
        hub.with_state(|state| {
            state
                .always_allowed()
                .iter()
                .filter(|(_, scope)| scope.is_none())
                .map(|(tool, _)| tool.clone())
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default()
    });
    if let Some(hub) = hub {
        let live = hub
            .with_state(|state| {
                state
                    .always_allowed()
                    .iter()
                    .filter(|(_, scope)| scope.as_deref() == Some(thread))
                    .filter_map(|(tool, _)| super::turn::tool_permissions::category(tool))
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        categories.extend(live);
    }
    rules["grants"] = json!({
        "categories": categories.into_iter().collect::<Vec<_>>(),
        "tools": tools.into_iter().collect::<Vec<_>>(),
    });
    Ok(Read::Rules(rules))
}

enum Read {
    Rules(Value),
    Policy(model_context::PolicyDenial),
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

pub(super) async fn current_thread(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
    live_thread: Option<&str>,
    scope: Option<&crate::units::parity::ProjectScope>,
) -> Result<Option<String>, sqlx::Error> {
    let bound = live_thread.unwrap_or(session_id);
    let named = own_thread_for_request(pool, bound, resource, scope).await?;
    if live_thread.is_some() || named.is_some() {
        return Ok(named);
    }
    let Some(scope) = scope else {
        return sqlx::query_scalar::<_, String>(
            r#"SELECT id FROM scarlett_threads WHERE "resourceId" = $1
            AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
            AND metadata ->> 'factorySessionId' = $2
            ORDER BY "updatedAt" DESC, id DESC LIMIT 1"#,
        )
        .bind(resource)
        .bind(session_id)
        .fetch_optional(pool)
        .await;
    };
    sqlx::query_scalar::<_, String>(
        r#"SELECT t.id FROM scarlett_threads t WHERE t."resourceId" = $1
        AND NOT COALESCE(t.metadata @> '{"forkedSubagent":true}'::jsonb, false)
        AND t.metadata ->> 'factorySessionId' = $2
        AND ((t.org_id = $3 AND t.project_id = $4) OR (t.org_id IS NULL AND EXISTS (
            SELECT 1 FROM source_control_sessions s
            LEFT JOIN factory_project_repositories pr ON pr.id = s.project_repository_id::uuid
            LEFT JOIN factory_project_source_control_connections c
                ON c.id = pr.connection_id::uuid
            WHERE s.session_id = t.id AND s.org_id = $3
                AND COALESCE(s.factory_project_id, c.factory_project_id)::uuid = $4)))
        ORDER BY t."updatedAt" DESC, t.id DESC LIMIT 1"#,
    )
    .bind(resource)
    .bind(session_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(pool)
    .await
}

pub(super) fn view(stored: Option<&Value>, in_factory_project: bool) -> Value {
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
    use serde_json::json;

    #[test]
    fn permission_rules_view_keeps_grants_out_of_stored_rules() {
        let rules = view(Some(&json!({"categories":{"edit":"ask"}})), false);
        assert_eq!(rules["categories"]["edit"], "ask");
        assert!(rules.get("grants").is_none());
    }
}
