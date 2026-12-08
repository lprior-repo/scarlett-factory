//! Native read path for GitLab merge-request subscriptions on the direct loopback profile.

use axum::Extension;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};

use super::super::factory_request_auth::resolve_request_auth;
use super::super::{Original, ProjectReads};
use super::result::StatusResponse;
use super::subscriptions_result::project_subscriptions;
use super::{error, respond, store_failure};

const LOCAL: &str = "local";
const BY_SESSION_SQL: &str = "SELECT id::text, status, data, updated_at, thread_id \
    FROM integration_subscriptions \
    WHERE integration_id = 'gitlab' AND org_id = $1 AND session_id = $2 \
    ORDER BY created_at ASC";
const BY_RESOURCE_SQL: &str = "SELECT id::text, status, data, updated_at, thread_id \
    FROM integration_subscriptions \
    WHERE integration_id = 'gitlab' AND org_id = $1 \
      AND resource_id = $2 AND thread_id = $3 \
    ORDER BY created_at ASC";

enum SubscriptionTarget {
    Session(String),
    Resource(String),
}

#[derive(FromRow)]
struct SubscriptionRow {
    id: Option<String>,
    status: Option<String>,
    data: Option<Value>,
    updated_at: Option<chrono::DateTime<Utc>>,
    thread_id: Option<String>,
}

pub(in crate::units) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let Some(_gitlab) = storage
        .gitlab
        .as_ref()
        .filter(|_| request.method() == Method::GET || request.method() == Method::HEAD)
    else {
        return crate::units::factory_route_registry::fallback(State(original), request).await;
    };
    if resolve_request_auth(&request).is_err() {
        return respond(
            StatusResponse {
                status: StatusCode::UNAUTHORIZED,
                body: json!({"error": "unauthorized"}),
            },
            request.headers(),
        );
    }
    let Some((target, thread_id)) = subscription_query(&request) else {
        return respond(
            error(
                StatusCode::BAD_REQUEST,
                "sessionId (or resourceId) and threadId are required",
            ),
            request.headers(),
        );
    };
    let rows = match list_subscriptions(&storage.pool, &target, &thread_id).await {
        Ok(rows) => rows,
        Err(store_error) => {
            return respond(
                store_failure("GitLab subscription list", &store_error),
                request.headers(),
            );
        }
    };
    match project_subscriptions(&rows) {
        Ok(body) => respond(
            StatusResponse {
                status: StatusCode::OK,
                body,
            },
            request.headers(),
        ),
        Err(projection_error) => {
            eprintln!("GitLab subscription projection failed: {projection_error}");
            respond(
                StatusResponse {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    body: json!({"error": "internal_error", "message": projection_error}),
                },
                request.headers(),
            )
        }
    }
}

fn subscription_query(request: &Request) -> Option<(SubscriptionTarget, String)> {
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
    let target = session_id
        .filter(|value| !value.is_empty())
        .map(SubscriptionTarget::Session)
        .or_else(|| {
            resource_id
                .filter(|value| !value.is_empty())
                .map(SubscriptionTarget::Resource)
        })?;
    Some((target, thread_id))
}

async fn list_subscriptions(
    pool: &PgPool,
    target: &SubscriptionTarget,
    thread_id: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    match target {
        SubscriptionTarget::Session(session_id) => fetch_session(pool, session_id, thread_id).await,
        SubscriptionTarget::Resource(resource_id) => {
            let resource_rows = fetch_resource(pool, resource_id, thread_id).await?;
            if !resource_rows.is_empty() {
                return Ok(resource_rows);
            }
            fetch_session(pool, resource_id, thread_id).await
        }
    }
}

async fn fetch_session(
    pool: &PgPool,
    session_id: &str,
    thread_id: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_as::<_, SubscriptionRow>(BY_SESSION_SQL)
        .bind(LOCAL)
        .bind(session_id)
        .fetch_all(pool)
        .await
        .map(|rows| {
            rows.into_iter()
                .filter(|row| row.thread_id.as_deref() == Some(thread_id))
                .map(row_value)
                .collect()
        })
}

async fn fetch_resource(
    pool: &PgPool,
    resource_id: &str,
    thread_id: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_as::<_, SubscriptionRow>(BY_RESOURCE_SQL)
        .bind(LOCAL)
        .bind(resource_id)
        .bind(thread_id)
        .fetch_all(pool)
        .await
        .map(|rows| rows.into_iter().map(row_value).collect())
}

fn row_value(row: SubscriptionRow) -> Value {
    let mut value = json!({});
    if let Some(id) = row.id {
        value["id"] = Value::String(id);
    }
    if let Some(status) = row.status {
        value["status"] = Value::String(status);
    }
    if let Some(data) = row.data {
        value["data"] = data;
    }
    if let Some(updated_at) = row.updated_at {
        value["updatedAt"] = Value::String(updated_at.to_rfc3339_opts(SecondsFormat::Millis, true));
    }
    value
}
