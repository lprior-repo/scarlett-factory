use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::{
    Original, ProjectReads, Registry, controller_not_found, native_json, original,
    plain_loopback_request, session_not_started,
};
use crate::units::{
    factory_session_reads::{guarded_session_resource_with_live, reaches_resource},
    hono_decode_component,
};

const THREAD_RESOURCE_SQL: &str =
    r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1 AND "resourceId" IS NOT NULL"#;

const OWN_THREAD_SQL: &str = r#"SELECT id FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#;

const LATEST_THREAD_SQL: &str = r#"SELECT id FROM mastra_threads WHERE "resourceId" = $1
    AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
    ORDER BY "updatedAt" DESC, id DESC LIMIT 1"#;

const THREADS_SQL: &str = r#"SELECT "resourceId" AS resource_id, metadata->'forkedSubagent' AS forked FROM mastra_threads"#;

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

pub(super) async fn handle(
    original_state: Original,
    storage: &ProjectReads,
    registry: &Registry,
    live_thread: Option<String>,
    controller_id: &str,
    session_id: &str,
    request: Request,
) -> Response {
    if !matches!(original_state, Original::Disabled) {
        return original::proxy(State(original_state), request).await;
    }
    let headers = request.headers().clone();
    if !plain_loopback_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }
    let controller_id = hono_decode_component(controller_id);
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            &headers,
        );
    }
    let session_id = hono_decode_component(session_id);
    let live_resource = registry.resource_for(&session_id).await;
    let integrations = integrations(storage);
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        integrations,
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(resource)) => resource,
        Ok(None) => return denied(&storage.pool, &session_id, integrations, &headers).await,
        Err(error) => return failed(error.into(), &headers),
    };
    match bound_thread(&storage.pool, &session_id, &resource, live_thread).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                &headers,
            );
        }
        Err(error) => return failed(error, &headers),
    }
    match list_threads(&storage.pool).await {
        Ok(threads) => native_json(
            StatusCode::OK,
            json!({"resourceIds": list_resource_ids(&threads)}),
            &headers,
        ),
        Err(error) => failed(error, &headers),
    }
}

async fn bound_thread(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
    live_thread: Option<String>,
) -> Result<Option<String>, ReadError> {
    if let Some(thread) = live_thread {
        return Ok(Some(thread));
    }
    let own = sqlx::query_scalar::<_, Option<String>>(OWN_THREAD_SQL)
        .bind(session_id)
        .bind(resource)
        .fetch_optional(pool)
        .await?
        .flatten();
    if own.is_some() {
        return Ok(Some(session_id.to_owned()));
    }
    let latest = sqlx::query_scalar::<_, Option<String>>(LATEST_THREAD_SQL)
        .bind(resource)
        .fetch_optional(pool)
        .await?
        .flatten();
    Ok(latest)
}

async fn list_threads(pool: &PgPool) -> Result<Vec<(String, Value)>, ReadError> {
    let rows = sqlx::query(THREADS_SQL).fetch_all(pool).await?;
    let mut threads = Vec::with_capacity(rows.len());
    for row in rows {
        let resource_id: String = row.try_get("resource_id")?;
        let forked: Option<Value> = row.try_get("forked")?;
        threads.push((resource_id, forked.unwrap_or(Value::Null)));
    }
    Ok(threads)
}

fn list_resource_ids(threads: &[(String, Value)]) -> Vec<String> {
    let mut ids = std::collections::BTreeSet::new();
    for (resource_id, forked) in threads {
        if forked.as_bool() != Some(true) {
            ids.insert(resource_id.clone());
        }
    }
    ids.into_iter().collect()
}

async fn denied(
    pool: &PgPool,
    session_id: &str,
    integrations: &'static [&'static str],
    headers: &HeaderMap,
) -> Response {
    let thread_resource = match sqlx::query_scalar::<_, Option<String>>(THREAD_RESOURCE_SQL)
        .bind(session_id)
        .fetch_optional(pool)
        .await
    {
        Ok(row) => row.flatten(),
        Err(error) => return failed(error.into(), headers),
    };
    let reachable = match thread_resource {
        Some(resource) => match reaches_resource(pool, &resource, integrations).await {
            Ok(reachable) => reachable,
            Err(error) => return failed(error.into(), headers),
        },
        None => false,
    };
    if reachable {
        return native_json(
            StatusCode::NOT_FOUND,
            session_not_started(session_id),
            headers,
        );
    }
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Session not found"}),
        headers,
    )
}

fn integrations(storage: &ProjectReads) -> &'static [&'static str] {
    if storage.integrations.contains(&"gitlab") {
        &["github", "gitlab"][..]
    } else {
        &["github"][..]
    }
}

fn failed(error: ReadError, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller session resource listing failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error reading controller session resources"}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Method;

    const PIN: &[u8] = include_bytes!("rust-controller-resource-view-glm-original.json");

    fn pin() -> Value {
        serde_json::from_slice(PIN).expect("pin parses")
    }

    fn requests() -> Vec<Value> {
        pin()["requests"].as_array().expect("requests").clone()
    }

    fn registry() -> Registry {
        let (_shutdown, receiver) = tokio::sync::watch::channel(false);
        Registry::new(receiver)
    }

    fn storage() -> ProjectReads {
        ProjectReads {
            pool: sqlx::PgPool::connect_lazy(
                "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
            )
            .expect("lazy pool"),
            split_window: crate::units::SplitWindow::default(),
            integrations: &[],
            session_repository_registered: false,
            version_control_configured: false,
            sessions: std::sync::Arc::new(dev::session_runtime::test_registry()),
            native_features: false,
            mcp_configuration: None,
            absent_integration_status: false,
            cold_session_integrations: None,
            cold_run_queue: false,
            sandbox_env_key: crate::units::SandboxEnvKey::from_config(
                "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
            )
            .expect("synthetic key"),
            cold_model_catalog: false,
            catalog_state: crate::catalog_environment::CatalogState::Unavailable,
            provider_check_client: reqwest::Client::new(),
            gitlab: None,
            github_webhook_secret: String::new(),
            github_app: None,
            gitlab_webhook_secret: String::new(),
            local_factory_settings: false,
            integrations_readiness: crate::units::IntegrationReadiness::new(
                sqlx::PgPool::connect_lazy(
                    "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
                )
                .expect("lazy pool"),
                crate::units::SandboxEnvKey::from_config(
                    "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
                )
                .expect("synthetic key"),
            ),
            run_slots: factory_dispatcher::slots::SlotsLedger::new(),
            dispatch_limits: mastra_contracts::factory_dispatch_policy::DispatchLimits::new(
                Some(8.0),
                Some(2.0),
            ),
        }
    }

    fn listed_threads() -> Vec<(String, Value)> {
        pin()["after"]
            .as_array()
            .expect("after")
            .iter()
            .map(|row| {
                (
                    row["resourceId"].as_str().expect("resourceId").to_owned(),
                    row["forkedSubagent"].clone(),
                )
            })
            .collect()
    }

    #[test]
    fn resource_ids_match_the_pinned_listing() {
        let ids = list_resource_ids(&listed_threads());
        let rows = requests();
        let row = rows
            .iter()
            .find(|row| row["name"] == "resources_cold")
            .expect("pinned case");
        let expected = Value::Array(ids.into_iter().map(Value::String).collect());
        assert_eq!(expected, row["body"]["resourceIds"]);
    }

    async fn replay(controller_id: &str, session_id: &str, origin: Option<&str>) -> (u64, Value) {
        let uri = format!(
            "http://127.0.0.1:4127/api/agent-controller/{controller_id}/sessions/{session_id}/resources"
        );
        let mut builder = Request::builder().method(Method::GET).uri(uri.as_str());
        if let Some(origin) = origin {
            builder = builder.header("origin", origin);
        }
        let request = builder.body(Body::empty()).expect("request builds");
        let response = handle(
            Original::Disabled,
            &storage(),
            &registry(),
            None,
            controller_id,
            session_id,
            request,
        )
        .await;
        let status = u64::from(response.status().as_u16());
        let bytes = to_bytes(response.into_body(), 1_048_576)
            .await
            .expect("body reads");
        let value = serde_json::from_slice(&bytes).expect("json body");
        (status, value)
    }

    #[tokio::test]
    async fn failures_match_the_pinned_resource_view() {
        let rows = requests();
        let cases = [
            (
                "resources_unknown_controller",
                "unknown",
                "res-view-cold",
                None,
            ),
            (
                "resources_bad_origin",
                "code",
                "res-view-cold",
                Some("http://evil.example"),
            ),
        ];
        for (name, controller_id, session_id, origin) in cases {
            let row = rows
                .iter()
                .find(|row| row["name"] == name)
                .expect("pinned case");
            let (status, value) = replay(controller_id, session_id, origin).await;
            assert_eq!(status, row["status"].as_u64().expect("status"), "{name}");
            assert_eq!(value, row["body"], "{name}");
        }
    }
}
