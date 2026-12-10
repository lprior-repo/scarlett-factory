//! Read-only pages of persisted Factory session messages. The caller must
//! authenticate the local principal and ensure no in-memory sessions are active.

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_projects::is_uuid;

const LOCAL: &str = "local";

/// Largest integer JavaScript represents exactly; the original's pagination arithmetic is
/// double-precision, so larger page numbers or sizes are left to it.
pub(super) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;


#[derive(sqlx::FromRow)]
struct Session {
    org_id: String,
    user_id: String,
    visibility: Option<String>,
}

#[derive(sqlx::FromRow)]
pub(super) struct Thread {
    pub(super) resource_id: Option<String>,
}

#[derive(sqlx::FromRow)]
pub(super) struct MessageRow {
    pub(super) id: String,
    pub(super) content: String,
    pub(super) role: String,
    pub(super) kind: Option<String>,
    pub(super) created_at_z: Option<DateTime<Utc>>,
    pub(super) thread_id: String,
    pub(super) resource_id: String,
    pub(super) total: i64,
}

#[derive(Clone, Copy)]
pub(super) enum PerPage {
    Count(u64),
    All,
}

pub(super) struct Query {
    pub(super) page: u64,
    pub(super) per_page: PerPage,
}

// `source_control_sessions` joined through its project repository to a connection on one of the
// configured integrations; the original's `getBySessionId` resolves the session the same way,
// and `session_id` is unique so at most one row matches.
const SESSION_SQL: &str = "SELECT s.org_id, s.user_id, s.visibility \
    FROM source_control_sessions s \
    JOIN factory_project_repositories pr ON pr.id = s.project_repository_id::uuid \
    JOIN factory_project_source_control_connections c ON c.id = pr.connection_id::uuid \
    WHERE s.session_id = $1 AND c.integration_id = ANY($2)";

const THREAD_SQL: &str = "SELECT \"resourceId\" AS resource_id FROM mastra_threads WHERE id = $1";

const PROJECT_SQL: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE id = $2::uuid AND org_id = $1)";

pub(super) const COUNT_SQL: &str =
    "SELECT COUNT(*) FROM mastra_messages WHERE thread_id = $1 AND \"resourceId\" = $2";


/// The body-addressed controller create's guard (`session-access.js` `addressed` with
/// `canReachSession` for the session and `canReachResource` for the resource). Each id is `None`
/// when absent or empty. `false` is the guard's `404 Session not found`.
pub(super) async fn create_reachable(
    pool: &PgPool,
    session_id: Option<&str>,
    resource_id: Option<&str>,
    integrations: &[&str],
) -> Result<bool, sqlx::Error> {
    if let Some(session_id) = session_id {
        if session_row(pool, session_id, integrations)
            .await?
            .is_some_and(|session| !can_view(&session))
        {
            return Ok(false);
        }
        let resource = match thread_row(pool, session_id).await? {
            Some(Thread {
                resource_id: Some(resource),
            }) => resource,
            _ => session_id.to_owned(),
        };
        if resource != session_id && !reaches_resource(pool, &resource, integrations).await? {
            return Ok(false);
        }
    }
    match resource_id {
        Some(resource_id) => reaches_resource(pool, resource_id, integrations).await,
        None => Ok(true),
    }
}

/// The `@mastra/factory` credential policy's `Factory session ownership is unavailable.`: a
/// bearer-authenticated body-addressed create whose session id names no Factory source session
/// and no thread. A UUID id is a Factory project the policy can still resolve, so it is not
/// reported here.
pub(super) async fn create_ownership_unavailable(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
) -> Result<bool, sqlx::Error> {
    if is_uuid(session_id) {
        return Ok(false);
    }
    Ok(session_row(pool, session_id, integrations).await?.is_none()
        && thread_row(pool, session_id).await?.is_none())
}

pub(super) async fn thread_row(pool: &PgPool, id: &str) -> Result<Option<Thread>, sqlx::Error> {
    sqlx::query_as::<_, Thread>(THREAD_SQL)
        .bind(id)
        .fetch_optional(pool)
        .await
}

async fn session_row(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
) -> Result<Option<Session>, sqlx::Error> {
    sqlx::query_as::<_, Session>(SESSION_SQL)
        .bind(session_id)
        .bind(integrations)
        .fetch_optional(pool)
        .await
}

pub(super) async fn guarded_session_resource_with_live(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
    live_resource: Option<&str>,
) -> Result<Option<String>, sqlx::Error> {
    if session_row(pool, session_id, integrations)
        .await?
        .is_some_and(|session| !can_view(&session))
    {
        return Ok(None);
    }
    let resource = match live_resource {
        Some(resource) => resource.to_owned(),
        None => thread_row(pool, session_id)
            .await?
            .and_then(|thread| thread.resource_id)
            .unwrap_or_else(|| session_id.to_owned()),
    };
    if !resource.is_empty()
        && resource != session_id
        && !reaches_resource(pool, &resource, integrations).await?
    {
        return Ok(None);
    }
    Ok(Some(resource))
}

/// The original's `canViewSourceControlSession`: same organization, and the owner when private.
fn can_view(session: &Session) -> bool {
    session.org_id == LOCAL
        && (session.visibility.as_deref() != Some("private") || session.user_id == LOCAL)
}

/// The guard's `canReachResource`: the viewer's own user id, a session viewable by the viewer,
/// or a Factory project of the viewer's organization.
pub(super) async fn reaches_resource(
    pool: &PgPool,
    resource: &str,
    integrations: &[&str],
) -> Result<bool, sqlx::Error> {
    if resource == LOCAL {
        return Ok(true);
    }
    if let Some(session) = session_row(pool, resource, integrations).await? {
        return Ok(can_view(&session));
    }
    if !is_uuid(resource) {
        return Ok(false);
    }
    sqlx::query_scalar::<_, bool>(PROJECT_SQL)
        .bind(LOCAL)
        .bind(resource)
        .fetch_one(pool)
        .await
}

pub(super) fn canonical_content(raw: &str) -> Option<Value> {
    let Value::Object(map) = serde_json::from_str::<Value>(raw).ok()? else {
        return None;
    };
    if map.get("format").and_then(Value::as_u64) != Some(2) {
        return None;
    }
    let Some(Value::Array(parts)) = map.get("parts") else {
        return None;
    };
    if !parts
        .iter()
        .all(|part| part.get("type").and_then(Value::as_str).is_some())
    {
        return None;
    }
    Some(Value::Object(map))
}

pub(super) fn message_json(row: &MessageRow, created: DateTime<Utc>, content: Value) -> Value {
    let mut message = json!({
        "id": row.id,
        "role": row.role,
        "content": content,
        "createdAt": created.to_rfc3339_opts(SecondsFormat::Millis, true),
        "threadId": row.thread_id,
        "resourceId": row.resource_id,
    });
    // The row parser keeps a type only when it is set and is not the v2 marker.
    if let Some(kind) = row
        .kind
        .as_deref()
        .filter(|kind| !kind.is_empty() && *kind != "v2")
    {
        message["type"] = json!(kind);
    }
    message
}

pub(super) fn page_json(messages: Vec<Value>, total: u64, query: &Query, has_more: bool) -> Value {
    json!({
        "messages": messages,
        "total": total,
        "page": query.page,
        "perPage": match query.per_page {
            PerPage::Count(count) => json!(count),
            PerPage::All => json!(false),
        },
        "hasMore": has_more,
    })
}
