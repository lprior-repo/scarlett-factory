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
    hono_decode_component,
    session_reads::{
        ProjectScope, bound_thread_for_request, guarded_session_resource_for_request,
        reaches_resource_for_create_for_request,
    },
};

const THREADS_SQL: &str = r#"
    SELECT DISTINCT "resourceId"
    FROM scarlett_threads
    WHERE "resourceId" IS NOT NULL
      AND metadata->'forkedSubagent' IS DISTINCT FROM 'true'::jsonb
"#;

const THREADS_SCOPED_SQL: &str = r#"
    SELECT DISTINCT t."resourceId"
    FROM scarlett_threads t
    WHERE t."resourceId" IS NOT NULL
      AND t.metadata->'forkedSubagent' IS DISTINCT FROM 'true'::jsonb
      AND ((t.org_id = $1 AND t.project_id = $2) OR (t.org_id IS NULL AND EXISTS (
        SELECT 1 FROM source_control_sessions s
        LEFT JOIN factory_project_repositories pr ON pr.id = s.project_repository_id::uuid
        LEFT JOIN factory_project_source_control_connections c
            ON c.id = pr.connection_id::uuid
        WHERE s.session_id = t.id AND s.org_id = $1
            AND COALESCE(s.factory_project_id, c.factory_project_id)::uuid = $2)))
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
    scope: Option<&ProjectScope>,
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
    let resource = match guarded_session_resource_for_request(
        &storage.pool,
        &session_id,
        integrations,
        live_resource.as_deref(),
        scope,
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
    match bound_thread_for_request(&storage.pool, &session_id, &resource, live_thread, scope).await
    {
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
    match list_reachable_resource_ids(&storage.pool, integrations, &resource, scope).await {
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
    scope: Option<&ProjectScope>,
) -> Result<Vec<String>, ReadError> {
    let mut connection = pool.acquire().await?;
    let candidates = match scope {
        Some(scope) => {
            sqlx::query_scalar::<_, String>(THREADS_SCOPED_SQL)
                .bind(scope.org_id())
                .bind(scope.project_id())
                .fetch_all(&mut *connection)
                .await?
        }
        None => {
            sqlx::query_scalar::<_, String>(THREADS_SQL)
                .fetch_all(&mut *connection)
                .await?
        }
    };
    let mut reachable = BTreeSet::new();
    reachable.insert(session_resource.to_owned());
    for resource_id in candidates {
        if reaches_resource_for_create_for_request(
            &mut connection,
            &resource_id,
            integrations,
            scope,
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
    use super::*;
    use crate::units::observability_traces::delta_tests::{fixture, router_for};
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Method, header},
    };
    use serde_json::Value;
    use tower::ServiceExt as _;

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
            "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Historical resource', now(), now())",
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
        sqlx::query("DELETE FROM projects WHERE id = $1::uuid")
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
        assert!(
            historical_thread,
            "project deletion must preserve historical threads"
        );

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
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(path)
            .header("origin", "http://localhost")
            .header(header::HOST, "localhost")
            .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001");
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
        (
            status,
            serde_json::from_slice(&bytes).expect("json response"),
        )
    }
}
