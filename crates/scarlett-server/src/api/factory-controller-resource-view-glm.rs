use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::json;
use sqlx::PgPool;
use std::collections::BTreeSet;

use super::{
    ProjectReads, Registry, controller_not_found, native_json, plain_loopback_request,
    session_not_started,
};
use crate::units::{
    factory_session_reads::{bound_thread, guarded_session_resource_with_live},
    hono_decode_component,
};

const THREADS_SQL: &str = r#"
    SELECT DISTINCT "resourceId"
    FROM scarlett_threads
    WHERE "resourceId" IS NOT NULL
      AND metadata->'forkedSubagent' IS DISTINCT FROM 'true'::jsonb
"#;

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

pub(super) async fn handle(
    storage: &ProjectReads,
    registry: &Registry,
    live_thread: Option<String>,
    controller_id: &str,
    session_id: &str,
    request: Request,
) -> Response {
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
    let integrations = storage.integrations;
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        integrations,
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(resource)) => resource,
        Ok(None) => {
            return super::denied_session(
                &storage.pool,
                &session_id,
                integrations,
                &headers,
                failed,
            )
            .await;
        }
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
        Err(error) => return failed(error.into(), &headers),
    }
    match list_reachable_resource_ids(&storage.pool, integrations, &resource).await {
        Ok(resource_ids) => native_json(
            StatusCode::OK,
            json!({"resourceIds": resource_ids}),
            &headers,
        ),
        Err(error) => failed(error, &headers),
    }
}

async fn list_reachable_resource_ids(
    pool: &PgPool,
    integrations: &[&str],
    session_resource: &str,
) -> Result<Vec<String>, ReadError> {
    let mut connection = pool.acquire().await?;
    let candidates = sqlx::query_scalar::<_, String>(THREADS_SQL)
        .fetch_all(&mut *connection)
        .await?;
    let mut reachable = BTreeSet::new();
    reachable.insert(session_resource.to_owned());
    for resource_id in candidates {
        if crate::units::factory_session_reads::reaches_resource_on(
            &mut connection,
            &resource_id,
            integrations,
        )
        .await?
        {
            reachable.insert(resource_id);
        }
    }
    Ok(reachable.into_iter().collect())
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
    use super::super::test_support::{registry, storage};
    use super::*;
    use crate::units::observability_traces::delta_tests::{fixture, router_for};
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Method, header},
    };
    use serde_json::Value;
    use tower::ServiceExt as _;

    const PIN: &[u8] =
        include_bytes!("../../../../rust/parity/rust-controller-resource-view-glm-original.json");

    fn pin() -> Value {
        serde_json::from_slice(PIN).expect("pin parses")
    }

    fn requests() -> Vec<Value> {
        pin()["requests"].as_array().expect("requests").clone()
    }

    #[tokio::test]
    async fn unreachable_uuid_resource_ids_are_not_exposed() {
        let fx = fixture().await.expect("fixture");
        let router = router_for(&fx).await.expect("router");
        let session_id = "resource-view-scope-session";
        let (status, started) = send(
            &router,
            Method::POST,
            "/api/agent-controller/code/sessions",
            Some(json!({
                "sessionId": session_id,
                "resourceId": "local",
                "threadId": "resource-view-scope-thread",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{started}");
        let orphaned_resource = "00000000-0000-4000-8000-00000000c102";
        sqlx::query(
            "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Historical resource', now(), now())",
        )
        .bind(orphaned_resource)
        .execute(&fx.pool)
        .await
        .expect("insert resource project");
        sqlx::query(
            r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ") VALUES ('resource-view-unreachable', $1, 'Unreachable', '{}'::jsonb, now(), now(), now(), now())"#,
        )
        .bind(orphaned_resource)
        .execute(&fx.pool)
        .await
        .expect("insert project resource thread");
        sqlx::query("DELETE FROM factory_projects WHERE id = $1::uuid")
            .bind(orphaned_resource)
            .execute(&fx.pool)
            .await
            .expect("remove resource project");
        let historical_thread: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM scarlett_threads WHERE id = 'resource-view-unreachable')",
        )
        .fetch_one(&fx.pool)
        .await
        .expect("read historical thread");
        assert!(historical_thread, "project deletion must preserve historical threads");

        let (status, body) = send(
            &router,
            Method::GET,
            &format!("/api/agent-controller/code/sessions/{session_id}/resources"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"resourceIds":["local"]}));
    }

    async fn send(
        router: &Router,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "localhost");
        let body = match body {
            Some(value) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(&value).expect("serialize request"))
            }
            None => Body::empty(),
        };
        let response = router
            .clone()
            .oneshot(request.body(body).expect("build request"))
            .await
            .expect("send request");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1_048_576)
            .await
            .expect("read response");
        (status, serde_json::from_slice(&bytes).expect("json response"))
    }

    #[tokio::test]
    async fn failures_match_the_pinned_resource_view() {
        let rows = requests();
        let cases = [
            ("resources_unknown_controller", "unknown", "res-view-cold", None),
            ("resources_bad_origin", "code", "res-view-cold", Some("http://evil.example")),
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
}
