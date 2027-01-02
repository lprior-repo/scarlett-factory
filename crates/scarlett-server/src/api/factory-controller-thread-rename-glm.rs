use std::sync::Arc;

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgConnection;
#[cfg(test)]
use sqlx::PgPool;

use super::lifecycle::{BindOutcome, CreateError};
use super::stream::Events;
use super::{
    ProjectReads, Registry, controller_not_found, json_kind, native_json, session_not_started,
    stream,
};
use crate::units::{
    factory_session_reads::{ProjectScope, guarded_session_resource_for_request},
    hono_decode_component,
};

const RENAME_THREAD_SQL: &str = r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
    UPDATE scarlett_threads SET title = $3,
        metadata = (CASE WHEN jsonb_typeof(metadata) = 'object' THEN metadata ELSE '{}'::jsonb END) || '{"titlePinned":true}'::jsonb,
        "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at FROM stamp WHERE id = $1 AND "resourceId" = $2
    RETURNING id"#;

pub(super) async fn handle(
    storage: &ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    thread_id: &str,
    raw_body: Option<&[u8]>,
    headers: &HeaderMap,
    scope: Option<&ProjectScope>,
) -> Response {
    let session = hono_decode_component(session_id);
    let thread = hono_decode_component(thread_id);
    let resource = match guarded_resource(storage, registry, &session, scope).await {
        Ok(Some(resource)) => resource,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            );
        }
        Err(error) => return failed(error, headers),
    };
    let title = match body_title(raw_body, headers) {
        Ok(title) => title,
        Err(response) => return response,
    };
    let controller = hono_decode_component(controller_id);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    rename_and_publish(
        storage, registry, &session, &thread, &resource, &title, headers, scope,
    )
    .await
}

pub(super) async fn guarded_resource(
    storage: &ProjectReads,
    registry: &Registry,
    session: &str,
    scope: Option<&ProjectScope>,
) -> Result<Option<String>, sqlx::Error> {
    let live_resource = registry.resource_for(session).await;
    guarded_session_resource_for_request(
        &storage.pool,
        session,
        storage.integrations,
        live_resource.as_deref(),
        scope,
    )
    .await
}

async fn rename_and_publish(
    storage: &ProjectReads,
    registry: &Registry,
    session: &str,
    thread: &str,
    resource: &str,
    title: &str,
    headers: &HeaderMap,
    scope: Option<&ProjectScope>,
) -> Response {
    let _transition = registry.transition_guard(session).await;
    match guarded_resource(storage, registry, session, scope).await {
        Ok(Some(current_resource)) if current_resource == resource => {}
        Ok(Some(_)) | Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            );
        }
        Err(error) => return failed(error, headers),
    }
    let mut tx = match storage.pool.begin().await {
        Ok(tx) => tx,
        Err(error) => return failed(error, headers),
    };
    match rename_session_started(registry, &mut tx, session, resource, scope).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(StatusCode::NOT_FOUND, session_not_started(session), headers);
        }
        Err(error) => return failed(error, headers),
    }
    match rename_thread(&mut tx, thread, resource, title, scope).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Thread not found"}),
                headers,
            );
        }
        Err(error) => return failed(error, headers),
    }
    let prepared = match registry
        .prepare_thread_binding_in(storage, session, resource, thread, &mut tx, scope)
        .await
    {
        Ok(prepared) => prepared,
        Err(CreateError::Denied) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            );
        }
        Err(CreateError::Database(error)) => return failed(error, headers),
        Err(error) => {
            tracing::error!(%error, "controller thread rename preflight failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"error renaming controller thread"}),
                headers,
            );
        }
    };
    let thread = thread.to_owned();
    let title = title.to_owned();
    match prepared
        .commit_with(&storage.pool, tx, move |outcome| {
            publish_rename_outcome(outcome, &thread, &title)
        })
        .await
    {
        Ok(()) => native_json(StatusCode::OK, json!({"ok":true}), headers),
        Err(error) => failed(error, headers),
    }
}

fn publish_rename_outcome(outcome: BindOutcome, thread: &str, title: &str) {
    match outcome {
        BindOutcome::Bound { events, .. } => {
            publish_title_updated(events.as_ref(), thread, title);
        }
        BindOutcome::Switched {
            previous, events, ..
        } => {
            if let Some(events) = &events {
                stream::publish_model_events(
                    events,
                    [json!({
                        "type":"thread_changed",
                        "threadId":thread,
                        "previousThreadId":previous
                    })],
                );
            }
            publish_title_updated(events.as_ref(), thread, title);
        }
    }
}

fn publish_title_updated(events: Option<&Arc<Events>>, thread: &str, title: &str) {
    if let Some(events) = events {
        stream::publish_model_events(
            events,
            [json!({"type":"thread_title_updated","threadId":thread,"title":title})],
        );
    }
}

async fn rename_session_started(
    registry: &Registry,
    connection: &mut PgConnection,
    session: &str,
    resource: &str,
    scope: Option<&ProjectScope>,
) -> Result<bool, sqlx::Error> {
    if registry.resource_for(session).await.is_some() {
        return Ok(true);
    }
    let Some(scope) = scope else {
        return sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM scarlett_threads WHERE "resourceId" = $2
                AND (id = $1 OR (metadata @> jsonb_build_object('factorySessionId', $1::text)
                    AND NOT metadata @> '{"forkedSubagent":true}'::jsonb)))"#,
        )
        .bind(session)
        .bind(resource)
        .fetch_one(connection)
        .await;
    };
    let predicate = super::lifecycle::thread_scope_predicate("$3", "$4");
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM scarlett_threads t WHERE t.\"resourceId\" = $2 \
         AND (t.id = $1 OR (t.metadata @> jsonb_build_object('factorySessionId', $1::text) \
             AND NOT t.metadata @> '{{\"forkedSubagent\":true}}'::jsonb)) AND {predicate})"
    );
    sqlx::query_scalar(&sql)
        .bind(session)
        .bind(resource)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_one(connection)
        .await
}

async fn rename_thread(
    connection: &mut PgConnection,
    thread: &str,
    resource: &str,
    title: &str,
    scope: Option<&ProjectScope>,
) -> Result<bool, sqlx::Error> {
    let Some(scope) = scope else {
        let row = sqlx::query_scalar::<_, String>(RENAME_THREAD_SQL)
            .bind(thread)
            .bind(resource)
            .bind(title)
            .fetch_optional(connection)
            .await?;
        return Ok(row.is_some());
    };
    let predicate = super::lifecycle::thread_scope_predicate("$4", "$5");
    let sql = format!(
        "WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at) \
         UPDATE scarlett_threads t SET title = $3, \
         metadata = (CASE WHEN jsonb_typeof(t.metadata) = 'object' THEN t.metadata ELSE '{{}}'::jsonb END) || '{{\"titlePinned\":true}}'::jsonb, \
         \"updatedAt\" = stamp.at AT TIME ZONE 'UTC', \"updatedAtZ\" = stamp.at FROM stamp \
         WHERE t.id = $1 AND t.\"resourceId\" = $2 AND {predicate} \
         RETURNING t.id"
    );
    let row = sqlx::query_scalar::<_, String>(&sql)
        .bind(thread)
        .bind(resource)
        .bind(title)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(connection)
        .await?;
    Ok(row.is_some())
}

fn body_title(raw_body: Option<&[u8]>, headers: &HeaderMap) -> Result<String, Response> {
    let Some(request) = super::thread_create::parse_optional_object(raw_body, headers)? else {
        return Err(invalid_body("root", "object", "undefined", headers));
    };
    match request.get("title") {
        Some(Value::String(title)) => Ok(title.clone()),
        Some(other) => Err(invalid_body("title", "string", json_kind(other), headers)),
        None => Err(invalid_body("title", "string", "undefined", headers)),
    }
}

fn invalid_body(field: &str, expected: &str, received: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":format!("Invalid input: expected {expected}, received {received}")}]}),
        headers,
    )
}

fn failed(error: sqlx::Error, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller thread rename failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error renaming controller thread"}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use super::super::test_support::storage_at;
    use super::*;
    use axum::{
        body::Body,
        extract::State,
        http::{Method, Request, header},
        response::Response,
    };
    use futures_util::StreamExt;
    use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;

    use tokio::time::timeout;
    use uuid::Uuid;

    #[tokio::test]
    #[ignore = "requires the disposable PostgreSQL oracle"]
    async fn rename_does_not_touch_another_projects_thread() {
        super::super::test_support::assert_disposable_database_url(
            "postgres://factory@127.0.0.1:54339/scarlett_test",
        );
        let storage = storage_at(&std::env::var("DATABASE_URL").expect("DATABASE_URL"));
        super::super::test_support::ensure_schema().await;
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, created_at, updated_at)
               VALUES ($1, 'local', 'local', 'Rename isolation', 'factory', now(), now())"#,
        )
        .bind(project)
        .execute(&storage.pool)
        .await
        .expect("seed project");
        let scope = ProjectScope::new("local", project);
        for id in ["rename-isolation-owned", "rename-isolation-foreign"] {
            sqlx::query(
                r#"INSERT INTO scarlett_threads
                   (id,"resourceId",title,metadata,"createdAt","updatedAt",org_id,project_id)
                   VALUES ($1,'local','before','{}',now(),now(),
                           CASE WHEN $1='rename-isolation-owned' THEN 'local' ELSE 'other' END,
                           CASE WHEN $1='rename-isolation-owned' THEN $2 ELSE $3 END)"#,
            )
            .bind(id)
            .bind(project)
            .bind(Uuid::new_v4())
            .execute(&storage.pool)
            .await
            .expect("seed thread");
        }
        let renamed = rename_thread(
            &mut storage.pool.acquire().await.expect("connection"),
            "rename-isolation-foreign",
            "local",
            "after",
            Some(&scope),
        )
        .await
        .expect("scoped rename");
        assert!(!renamed, "foreign project thread must not be renamed");
        let title = sqlx::query_scalar::<_, String>(
            "SELECT title FROM scarlett_threads WHERE id='rename-isolation-foreign'",
        )
        .fetch_one(&storage.pool)
        .await
        .expect("read foreign title");
        assert_eq!(title, "before");
        let owned = rename_thread(
            &mut storage.pool.acquire().await.expect("connection"),
            "rename-isolation-owned",
            "local",
            "after",
            Some(&scope),
        )
        .await
        .expect("scoped rename");
        assert!(owned, "owned project thread must be renamed");
        for id in ["rename-isolation-owned", "rename-isolation-foreign"] {
            sqlx::query("DELETE FROM scarlett_threads WHERE id=$1")
                .bind(id)
                .execute(&storage.pool)
                .await
                .expect("cleanup thread");
        }
        sqlx::query("DELETE FROM factory_projects WHERE id=$1")
            .bind(project)
            .execute(&storage.pool)
            .await
            .expect("cleanup project");
    }
}
