//! Native local intake catalog and mutation routes.
//!
//! Source providers are owned by the shipped Factory integrations, not the Rust HTTP
//! experiment. When any provider is configured, source/item reads and valid mutations
//! remain delegated so their exact offline/provider behavior is preserved.

use std::collections::HashMap;

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::{
    Original, ProjectReads, factory_audit_write, local_mutation_request, native_json, original,
    plain_loopback_request, query_pairs,
};

const BODY_LIMIT: usize = 4_718_592;
const MAX_SOURCE_ID_UNITS: usize = 1024;

pub(super) async fn handle(
    State(original_state): State<Original>,
    axum::Extension(storage): axum::Extension<ProjectReads>,
    request: Request,
) -> Response {
    let path = request.uri().path();
    match (path, request.method().as_str()) {
        ("/web/intake/label-routes", "GET") if plain_loopback_request(&request) => {
            removed_label_routes(request.headers())
        }
        ("/web/intake/label-routes", "PUT") if local_mutation_request(&request) => {
            removed_label_routes(request.headers())
        }
        ("/web/intake/config", "GET") if plain_loopback_request(&request) => {
            let ready = match super::factory_intake_bindings::schema_ready(&storage.pool).await {
                Ok(ready) => ready,
                Err(error) => {
                    eprintln!("Native intake config readiness failed: {error}");
                    return original::proxy(State(original_state), request).await;
                }
            };
            match super::factory_intake_config::get_config(
                &storage.pool,
                "local",
                storage.integrations,
                ready,
            )
            .await
            {
                Ok(Some(config)) => {
                    native_json(StatusCode::OK, json!({"config":config}), request.headers())
                }
                Ok(None) => original::proxy(State(original_state), request).await,
                Err(error) => {
                    eprintln!("Native intake config read failed: {error}");
                    original::proxy(State(original_state), request).await
                }
            }
        }
        ("/web/intake/bindings", "GET") if plain_loopback_request(&request) => {
            match super::factory_intake_bindings::get(&storage.pool, "local").await {
                Ok(Some(body)) => super::native_raw_json(StatusCode::OK, body, request.headers()),
                Ok(None) => original::proxy(State(original_state), request).await,
                Err(error) => {
                    eprintln!("Native intake bindings read failed: {error}");
                    original::proxy(State(original_state), request).await
                }
            }
        }
        ("/web/intake/config", "PUT")
            if local_mutation_request(&request)
                && (storage.integrations.is_empty() || fake_intake_provider_enabled()) =>
        {
            put_config(&storage.pool, storage.integrations, request).await
        }
        ("/web/intake/bindings", "PUT" | "DELETE")
            if local_mutation_request(&request)
                && (storage.integrations.is_empty() || fake_intake_provider_enabled()) =>
        {
            binding_mutation(&storage.pool, request).await
        }
        ("/web/intake/bindings", "PUT" | "DELETE") => {
            original::proxy(State(original_state), request).await
        }
        ("/web/intake/sources", "GET") if plain_loopback_request(&request) => {
            if storage.integrations.is_empty() || fake_intake_provider_enabled() {
                native_json(
                    StatusCode::OK,
                    json!({"sources":[], "failures":[]}),
                    request.headers(),
                )
            } else {
                original::proxy(State(original_state), request).await
            }
        }
        ("/web/intake/items", "GET") if plain_loopback_request(&request) => {
            if storage.integrations.is_empty() || fake_intake_provider_enabled() {
                empty_items(request.headers(), request.uri().query())
            } else {
                original::proxy(State(original_state), request).await
            }
        }
        _ => original::proxy(State(original_state), request).await,
    }
}
fn fake_intake_provider_enabled() -> bool {
    std::env::var("SCARLETT_PARITY_INTAKE_FAKE_PROVIDER").as_deref() == Ok("yes")
}

fn removed_label_routes(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::GONE,
        json!({
            "error":"label_routes_removed",
            "message":"Label routes were removed. Add an intake route on the project instead: POST /web/factory/projects/:id/intake-routes with a condition on 'item.labels'."
        }),
        headers,
    )
}

fn empty_items(headers: &axum::http::HeaderMap, query: Option<&str>) -> Response {
    let cursor = match query {
        None => None,
        Some(query) => match query_pairs_from_query(query) {
            Some(cursor) => cursor,
            None => {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":"invalid_cursor"}),
                    headers,
                );
            }
        },
    };
    if cursor.as_ref().is_some_and(|value| !valid_cursor(value)) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_cursor"}),
            headers,
        );
    }
    native_json(
        StatusCode::OK,
        json!({"items":[],"nextCursor":null,"failures":[]}),
        headers,
    )
}

fn query_pairs_from_query(query: &str) -> Option<Option<String>> {
    let raw = query.as_bytes();
    if raw.iter().enumerate().any(|(index, byte)| {
        *byte == b'%'
            && !raw
                .get(index + 1..index + 3)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
    }) {
        return None;
    }
    let pairs = form_urlencoded::parse(raw).collect::<Vec<_>>();
    if pairs
        .iter()
        .any(|(key, value)| key.contains('\u{fffd}') || value.contains('\u{fffd}'))
    {
        return None;
    }
    Some(
        pairs
            .iter()
            .find_map(|(key, value)| (key == "cursor").then(|| value.to_string())),
    )
}

fn valid_cursor(cursor: &str) -> bool {
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(cursor) else {
        return false;
    };
    let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    parsed
        .as_object()
        .is_some_and(|object| object.values().all(Value::is_string))
}

async fn put_config(pool: &PgPool, integration_ids: &[&str], request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let invalid = |status, error| native_json(status, json!({"error":error}), &parts.headers);
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return invalid(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return invalid(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    let Some(parsed_config) = parse_config(&value) else {
        return invalid(StatusCode::BAD_REQUEST, "invalid_config");
    };
    let mut config = Map::new();
    for (integration_id, selection) in parsed_config {
        if integration_ids.contains(&integration_id.as_str()) {
            config.insert(integration_id, selection);
        } else if selection.get("enabled").and_then(Value::as_bool) == Some(true)
            || selection
                .get("sourceIds")
                .and_then(Value::as_array)
                .is_some_and(|ids| !ids.is_empty())
        {
            return invalid(StatusCode::BAD_REQUEST, "invalid_config");
        }
    }
    let ready = match super::factory_intake_bindings::schema_ready(pool).await {
        Ok(ready) => ready,
        Err(error) => {
            eprintln!("Native intake config readiness failed: {error}");
            return invalid(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error");
        }
    };
    if !ready {
        return invalid(StatusCode::SERVICE_UNAVAILABLE, "native_route_unavailable");
    }
    if let Err(error) = merge_config(pool, &config).await {
        eprintln!("Native intake config update failed: {error}");
        return invalid(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error");
    }
    if let Err(error) = factory_audit_write::record(
        pool,
        factory_audit_write::Event {
            org: "local",
            actor: "local",
            project: "",
            action: "factory.intake.config_updated",
            targets: json!([{"type":"intake_config","id":"local"}]),
            metadata: Value::Object(
                config
                    .iter()
                    .map(|(integration_id, selection)| {
                        let sources = selection
                            .get("sourceIds")
                            .and_then(Value::as_array)
                            .map(|ids| json!(ids.len()))
                            .unwrap_or(Value::Null);
                        (
                            integration_id.clone(),
                            json!({"enabled":selection["enabled"],"sources":sources}),
                        )
                    })
                    .collect(),
            ),
        },
        &parts.headers,
    )
    .await
    {
        eprintln!("Native intake config audit failed: {error}");
    }
    match super::factory_intake_config::get_config(pool, "local", integration_ids, true).await {
        Ok(Some(config)) => native_json(StatusCode::OK, json!({"config":config}), &parts.headers),
        Ok(None) => invalid(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error"),
        Err(error) => {
            eprintln!("Native intake config response failed: {error}");
            invalid(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error")
        }
    }
}

fn parse_config(value: &Value) -> Option<Map<String, Value>> {
    let object = value.as_object()?;
    if object.len() > 50 {
        return None;
    }
    object
        .iter()
        .try_fold(Map::new(), |mut parsed, (id, entry)| {
            let selection = entry.as_object()?;
            if id.is_empty() || utf16_len(id) > 128 {
                return None;
            }
            let enabled = selection.get("enabled")?.as_bool()?;
            let source_ids = match selection.get("sourceIds") {
                None | Some(Value::Null) => Value::Null,
                Some(Value::Array(values)) if values.len() <= 200 => {
                    let mut unique = std::collections::HashSet::new();
                    if values.iter().any(|value| {
                        value.as_str().is_none_or(|item| {
                            item.is_empty()
                                || utf16_len(item) > MAX_SOURCE_ID_UNITS
                                || !unique.insert(item)
                        })
                    }) {
                        return None;
                    }
                    Value::Array(values.clone())
                }
                _ => return None,
            };
            let mut result = Map::new();
            result.insert("enabled".into(), Value::Bool(enabled));
            result.insert("sourceIds".into(), source_ids);
            if id == "linear"
                && let Some(mapping) = selection.get("repositoryByLinearProject")
            {
                let mapping = mapping.as_object()?;
                if mapping.len() > 200
                    || mapping.iter().any(|(key, slug)| {
                        key.is_empty()
                            || utf16_len(key) > MAX_SOURCE_ID_UNITS
                            || slug
                                .as_str()
                                .is_none_or(|slug| slug.trim().is_empty() || utf16_len(slug) > 512)
                    })
                {
                    return None;
                }
                result.insert(
                    "repositoryByLinearProject".into(),
                    Value::Object(mapping.clone()),
                );
            }
            parsed.insert(id.clone(), Value::Object(result));
            Some(parsed)
        })
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

async fn merge_config(pool: &PgPool, config: &Map<String, Value>) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let stored = sqlx::query_scalar::<_, Option<Value>>(
        "SELECT config FROM intake_org_settings WHERE org_id = $1 FOR UPDATE",
    )
    .bind("local")
    .fetch_optional(&mut *transaction)
    .await?
    .flatten()
    .unwrap_or_else(|| json!({}));
    let Some(mut merged) = stored.as_object().cloned() else {
        return Err(sqlx::Error::Protocol(
            "stored intake config is not an object".into(),
        ));
    };
    merged.extend(config.clone());
    let config = Value::Object(merged);
    let updated = sqlx::query("UPDATE intake_org_settings SET config = $2, updated_at = date_trunc('milliseconds', statement_timestamp()) WHERE org_id = $1")
        .bind("local").bind(&config).execute(&mut *transaction).await?.rows_affected();
    if updated == 0 {
        sqlx::query("INSERT INTO intake_org_settings (id, org_id, config, created_at, updated_at) VALUES (gen_random_uuid(), $1, $2, date_trunc('milliseconds', statement_timestamp()), date_trunc('milliseconds', statement_timestamp()))")
            .bind("local").bind(config).execute(&mut *transaction).await?;
    }
    transaction.commit().await
}

async fn binding_mutation(pool: &PgPool, request: Request) -> Response {
    if let Err(error) = super::factory_intake_bindings::schema_ready(pool).await {
        eprintln!("Native intake binding readiness failed: {error}");
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Internal server error"}),
            request.headers(),
        );
    }
    match request.method().as_str() {
        "PUT" => put_binding(pool, request).await,
        "DELETE" => delete_binding(pool, request).await,
        _ => original::proxy(State(Original::Disabled), request).await,
    }
}

async fn put_binding(_pool: &PgPool, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid JSON body"}),
            &parts.headers,
        );
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid JSON body"}),
            &parts.headers,
        );
    };
    if parse_binding(&value).is_none() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_binding"}),
            &parts.headers,
        );
    }
    // The experimental runner has no live integration provider registry. The default lab has
    // none; provider-backed binding validation stays with the original when configured.
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"invalid_binding"}),
        &parts.headers,
    )
}

fn parse_binding(value: &Value) -> Option<HashMap<&'static str, Value>> {
    let object = value.as_object()?;
    if object.keys().any(|key| {
        !["integrationId", "sourceId", "factoryProjectId", "labels"].contains(&key.as_str())
    }) {
        return None;
    }
    let integration = object.get("integrationId")?.as_str()?;
    let source = object.get("sourceId")?.as_str()?;
    let project = object.get("factoryProjectId")?;
    if integration.is_empty()
        || utf16_len(integration) > 256
        || source.is_empty()
        || utf16_len(source) > MAX_SOURCE_ID_UNITS
    {
        return None;
    }
    if project
        .as_str()
        .is_some_and(|id| id.is_empty() || utf16_len(id) > 256)
    {
        return None;
    }
    if !project.is_null() && project.as_str().is_none() {
        return None;
    }
    let labels = match object.get("labels") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::Array(values)) if values.len() <= 50 => {
            let mut labels = Vec::with_capacity(values.len());
            let mut seen = std::collections::HashSet::new();
            for value in values {
                let label = value.as_str()?;
                if utf16_len(label) > 255 || label.split_whitespace().count() > 1 {
                    return None;
                }
                let trimmed = label.trim();
                let normalized = trimmed.to_lowercase();
                if !trimmed.is_empty() && seen.insert(normalized) {
                    labels.push(Value::String(trimmed.to_owned()));
                }
            }
            if labels.is_empty() {
                return None;
            }
            Value::Array(labels)
        }
        _ => return None,
    };
    Some(HashMap::from([
        ("integrationId", Value::String(integration.to_owned())),
        ("sourceId", Value::String(source.to_owned())),
        ("factoryProjectId", project.clone()),
        ("labels", labels),
    ]))
}

async fn delete_binding(pool: &PgPool, request: Request) -> Response {
    let Some(pairs) = query_pairs(&request) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_binding"}),
            request.headers(),
        );
    };
    let mut values = HashMap::new();
    pairs.into_iter().for_each(|(key, value)| {
        values
            .entry(key.into_owned())
            .or_insert_with(|| value.into_owned());
    });
    let (Some(integration), Some(source), Some(project)) = (
        values.get("integrationId"),
        values.get("sourceId"),
        values.get("factoryProjectId"),
    ) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_binding"}),
            request.headers(),
        );
    };
    if integration.is_empty()
        || utf16_len(integration) > 256
        || source.is_empty()
        || utf16_len(source) > MAX_SOURCE_ID_UNITS
        || project.is_empty()
        || utf16_len(project) > 256
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_binding"}),
            request.headers(),
        );
    }
    // With no provider registration, the requested integration is invalid by contract.
    let _ = pool;
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"invalid_binding"}),
        request.headers(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_rejects_bad_source_selection_and_unknown_enabled_source() {
        assert!(parse_config(&json!({"github":{"enabled":true,"sourceIds":["r","r"]}})).is_none());
        let value = parse_config(&json!({"github":{"enabled":true,"sourceIds":["r"]}}));
        assert!(value.is_some_and(|config| {
            config
                .values()
                .any(|selection| selection["enabled"] == true)
        }));
    }

    #[test]
    fn cursor_requires_object_with_string_values() {
        let good = URL_SAFE_NO_PAD.encode(br#"{"github":"next"}"#);
        let bad = URL_SAFE_NO_PAD.encode(br#"{"github":false}"#);
        assert!(valid_cursor(&good));
        assert!(!valid_cursor(&bad));
    }
}
