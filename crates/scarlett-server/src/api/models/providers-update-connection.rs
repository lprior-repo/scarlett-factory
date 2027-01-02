use axum::{http::HeaderMap, http::StatusCode, response::Response};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{ProviderRegistryConfig, RequestAuth, configured_tool_provider, error, native_json};

pub(super) async fn dispatch(
    pool: &PgPool,
    auth: &RequestAuth,
    provider_id: &str,
    connection_id: &str,
    body: &Value,
    config: &ProviderRegistryConfig,
    headers: &HeaderMap,
) -> Response {
    if let Err(response) = configured_tool_provider(config, provider_id, headers).await {
        return response;
    }
    let label = body
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|label| !label.is_empty());
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => return update_failed(headers),
    };
    let record: Result<Option<(String, String, String)>, sqlx::Error> = sqlx::query_as(
        r#"SELECT "authorId", scope, toolkit
           FROM public.scarlett_tool_provider_connections
           WHERE "providerId" = $1 AND "connectionId" = $2 AND org_id = $4 AND project_id = $5 AND NOT revoking
           ORDER BY ("authorId" = $3) DESC,
                    ("authorId" = 'shared' AND scope = 'shared') DESC,
                    "authorId"
           LIMIT 1 FOR UPDATE"#,
    )
    .bind(provider_id)
    .bind(connection_id)
    .bind(&auth.user_id)
    .bind(&auth.org_id)
    .bind(auth.project_id)
    .fetch_optional(&mut *transaction)
    .await;
    let record = match record {
        Ok(Some(record)) => record,
        Ok(None) => {
            let _ = transaction.rollback().await;
            return error(
                StatusCode::NOT_FOUND,
                &format!("Connection {connection_id} not found for provider {provider_id}"),
                headers,
            );
        }
        Err(_) => {
            let _ = transaction.rollback().await;
            return update_failed(headers);
        }
    };
    let (owner_id, scope, toolkit) = record;
    if !((owner_id == auth.user_id && scope == "per-author")
        || (owner_id == "shared" && scope == "shared"))
    {
        let _ = transaction.rollback().await;
        return error(
            StatusCode::FORBIDDEN,
            "You do not have permission to update this connection",
            headers,
        );
    }
    let updated = sqlx::query(
        r#"UPDATE public.scarlett_tool_provider_connections
           SET label = $5, "updatedAt" = now(), "updatedAtZ" = now()
           WHERE "authorId" = $1 AND "providerId" = $2 AND "connectionId" = $3 AND toolkit = $4
             AND label IS DISTINCT FROM $5 AND org_id = $6 AND project_id = $7"#,
    )
    .bind(&owner_id)
    .bind(provider_id)
    .bind(connection_id)
    .bind(&toolkit)
    .bind(label)
    .bind(&auth.org_id)
    .bind(auth.project_id)
    .execute(&mut *transaction)
    .await;
    match updated {
        Ok(result) if result.rows_affected() <= 1 => {}
        _ => {
            let _ = transaction.rollback().await;
            return update_failed(headers);
        }
    }
    if transaction.commit().await.is_err() {
        return update_failed(headers);
    }
    native_json(StatusCode::OK, json!({"ok": true, "label": label}), headers)
}

fn update_failed(headers: &HeaderMap) -> Response {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Error updating tool provider connection",
        headers,
    )
}
