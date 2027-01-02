use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use sqlx::types::Json;

use super::factory_js_text::is_whitespace;
use super::request_auth::{self, RequestAuthError};
use super::sandbox_env_input::secret_read::read_secret;
use super::{ProjectReads, native_json as json_response};
use crate::original::Original;

const DEFAULT_FIELD: &str = "pat";
const REVIEWER_FIELD: &str = "reviewerPat";
const KIND_ERROR: &str = "kind must be 'default' or 'reviewer'";

fn field(kind: Option<&str>) -> Result<&'static str, &'static str> {
    match kind {
        None | Some("default") => Ok(DEFAULT_FIELD),
        Some("reviewer") => Ok(REVIEWER_FIELD),
        _ => Err(KIND_ERROR),
    }
}

fn parse_token(body: &Value) -> Result<(&'static str, &str), &'static str> {
    let kind = match body.get("kind") {
        Some(Value::String(kind)) => Some(kind.as_str()),
        Some(Value::Null) | None => None,
        _ => return Err(KIND_ERROR),
    };
    let field = field(kind)?;
    let token = body["token"]
        .as_str()
        .unwrap_or_default()
        .trim_matches(is_whitespace);
    if token.is_empty() {
        return Err("A token is required");
    }
    if token.encode_utf16().count() > 500 {
        return Err("Token too long (max 500 characters)");
    }
    if token.contains(is_whitespace) {
        return Err("Token must not contain whitespace");
    }
    Ok((field, token))
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let org = match request_auth::resolve_request_auth(&request) {
        Ok(auth) => auth.org_id,
        Err(error) => return auth_failure(error, request.headers()),
    };
    if request.extensions().get::<super::contract::principal::ApiPrincipal>()
        .is_some_and(|principal| principal.require_user().is_err())
    {
        return json_response(StatusCode::FORBIDDEN, json!({"error":"forbidden"}), request.headers());
    }
    let (parts, body) = request.into_parts();
    let invalid = |message: &str| {
        json_response(
            StatusCode::BAD_REQUEST,
            json!({"error":message}),
            &parts.headers,
        )
    };
    let stored = match parts.method {
        Method::GET | Method::HEAD => read_settings(&storage, &org).await,
        Method::POST | Method::DELETE => {
            let input;
            let (key, token) = if parts.method == Method::POST {
                let Some(value) = to_bytes(body, 1024 * 1024).await.ok().and_then(|bytes| {
                    serde_json::from_slice::<Value>(
                        bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
                    )
                    .ok()
                }) else {
                    return invalid("Invalid JSON body");
                };
                if value.is_null() {
                    return invalid("Invalid JSON body");
                }
                input = value;
                match parse_token(&input) {
                    Ok((key, token)) => (key, Some(token)),
                    Err(message) => return invalid(message),
                }
            } else {
                let kind = form_urlencoded::parse(parts.uri.query().unwrap_or_default().as_bytes())
                    .find_map(|(key, value)| (key == "kind").then_some(value));
                match field(kind.as_deref()) {
                    Ok(key) => (key, None),
                    Err(message) => return invalid(message),
                }
            };
            update(&storage, &org, key, token).await
        }
        _ => {
            return super::route_registry_api::fallback(
                State(original),
                Request::from_parts(parts, body),
            )
            .await;
        }
    };
    let Ok(stored) = stored else {
        return internal_error(&parts.headers, "GitHub credential storage is unavailable");
    };
    let configured = |key: &str| {
        stored
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
    };
    respond_status(
        configured(DEFAULT_FIELD),
        configured(REVIEWER_FIELD),
        &parts.headers,
    )
}

pub(super) async fn test_connection(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let headers = request.headers();
    let auth = match request_auth::resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(error) => return auth_failure(error, headers),
    };
    if request.extensions().get::<super::contract::principal::ApiPrincipal>()
        .is_some_and(|principal| principal.require_user().is_err())
    {
        return json_response(StatusCode::FORBIDDEN, json!({"error":"forbidden"}), headers);
    }
    let kind = form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
        .find_map(|(key, value)| (key == "kind").then_some(value));
    let reviewer = match field(kind.as_deref()) {
        Ok(REVIEWER_FIELD) => true,
        Ok(_) => false,
        Err(message) => return json_response(StatusCode::BAD_REQUEST, json!({"error":message}), headers),
    };
    let status = match storage.stored_github_auth(&auth.org_id, reviewer).await {
        Ok(Some(client)) if client.owner().await.is_some() => StatusCode::OK,
        Ok(Some(_)) => StatusCode::BAD_GATEWAY,
        Ok(None) => StatusCode::NOT_FOUND,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
    };
    json_response(status, json!({"connected":status == StatusCode::OK}), headers)
}

enum SettingsError {
    Storage,
    Secret,
}

impl From<sqlx::Error> for SettingsError {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}

async fn read_settings(storage: &ProjectReads, org: &str) -> Result<Map<String, Value>, SettingsError> {
    let mut conn = storage.pool.acquire().await?;
    load(&mut conn, storage, org).await
}

pub(in crate::units) async fn stored_token(
    storage: &ProjectReads,
    org: &str,
    reviewer: bool,
) -> Result<Option<String>, &'static str> {
    let mut settings = read_settings(storage, org).await.map_err(|_| "GitHub credential storage is unavailable")?;
    let key = if reviewer { REVIEWER_FIELD } else { DEFAULT_FIELD };
    Ok(match settings.remove(key) {
        Some(Value::String(token)) if !token.is_empty() => Some(token),
        _ => None,
    })
}

async fn load(
    conn: &mut PgConnection,
    storage: &ProjectReads,
    org: &str,
) -> Result<Map<String, Value>, SettingsError> {
    let stored = sqlx::query_scalar::<_, Json<Value>>(
        "SELECT config FROM integration_settings
         WHERE integration_id='github' AND org_id=$1 AND user_id='__github_org_settings__'",
    )
    .bind(org)
    .fetch_optional(conn)
    .await?;
    let Some(Json(config)) = stored else {
        return Ok(Map::new());
    };
    let value = read_secret(&storage.sandbox_env_key, config)
        .map_err(|_| SettingsError::Secret)?
        .value;
    Ok(match value {
        Value::Object(map) => map,
        _ => Map::new(),
    })
}

async fn update(
    storage: &ProjectReads,
    org: &str,
    field: &str,
    token: Option<&str>,
) -> Result<Map<String, Value>, SettingsError> {
    let mut tx = storage.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('github-pat:' || $1::text, 0))")
        .bind(org)
        .execute(&mut *tx)
        .await?;
    let mut stored = load(&mut tx, storage, org).await?;
    if let Some(value) = token {
        stored.insert(field.to_owned(), Value::String(value.to_owned()));
    } else if stored
        .get(field)
        .and_then(Value::as_str)
        .is_some_and(|stored| !stored.is_empty())
    {
        stored.remove(field);
    } else {
        return Ok(stored);
    }
    let encrypted = storage
        .sandbox_env_key
        .encrypt(&stored)
        .map_err(|_| SettingsError::Storage)?;
    sqlx::query("INSERT INTO integration_settings
        (id,integration_id,org_id,user_id,config,created_at,updated_at)
        VALUES (gen_random_uuid(),'github',$1,'__github_org_settings__',$2,now(),now())
        ON CONFLICT(integration_id,org_id,user_id) DO UPDATE SET config=EXCLUDED.config,updated_at=EXCLUDED.updated_at")
        .bind(org)
        .bind(Json(encrypted))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(stored)
}

fn auth_failure(error: RequestAuthError, headers: &HeaderMap) -> Response {
    match error {
        RequestAuthError::AuthRequired => json_response(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "unauthorized" }),
            headers,
        ),
        RequestAuthError::OrgRequired => json_response(
            StatusCode::FORBIDDEN,
            json!({
                "error": "organization_required",
                "message": "GitHub projects require a WorkOS organization. Personal accounts cannot connect repositories.",
            }),
            headers,
        ),
    }
}

fn respond_status(configured: bool, reviewer_configured: bool, headers: &HeaderMap) -> Response {
    json_response(
        StatusCode::OK,
        json!({ "configured": configured, "reviewerConfigured": reviewer_configured }),
        headers,
    )
}

fn internal_error(headers: &HeaderMap, message: &str) -> Response {
    json_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"internal_error","message":message}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_validation_matches_javascript_whitespace_and_utf16_length() {
        let max = "💡".repeat(250);
        let valid = json!({"kind":"reviewer","token":format!("\u{feff}{max}\u{a0}")});
        assert_eq!(parse_token(&valid), Ok((REVIEWER_FIELD, max.as_str())));
        assert_eq!(
            parse_token(&json!({"token":format!("{max}x")})),
            Err("Token too long (max 500 characters)")
        );
        assert_eq!(
            parse_token(&json!({"token":"a\u{2003}b"})),
            Err("Token must not contain whitespace")
        );
        assert_eq!(
            parse_token(&json!({"kind":null,"token":" test "})),
            Ok((DEFAULT_FIELD, "test"))
        );
        assert_eq!(parse_token(&json!({"kind":false})), Err(KIND_ERROR));
    }
}
