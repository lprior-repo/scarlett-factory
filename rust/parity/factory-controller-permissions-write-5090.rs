use std::borrow::Cow;

use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::{
    BODY_LIMIT, ProjectReads, Registry, controller_not_found, native_json, session_not_started,
};
use crate::units::{
    factory_session_model_policy as model_context,
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
};

use mastra_agent::tool_permissions::{FACTORY_TOOLS_WITHOUT_APPROVAL, plan_factory_tool_grants};
use mastra_contracts::v8_json_diagnostic::json_parse_error;

const LOCAL: &str = "local";
const REMOVED_SCOPE: &str = "sessionScope was removed; address the session by sessionId";
const POLICIES: [&str; 3] = ["allow", "ask", "deny"];
const CATEGORIES: [&str; 5] = ["read", "edit", "execute", "mcp", "other"];
const CURRENT_THREAD_SQL: &str = r#"SELECT id FROM mastra_threads WHERE "resourceId" = $1
    AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
    ORDER BY "updatedAt" DESC, id DESC LIMIT 1"#;
const NAMED_THREAD_SQL: &str =
    r#"SELECT id FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#;
const THREAD_METADATA_SQL: &str =
    r#"SELECT metadata FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#;
const FACTORY_PROJECT_SQL: &str =
    r#"SELECT factory_project_id FROM source_control_sessions WHERE session_id = $1"#;
const UPDATE_RULES_SQL: &str = r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
UPDATE mastra_threads SET metadata = (CASE WHEN jsonb_typeof(metadata) = 'object'
    THEN metadata ELSE '{}'::jsonb END)
    || (CASE WHEN $4 AND jsonb_typeof(metadata->'observationThreshold') IS DISTINCT FROM 'number'
        THEN '{"observationThreshold":30000}'::jsonb ELSE '{}'::jsonb END)
    || (CASE WHEN $4 AND jsonb_typeof(metadata->'reflectionThreshold') IS DISTINCT FROM 'number'
        THEN '{"reflectionThreshold":40000}'::jsonb ELSE '{}'::jsonb END)
    || jsonb_build_object('permissionRules', $1::jsonb),
    "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at
FROM stamp WHERE id = $2 AND "resourceId" = $3"#;
const HYDRATE_THRESHOLDS_SQL: &str = r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
UPDATE mastra_threads SET metadata = (CASE WHEN jsonb_typeof(metadata) = 'object'
    THEN metadata ELSE '{}'::jsonb END)
    || (CASE WHEN jsonb_typeof(metadata->'observationThreshold') IS DISTINCT FROM 'number'
        THEN '{"observationThreshold":30000}'::jsonb ELSE '{}'::jsonb END)
    || (CASE WHEN jsonb_typeof(metadata->'reflectionThreshold') IS DISTINCT FROM 'number'
        THEN '{"reflectionThreshold":40000}'::jsonb ELSE '{}'::jsonb END),
    "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at
FROM stamp WHERE id = $1 AND "resourceId" = $2"#;

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle(
    storage: &ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    kind: &str,
    query: Option<&str>,
    body: Body,
    headers: &HeaderMap,
) -> Response {
    let controller_id = hono_decode_component(controller_id);
    let session_id = hono_decode_component(session_id);
    let parsed = match parse_body(body, headers).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    if removed_scope(query) {
        return removed_scope_response(headers);
    }
    if let Some(error) = validate(kind, parsed.as_ref()) {
        return native_json(StatusCode::BAD_REQUEST, error, headers);
    }
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    let integrations = integrations(storage);
    let live_resource = registry.resource_for(&session_id).await;
    let hydrate = live_resource.is_none();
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
        Err(error) => return storage_error(error, kind, headers),
    };
    let thread = match current_thread(&storage.pool, &session_id, &resource).await {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(error) => return storage_error(error, kind, headers),
    };
    match write(
        &storage.pool,
        &session_id,
        &resource,
        &thread,
        integrations,
        kind,
        parsed.as_ref(),
        hydrate,
    )
    .await
    {
        Ok(()) => native_json(StatusCode::OK, json!({"ok": true}), headers),
        Err(WriteError::Policy(denial)) => policy_denied(denial, headers),
        Err(WriteError::Storage(error)) => storage_error(error, kind, headers),
    }
}

fn removed_scope(query: Option<&str>) -> bool {
    query.unwrap_or_default().split('&').any(|parameter| {
        parameter.split_once('=').map_or(parameter, |(key, _)| key) == "sessionScope"
    })
}

fn removed_scope_response(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid query parameters", "issues": [{"field": "sessionScope", "message": REMOVED_SCOPE}]}),
        headers,
    )
}

async fn parse_body(body: Body, headers: &HeaderMap) -> Result<Option<Value>, Response> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !content_type.contains("application/json") {
        return Ok(None);
    }
    let Some(bytes) = to_bytes(body, BODY_LIMIT).await.ok() else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&bytes);
    if text.trim().is_empty() {
        return Ok(None);
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) => Ok(Some(value)),
        Err(error) => {
            let message = json_parse_error(&text).unwrap_or_else(|| error.to_string());
            Err(native_json(
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "Invalid request body",
                    "issues": [{
                        "field": "body",
                        "message": message
                    }]
                }),
                headers,
            ))
        }
    }
}

fn validate(kind: &str, body: Option<&Value>) -> Option<Value> {
    let Some(Value::Object(object)) = body else {
        return Some(validation_error(vec![single_issue(
            "root",
            "Invalid input: expected object, received undefined",
        )]));
    };
    let mut issues = Vec::new();
    match kind {
        "tool" => {
            push_string_issue(&mut issues, object, "toolName");
            push_enum_issue(&mut issues, object, "policy", &POLICIES);
        }
        _ => {
            push_enum_issue(&mut issues, object, "category", &CATEGORIES);
            push_enum_issue(&mut issues, object, "policy", &POLICIES);
        }
    }
    if issues.is_empty() {
        None
    } else {
        Some(validation_error(issues))
    }
}

fn push_string_issue(issues: &mut Vec<Value>, object: &Map<String, Value>, field: &str) {
    match object.get(field) {
        Some(value) if value.is_string() => {}
        Some(value) => issues.push(single_issue(
            field,
            &format!(
                "Invalid input: expected string, received {}",
                json_kind(value)
            ),
        )),
        None => issues.push(single_issue(
            field,
            "Invalid input: expected string, received undefined",
        )),
    }
}

fn push_enum_issue(
    issues: &mut Vec<Value>,
    object: &Map<String, Value>,
    field: &str,
    allowed: &[&str],
) {
    let expected = format!("Invalid option: expected one of {}", enum_options(allowed));
    match object.get(field) {
        Some(value)
            if value.is_string() && allowed.contains(&value.as_str().unwrap_or_default()) => {}
        _ => issues.push(single_issue(field, &expected)),
    }
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn enum_options(allowed: &[&str]) -> String {
    allowed
        .iter()
        .map(|value| format!("\"{value}\""))
        .collect::<Vec<_>>()
        .join("|")
}

fn single_issue(field: &str, message: &str) -> Value {
    json!({"field": field, "message": message})
}

fn validation_error(issues: Vec<Value>) -> Value {
    json!({"error": "Invalid request body", "issues": issues})
}

async fn current_thread(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
) -> Result<Option<String>, sqlx::Error> {
    let named = sqlx::query_scalar::<_, String>(NAMED_THREAD_SQL)
        .bind(session_id)
        .bind(resource)
        .fetch_optional(pool)
        .await?;
    if named.is_some() {
        return Ok(named);
    }
    sqlx::query_scalar::<_, String>(CURRENT_THREAD_SQL)
        .bind(resource)
        .fetch_optional(pool)
        .await
}

fn session_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Session not found"}),
        headers,
    )
}

#[derive(Debug, thiserror::Error)]
enum WriteError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error("{0}")]
    Policy(model_context::PolicyDenial),
}

#[allow(clippy::result_large_err)]
#[allow(clippy::too_many_arguments)]
async fn write(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
    thread: &str,
    integrations: &[&str],
    kind: &str,
    body: Option<&Value>,
    hydrate: bool,
) -> Result<(), WriteError> {
    if hydrate {
        sqlx::query(HYDRATE_THRESHOLDS_SQL)
            .bind(thread)
            .bind(resource)
            .execute(pool)
            .await?;
    }

    let address = model_context::Address {
        session: session_id,
        resource,
        thread,
    };
    model_context::check_authority(pool, LOCAL, address, integrations)
        .await?
        .map_err(WriteError::Policy)?;
    let metadata: Option<Value> = sqlx::query_scalar(THREAD_METADATA_SQL)
        .bind(thread)
        .bind(resource)
        .fetch_optional(pool)
        .await?
        .flatten();
    let in_factory_project: Option<String> = sqlx::query_scalar(FACTORY_PROJECT_SQL)
        .bind(session_id)
        .fetch_optional(pool)
        .await?
        .flatten();
    let merged = merged_rules(
        metadata
            .as_ref()
            .and_then(|meta| meta.get("permissionRules")),
        in_factory_project.is_some_and(|id| !id.is_empty()),
        kind,
        body,
    );
    sqlx::query(UPDATE_RULES_SQL)
        .bind(merged)
        .bind(thread)
        .bind(resource)
        .bind(hydrate)
        .execute(pool)
        .await?;
    Ok(())
}

fn merged_rules(
    stored: Option<&Value>,
    in_factory_project: bool,
    kind: &str,
    body: Option<&Value>,
) -> Value {
    let empty_categories = Map::new();
    let mut categories = object(
        stored.and_then(|rules| rules.get("categories")),
        &empty_categories,
    )
    .into_owned();
    let empty_tools = Map::new();
    let mut tools = object(stored.and_then(|rules| rules.get("tools")), &empty_tools).into_owned();
    let grants = plan_factory_tool_grants(
        in_factory_project,
        categories.contains_key("mcp"),
        |name| tools.contains_key(name),
        &FACTORY_TOOLS_WITHOUT_APPROVAL,
    );
    for name in grants {
        tools.insert(name.to_owned(), json!("allow"));
    }
    if let Some(field) = body
        .and_then(|body| {
            body.get(if kind == "tool" {
                "toolName"
            } else {
                "category"
            })
        })
        .and_then(Value::as_str)
        && let Some(policy) = body
            .and_then(|body| body.get("policy"))
            .and_then(Value::as_str)
    {
        match kind {
            "tool" => {
                tools.insert(field.to_owned(), json!(policy));
            }
            _ => {
                categories.insert(field.to_owned(), json!(policy));
            }
        }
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

fn integrations(storage: &ProjectReads) -> &'static [&'static str] {
    if storage.integrations.contains(&"gitlab") {
        &["github", "gitlab"][..]
    } else {
        &["github"][..]
    }
}

fn policy_denied(denial: model_context::PolicyDenial, headers: &HeaderMap) -> Response {
    tracing::error!(denial = %denial, "controller permission write policy denied");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": denial.to_string()}),
        headers,
    )
}

fn storage_error(error: impl std::fmt::Display, kind: &str, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller permission write failed");
    let message = if kind == "tool" {
        "error setting controller tool permission"
    } else {
        "error setting controller category permission"
    };
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": message}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baseline() -> Value {
        let parsed: Value = serde_json::from_str(include_str!(
            "rust-controller-permissions-write-5090-original.json"
        ))
        .expect("permissions write baseline must parse");
        assert!(parsed["first"].is_array(), "baseline lost first-pass rows");
        parsed
    }

    fn original(name: &str) -> Value {
        baseline()["first"]
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row["name"] == name)
                    .map(|row| row["body"].clone())
            })
            .expect("recorded original response")
    }

    fn seeded_rules(id: &str) -> Option<Value> {
        baseline()["seeded"].as_array().and_then(|rows| {
            rows.iter()
                .find(|row| row["id"] == id)
                .and_then(|row| row.pointer("/metadata/permissionRules").cloned())
        })
    }

    fn assert_original(produced: Value, expected: &Value) {
        assert_eq!(produced, *expected, "merged permission rules");
        assert_eq!(
            serde_json::to_string(&produced).expect("serialize produced"),
            serde_json::to_string(expected).expect("serialize expected"),
            "merged permission rules key order",
        );
    }

    #[test]
    fn tool_write_merges_route_rule_over_stored() {
        assert_original(
            merged_rules(
                seeded_rules("perm-write-live").as_ref(),
                false,
                "tool",
                Some(&json!({"toolName": "factory_list_work_items", "policy": "allow"})),
            ),
            &original("get_after_tool"),
        );
    }

    #[test]
    fn category_write_merges_route_rule_over_stored() {
        let stored = json!({"categories": {}, "tools": {"factory_list_work_items": "allow"}});
        assert_original(
            merged_rules(
                Some(&stored),
                false,
                "category",
                Some(&json!({"category": "mcp", "policy": "deny"})),
            ),
            &original("get_after_category"),
        );
    }

    #[test]
    fn project_write_appends_factory_grants_then_route_rule() {
        assert_original(
            merged_rules(
                seeded_rules("perm-write-project").as_ref(),
                true,
                "tool",
                Some(&json!({"toolName": "factory_create_work_item", "policy": "deny"})),
            ),
            &original("get_after_project"),
        );
    }

    fn registry() -> Registry {
        let (_shutdown, receiver) = tokio::sync::watch::channel(false);
        Registry::new(receiver)
    }

    fn storage() -> ProjectReads {
        ProjectReads {
            pool: sqlx::PgPool::connect_lazy(
                "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
            )
            .expect("lazy pool"),
            split_window: crate::units::SplitWindow::default(),
            integrations: &[],
            session_repository_registered: false,
            version_control_configured: false,
            sessions: std::sync::Arc::new(dev::session_runtime::test_registry()),
            native_features: false,
            mcp_configuration: None,
            absent_integration_status: false,
            cold_session_integrations: None,
            cold_run_queue: false,
            sandbox_env_key: crate::units::SandboxEnvKey::from_config(
                "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
            )
            .expect("synthetic key"),
            cold_model_catalog: false,
            catalog_state: crate::catalog_environment::CatalogState::Unavailable,
            provider_check_client: reqwest::Client::new(),
            gitlab: None,
            github_webhook_secret: String::new(),
            github_app: None,
            gitlab_webhook_secret: String::new(),
            local_factory_settings: false,
            integrations_readiness: crate::units::IntegrationReadiness::new(
                sqlx::PgPool::connect_lazy(
                    "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
                )
                .expect("lazy pool"),
                crate::units::SandboxEnvKey::from_config(
                    "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
                )
                .expect("synthetic key"),
            ),
            run_slots: factory_dispatcher::slots::SlotsLedger::new(),
            dispatch_limits: mastra_contracts::factory_dispatch_policy::DispatchLimits::new(
                Some(8.0),
                Some(2.0),
            ),
        }
    }

    #[tokio::test]
    async fn malformed_body_matches_the_pinned_diagnostic() {
        let cases = [
            ("tool", None, "{\"toolName\": ", "put_tool_malformed_json"),
            ("category", None, "{bad", "put_category_malformed_json"),
            (
                "tool",
                Some("sessionScope=legacy"),
                "{",
                "put_tool_malformed_removed_scope",
            ),
        ];
        for (kind, query, body, name) in cases {
            let request = axum::http::Request::builder()
                .method(axum::http::Method::PUT)
                .uri(format!(
                    "/api/agent-controller/code/sessions/perm-write-live/permissions/{kind}"
                ))
                .header("content-type", "application/json")
                .body(Body::from(body))
                .expect("request builds");
            let (parts, body) = request.into_parts();
            let response = handle(
                &storage(),
                &registry(),
                "code",
                "perm-write-live",
                kind,
                query,
                body,
                &parts.headers,
            )
            .await;
            let status = u64::from(response.status().as_u16());
            let bytes = to_bytes(response.into_body(), BODY_LIMIT)
                .await
                .expect("body reads");
            let value: Value = serde_json::from_slice(&bytes).expect("json body");
            let expected = original(name);
            assert_eq!(status, 400, "{name} status");
            assert_eq!(value, expected, "{name} body");
        }
    }

    #[test]
    fn tool_overwrite_replaces_stored_rule() {
        assert_original(
            merged_rules(
                Some(&original("get_after_category")),
                false,
                "tool",
                Some(&json!({"toolName": "factory_list_work_items", "policy": "deny"})),
            ),
            &original("get_after_tool_overwrite"),
        );
    }

    #[test]
    fn category_overwrite_replaces_stored_rule() {
        assert_original(
            merged_rules(
                Some(&original("get_after_tool_overwrite")),
                false,
                "category",
                Some(&json!({"category": "mcp", "policy": "allow"})),
            ),
            &original("get_after_category_overwrite"),
        );
    }
}
