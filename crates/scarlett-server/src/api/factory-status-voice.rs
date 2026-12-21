#![forbid(unsafe_code)]

use axum::extract::Extension;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_web_voice;
use super::{ProjectReads, factory_request_gate::local_request, native_json, native_raw_json};

const VERSIONS: &str = r#"{"packages":[{"name":"@scarlett/code-sdk","version":"1.22.0-alpha.12"},{"name":"@scarlett/core","version":"1.87.0-alpha.12"},{"name":"@scarlett/factory","version":"0.32.0-alpha.12"},{"name":"@scarlett/pg","version":"1.39.0-alpha.4"},{"name":"scarlett","version":"1.40.3-alpha.12"}],"nodeVersion":"v24.14.0"}
"#;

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
    if method == Method::GET && path == "/web/config/versions" {
        return native_raw_json(StatusCode::OK, VERSIONS.trim_end(), request.headers());
    }
    if method == Method::GET && path == "/web/github/status" {
        if !storage.github_configured {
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

pub(crate) async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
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
        Some(value) if value.fract() == 0.0 && value.abs() < 9.0e18 => Value::from(value as i64),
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
