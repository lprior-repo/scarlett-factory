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

use super::permissions_read::{current_thread, view};
use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;

const LOCAL: &str = "local";
const REMOVED_SCOPE: &str = "sessionScope was removed; address the session by sessionId";
const POLICIES: [&str; 3] = ["allow", "ask", "deny"];
const CATEGORIES: [&str; 5] = ["read", "edit", "execute", "mcp", "other"];
const THREAD_METADATA_SQL: &str =
    r#"SELECT metadata FROM scarlett_threads WHERE id = $1 AND "resourceId" = $2 FOR UPDATE"#;
const FACTORY_PROJECT_SQL: &str =
    r#"SELECT factory_project_id FROM source_control_sessions WHERE session_id = $1"#;
const UPDATE_RULES_SQL: &str = r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
UPDATE scarlett_threads SET metadata = (CASE WHEN jsonb_typeof(metadata) = 'object'
    THEN metadata ELSE '{}'::jsonb END)
    || (CASE WHEN $4 AND jsonb_typeof(metadata->'observationThreshold') IS DISTINCT FROM 'number'
        THEN '{"observationThreshold":30000}'::jsonb ELSE '{}'::jsonb END)
    || (CASE WHEN $4 AND jsonb_typeof(metadata->'reflectionThreshold') IS DISTINCT FROM 'number'
        THEN '{"reflectionThreshold":40000}'::jsonb ELSE '{}'::jsonb END)
    || jsonb_build_object('permissionRules', $1::jsonb),
    "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at
FROM stamp WHERE id = $2 AND "resourceId" = $3"#;
pub(super) const HYDRATE_THRESHOLDS_SQL: &str = r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
UPDATE scarlett_threads SET metadata = (CASE WHEN jsonb_typeof(metadata) = 'object'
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
    let integrations = storage.integrations;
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
    let live_thread = registry.thread_for(&session_id).await;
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
        Ok(()) => {
            if kind == "category"
                && parsed
                    .as_ref()
                    .and_then(|body| body["policy"].as_str())
                    != Some("allow")
                && let Some(category) = parsed.as_ref().and_then(|body| body["category"].as_str())
            {
                if let Some(hub) = registry.session_hub(storage, &session_id).await.ok().flatten() {
                    if let Err(error) = super::turn::tool_grants::remove_live(&hub, &thread, category) {
                        tracing::error!(%error, "controller live tool grant revocation failed");
                        return storage_error(error, kind, headers);
                    }
                }
                if let Err(error) = super::turn::tool_grants::revoke(
                    &storage.pool,
                    &resource,
                    &thread,
                    category,
                )
                .await
                {
                    return storage_error(error, kind, headers);
                }
            }
            native_json(StatusCode::OK, json!({"ok": true}), headers)
        }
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
        Some(value) if value.as_str().is_some_and(|s| !s.is_empty()) => {}
        Some(value) if value.is_string() => issues.push(single_issue(
            field,
            "Too small: expected string to have >=1 characters",
        )),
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

use scarlett_core::domain::js_text::json_type_name as json_kind;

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

pub(super) async fn revoke_grant(
    storage: &ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    category: &str,
    headers: &HeaderMap,
) -> Response {
    if !CATEGORIES.contains(&category) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid path parameters","issues":[{"field":"category","message":format!("Invalid option: expected one of {}", enum_options(&CATEGORIES))}]}),
            headers,
        );
    }
    let controller_id = hono_decode_component(controller_id);
    let session_id = hono_decode_component(session_id);
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    let live_resource = registry.resource_for(&session_id).await;
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        storage.integrations,
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(resource)) if !resource.is_empty() => resource,
        Ok(_) => return session_not_found(headers),
        Err(error) => return storage_error(error, "revoke", headers),
    };
    let live_thread = registry.thread_for(&session_id).await;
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
                StatusCode::OK,
                json!({"ok":true,"revoked":false}),
                headers,
            );
        }
        Err(error) => return storage_error(error, "revoke", headers),
    };
    match model_context::check_authority(
        &storage.pool,
        LOCAL,
        model_context::Address {
            session: &session_id,
            resource: &resource,
            thread: &thread,
        },
        storage.integrations,
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(denial)) => return policy_denied(denial, headers),
        Err(error) => return storage_error(error, "revoke", headers),
    }
    let hub = match registry.session_hub(storage, &session_id).await {
        Ok(hub) => hub,
        Err(error) => return storage_error(error, "revoke", headers),
    };
    let live_revoked = match hub.as_ref() {
        Some(hub) => match super::turn::tool_grants::remove_live(hub, &thread, category) {
            Ok(revoked) => revoked,
            Err(error) => return storage_error(error, "revoke", headers),
        },
        None => false,
    };
    match super::turn::tool_grants::revoke(&storage.pool, &resource, &thread, category).await {
        Ok(saved) => native_json(
            StatusCode::OK,
            json!({"ok":true,"revoked":live_revoked || saved.is_some()}),
            headers,
        ),
        Err(error) => storage_error(error, "revoke", headers),
    }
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
    let address = model_context::Address {
        session: session_id,
        resource,
        thread,
    };
    model_context::check_authority(pool, LOCAL, address, integrations)
        .await?
        .map_err(WriteError::Policy)?;
    let mut tx = pool.begin().await?;
    let metadata: Option<Value> = sqlx::query_scalar(THREAD_METADATA_SQL)
        .bind(thread)
        .bind(resource)
        .fetch_one(&mut *tx)
        .await?;
    let in_factory_project: Option<String> = sqlx::query_scalar(FACTORY_PROJECT_SQL)
        .bind(session_id)
        .fetch_optional(&mut *tx)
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
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

fn merged_rules(
    stored: Option<&Value>,
    in_factory_project: bool,
    kind: &str,
    body: Option<&Value>,
) -> Value {
    let mut rules = view(stored, in_factory_project);
    if let Some(rules) = rules.as_object_mut() {
        rules.remove("grants");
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
        let section = if kind == "tool" {
            "tools"
        } else {
            "categories"
        };
        rules[section][field] = json!(policy);
    }
    rules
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
    let message = match kind {
        "tool" => "error setting controller tool permission",
        "revoke" => "error revoking controller category grant",
        _ => "error setting controller category permission",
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

    #[test]
    fn validate_rejects_empty_tool_name() {
        let body = json!({"toolName": "", "policy": "allow"});
        let error = validate("tool", Some(&body)).expect("empty toolName must be rejected");
        assert_eq!(error["error"], "Invalid request body");
        assert_eq!(error["issues"][0]["field"], "toolName");
    }
}
