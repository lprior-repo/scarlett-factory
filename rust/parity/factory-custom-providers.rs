//! Settings for Scarlett's local Factory. Never contacts a provider.

use axum::Extension;
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use super::factory_sandbox_env_input::{DecryptError, SecretKey};
use super::{
    Original, ProjectReads, local_mutation_request, native_json, original, plain_loopback_request,
};

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let Some(key) = storage.sandbox_env_key.as_ref().filter(|_| {
        storage.local_factory_settings
            && request.method() == Method::GET
            && plain_loopback_request(&request)
    }) else {
        return original::proxy(State(original), request).await;
    };
    let (parts, _) = request.into_parts();
    let headers = parts.headers;
    let reply = |status, body| native_json(status, body, &headers);
    // LocalFactoryAuth selects the local organization and member; request inputs
    // cannot supply an owner. Keep member rows first, each scope sorted by name.
    let rows = sqlx::query_as::<_, ProviderRow>(
        "SELECT provider_id, name, url, api_key, auth_scheme, headers, last_check, models, true AS personal \
         FROM user_custom_providers WHERE org_id = $1 AND user_id = $2 \
         UNION ALL \
         SELECT provider_id, name, url, api_key, auth_scheme, headers, last_check, models, false AS personal \
         FROM custom_providers WHERE org_id = $1 \
         ORDER BY personal DESC, name ASC",
    )
    .bind("local")
    .bind("local")
    .fetch_all(&storage.pool)
    .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(error) => return storage_error(&error, &headers),
    };
    match rows
        .into_iter()
        .map(|row| row.settings(key))
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(providers) => reply(StatusCode::OK, json!({"providers": providers})),
        Err(error) => reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": error.to_string()}),
        ),
    }
}

pub(super) async fn remove(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(id)) = path else {
        return original::proxy(State(original), request).await;
    };
    // Only write when there is no original controller with a provider cache.
    if !matches!(original, Original::Disabled)
        || !storage.native_features
        || !storage.local_factory_settings
        || storage.sandbox_env_key.is_none()
        || !local_mutation_request(&request)
    {
        return original::proxy(State(original), request).await;
    }
    let scope = form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
        .find(|(name, _)| name == "scope")
        .map(|(_, value)| value);
    let deletion = if scope.as_deref() == Some("org") {
        sqlx::query("DELETE FROM custom_providers WHERE org_id = $1 AND provider_id = $2")
            .bind("local")
            .bind(&id)
    } else {
        sqlx::query(
            "DELETE FROM user_custom_providers WHERE org_id = $1 AND provider_id = $2 AND user_id = $3",
        )
        .bind("local")
        .bind(&id)
        .bind("local")
    };
    let headers = request.headers();
    match deletion.execute(&storage.pool).await {
        Ok(result) if result.rows_affected() != 0 => {
            native_json(StatusCode::OK, json!({"ok": true}), headers)
        }
        Ok(_) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "custom_provider_not_found", "message": "This provider no longer exists."}),
            headers,
        ),
        Err(error) => storage_error(&error, headers),
    }
}

fn storage_error(error: &sqlx::Error, headers: &axum::http::HeaderMap) -> Response {
    if error
        .as_database_error()
        .and_then(sqlx::error::DatabaseError::code)
        .as_deref()
        == Some("42P01")
    {
        return native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({
                "error": "custom_providers_unavailable",
                "message": "Custom provider storage is unavailable — the app database is not configured or failed to start."
            }),
            headers,
        );
    }
    eprintln!("Native custom provider storage failed: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "Internal server error"}),
        headers,
    )
}

#[derive(sqlx::FromRow)]
struct ProviderRow {
    provider_id: String,
    name: String,
    url: String,
    api_key: Option<String>,
    auth_scheme: Option<String>,
    headers: Option<String>,
    last_check: Option<Value>,
    models: Value,
    personal: bool,
}

impl ProviderRow {
    fn settings(self, key: &SecretKey) -> Result<Value, DecryptError> {
        let has_api_key = match self.api_key.as_deref() {
            Some(stored) => !key.decrypt(stored)?.as_str().unwrap_or(stored).is_empty(),
            None => false,
        };
        let headers = self
            .headers
            .as_deref()
            .map(|stored| key.decrypt(stored))
            .transpose()?;
        let headers: Vec<Value> = headers
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|header| {
                let name = header.get("name")?.as_str()?;
                let value = header.get("value")?.as_str()?;
                if header.get("secret").and_then(Value::as_bool) == Some(false) {
                    Some(json!({"name": name, "secret": false, "value": value}))
                } else {
                    Some(json!({"name": name, "secret": true}))
                }
            })
            .collect();
        let auth_scheme = match self.auth_scheme.as_deref() {
            Some("x-api-key") => "x-api-key",
            _ => "bearer",
        };
        let models = match self.models {
            Value::Array(models) => models,
            _ => Vec::new(),
        };
        let mut settings = json!({
            "id": self.provider_id,
            "name": self.name,
            "url": self.url,
            "hasApiKey": has_api_key,
            "authScheme": auth_scheme,
            "headers": headers,
            "models": models,
            "scope": if self.personal { "user" } else { "org" },
        });
        if let Some(last_check) = self.last_check
            && let Some(at) = last_check.get("at").and_then(Value::as_str)
            && let Some(ok) = last_check.get("ok").and_then(Value::as_bool)
        {
            let mut check = json!({"at": at, "ok": ok});
            if let Some(message) = last_check.get("message").and_then(Value::as_str) {
                check["message"] = json!(message);
            }
            settings["lastCheck"] = check;
        }
        Ok(settings)
    }
}
