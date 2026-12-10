
#![forbid(unsafe_code)]

use axum::extract::Extension;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_web_voice;
use super::{ProjectReads, factory_request_gate::local_request, native_json, native_raw_json};

const VERSIONS: &str = include_str!("factory-status-voice-versions.json");

#[derive(sqlx::FromRow)]
struct GithubInstallation {
    external_id: String,
    account_name: Option<String>,
    account_type: Option<String>,
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: axum::extract::Request,
) -> Response {
    let path = request.uri().path();
    let method = request.method().clone();
    // The gate answers non-local requests to Standard-auth routes with 401 before this handler
    // runs (factory-request-gate.rs `auth_mode`); github/status and config/versions pass through
    // to answer their own auth, so this handler checks locality itself where it matters.
    if method == Method::GET && path == "/web/config/versions" {
        return native_raw_json(StatusCode::OK, VERSIONS.trim_end(), request.headers());
    }
    if method == Method::GET && path == "/web/github/status" {
        // Missing config answers before any auth (`integrations/github/routes.js:224-233`); a configured
        // integration needs a tenant, which only a local request resolves (`local-auth.js:39-46`).
        if !storage.integrations.contains(&"github") {
            return native_json(StatusCode::OK, github_missing_config(), request.headers());
        }
        if !local_request(&request) {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized","reason":"auth_required"}),
                request.headers(),
            );
        }
        return github_configured_status(&storage.pool, request.headers()).await;
    }
    if method == Method::GET && path == "/web/status" {
        return native_json(StatusCode::OK, json!({"problems": []}), request.headers());
    }
    if path == "/web/voice/settings" && (method == Method::GET || method == Method::PUT) {
        return factory_web_voice::settings(&storage, method, request).await;
    }
    // Only the registered method/path pairs above reach this handler (the gate rejects the rest).
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Not Found"}),
        request.headers(),
    )
}

fn github_missing_config() -> Value {
    let state_secret_configured = std::env::var("FACTORY_STATE_SECRET")
        .ok()
        .is_some_and(|value| !value.is_empty());
    json!({
        "enabled": false,
        "connected": false,
        "installations": [],
        "reason": "missing_config",
        "diagnostics": {
            "githubAppConfigured": false,
            "factoryAuthEnabled": true,
            "appDbConfigured": true,
            "stateSecretConfigured": state_secret_configured,
            "sandboxEnabled": true,
            "sandboxProvider": "local",
            "missingGithubAppEnvVars": [
                "GITHUB_APP_ID",
                "GITHUB_APP_PRIVATE_KEY",
                "GITHUB_APP_CLIENT_ID",
                "GITHUB_APP_CLIENT_SECRET",
                "GITHUB_APP_SLUG"
            ]
        }
    })
}

async fn github_configured_status(pool: &PgPool, headers: &axum::http::HeaderMap) -> Response {
    if ensure_installation_schema(pool).await.is_err() {
        return internal_error(headers);
    }
    let rows = sqlx::query_as::<_, GithubInstallation>(
        "SELECT external_id, account_name, account_type FROM source_control_installations WHERE integration_id = 'github' AND org_id = 'local'",
    )
    .fetch_all(pool)
    .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(_) => return internal_error(headers),
    };
    let connected = !rows.is_empty();
    let installations = rows
        .into_iter()
        .map(|row| {
            json!({
                "installationId": javascript_number(&row.external_id),
                "accountLogin": row.account_name,
                "accountType": row.account_type
            })
        })
        .collect::<Vec<_>>();
    let state_secret_configured = std::env::var("FACTORY_STATE_SECRET")
        .ok()
        .is_some_and(|value| !value.is_empty());
    native_json(
        StatusCode::OK,
        json!({
            "enabled":true,
            "sandboxEnabled":true,
            "connected":connected,
            "installations":installations,
            "reason":if connected {"ready"} else {"not_connected"},
            "diagnostics":{
                "githubAppConfigured":true,
                "factoryAuthEnabled":true,
                "appDbConfigured":true,
                "stateSecretConfigured":state_secret_configured,
                "sandboxEnabled":true,
                "sandboxProvider":"local",
                "missingGithubAppEnvVars":[]
            }
        }),
        headers,
    )
}

async fn ensure_installation_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("CREATE TABLE IF NOT EXISTS source_control_installations (id uuid PRIMARY KEY, integration_id text NOT NULL, org_id text NOT NULL, connected_by_user_id text NOT NULL, external_id text NOT NULL, account_name text NULL, account_type text NULL, provider_metadata jsonb NOT NULL, created_at timestamptz NOT NULL)")
        .execute(pool)
        .await?;
    sqlx::query("CREATE UNIQUE INDEX IF NOT EXISTS source_control_installations_integration_org_external_unique ON source_control_installations (integration_id, org_id, external_id)")
        .execute(pool)
        .await?;
    Ok(())
}

fn javascript_number(text: &str) -> Value {
    let number = if text.trim().is_empty() {
        Some(0.0)
    } else {
        text.parse::<f64>().ok()
    };
    match number {
        Some(value) if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 => {
            Value::from(value as i64)
        }
        Some(value) => serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number),
        None => Value::Null,
    }
}

fn internal_error(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}
