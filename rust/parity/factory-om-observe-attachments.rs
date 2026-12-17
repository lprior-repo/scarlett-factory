use std::sync::Arc;

use axum::{Extension, body::to_bytes, extract::Request, http::StatusCode, response::Response};
use serde_json::{Value, json};

use super::{
    CustomProviders, ProjectReads, factory_controller_catalog_runtime as runtime,
    factory_model_projection as projection, factory_model_projection::CredentialScope,
    factory_model_reasoning, factory_projects, factory_request_gate, factory_session_model_policy,
    native_json,
};
use crate::catalog_environment::CatalogState;

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
const NULL_BODY_MESSAGE: &str = "Cannot read properties of null (reading 'sessionId')";
const INVALID_JSON_MESSAGE: &str = "Invalid JSON body";
const BAD_ATTACHMENTS_MESSAGE: &str = "value must be 'auto', true, or false";
const MEMORY_SETTINGS_MESSAGE: &str =
    mastra_memory::om::config_routes::MEMORY_SETTINGS_UNAVAILABLE_MESSAGE;

fn project_scope(project: &Value) -> CredentialScope {
    if project["project"]["modelScope"] == "user" {
        CredentialScope::User
    } else {
        CredentialScope::Org
    }
}

fn projected_models(input: projection::ProjectionInput) -> Option<Vec<Value>> {
    let reasoning = factory_model_reasoning::ReasoningRegistry::pinned().ok()?;
    projection::project_catalog(input, &reasoning).ok()
}

fn custom_provider_facts(
    providers: Vec<super::factory_catalog_custom_reads::ProviderInfo>,
    scopes: &[CredentialScope],
) -> Vec<projection::CustomProviderModels> {
    providers
        .into_iter()
        .filter_map(|provider| {
            let scope = scopes.contains(&provider.scope).then_some(provider.scope)?;
            let models = provider
                .models
                .into_iter()
                .filter_map(|model| match model {
                    Value::String(id) => Some(id),
                    _ => None,
                })
                .collect();
            Some(projection::CustomProviderModels {
                provider_id: provider.id,
                user_id: (scope == CredentialScope::User).then(|| LOCAL.to_owned()),
                models,
            })
        })
        .collect()
}

fn memory_settings_unavailable() -> Response {
    native_json(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({"error":"memory_settings_unavailable", "message":MEMORY_SETTINGS_MESSAGE}),
        &axum::http::HeaderMap::new(),
    )
}

#[tracing::instrument(skip_all)]
pub(super) async fn handle(
    Extension(domain): Extension<Arc<CustomProviders>>,
    Extension(projects): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<super::factory_mastra_api_agent_controller::Registry>>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let local = factory_request_gate::local_request(&request);
    let (_, body) = request.into_parts();
    let body = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": INVALID_JSON_MESSAGE}),
                &headers,
            );
        }
    };
    let raw = String::from_utf8_lossy(&body);
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw.as_ref());
    let parsed = match serde_json::from_str::<Value>(raw) {
        Ok(value) => value,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": INVALID_JSON_MESSAGE}),
                &headers,
            );
        }
    };
    if parsed.is_null() {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"internal_error", "message":NULL_BODY_MESSAGE}),
            &headers,
        );
    }
    let fields = parsed.as_object();
    let attachments_value = fields
        .and_then(|f| f.get("value"))
        .filter(|value| value.is_boolean() || value.as_str() == Some("auto"))
        .cloned();
    let attachments_value = match attachments_value {
        Some(value) => value,
        None => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": BAD_ATTACHMENTS_MESSAGE}),
                &headers,
            );
        }
    };

    if !local {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }

    let text = |key: &str| fields.and_then(|f| f.get(key)).and_then(Value::as_str);
    let factory_id = text("factoryId").filter(|id| !id.is_empty());
    let resource = text("resourceId").unwrap_or("");
    let thread = text("threadId").unwrap_or("");
    let session = text("sessionId").unwrap_or(resource);
    let session_requested = fields.is_some_and(|f| {
        f.contains_key("resourceId") || f.contains_key("threadId") || f.contains_key("sessionId")
    });

    let mut factory_default: Option<String> = None;
    let mut session_owner: Option<String> = None;
    let mut session_current: Option<String> = None;
    let mut session_default_model: Option<String> = None;
    let scopes: Vec<CredentialScope>;

    if session_requested {
        if resource.is_empty() || thread.is_empty() || session.is_empty() {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"invalid_session_context"}),
                &headers,
            );
        }
        let address = factory_session_model_policy::Address {
            resource,
            thread,
            session,
        };
        let policy = match factory_session_model_policy::resolve(
            &projects.pool,
            LOCAL,
            address,
            projects.integrations,
        )
        .await
        {
            Ok(Some(policy)) => policy,
            Ok(None) => {
                return native_json(
                    StatusCode::FORBIDDEN,
                    json!({"error":"session_model_policy_unavailable"}),
                    &headers,
                );
            }
            Err(error) => {
                tracing::warn!(%error, "session model policy lookup failed");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"model_catalog_unavailable"}),
                    &headers,
                );
            }
        };
        session_owner = Some(policy.owner().to_owned());
        session_default_model = policy.default_model_id().map(str::to_owned);
        scopes = vec![match policy.scope() {
            mastra_contracts::model_selection::CredentialScope::Factory => CredentialScope::Org,
            mastra_contracts::model_selection::CredentialScope::User => CredentialScope::User,
        }];
        let metadata = registry
            .model_metadata(&projects.pool, address)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "session model metadata lookup failed");
                native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"model_catalog_unavailable"}),
                    &headers,
                )
            })
            .ok()
            .flatten();
        session_current = metadata
            .as_ref()
            .and_then(|m| m["currentModelId"].as_str())
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
    } else if let Some(factory_id) = factory_id {
        let project = match factory_projects::get(&projects.pool, LOCAL, factory_id).await {
            Ok(Some(project)) => project,
            Ok(None) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":"factory_project_not_found"}),
                    &headers,
                );
            }
            Err(_) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"factory_project_lookup_failed"}),
                    &headers,
                );
            }
        };
        factory_default = project["project"]["defaultModelId"]
            .as_str()
            .map(str::to_owned);
        scopes = vec![project_scope(&project)];
    } else {
        scopes = vec![CredentialScope::User, CredentialScope::Org];
    }

    let user = session_owner.clone().unwrap_or_else(|| LOCAL.to_owned());
    let row_user = factory_id
        .map(|id| format!("factory-project:{id}"))
        .unwrap_or_else(|| user.clone());

    if projects.catalog_state == CatalogState::GatewayV2NoKey {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Missing MASTRA_GATEWAY_API_KEY environment variable"}),
            &headers,
        );
    }
    if projects.native_features
        && !projects.cold_model_catalog
        && !projects.catalog_state.serves_models()
    {
        return super::factory_model_catalog::unavailable(&headers);
    }

    let scope_single = if scopes.len() == 1 {
        Some(scopes[0])
    } else {
        None
    };
    let (credentials, custom_providers) = match domain.model_catalog_data(&user, scope_single).await
    {
        Ok(data) => data,
        Err(_) => {
            return native_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error":"model_catalog_unavailable"}),
                &headers,
            );
        }
    };

    let mut provider_access = runtime::unavailable_default_provider_access();
    let gateway_access = if projects.catalog_state == CatalogState::GatewayKey {
        projection::AccessLevel::Level(projection::AccessName::Apikey)
    } else {
        credentials.access_for("mastra-gateway", &scopes)
    };
    provider_access.push(projection::ProviderAccess {
        provider: "mastra".to_owned(),
        access: gateway_access,
    });

    let models = match runtime::build_projection_input(
        runtime::CatalogProfile::TenantFallbackV1,
        runtime::ProjectionFacts {
            provider_access,
            tenant_credentials: Some(
                credentials
                    .grants
                    .into_iter()
                    .filter(|grant| scopes.contains(&grant.scope))
                    .collect(),
            ),
            custom_providers: custom_provider_facts(custom_providers, &scopes),
        },
    )
    .ok()
    .and_then(projected_models)
    {
        Some(models) => models,
        None => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"model_catalog_unavailable"}),
                &headers,
            );
        }
    };

    let patch =
        serde_json::Map::from_iter([("observeAttachments".to_owned(), attachments_value.clone())]);
    if mastra_pg::memory_settings::patch_record(&projects.pool, LOCAL, &row_user, &patch)
        .await
        .is_err()
    {
        return memory_settings_unavailable();
    }
    let record =
        match mastra_pg::memory_settings::get_record(&projects.pool, LOCAL, &row_user).await {
            Ok(record) => record,
            Err(_) => return memory_settings_unavailable(),
        };

    let (current, source) = if session_requested {
        match session_current {
            Some(id) => (Some(id), "live-session"),
            None => (session_default_model, "configured-default"),
        }
    } else if factory_id.is_some() {
        (factory_default, "configured-default")
    } else {
        let defaults = match super::factory_personal_models::get(&projects.pool, LOCAL, &user).await
        {
            Ok(defaults) => defaults,
            Err(_) => return memory_settings_unavailable(),
        };
        (defaults.model_id, "configured-default")
    };

    let mut available: std::collections::HashSet<String> = models
        .iter()
        .filter(|model| model["hasApiKey"] == true)
        .filter_map(|model| model["provider"].as_str().map(str::to_owned))
        .collect();
    if available.contains("mastra") || crate::catalog_environment::server_gateway_key() {
        available.insert("mastra-gateway".to_owned());
    }

    let config = mastra_memory::om::config::read_stored_om_config(
        &mastra_memory::om::config::StoredOmRecord::from_json(record.as_ref()),
        current.as_deref(),
        source,
        &available,
    );
    native_json(
        StatusCode::OK,
        json!({"ok": true, "config": config}),
        &headers,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        body::Body,
        http::{Method, StatusCode, header},
    };
    use replay_db_rs::{ReplayDb, ToolPaths};
    use std::error::Error;
    use tokio::sync::{Notify, watch};
    use tower::ServiceExt;

    const PUT_PATH: &str = "/web/config/om/observe-attachments";
    const FACTORY_ID: &str = "7d0f0000-0000-4000-8000-000000000002";
    const MISSING_FACTORY_ID: &str = "8d0f0000-0000-4000-8000-000000000009";

    async fn put(
        router: &Router,
        body: Option<Value>,
        origin: &str,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let request = axum::http::Request::builder()
            .method(Method::PUT)
            .uri(PUT_PATH)
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))?;
        let response = router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 65_536).await?;
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((status, json))
    }

    async fn attachments_row(
        pool: &sqlx::PgPool,
        user: &str,
    ) -> Result<Option<Value>, Box<dyn Error>> {
        mastra_pg::memory_settings::get_record(pool, LOCAL, user)
            .await
            .map_err(|e| -> Box<dyn Error> {
                format!("memory_settings get_record failed: {e}").into()
            })
    }

    #[tokio::test]
    async fn observe_attachments_roundtrip_local_and_factory_isolation()
    -> Result<(), Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage =
            crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        let custom_providers = Arc::new(crate::units::CustomProviders::new(
            storage.pool.clone(),
            storage.sandbox_env_key.clone(),
            false,
        ));
        let (_stop, shutdown) = watch::channel(false);
        let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), shutdown);
        let router = crate::units::router(
            storage.clone(),
            Arc::default(),
            Arc::new(Notify::new()),
            crate::units::Original::Disabled,
            runtime,
        )
        .layer(axum::Extension(Arc::clone(&custom_providers)));

        // Local configured-default user: false, true, "auto" all round-trip.
        for value in [json!(false), json!(true), json!("auto")] {
            let (status, body) = put(
                &router,
                Some(json!({"value": value.clone()})),
                "http://localhost",
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["ok"], json!(true));
            assert_eq!(body["config"]["observeAttachments"], value);
            let row = attachments_row(&storage.pool, LOCAL).await?;
            assert_eq!(
                row.as_ref().and_then(|r| r.get("observeAttachments")),
                Some(&value),
                "local row should reflect the written value"
            );
        }

        // Explicit Factory policy: row isolated under factory-project:{id}, local row untouched.
        sqlx::query(
            "INSERT INTO factory_projects
                (id, org_id, created_by, name, default_model_id, model_scope, created_at, updated_at)
             VALUES ($1::uuid, 'local', 'om-tester', 'OM Attachment Fixture',
                     'anthropic/claude-sonnet-4', 'org', now(), now())
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(FACTORY_ID)
        .execute(&storage.pool)
        .await?;
        let (status, body) = put(
            &router,
            Some(json!({"value": true, "factoryId": FACTORY_ID})),
            "http://localhost",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let factory_row =
            attachments_row(&storage.pool, &format!("factory-project:{FACTORY_ID}")).await?;
        assert_eq!(
            factory_row
                .as_ref()
                .and_then(|r| r.get("observeAttachments")),
            Some(&json!(true)),
            "factory project row should carry the written value"
        );
        let local_row = attachments_row(&storage.pool, LOCAL).await?;
        assert_eq!(
            local_row.as_ref().and_then(|r| r.get("observeAttachments")),
            Some(&json!("auto")),
            "local row must not be mutated by a factory-scoped write"
        );

        // Missing factory project fails closed with 404, no row written.
        let (status, body) = put(
            &router,
            Some(json!({"value": true, "factoryId": MISSING_FACTORY_ID})),
            "http://localhost",
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["error"], json!("factory_project_not_found"));
        assert!(
            attachments_row(
                &storage.pool,
                &format!("factory-project:{MISSING_FACTORY_ID}")
            )
            .await?
            .is_none(),
            "missing factory project must not create a settings row"
        );

        // Invalid values reject without writing.
        for bad in [json!("on"), json!(1), Value::Null, json!({})] {
            let (status, body) = put(
                &router,
                Some(json!({"value": bad.clone()})),
                "http://localhost",
            )
            .await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(body["error"], json!("value must be 'auto', true, or false"));
        }
        let local_after_invalid = attachments_row(&storage.pool, LOCAL).await?;
        assert_eq!(
            local_after_invalid
                .as_ref()
                .and_then(|r| r.get("observeAttachments")),
            Some(&json!("auto")),
            "invalid values must leave the stored value unchanged"
        );

        // Null body reproduces the pinned TypeError-shaped 500.
        let (status, body) = put(&router, Some(Value::Null), "http://localhost").await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(body["error"], json!("internal_error"));
        assert_eq!(
            body["message"],
            json!("Cannot read properties of null (reading 'sessionId')")
        );

        // Malformed JSON body rejects with 400.
        let request = axum::http::Request::builder()
            .method(Method::PUT)
            .uri(PUT_PATH)
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, "http://localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{not json"))?;
        let response = router.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        // Non-loopback origin is rejected by the request gate before the handler.
        let (status, body) = put(
            &router,
            Some(json!({"value": true})),
            "http://evil.example.com",
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
        assert_eq!(body["error"], json!("unauthorized"));

        Ok(())
    }
}
