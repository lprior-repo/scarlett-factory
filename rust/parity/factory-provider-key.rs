//! Native `PUT` and `DELETE /web/config/providers/{provider}/key` for the local tenant profile.
//!
//! Mirrors `routes/config.js` PUT (`:869-930`) and DELETE (`:989-1020`) in tenant mode. The
//! credential is written at the scope the body (`scope: "org"`) or the query (`?scope=org`)
//! addresses. The response is the tenant provider list without custom providers, narrowed to the
//! path's provider; `provider` is omitted when no row matches, as `JSON.stringify` drops
//! `undefined`.

use std::sync::Arc;

use axum::{
    Extension,
    body::to_bytes,
    extract::{Path, Request},
    http::{HeaderMap, Method, StatusCode, Uri},
    response::Response,
};
use chrono::Utc;
use serde_json::{Value, json};

use super::factory_request_auth::{RequestAuth, resolve_request_auth};
use super::{
    CustomProviders, ProjectReads, factory_credential_writer as writer,
    factory_custom_providers::unauthorized, factory_model_projection as projection,
    factory_provider_config, factory_provider_listing, factory_route_registry, native_json,
};

/// The same request-body bound the custom-provider writes use.
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    Path(provider): Path<String>,
    Extension(domain): Extension<Arc<CustomProviders>>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let method = request.method().clone();
    if method != Method::PUT && method != Method::DELETE {
        return factory_route_registry::not_found(request.headers());
    }
    // `OrgRequired` (the `organization_required` branch) cannot occur under the local provider,
    // so every refusal here is the context's 401 `unauthorized`.
    let Ok(auth) = resolve_request_auth(&request) else {
        return unauthorized(&request);
    };
    if method == Method::PUT {
        put(&domain, &storage, &auth, &provider, request).await
    } else {
        let org_scope = query_scope_is_org(request.uri());
        delete(
            &domain,
            &storage,
            &auth,
            &provider,
            org_scope,
            request.headers(),
        )
        .await
    }
}

/// `c.req.query("scope")` reads the first occurrence.
fn query_scope_is_org(uri: &Uri) -> bool {
    uri.query().is_some_and(|query| {
        form_urlencoded::parse(query.as_bytes())
            .find(|(name, _)| name == "scope")
            .is_some_and(|(_, value)| value == "org")
    })
}

async fn put(
    domain: &CustomProviders,
    storage: &ProjectReads,
    auth: &RequestAuth,
    provider: &str,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let reply = |status, value| native_json(status, value, headers);
    let Some(body) = to_bytes(body, BODY_LIMIT)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid JSON body"}),
        );
    };
    // `body.key` on a JSON `null` throws in the original (`routes/config.js:886`), outside its try, so
    // Mastra's server wraps the TypeError as a 500 `internal_error` with the V8 message.
    if body.is_null() {
        return reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "internal_error", "message": "Cannot read properties of null (reading 'key')"}),
        );
    }
    let Some(key) = body
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty())
    else {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({"error": "Missing required field: key"}),
        );
    };
    let org_scope = body.get("scope").and_then(Value::as_str) == Some("org");
    if factory_provider_config::is_deployment_provider(provider) {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "provider_configured_by_deployment",
                "message": format!(
                    "{provider} is configured by the Factory deployment (credentials on the server), not per account."
                ),
            }),
        );
    }
    // The local viewer is the organization's admin, so the org-scope admin check never refuses.
    let tenant = writer::write_tenant(auth, org_scope);
    let credential = json!({"type": "api_key", "key": key});
    let write = writer::set_tenant_credential(
        &storage.pool,
        &storage.sandbox_env_key,
        &tenant,
        writer::CredentialWrite {
            provider: projection::get_auth_provider_id(provider),
            credential_type: "api_key",
            credential: &credential,
            now: Utc::now(),
        },
        // The app holds no tenant credential cache; every read consults the table.
        |_| {},
    )
    .await;
    if let Err(error) = write {
        return reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": error.to_string()}),
        );
    }
    saved_response(domain, storage, provider, headers).await
}

async fn delete(
    domain: &CustomProviders,
    storage: &ProjectReads,
    auth: &RequestAuth,
    provider: &str,
    org_scope: bool,
    headers: &HeaderMap,
) -> Response {
    let tenant = writer::write_tenant(auth, org_scope);
    let removed = writer::remove_tenant_credential(
        &storage.pool,
        &tenant,
        projection::get_auth_provider_id(provider),
        |_| {},
    )
    .await;
    if let Err(error) = removed {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": error.to_string()}),
            headers,
        );
    }
    saved_response(domain, storage, provider, headers).await
}

/// `{ok: true, provider}` where `provider` is this provider's row in the fresh tenant list.
async fn saved_response(
    domain: &CustomProviders,
    storage: &ProjectReads,
    provider: &str,
    headers: &HeaderMap,
) -> Response {
    let Ok((credentials, _custom_providers)) = domain.model_catalog_data().await else {
        return native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "model_catalog_unavailable"}),
            headers,
        );
    };
    let rows =
        match factory_provider_listing::project_rows(&credentials, &json!([]), storage, headers) {
            Ok(rows) => rows,
            Err(response) => return response,
        };
    let mut body = json!({"ok": true});
    if let Some(row) = rows.into_iter().find(|row| row.provider == provider) {
        match serde_json::to_value(row) {
            Ok(value) => body["provider"] = value,
            Err(error) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error": error.to_string()}),
                    headers,
                );
            }
        }
    }
    native_json(StatusCode::OK, body, headers)
}
