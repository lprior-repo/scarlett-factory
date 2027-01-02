use chrono::{
    DateTime, Duration, Local, LocalResult, NaiveDateTime, Offset, SecondsFormat, TimeZone, Utc,
};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use super::projects::is_uuid;
pub(super) use super::contract::ProjectScope;

const LOCAL: &str = "local";

pub(super) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(sqlx::FromRow)]
struct Session {
    org_id: String,
    user_id: String,
    visibility: Option<String>,
    project_id: Option<String>,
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
    pub(super) created_at: Option<NaiveDateTime>,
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

const SESSION_SQL: &str = "SELECT s.org_id, s.user_id, s.visibility, COALESCE(s.factory_project_id, c.factory_project_id) AS project_id \
    FROM source_control_sessions s \
    JOIN factory_project_repositories pr ON pr.id = s.project_repository_id::uuid \
    JOIN factory_project_source_control_connections c ON c.id = pr.connection_id::uuid \
    WHERE s.session_id = $1 AND c.integration_id = ANY($2)";

const SESSION_CREATE_SQL: &str = "SELECT s.org_id, s.user_id, s.visibility, COALESCE(s.factory_project_id, c.factory_project_id) AS project_id \
    FROM source_control_sessions s \
    JOIN factory_project_repositories pr ON pr.id = s.project_repository_id::uuid \
    JOIN factory_project_source_control_connections c ON c.id = pr.connection_id::uuid \
    WHERE s.session_id = $1 AND c.integration_id = ANY($2) FOR KEY SHARE OF s";

const SESSION_CREATE_SCOPED_SQL: &str = "SELECT s.org_id, s.user_id, s.visibility, COALESCE(s.factory_project_id, c.factory_project_id) AS project_id \
    FROM source_control_sessions s \
    JOIN factory_project_repositories pr ON pr.id = s.project_repository_id::uuid \
    JOIN factory_project_source_control_connections c ON c.id = pr.connection_id::uuid \
    WHERE s.session_id = $1 AND c.integration_id = ANY($2) \
        AND s.org_id = $3 \
        AND COALESCE(s.factory_project_id, c.factory_project_id)::uuid = $4 \
    FOR KEY SHARE OF s";

const THREAD_SQL: &str = "SELECT \"resourceId\" AS resource_id FROM scarlett_threads WHERE id = $1";

const THREAD_SCOPED_SQL: &str = "SELECT t.\"resourceId\" AS resource_id FROM scarlett_threads t \
    WHERE t.id = $1 AND ((t.org_id = $2 AND t.project_id = $3) OR (t.org_id IS NULL AND EXISTS (\
        SELECT 1 FROM source_control_sessions s \
        LEFT JOIN factory_project_repositories pr ON pr.id = s.project_repository_id::uuid \
        LEFT JOIN factory_project_source_control_connections c \
            ON c.id = pr.connection_id::uuid \
        WHERE s.session_id = t.id AND s.org_id = $2 \
            AND COALESCE(s.factory_project_id, c.factory_project_id)::uuid = $3)))";

const PROJECT_SQL: &str =
    "SELECT EXISTS (SELECT 1 FROM projects WHERE id = $2::uuid AND org_id = $1)";

const PROJECT_CREATE_SQL: &str =
    "SELECT id::text FROM projects WHERE id = $1::uuid AND org_id = $2 FOR KEY SHARE";
const PROJECT_SCOPED_SQL: &str = "SELECT EXISTS (SELECT 1 FROM projects WHERE id = $3::uuid AND org_id = $1 AND id = $2::uuid)";

const PROJECT_CREATE_SCOPED_SQL: &str = "SELECT id::text FROM projects WHERE id = $1::uuid AND org_id = $2 AND id = $3::uuid FOR KEY SHARE";

pub(super) async fn thread_row(pool: &PgPool, id: &str) -> Result<Option<Thread>, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    thread_row_on(&mut connection, id).await
}

async fn thread_row_on(
    connection: &mut PgConnection,
    id: &str,
) -> Result<Option<Thread>, sqlx::Error> {
    sqlx::query_as::<_, Thread>(THREAD_SQL)
        .bind(id)
        .fetch_optional(&mut *connection)
        .await
}

async fn thread_row_on_in(
    connection: &mut PgConnection,
    id: &str,
    scope: Option<&ProjectScope>,
) -> Result<Option<Thread>, sqlx::Error> {
    let Some(scope) = scope else {
        return thread_row_on(connection, id).await;
    };
    sqlx::query_as::<_, Thread>(THREAD_SCOPED_SQL)
        .bind(id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(&mut *connection)
        .await
}

const OWN_THREAD_SQL: &str =
    r#"SELECT id FROM scarlett_threads WHERE id = $1 AND "resourceId" = $2"#;

const OWN_THREAD_SCOPED_SQL: &str = "SELECT t.id FROM scarlett_threads t \
    WHERE t.id = $1 AND t.\"resourceId\" = $2 AND ((\
        t.org_id = $3 AND t.project_id = $4) OR (t.org_id IS NULL AND EXISTS (\
        SELECT 1 FROM source_control_sessions s \
        LEFT JOIN factory_project_repositories pr ON pr.id = s.project_repository_id::uuid \
        LEFT JOIN factory_project_source_control_connections c \
            ON c.id = pr.connection_id::uuid \
        WHERE s.session_id = t.id AND s.org_id = $3 \
            AND COALESCE(s.factory_project_id, c.factory_project_id)::uuid = $4)))";

const LATEST_THREAD_SQL: &str = r#"SELECT id FROM scarlett_threads WHERE "resourceId" = $1
    AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
    ORDER BY "updatedAt" DESC, id DESC LIMIT 1"#;

pub(super) async fn bound_thread(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
    live_thread: Option<String>,
) -> Result<Option<String>, sqlx::Error> {
    if let Some(thread) = live_thread {
        return Ok(Some(thread));
    }
    if let Some(thread) = own_thread(pool, session_id, resource).await? {
        return Ok(Some(thread));
    }
    let latest = sqlx::query_scalar::<_, Option<String>>(LATEST_THREAD_SQL)
        .bind(resource)
        .fetch_optional(pool)
        .await?
        .flatten();
    Ok(latest)
}

pub(super) async fn own_thread(
    pool: &PgPool,
    id: &str,
    resource: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(OWN_THREAD_SQL)
        .bind(id)
        .bind(resource)
        .fetch_optional(pool)
        .await
}

pub(super) async fn thread_row_in(
    pool: &PgPool,
    id: &str,
    scope: &ProjectScope,
) -> Result<Option<Thread>, sqlx::Error> {
    sqlx::query_as::<_, Thread>(THREAD_SCOPED_SQL)
        .bind(id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(pool)
        .await
}

pub(super) async fn own_thread_in(
    pool: &PgPool,
    id: &str,
    resource: &str,
    scope: &ProjectScope,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(OWN_THREAD_SCOPED_SQL)
        .bind(id)
        .bind(resource)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(pool)
        .await
}

pub(super) async fn bound_thread_in(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
    live_thread: Option<String>,
    scope: &ProjectScope,
) -> Result<Option<String>, sqlx::Error> {
    if let Some(thread) = live_thread {
        return Ok(Some(thread));
    }
    session_thread_for_request(pool, session_id, resource, Some(scope)).await
}

async fn session_row_on(
    connection: &mut PgConnection,
    session_id: &str,
    integrations: &[&str],
) -> Result<Option<Session>, sqlx::Error> {
    sqlx::query_as::<_, Session>(SESSION_SQL)
        .bind(session_id)
        .bind(integrations)
        .fetch_optional(&mut *connection)
        .await
}

pub(super) async fn guarded_session_resource_with_live(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
    live_resource: Option<&str>,
) -> Result<Option<String>, sqlx::Error> {
    guarded_session_resource_with_policy(pool, session_id, integrations, live_resource, false).await
}

pub(super) async fn guarded_session_resource_with_live_on(
    connection: &mut PgConnection,
    session_id: &str,
    integrations: &[&str],
    live_resource: Option<&str>,
) -> Result<Option<String>, sqlx::Error> {
    guarded_session_resource_with_policy_on(
        connection,
        session_id,
        integrations,
        live_resource,
        false,
        None,
    )
    .await
}

pub(super) async fn guarded_session_resource_with_live_in(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
    live_resource: Option<&str>,
    scope: &ProjectScope,
) -> Result<Option<String>, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    guarded_session_resource_with_policy_on(
        &mut connection,
        session_id,
        integrations,
        live_resource,
        false,
        Some(scope),
    )
    .await
}

pub(super) async fn guarded_session_resource_with_live_strict_in(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
    live_resource: Option<&str>,
    scope: &ProjectScope,
) -> Result<Option<String>, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    guarded_session_resource_with_policy_on(
        &mut connection,
        session_id,
        integrations,
        live_resource,
        true,
        Some(scope),
    )
    .await
}
pub(super) async fn guarded_session_resource_with_live_strict(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
    live_resource: Option<&str>,
) -> Result<Option<String>, sqlx::Error> {
    guarded_session_resource_with_policy(pool, session_id, integrations, live_resource, true).await
}

async fn guarded_session_resource_with_policy(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
    live_resource: Option<&str>,
    require_existing_session: bool,
) -> Result<Option<String>, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    guarded_session_resource_with_policy_on(
        &mut connection,
        session_id,
        integrations,
        live_resource,
        require_existing_session,
        None,
    )
    .await
}

async fn guarded_session_resource_with_policy_on(
    connection: &mut PgConnection,
    session_id: &str,
    integrations: &[&str],
    live_resource: Option<&str>,
    require_existing_session: bool,
    scope: Option<&ProjectScope>,
) -> Result<Option<String>, sqlx::Error> {
    let session = session_row_on(connection, session_id, integrations).await?;
    if session
        .as_ref()
        .is_some_and(|session| !can_view_in(session, scope))
    {
        return Ok(None);
    }
    let (thread, resource) = match live_resource {
        Some(resource) => (None, resource.to_owned()),
        None => {
            let thread = match scope {
                Some(scope) => scoped_controller_thread(connection, session_id, scope).await?,
                None => thread_row_on(connection, session_id).await?,
            };
            let resource = thread
                .as_ref()
                .and_then(|thread| thread.resource_id.clone())
                .or_else(|| scope.and_then(|_| session.as_ref()?.project_id.clone()))
                .unwrap_or_else(|| session_id.to_owned());
            (thread, resource)
        }
    };
    if require_existing_session && session.is_none() && live_resource.is_none() && thread.is_none()
    {
        return Ok(None);
    }
    if !resource.is_empty()
        && (resource != session_id || scope.is_some())
        && !reaches_resource_on_in(connection, &resource, integrations, scope).await?
    {
        return Ok(None);
    }
    Ok(Some(resource))
}

fn can_view_in(session: &Session, scope: Option<&ProjectScope>) -> bool {
    let org_visible = scope.map_or(session.org_id == LOCAL, |scope| {
        session.org_id == scope.org_id()
            && session.project_id.as_deref().and_then(|id| uuid::Uuid::parse_str(id).ok())
                == Some(scope.project_id())
    });
    org_visible && (session.visibility.as_deref() != Some("private") || session.user_id == LOCAL)
}

pub(super) async fn reaches_resource(
    pool: &PgPool,
    resource: &str,
    integrations: &[&str],
) -> Result<bool, sqlx::Error> {
    if resource == LOCAL {
        return Ok(true);
    }
    let mut connection = pool.acquire().await?;
    reaches_resource_on(&mut connection, resource, integrations).await
}

pub(super) async fn reaches_resource_for_create_on(
    connection: &mut PgConnection,
    resource: &str,
    integrations: &[&str],
) -> Result<bool, sqlx::Error> {
    reaches_resource_for_create_on_in(connection, resource, integrations, None).await
}

pub(super) async fn reaches_resource_on(
    connection: &mut PgConnection,
    resource: &str,
    integrations: &[&str],
) -> Result<bool, sqlx::Error> {
    reaches_resource_on_in(connection, resource, integrations, None).await
}

pub(super) async fn reaches_resource_in(
    pool: &PgPool,
    resource: &str,
    integrations: &[&str],
    scope: &ProjectScope,
) -> Result<bool, sqlx::Error> {
    if resource == LOCAL {
        return Ok(true);
    }
    let mut connection = pool.acquire().await?;
    reaches_resource_on_in(&mut connection, resource, integrations, Some(scope)).await
}

pub(super) async fn reaches_resource_for_create_in(
    pool: &PgPool,
    resource: &str,
    integrations: &[&str],
    scope: &ProjectScope,
) -> Result<bool, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    reaches_resource_for_create_on_in(&mut connection, resource, integrations, Some(scope)).await
}

async fn reaches_resource_on_in(
    connection: &mut PgConnection,
    resource: &str,
    _integrations: &[&str],
    scope: Option<&ProjectScope>,
) -> Result<bool, sqlx::Error> {
    if resource == LOCAL {
        return Ok(true);
    }
    if !is_uuid(resource) {
        return Ok(false);
    }
    let Some(scope) = scope else {
        let org_id = LOCAL;
        return sqlx::query_scalar::<_, bool>(PROJECT_SQL)
            .bind(org_id)
            .bind(resource)
            .fetch_one(&mut *connection)
            .await;
    };
    sqlx::query_scalar::<_, bool>(PROJECT_SCOPED_SQL)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(resource)
        .fetch_one(&mut *connection)
        .await
}

async fn reaches_resource_for_create_on_in(
    connection: &mut PgConnection,
    resource: &str,
    integrations: &[&str],
    scope: Option<&ProjectScope>,
) -> Result<bool, sqlx::Error> {
    if resource == LOCAL {
        return Ok(true);
    }
    if is_uuid(resource) {
        let session = match scope {
            Some(scope) => {
                if sqlx::query_scalar::<_, String>(PROJECT_CREATE_SCOPED_SQL)
                    .bind(resource)
                    .bind(scope.org_id())
                    .bind(scope.project_id())
                    .fetch_optional(&mut *connection)
                    .await?
                    .is_some()
                {
                    return Ok(true);
                }
                sqlx::query_as::<_, Session>(SESSION_CREATE_SCOPED_SQL)
                    .bind(resource)
                    .bind(integrations)
                    .bind(scope.org_id())
                    .bind(scope.project_id())
                    .fetch_optional(&mut *connection)
                    .await?
            }
            None => {
                if sqlx::query_scalar::<_, String>(PROJECT_CREATE_SQL)
                    .bind(resource)
                    .bind(LOCAL)
                    .fetch_optional(&mut *connection)
                    .await?
                    .is_some()
                {
                    return Ok(true);
                }
                sqlx::query_as::<_, Session>(SESSION_CREATE_SQL)
                    .bind(resource)
                    .bind(integrations)
                    .fetch_optional(&mut *connection)
                    .await?
            }
        };
        if let Some(session) = session {
            return Ok(can_view_in(&session, scope));
        }
    }
    reaches_resource_on_in(connection, resource, integrations, scope).await
}

const SESSION_SCOPE_SQL: &str = "SELECT COALESCE(s.org_id = $2 \
    AND COALESCE(s.factory_project_id, c.factory_project_id)::uuid = $3 \
    AND (s.visibility IS DISTINCT FROM 'private' OR s.user_id = $4), false) \
    FROM source_control_sessions s \
    LEFT JOIN factory_project_repositories pr ON pr.id = s.project_repository_id::uuid \
    LEFT JOIN factory_project_source_control_connections c ON c.id = pr.connection_id::uuid \
    WHERE s.session_id = $1";

const SESSION_THREAD_SQL: &str = r#"SELECT id FROM scarlett_threads
    WHERE "resourceId" = $2
      AND (id = $1 OR metadata->>'factorySessionId' = $1)
      AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
    ORDER BY CASE WHEN id = $1 THEN 0 ELSE 1 END,
             COALESCE("updatedAtZ", "updatedAt" AT TIME ZONE 'UTC') DESC,
             id DESC
    LIMIT 1"#;

const SESSION_THREAD_SCOPED_SQL: &str = r#"SELECT t.id FROM scarlett_threads t
    WHERE t."resourceId" = $2
      AND (t.id = $1 OR t.metadata->>'factorySessionId' = $1)
      AND ((t.org_id = $3 AND t.project_id = $4) OR (t.org_id IS NULL AND EXISTS (
        SELECT 1 FROM source_control_sessions s
        LEFT JOIN factory_project_repositories pr ON pr.id = s.project_repository_id::uuid
        LEFT JOIN factory_project_source_control_connections c ON c.id = pr.connection_id::uuid
        WHERE s.session_id = t.id AND s.org_id = $3
            AND COALESCE(s.factory_project_id, c.factory_project_id)::uuid = $4)))
      AND NOT COALESCE(t.metadata @> '{"forkedSubagent":true}'::jsonb, false)
    ORDER BY CASE WHEN t.id = $1 THEN 0 ELSE 1 END,
             COALESCE(t."updatedAtZ", t."updatedAt" AT TIME ZONE 'UTC') DESC,
             t.id DESC
    LIMIT 1"#;

pub(super) async fn session_thread_for_request(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
    scope: Option<&ProjectScope>,
) -> Result<Option<String>, sqlx::Error> {
    let Some(scope) = scope else {
        return sqlx::query_scalar::<_, String>(SESSION_THREAD_SQL)
            .bind(session_id)
            .bind(resource)
            .fetch_optional(pool)
            .await;
    };
    sqlx::query_scalar::<_, String>(SESSION_THREAD_SCOPED_SQL)
        .bind(session_id)
        .bind(resource)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(pool)
        .await
}

async fn scoped_controller_thread(
    conn: &mut PgConnection,
    session: &str,
    scope: &ProjectScope,
) -> Result<Option<Thread>, sqlx::Error> {
    let predicate = super::agent_controller::lifecycle::thread_scope_predicate("$2", "$3");
    let query = format!(r#"SELECT t."resourceId" AS resource_id FROM scarlett_threads t
        WHERE (t.id = $1 OR t.metadata->>'factorySessionId' = $1) AND {predicate}
          AND NOT COALESCE(t.metadata @> '{{"forkedSubagent":true}}'::jsonb, false)
        ORDER BY (t.id = $1) DESC, t."updatedAt" DESC, t.id DESC LIMIT 1"#);
    sqlx::query_as::<_, Thread>(&query)
        .bind(session)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(conn)
        .await
}

pub(super) async fn session_scope_allows(
    pool: &PgPool,
    session_id: &str,
    scope: &ProjectScope,
    principal: &str,
) -> Result<bool, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    let known_thread = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM scarlett_threads WHERE id = $1 OR metadata->>'factorySessionId' = $1)",
    )
    .bind(session_id)
    .fetch_one(&mut *conn)
    .await?;
    if known_thread && scoped_controller_thread(&mut conn, session_id, scope).await?.is_none() {
        return Ok(false);
    }
    Ok(sqlx::query_scalar::<_, bool>(SESSION_SCOPE_SQL)
        .bind(session_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(principal)
        .fetch_optional(&mut *conn)
        .await?
        .unwrap_or(true))
}

pub(super) async fn guarded_session_resource_for_request(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
    live_resource: Option<&str>,
    scope: Option<&ProjectScope>,
) -> Result<Option<String>, sqlx::Error> {
    match scope {
        Some(scope) => {
            guarded_session_resource_with_live_in(
                pool,
                session_id,
                integrations,
                live_resource,
                scope,
            )
            .await
        }
        None => {
            guarded_session_resource_with_live(pool, session_id, integrations, live_resource).await
        }
    }
}

pub(super) async fn guarded_session_resource_strict_for_request(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
    live_resource: Option<&str>,
    scope: Option<&ProjectScope>,
) -> Result<Option<String>, sqlx::Error> {
    match scope {
        Some(scope) => {
            guarded_session_resource_with_live_strict_in(
                pool,
                session_id,
                integrations,
                live_resource,
                scope,
            )
            .await
        }
        None => {
            guarded_session_resource_with_live_strict(pool, session_id, integrations, live_resource)
                .await
        }
    }
}

pub(super) async fn bound_thread_for_request(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
    live_thread: Option<String>,
    scope: Option<&ProjectScope>,
) -> Result<Option<String>, sqlx::Error> {
    match scope {
        Some(scope) => bound_thread_in(pool, session_id, resource, live_thread, scope).await,
        None => bound_thread(pool, session_id, resource, live_thread).await,
    }
}

pub(super) async fn own_thread_for_request(
    pool: &PgPool,
    id: &str,
    resource: &str,
    scope: Option<&ProjectScope>,
) -> Result<Option<String>, sqlx::Error> {
    match scope {
        Some(scope) => own_thread_in(pool, id, resource, scope).await,
        None => own_thread(pool, id, resource).await,
    }
}

pub(super) async fn thread_row_for_request(
    pool: &PgPool,
    id: &str,
    scope: Option<&ProjectScope>,
) -> Result<Option<Thread>, sqlx::Error> {
    match scope {
        Some(scope) => thread_row_in(pool, id, scope).await,
        None => thread_row(pool, id).await,
    }
}

pub(super) async fn reaches_resource_for_request(
    pool: &PgPool,
    resource: &str,
    integrations: &[&str],
    scope: Option<&ProjectScope>,
) -> Result<bool, sqlx::Error> {
    match scope {
        Some(scope) => reaches_resource_in(pool, resource, integrations, scope).await,
        None => reaches_resource(pool, resource, integrations).await,
    }
}

pub(super) async fn reaches_resource_for_create_for_request(
    connection: &mut PgConnection,
    resource: &str,
    integrations: &[&str],
    scope: Option<&ProjectScope>,
) -> Result<bool, sqlx::Error> {
    reaches_resource_for_create_on_in(connection, resource, integrations, scope).await
}

pub(super) async fn reaches_resource_on_for_request(
    connection: &mut PgConnection,
    resource: &str,
    integrations: &[&str],
    scope: Option<&ProjectScope>,
) -> Result<bool, sqlx::Error> {
    reaches_resource_on_in(connection, resource, integrations, scope).await
}

pub(super) async fn guarded_session_resource_on_for_request(
    connection: &mut PgConnection,
    session_id: &str,
    integrations: &[&str],
    live_resource: Option<&str>,
    scope: Option<&ProjectScope>,
) -> Result<Option<String>, sqlx::Error> {
    guarded_session_resource_with_policy_on(
        connection,
        session_id,
        integrations,
        live_resource,
        false,
        scope,
    )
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

pub(super) fn message_json_typed(
    row: &MessageRow,
    created: DateTime<Utc>,
    content: Value,
    typed: bool,
) -> Value {
    let mut message = json!({
        "id": row.id,
        "role": row.role,
        "content": content,
        "createdAt": created.to_rfc3339_opts(SecondsFormat::Millis, true),
        "threadId": row.thread_id,
        "resourceId": row.resource_id,
    });
    if let Some(kind) = row
        .kind
        .as_deref()
        .filter(|kind| typed && !kind.is_empty() && *kind != "v2")
    {
        message["type"] = json!(kind);
    }
    message
}

pub(super) fn transcript_content(raw: &str) -> Option<(Value, bool)> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => match map.get("format").and_then(Value::as_u64) {
            Some(2) => canonical_content(raw).map(|content| (content, true)),
            Some(1) => Some((json!({"format": 2, "parts": []}), false)),
            _ => None,
        },
        Ok(Value::String(text)) => Some((plain_text_content(&text), false)),
        Err(_) => Some((plain_text_content(raw), false)),
        Ok(_) => None,
    }
}

fn plain_text_content(text: &str) -> Value {
    json!({
        "format": 2,
        "parts": [{"type": "text", "text": text}],
        "content": text,
    })
}

pub(super) fn message_time(row: &MessageRow) -> Option<DateTime<Utc>> {
    row.created_at_z
        .or_else(|| row.created_at.map(local_naive_to_utc))
}

fn local_naive_to_utc(naive: NaiveDateTime) -> DateTime<Utc> {
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(at) => at.with_timezone(&Utc),
        LocalResult::Ambiguous(first, _) => first.with_timezone(&Utc),
        LocalResult::None => {
            let offset = Local
                .offset_from_local_datetime(&(naive - Duration::days(1)))
                .earliest()
                .map_or(0, |offset| offset.fix().local_minus_utc());
            DateTime::from_naive_utc_and_offset(naive - Duration::seconds(i64::from(offset)), Utc)
        }
    }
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
