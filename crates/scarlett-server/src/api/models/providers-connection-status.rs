use axum::{http::HeaderMap, http::StatusCode};
use serde_json::{Map, Value};
use sqlx::PgPool;

use super::{ProviderRegistryConfig, RequestAuth, configured_tool_provider, error, native_json};

pub(super) async fn dispatch(
    pool: &PgPool,
    auth: &RequestAuth,
    provider_id: &str,
    body: &Value,
    config: &ProviderRegistryConfig,
    headers: &HeaderMap,
) -> axum::response::Response {
    let provider = match configured_tool_provider(config, provider_id, headers).await {
        Ok(provider) => provider,
        Err(response) => return response,
    };
    let Some(items) = body.get("items").and_then(Value::as_array) else {
        return error(StatusCode::BAD_REQUEST, "Invalid request body", headers);
    };
    if !provider
        .get("capabilities")
        .and_then(|capabilities| capabilities.get("batchConnectionStatus"))
        .and_then(Value::as_bool)
        .unwrap_or(provider_id == "composio")
    {
        return error(
            StatusCode::BAD_REQUEST,
            &format!("Tool provider {provider_id} does not support getConnectionStatus"),
            headers,
        );
    }
    let Some(items) = items
        .iter()
        .map(|item| {
            Some((
                item.get("connectionId")?.as_str()?,
                item.get("toolkit")?.as_str()?,
            ))
        })
        .collect::<Option<Vec<_>>>()
    else {
        return error(StatusCode::BAD_REQUEST, "Invalid request body", headers);
    };
    if items.is_empty() {
        return native_json(StatusCode::OK, serde_json::json!({"items": {}}), headers);
    }
    let connection_ids = items.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    let toolkits = items
        .iter()
        .map(|(_, toolkit)| *toolkit)
        .collect::<Vec<_>>();
    if provider_id == "composio" {
        let Some(client) = &config.composio else {
            return super::composio::unconfigured(headers);
        };
        let result = client
            .statuses(pool, auth, &connection_ids, &toolkits)
            .await;
        return super::composio::respond(result, headers);
    }
    let rows: Result<Vec<(String, bool)>, sqlx::Error> = sqlx::query_as(
        r#"WITH requested AS (
               SELECT connection_id, toolkit
               FROM unnest($2::text[], $3::text[]) 
                    AS requested(connection_id, toolkit)
           )
           SELECT requested.connection_id,
                  EXISTS (
                      SELECT 1
                      FROM public.scarlett_tool_provider_connections connection
                      WHERE connection."providerId" = $1
                        AND connection."connectionId" = requested.connection_id
                        AND connection.toolkit = requested.toolkit
                        AND connection.org_id = $5 AND connection.project_id = $6
                        AND (
                            (connection."authorId" = $4 AND connection.scope = 'per-author')
                            OR (connection."authorId" = 'shared' AND connection.scope = 'shared')
                        )
                  ) AS connected
           FROM requested"#,
    )
    .bind(provider_id)
    .bind(connection_ids)
    .bind(toolkits)
    .bind(&auth.user_id)
    .bind(&auth.org_id)
    .bind(auth.project_id)
    .fetch_all(pool)
    .await;
    let Ok(rows) = rows else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error checking tool provider connection status",
            headers,
        );
    };
    let mut statuses = Map::new();
    for (connection_id, connected) in rows {
        let status = statuses
            .entry(connection_id)
            .or_insert_with(|| serde_json::json!({"connected": false}));
        if connected {
            status["connected"] = Value::Bool(true);
        }
    }
    native_json(
        StatusCode::OK,
        serde_json::json!({"items": statuses}),
        headers,
    )
}
