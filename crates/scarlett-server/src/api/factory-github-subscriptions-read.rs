use axum::Extension;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};

use super::super::ProjectReads;
use super::super::factory_request_auth::resolve_request_auth;
use super::{internal_error, native_json};

const BY_SESSION_SQL: &str = "SELECT id::text, status, data, updated_at \
    FROM integration_subscriptions \
    WHERE integration_id = 'github' AND org_id = $1 AND session_id = $2 AND thread_id = $3 \
    ORDER BY created_at ASC";
const BY_RESOURCE_SQL: &str = "SELECT id::text, status, data, updated_at \
    FROM integration_subscriptions \
    WHERE integration_id = 'github' AND org_id = $1 \
      AND resource_id = $2 AND thread_id = $3 \
    ORDER BY created_at ASC";

#[derive(FromRow)]
struct SubscriptionRow {
    id: String,
    status: String,
    data: sqlx::types::Json<SubscriptionData>,
    updated_at: chrono::DateTime<Utc>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubscriptionData {
    repository_slug: String,
    change_request_id: String,
}

pub(in crate::units) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    let Some(target) = subscription_query(&request) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"sessionId (or resourceId) and threadId are required"}),
            request.headers(),
        );
    };
    let rows = match list_subscriptions(&storage.pool, &auth.org_id, &target).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, "GitHub subscription list failed");
            return internal_error(request.headers());
        }
    };
    native_json(
        StatusCode::OK,
        json!({"subscriptions": rows}),
        request.headers(),
    )
}

enum SubscriptionTarget {
    Session(String, String),
    Resource(String, String),
}

fn subscription_query(request: &Request) -> Option<SubscriptionTarget> {
    let query = request.uri().query().map_or("", |query| query);
    let pairs = form_urlencoded::parse(query.as_bytes());
    let mut session_id = None;
    let mut resource_id = None;
    let mut thread_id = None;
    pairs.for_each(|(key, value)| match key.as_ref() {
        "sessionId" if session_id.is_none() => session_id = Some(value.into_owned()),
        "resourceId" if resource_id.is_none() => resource_id = Some(value.into_owned()),
        "threadId" if thread_id.is_none() => thread_id = Some(value.into_owned()),
        _ => {}
    });
    let thread_id = thread_id.filter(|value| !value.is_empty())?;
    session_id
        .filter(|value| !value.is_empty())
        .map(|session| SubscriptionTarget::Session(session, thread_id.clone()))
        .or_else(|| {
            resource_id
                .filter(|value| !value.is_empty())
                .map(|resource| SubscriptionTarget::Resource(resource, thread_id))
        })
}

async fn list_subscriptions(
    pool: &PgPool,
    org_id: &str,
    target: &SubscriptionTarget,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = match target {
        SubscriptionTarget::Session(session, thread) => {
            fetch_rows(pool, BY_SESSION_SQL, org_id, session, thread).await?
        }
        SubscriptionTarget::Resource(resource, thread) => {
            let direct = fetch_rows(pool, BY_RESOURCE_SQL, org_id, resource, thread).await?;
            if direct.is_empty() {
                fetch_rows(pool, BY_SESSION_SQL, org_id, resource, thread).await?
            } else {
                direct
            }
        }
    };
    Ok(rows.into_iter().map(project).collect())
}

async fn fetch_rows(
    pool: &PgPool,
    query: &str,
    org: &str,
    target: &str,
    thread: &str,
) -> Result<Vec<SubscriptionRow>, sqlx::Error> {
    sqlx::query_as(query)
        .bind(org)
        .bind(target)
        .bind(thread)
        .fetch_all(pool)
        .await
}

fn project(row: SubscriptionRow) -> Value {
    let SubscriptionData {
        repository_slug,
        change_request_id,
    } = row.data.0;
    json!({
        "id": row.id,
        "repoFullName": repository_slug,
        "pullRequestNumber": change_request_id.parse::<u64>().ok(),
        "status": row.status,
        "updatedAt": row.updated_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        "url": format!("https://github.com/{repository_slug}/pull/{change_request_id}")
    })
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request as HttpRequest;

    use super::*;
    use replay_db_rs::{ReplayDb, ToolPaths};

    #[test]
    fn query_requires_thread_and_prefers_session_id() {
        let request = HttpRequest::builder()
            .uri("/web/github/subscriptions?resourceId=resource&sessionId=session&threadId=thread")
            .body(Body::empty());
        let target = request
            .ok()
            .and_then(|request| subscription_query(&request));
        assert!(
            matches!(target, Some(SubscriptionTarget::Session(session, thread)) if session == "session" && thread == "thread")
        );
    }

    #[test]
    fn query_supports_resource_fallback_and_rejects_missing_values() {
        let resource = HttpRequest::builder()
            .uri("/web/github/subscriptions?resourceId=resource&threadId=thread")
            .body(Body::empty());
        let missing = HttpRequest::builder()
            .uri("/web/github/subscriptions?resourceId=resource")
            .body(Body::empty());
        assert!(
            matches!(resource.ok().and_then(|request| subscription_query(&request)), Some(SubscriptionTarget::Resource(resource, thread)) if resource == "resource" && thread == "thread")
        );
        assert!(
            missing
                .ok()
                .is_some_and(|request| subscription_query(&request).is_none())
        );
    }

    #[tokio::test]
    async fn subscriptions_match_only_the_requested_org_integration_and_thread()
    -> Result<(), Box<dyn std::error::Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        sqlx::query("INSERT INTO integration_subscriptions \
            (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, data, created_at, updated_at) \
            SELECT gen_random_uuid(), integration, org, 'change-request:1:2:' || number, sess, resource, thread, 'open', \
                jsonb_build_object('repositorySlug','octo/widgets','changeRequestId', number), \
                '2023-11-14T22:13:20Z'::timestamptz, '2023-11-14T22:13:20Z'::timestamptz \
            FROM (VALUES ('github','local','session','resource','thread','23'), \
                ('github','local','resource','fallback-only','thread','24'), \
                ('github','local','session','resource','different-thread','25'), \
                ('github','foreign','session','resource','thread','26'), \
                ('gitlab','local','session','resource','thread','27')) v(integration,org,sess,resource,thread,number)")
            .execute(&pool).await?;
        let mut storage =
            crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
                &db.url(),
            );
        storage.integrations = &["github"];
        let (_stop, stopped) = tokio::sync::watch::channel(false);
        let router = super::super::router(
            storage,
            std::sync::Arc::default(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
            crate::units::Original::Disabled,
            crate::units::DispatchRuntime::new(pool.clone(), stopped),
        );
        for (query, expected) in [
            ("sessionId=session&threadId=thread", StatusCode::OK),
            ("resourceId=resource&threadId=thread", StatusCode::OK),
            ("sessionId=session", StatusCode::BAD_REQUEST),
        ] {
            let request = Request::builder()
                .uri(format!("/web/github/subscriptions?{query}"))
                .header("origin", "http://localhost")
                .header("host", "localhost")
                .body(axum::body::Body::empty())?;
            let response = tower::ServiceExt::oneshot(router.clone(), request).await?;
            assert_eq!(response.status(), expected);
            let payload: Value =
                serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 65_536).await?)?;
            if expected == StatusCode::OK {
                assert_eq!(payload["subscriptions"].as_array().map(Vec::len), Some(1));
                assert_eq!(payload["subscriptions"][0]["pullRequestNumber"], 23);
            } else {
                assert_eq!(
                    payload["error"],
                    "sessionId (or resourceId) and threadId are required"
                );
            }
        }
        let direct = list_subscriptions(
            &pool,
            "local",
            &SubscriptionTarget::Resource("resource".into(), "thread".into()),
        )
        .await?;
        let session = list_subscriptions(
            &pool,
            "local",
            &SubscriptionTarget::Session("session".into(), "thread".into()),
        )
        .await?;
        let [row] = session.as_slice() else {
            return Err("expected exactly one scoped subscription".into());
        };
        assert_eq!(direct, session);
        assert_eq!(row["repoFullName"], "octo/widgets");
        assert_eq!(row["pullRequestNumber"], 23);
        assert_eq!(row["status"], "open");
        assert_eq!(row["updatedAt"], "2023-11-14T22:13:20.000Z");
        assert_eq!(row["url"], "https://github.com/octo/widgets/pull/23");
        sqlx::query("DELETE FROM integration_subscriptions WHERE data->>'changeRequestId' = '23'")
            .execute(&pool)
            .await?;
        let fallback = list_subscriptions(
            &pool,
            "local",
            &SubscriptionTarget::Resource("resource".into(), "thread".into()),
        )
        .await?;
        let [row] = fallback.as_slice() else {
            return Err("expected exactly one fallback subscription".into());
        };
        assert_eq!(row["url"], "https://github.com/octo/widgets/pull/24");
        pool.close().await;
        db.stop().await?;
        Ok(())
    }
}
