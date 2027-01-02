use rig_reqwest::reqwest::{self, header};
use scarlett_runtime::linear::error::LinearError;
use scarlett_runtime::linear::graphql::Client;
use scarlett_runtime::linear::refresh::StoredConnection;
use scarlett_runtime::linear::transport::LinearHttp;
use serde_json::{Value, json};
use std::time::Duration;

use super::super::{ProjectReads, native_json};
use axum::{extract::Request, http::StatusCode, response::Response};

const HTTP_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_RESPONSE_BYTES: usize = 1_048_576;

pub(super) async fn status(storage: &ProjectReads, request: Request) -> Response {
    if request.method() != axum::http::Method::GET {
        return super::super::request_gate::not_found(&request);
    }
    if !super::super::request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized","reason":"auth_required"}),
            request.headers(),
        );
    }
    let token = match if storage.integrations.contains(&"linear") {
        token(storage, "local").await
    } else {
        Ok(None)
    } {
        Ok(Some(token)) => token,
        Ok(None) => {
            return native_json(
                StatusCode::OK,
                json!({
                    "enabled":false,"connected":false,"workspace":null,"reason":"missing_config",
                    "diagnostics":{"linearAppConfigured":false,"factoryAuthEnabled":true,"appDbConfigured":true}
                }),
                request.headers(),
            );
        }
        Err(error) => {
            tracing::error!("Native Linear config read failed: {error}");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"linear_unavailable"}),
                request.headers(),
            );
        }
    };
    match tokio::task::spawn_blocking(move || {
        let http = ReqwestLinearHttp;
        let client = Client {
            http: &http,
            access_token: &token,
        };
        client.viewer()
    })
    .await
    {
        Ok(Ok(viewer)) => native_json(
            StatusCode::OK,
            json!({
                "enabled":true,"connected":true,
                "workspace":viewer.get("workspace").cloned().unwrap_or(Value::Null),
                "reason":"ready",
                "diagnostics":{"linearAppConfigured":true,"factoryAuthEnabled":true,"appDbConfigured":true}
            }),
            request.headers(),
        ),
        Ok(Err(error)) => {
            tracing::error!("Native Linear workspace read failed: {error}");
            native_json(
                StatusCode::OK,
                json!({
                    "enabled":true,"connected":false,"workspace":null,"reason":"not_connected",
                    "diagnostics":{"linearAppConfigured":true,"factoryAuthEnabled":true,"appDbConfigured":true}
                }),
                request.headers(),
            )
        }
        Err(error) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({
                "error":"linear_unavailable","message":error.to_string()
            }),
            request.headers(),
        ),
    }
}

pub(super) async fn list_sources(
    storage: &ProjectReads,
    org: &str,
) -> Result<Vec<serde_json::Map<String, Value>>, String> {
    let Some(token) = token(storage, org).await? else {
        return Ok(Vec::new());
    };
    tokio::task::spawn_blocking(move || {
        let http = ReqwestLinearHttp;
        let client = Client {
            http: &http,
            access_token: &token,
        };
        scarlett_runtime::linear::intake::list_sources(&client)
            .map(|sources| {
                sources
                    .into_iter()
                    .filter_map(|source| match source {
                        Value::Object(object) => Some(object),
                        _ => None,
                    })
                    .collect()
            })
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Linear source read failed: {error}"))?
}

pub(super) async fn list_items(
    storage: &ProjectReads,
    org: &str,
    source_ids: Vec<String>,
    cursor: Option<String>,
) -> Result<Value, String> {
    if source_ids.is_empty() {
        return Ok(json!({"items":[],"nextCursor":null}));
    }
    let Some(token) = token(storage, org).await? else {
        return Ok(json!({"items":[],"nextCursor":null}));
    };
    tokio::task::spawn_blocking(move || {
        let http = ReqwestLinearHttp;
        let client = Client {
            http: &http,
            access_token: &token,
        };
        let page = scarlett_runtime::linear::intake::list_items(
            &client,
            &source_ids,
            None,
            cursor.as_deref(),
        )
        .map_err(|error| error.to_string())?;
        let items = page
            .items
            .into_iter()
            .map(|mut item| {
                if let Some(object) = item.as_object_mut() {
                    object.insert("integrationId".into(), json!("linear"));
                }
                item
            })
            .collect::<Vec<_>>();
        Ok(json!({"items":items,"nextCursor":page.next_cursor}))
    })
    .await
    .map_err(|error| format!("Linear item read failed: {error}"))?
}

async fn token(storage: &ProjectReads, org: &str) -> Result<Option<String>, String> {
    if org == "local" && let Some(token) = ["LINEAR_API_KEY", "LINEAR_ACCESS_TOKEN"]
        .into_iter()
        .find_map(|name| crate::launch_environment::var(name).filter(|value| !value.is_empty()))
    {
        return Ok(Some(token));
    }
    let stored = sqlx::query_scalar::<_, sqlx::types::Json<Value>>(
        "SELECT data FROM integration_connections WHERE integration_id='linear' AND org_id=$1 ORDER BY updated_at DESC LIMIT 1",
    )
    .bind(org)
    .fetch_optional(&storage.pool)
    .await
    .map_err(|error| error.to_string())?;
    let Some(sqlx::types::Json(data)) = stored else {
        return Ok(None);
    };
    let value = super::super::sandbox_env_input::secret_read::read_secret(
        &storage.sandbox_env_key,
        data,
    )
    .map_err(|error| error.message().into_owned())?
    .value;
    let connection = StoredConnection::from_value(&value)
        .filter(|connection| !connection.access_token.is_empty());
    let Some(connection) = connection else {
        return Ok(None);
    };
    let client_id =
        crate::launch_environment::var("LINEAR_CLIENT_ID").filter(|value| !value.is_empty());
    let client_secret =
        crate::launch_environment::var("LINEAR_CLIENT_SECRET").filter(|value| !value.is_empty());
    let (Some(client_id), Some(client_secret), Some(refresh_token), Some(expires_at_ms)) = (
        client_id,
        client_secret,
        connection.refresh_token.clone(),
        connection.expires_at_ms,
    ) else {
        return Ok(Some(connection.access_token));
    };
    let now = chrono::Utc::now().timestamp_millis();
    if expires_at_ms > now.saturating_add(60_000) {
        return Ok(Some(connection.access_token));
    }
    let form = scarlett_runtime::linear::oauth::token_form(
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.as_str()),
        ],
        &client_id,
        &client_secret,
    );
    let response = tokio::task::spawn_blocking(move || {
        let request = scarlett_runtime::linear::transport::HttpRequest {
            url: scarlett_runtime::linear::transport::TOKEN_URL,
            headers: vec![(
                "content-type",
                "application/x-www-form-urlencoded".to_owned(),
            )],
            body: scarlett_runtime::linear::transport::HttpBody::Form(form),
        };
        ReqwestLinearHttp.post(&request)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    let tokens =
        scarlett_runtime::linear::oauth::normalize_token_response(&response, "token refresh", now)
            .map_err(|error| error.to_string())?;
    let updated = StoredConnection {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone().or(connection.refresh_token),
        expires_at_ms: tokens.expires_at_ms,
        scope: tokens.scope.or(connection.scope),
        workspace_name: connection.workspace_name,
        workspace_url_key: connection.workspace_url_key,
    };
    let encrypted = storage
        .sandbox_env_key
        .encrypt(&updated.to_value())
        .map_err(|_| "could not encrypt Linear connection".to_owned())?;
    sqlx::query(
        "UPDATE integration_connections SET data=$1, updated_at=now() WHERE id=(SELECT id FROM integration_connections WHERE integration_id='linear' AND org_id=$2 ORDER BY updated_at DESC LIMIT 1)",
    )
    .bind(sqlx::types::Json(Value::String(encrypted)))
    .bind(org)
    .execute(&storage.pool)
    .await
    .map_err(|error| error.to_string())?;
    Ok(Some(updated.access_token))
}

struct ReqwestLinearHttp;

impl scarlett_runtime::linear::transport::LinearHttp for ReqwestLinearHttp {
    fn post(
        &self,
        request: &scarlett_runtime::linear::transport::HttpRequest,
    ) -> Result<scarlett_runtime::linear::transport::HttpResponse, LinearError> {
        use scarlett_runtime::linear::transport::{HttpBody, HttpResponse};
        let request = request.clone();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| LinearError::Transport(error.to_string()))?;
        runtime.block_on(async move {
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(HTTP_TIMEOUT)
                .build()
                .map_err(|error| LinearError::Transport(error.to_string()))?;
            let mut builder = client.post(request.url);
            for (name, value) in request.headers {
                builder = builder.header(name, value);
            }
            builder = match request.body {
                HttpBody::Json(value) => builder.json(&value),
                HttpBody::Form(fields) => builder.body(
                    form_urlencoded::Serializer::new(String::new())
                        .extend_pairs(fields)
                        .finish(),
                ),
            };
            let response = builder
                .send()
                .await
                .map_err(|error| LinearError::Transport(error.to_string()))?;
            let status = response.status().as_u16();
            let retry_after = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let bytes = response
                .bytes()
                .await
                .map_err(|error| LinearError::Transport(error.to_string()))?;
            if bytes.len() > MAX_RESPONSE_BYTES {
                return Err(LinearError::Transport(
                    "Linear response exceeded size limit".into(),
                ));
            }
            let body = String::from_utf8(bytes.to_vec())
                .map_err(|error| LinearError::Transport(error.to_string()))?;
            Ok(HttpResponse {
                status,
                retry_after,
                body,
            })
        })
    }
}
