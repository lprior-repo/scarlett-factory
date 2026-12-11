use std::sync::Arc;

use axum::{
    Extension,
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
    CustomProviders, ProjectReads, factory_health,
    factory_model_projection::{CredentialScope, get_auth_provider_id},
    factory_request_gate, factory_web_provider_key, native_json,
};

const SIGN_IN_REQUIRED: &str =
    "The Mastra Gateway needs a Factory signed in with a Mastra account.";
const NULL_SCOPE_MESSAGE: &str = "Cannot read properties of null (reading 'scope')";
const BODY_LIMIT: usize = 4_718_592;
const LOCAL: &str = "local";

type Refusal = (StatusCode, Value);

pub(super) async fn connect(
    Extension(storage): Extension<ProjectReads>,
    Extension(domain): Extension<Arc<CustomProviders>>,
    request: Request,
) -> Response {
    if request.method() == Method::OPTIONS {
        return factory_health::options(request.headers());
    }
    if *request.method() != Method::POST {
        return super::factory_route_registry::not_found(request.headers());
    }
    if !factory_request_gate::local_request(&request) {
        return factory_web_provider_key::unauthorized(request.headers());
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    if !domain.credential_writes_ready().await {
        return factory_web_provider_key::unavailable(headers);
    }
    let scope = match read_scope(body, headers).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let has_credential = match gateway_credential(&storage.pool, scope).await {
        Ok(has) => has,
        Err(message) => {
            return gateway_error(headers, message, StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    if !crate::catalog_environment::server_gateway_key() && !has_credential {
        return gateway_error(headers, SIGN_IN_REQUIRED, StatusCode::BAD_REQUEST);
    }
    factory_web_provider_key::listed_mastra(&storage.pool, &storage.sandbox_env_key, headers).await
}

pub(super) async fn credits(
    Extension(domain): Extension<Arc<CustomProviders>>,
    request: Request,
) -> Response {
    if request.method() == Method::OPTIONS {
        return factory_health::options(request.headers());
    }
    if *request.method() != Method::GET {
        return super::factory_route_registry::not_found(request.headers());
    }
    if !factory_request_gate::local_request(&request) {
        return factory_web_provider_key::unauthorized(request.headers());
    }
    let headers = request.headers();
    if !domain.credential_writes_ready().await {
        return factory_web_provider_key::unavailable(headers);
    }
    gateway_error(headers, SIGN_IN_REQUIRED, StatusCode::BAD_REQUEST)
}

fn gateway_error(headers: &HeaderMap, message: &str, status: StatusCode) -> Response {
    native_json(status, json!({"error": message}), headers)
}

async fn gateway_credential(pool: &PgPool, scope: CredentialScope) -> Result<bool, &'static str> {
    let user = (scope == CredentialScope::User).then_some(LOCAL);
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM model_provider_credentials \
         WHERE org_id = $1 AND provider = $2 AND user_id IS NOT DISTINCT FROM $3)",
    )
    .bind(LOCAL)
    .bind(get_auth_provider_id("mastra"))
    .bind(user)
    .fetch_one(pool)
    .await
    .map_err(|_| "credential storage read failed")
}

async fn read_scope(
    body: axum::body::Body,
    headers: &HeaderMap,
) -> Result<CredentialScope, Response> {
    if axum::body::HttpBody::size_hint(&body)
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return Err(factory_web_provider_key::failed(
            headers,
            "Request body too large",
        ));
    }
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return Err(factory_web_provider_key::failed(
                headers,
                "Request body too large",
            ));
        }
    };
    parse_scope(&String::from_utf8_lossy(&bytes))
        .map_err(|(status, body)| native_json(status, body, headers))
}

fn parse_scope(text: &str) -> Result<CredentialScope, Refusal> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) => {
            return Err((
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid JSON body"}),
            ));
        }
    };
    let scope = if value.get("scope").and_then(Value::as_str) == Some("org") {
        CredentialScope::Org
    } else {
        CredentialScope::User
    };
    if value.is_null() {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "internal_error", "message": NULL_SCOPE_MESSAGE}),
        ));
    }
    Ok(scope)
}
