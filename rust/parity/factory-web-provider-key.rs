use std::sync::Arc;

use axum::{
    Extension,
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{PgPool, types::Json};

use super::{
    CustomProviders, ProjectReads,
    factory_controller_catalog_runtime::{
        CatalogProfile, ProjectionFacts, build_projection_input,
        unavailable_default_provider_access,
    },
    factory_health,
    factory_model_credential_reads::{CredentialCatalog, list_initialized_credentials},
    factory_model_projection::{CredentialKind, CredentialScope, get_auth_provider_id},
    factory_request_gate,
    factory_sandbox_env_input::SecretKey,
    native_json,
};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
const NULL_BODY_MESSAGE: &str = "Cannot read properties of null (reading 'key')";

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(domain): Extension<Arc<CustomProviders>>,
    request: Request,
) -> Response {
    if request.method() == axum::http::Method::OPTIONS {
        return factory_health::options(request.headers());
    }
    if !matches!(
        *request.method(),
        axum::http::Method::PUT | axum::http::Method::DELETE
    ) {
        return super::factory_route_registry::not_found(request.headers());
    }
    if !factory_request_gate::local_request(&request) {
        return unauthorized(request.headers());
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    if !domain.credential_writes_ready().await {
        return unavailable(headers);
    }
    let Some(provider) = path_provider(parts.uri.path()) else {
        return unauthorized(headers);
    };
    let outcome = if parts.method == axum::http::Method::DELETE {
        let scope = query_scope(parts.uri.query());
        remove(&storage.pool, &provider, scope).await
    } else {
        let key = match read_key(body, headers).await {
            Ok(key) => key,
            Err(response) => return response,
        };
        if is_deployment_provider(&provider) {
            let (status, body) = deployment_refusal(&provider);
            return native_json(status, body, headers);
        }
        store(&storage.pool, &storage.sandbox_env_key, &provider, &key).await
    };
    match outcome {
        Ok(()) => listed(&storage.pool, &storage.sandbox_env_key, &provider, headers).await,
        Err(message) => failed(headers, message),
    }
}

pub(super) fn unauthorized(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::UNAUTHORIZED,
        json!({"error": "unauthorized"}),
        headers,
    )
}

pub(super) fn unavailable(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({
            "error": "credentials_unavailable",
            "message": "Provider credentials are unavailable. The app database is not configured or failed to start. The server log line \"[factory] model credential storage is unavailable\" has the cause."
        }),
        headers,
    )
}

pub(super) fn failed(headers: &HeaderMap, message: &str) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "internal_error", "message": message}),
        headers,
    )
}

fn is_deployment_provider(provider: &str) -> bool {
    matches!(provider, "amazon-bedrock" | "google-vertex")
}

fn path_provider(path: &str) -> Option<String> {
    let segment = path
        .strip_prefix("/web/config/providers/")?
        .strip_suffix("/key")?;
    if segment.is_empty() || segment.contains('/') {
        return None;
    }
    Some(
        crate::factory_spa::percent_decode(segment)
            .unwrap_or(std::borrow::Cow::Borrowed(segment))
            .into_owned(),
    )
}

fn query_scope(query: Option<&str>) -> CredentialScope {
    let org = query.is_some_and(|query| {
        form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == "scope")
            .is_some_and(|(_, value)| value == "org")
    });
    if org {
        CredentialScope::Org
    } else {
        CredentialScope::User
    }
}

struct KeyBody {
    key: String,
    scope: CredentialScope,
}

async fn read_key(body: axum::body::Body, headers: &HeaderMap) -> Result<KeyBody, Response> {
    if axum::body::HttpBody::size_hint(&body)
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return Err(failed(headers, "Request body too large"));
    }
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => return Err(failed(headers, "Request body too large")),
    };
    parse_key(&String::from_utf8_lossy(&bytes))
        .map_err(|(status, body)| native_json(status, body, headers))
}

type Refusal = (StatusCode, Value);

fn parse_key(text: &str) -> Result<KeyBody, Refusal> {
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
    match &value {
        Value::Null => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "internal_error", "message": NULL_BODY_MESSAGE}),
        )),
        Value::Object(fields) => match fields.get("key").and_then(Value::as_str) {
            Some(key) if !key.trim().is_empty() => Ok(KeyBody {
                key: key.trim().to_owned(),
                scope,
            }),
            _ => Err(missing_key()),
        },
        _ => Err(missing_key()),
    }
}

fn missing_key() -> Refusal {
    (
        StatusCode::BAD_REQUEST,
        json!({"error": "Missing required field: key"}),
    )
}

fn deployment_refusal(provider: &str) -> Refusal {
    (
        StatusCode::BAD_REQUEST,
        json!({
            "error": "provider_configured_by_deployment",
            "message": format!("{provider} is configured by the Factory deployment (credentials on the server), not per account.")
        }),
    )
}

async fn store(
    pool: &PgPool,
    key: &SecretKey,
    provider: &str,
    body: &KeyBody,
) -> Result<(), &'static str> {
    let encrypted = key
        .encrypt(&json!({"type": "api_key", "key": body.key}))
        .map_err(|_| "credential secret could not be encrypted")?;
    let user = (body.scope == CredentialScope::User).then_some(LOCAL);
    let stored = get_auth_provider_id(provider);
    let updated = sqlx::query(
        "UPDATE model_provider_credentials SET type = 'api_key', data = $3, updated_at = now(), refresh_failed_at = NULL \
         WHERE org_id = $1 AND provider = $2 AND user_id IS NOT DISTINCT FROM $4",
    )
    .bind(LOCAL)
    .bind(stored)
    .bind(Json(&encrypted))
    .bind(user)
    .execute(pool)
    .await
    .map_err(|_| "credential storage write failed")?
    .rows_affected();
    if updated == 0 {
        sqlx::query(
            "INSERT INTO model_provider_credentials (id, org_id, user_id, provider, type, data, created_at, updated_at) \
             VALUES (gen_random_uuid(), $1, $2, $3, 'api_key', $4, now(), now())",
        )
        .bind(LOCAL)
        .bind(user)
        .bind(stored)
        .bind(Json(&encrypted))
        .execute(pool)
        .await
        .map_err(|_| "credential storage write failed")?;
    }
    Ok(())
}

async fn remove(pool: &PgPool, provider: &str, scope: CredentialScope) -> Result<(), &'static str> {
    let user = (scope == CredentialScope::User).then_some(LOCAL);
    sqlx::query(
        "DELETE FROM model_provider_credentials \
         WHERE org_id = $1 AND provider = $2 AND user_id IS NOT DISTINCT FROM $3",
    )
    .bind(LOCAL)
    .bind(get_auth_provider_id(provider))
    .bind(user)
    .execute(pool)
    .await
    .map_err(|_| "credential storage write failed")?;
    Ok(())
}

async fn listed(pool: &PgPool, key: &SecretKey, provider: &str, headers: &HeaderMap) -> Response {
    let server_gateway_key = crate::catalog_environment::server_gateway_key();
    let catalog = match list_initialized_credentials(pool, LOCAL, LOCAL, key).await {
        Ok(catalog) => catalog,
        Err(_) => return failed(headers, "credential storage read failed"),
    };
    let custom = match custom_provider_ids(pool, key).await {
        Ok(custom) => custom,
        Err(_) => return failed(headers, "custom provider storage read failed"),
    };
    let Some(info) = provider_info(&catalog, provider, &custom, server_gateway_key) else {
        return native_json(StatusCode::OK, json!({"ok": true}), headers);
    };
    let info = match info {
        Ok(info) => info,
        Err(message) => return failed(headers, message),
    };
    native_json(
        StatusCode::OK,
        json!({"ok": true, "provider": info}),
        headers,
    )
}

pub(super) async fn listed_mastra(pool: &PgPool, key: &SecretKey, headers: &HeaderMap) -> Response {
    let server_gateway_key = crate::catalog_environment::server_gateway_key();
    match mastra_gateway_entry(pool, key, server_gateway_key).await {
        Ok(info) => native_json(
            StatusCode::OK,
            json!({"ok": true, "provider": info}),
            headers,
        ),
        Err(message) => failed(headers, message),
    }
}

pub(super) async fn mastra_gateway_entry(
    pool: &PgPool,
    key: &SecretKey,
    server_gateway_key: bool,
) -> Result<Value, &'static str> {
    let catalog = list_initialized_credentials(pool, LOCAL, LOCAL, key)
        .await
        .map_err(|_| "credential storage read failed")?;
    match provider_info(&catalog, "mastra", &[], server_gateway_key) {
        None => Ok(json!({"provider": "mastra", "source": "none", "orgKey": false})),
        Some(Ok(info)) => Ok(info),
        Some(Err(message)) => Err(message),
    }
}

fn provider_info(
    catalog: &CredentialCatalog,
    provider: &str,
    custom_ids: &[String],
    server_gateway_key: bool,
) -> Option<Result<Value, &'static str>> {
    let gateway_models = build_projection_input(
        CatalogProfile::TenantFallbackV1,
        ProjectionFacts {
            provider_access: unavailable_default_provider_access(),
            tenant_credentials: Some(Vec::new()),
            custom_providers: Vec::new(),
        },
    );
    let models = match gateway_models {
        Ok(input) => input,
        Err(_) => return Some(Err("model catalog unavailable")),
    };
    if !models.models.iter().any(|model| model.provider == provider)
        && !custom_ids.iter().any(|id| id == provider)
    {
        return None;
    }
    let auth_provider = get_auth_provider_id(provider);
    let user = catalog
        .status
        .iter()
        .find(|status| status.provider == auth_provider && status.scope == CredentialScope::User);
    let org = catalog
        .status
        .iter()
        .find(|status| status.provider == auth_provider && status.scope == CredentialScope::Org);
    let credential_type =
        |status: Option<&super::factory_model_credential_reads::CredentialStatus>| {
            status
                .and_then(|status| status.kind)
                .map(|kind| match kind {
                    CredentialKind::ApiKey => "api_key",
                    CredentialKind::Oauth => "oauth",
                })
        };
    let source = match credential_type(user) {
        Some("oauth") => "oauth-user",
        Some(_) => "stored-user",
        None => match credential_type(org) {
            Some("oauth") => "oauth-org",
            Some(_) => "stored-org",
            None if server_gateway_key && provider == "mastra" => "deployment",
            None => "none",
        },
    };
    let flow = match provider {
        "anthropic" => Some("paste-code"),
        "openai" | "github-copilot" | "xai" => Some("device-code"),
        _ => None,
    };
    let listed = ListedProvider {
        provider: provider.to_owned(),
        env_var: None,
        source: source.to_owned(),
        org_key: Some(org.is_some()),
        user_credential: credential_type(user).map(str::to_owned),
        user_credential_expired: user
            .is_some_and(|status| status.refresh_failed)
            .then_some(true),
        org_credential: credential_type(org).map(str::to_owned),
        org_credential_expired: org
            .is_some_and(|status| status.refresh_failed)
            .then_some(true),
        oauth: flow.map(|mode| ListedOAuth {
            supported: true,
            modes: vec![mode.to_owned()],
        }),
        custom: custom_ids.iter().any(|id| id == provider).then_some(true),
        server_key: (server_gateway_key && provider == "mastra").then_some(true),
    };
    Some(serde_json::to_value(listed).map_err(|_| "provider listing could not be serialized"))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ListedProvider {
    provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    env_var: Option<String>,
    source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    org_key: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_credential: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_credential_expired: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    org_credential: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    org_credential_expired: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    oauth: Option<ListedOAuth>,
    #[serde(skip_serializing_if = "Option::is_none")]
    custom: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    server_key: Option<bool>,
}

#[derive(serde::Serialize)]
struct ListedOAuth {
    supported: bool,
    modes: Vec<String>,
}

async fn custom_provider_ids(pool: &PgPool, key: &SecretKey) -> Result<Vec<String>, sqlx::Error> {
    let customs = super::factory_catalog_custom_reads::list_settings(
        pool,
        LOCAL,
        LOCAL,
        super::factory_custom_providers::hosted_on_platform(),
        key,
    )
    .await
    .map_err(|_| sqlx::Error::Protocol("custom provider storage read failed".to_owned()))?;
    let customs =
        serde_json::to_value(customs).map_err(|_| sqlx::Error::Protocol(String::new()))?;
    Ok(customs
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|custom| custom.get("id").and_then(Value::as_str))
        .map(str::to_owned)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{
        deployment_refusal, is_deployment_provider, parse_key, path_provider, query_scope,
    };
    use serde_json::Value;

    fn recorded(name: &str) -> (u16, Value) {
        let original: Value = serde_json::from_str(include_str!("web-provider-key-original.json"))
            .expect("recording");
        let row = original["requests"]
            .as_array()
            .expect("requests")
            .iter()
            .find(|row| row["name"] == name)
            .expect("recorded case");
        (
            row["status"].as_u64().expect("status") as u16,
            row["body"].clone(),
        )
    }

    fn refusal(text: &str) -> (u16, Value) {
        match parse_key(text) {
            Ok(_) => panic!("accepted a refused body"),
            Err((status, body)) => (status.as_u16(), body),
        }
    }

    #[test]
    fn recorded_put_body_refusals_match_the_original() {
        assert_eq!(refusal("{}"), recorded("put_missing_key"));
        assert_eq!(refusal("{\"key\":\"   \"}"), recorded("put_blank_key"));
        assert_eq!(refusal("[]"), recorded("put_array_body"));
        assert_eq!(refusal("{\"key\":42}"), recorded("put_number_key"));
        assert_eq!(refusal("{"), recorded("put_malformed_body"));
        assert_eq!(refusal(""), recorded("put_empty_body"));
        assert_eq!(refusal("null"), recorded("put_null_body"));
        assert_eq!(refusal("key=sk-form"), recorded("put_urlencoded"));
    }

    #[test]
    fn recorded_deployment_refusals_match_the_original() {
        let (status, body) = deployment_refusal("amazon-bedrock");
        assert_eq!((status.as_u16(), body), recorded("put_deployment_bedrock"));
        let (status, body) = deployment_refusal("google-vertex");
        assert_eq!((status.as_u16(), body), recorded("put_deployment_vertex"));
    }

    #[test]
    fn key_is_trimmed_and_unknown_scope_falls_back_to_user() {
        let key = parse_key("{\"key\":\"  sk-ant-one  \",\"envVar\":7,\"scope\":\"team\"}")
            .expect("accepted");
        assert_eq!(key.key, "sk-ant-one");
        assert!(key.scope == super::CredentialScope::User);
        let key =
            parse_key("\u{feff}{\"key\":\"sk-ant-bom\",\"scope\":\"org\"}").expect("accepted");
        assert_eq!(key.key, "sk-ant-bom");
        assert!(key.scope == super::CredentialScope::Org);
    }

    #[test]
    fn path_provider_decodes_the_segment_like_hono() {
        assert_eq!(
            path_provider("/web/config/providers/anthropic/key").as_deref(),
            Some("anthropic")
        );
        assert_eq!(
            path_provider("/web/config/providers/github%2Dcopilot/key").as_deref(),
            Some("github-copilot")
        );
        assert_eq!(path_provider("/web/config/providers//key"), None);
        assert_eq!(path_provider("/web/config/providers/a/b/key"), None);
        assert_eq!(path_provider("/web/config/providers/anthropic"), None);
    }

    #[test]
    fn scope_reads_the_first_query_value_like_hono() {
        assert!(query_scope(None) == super::CredentialScope::User);
        assert!(query_scope(Some("scope=org")) == super::CredentialScope::Org);
        assert!(query_scope(Some("scope=user&scope=org")) == super::CredentialScope::User);
        assert!(query_scope(Some("scope=team")) == super::CredentialScope::User);
    }

    #[test]
    fn deployment_providers_are_the_two_gateway_ids() {
        assert!(is_deployment_provider("amazon-bedrock"));
        assert!(is_deployment_provider("google-vertex"));
        assert!(!is_deployment_provider("anthropic"));
    }
}
