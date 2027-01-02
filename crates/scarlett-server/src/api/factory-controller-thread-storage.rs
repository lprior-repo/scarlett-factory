use scarlett_runtime::live_sessions::session_attach::ThreadRow;
use serde_json::{Map, Value};
use sqlx::PgConnection;

use super::CreateError;
use crate::units::factory_session_reads::ProjectScope;

pub(super) const THREAD_SCOPE_PREDICATE: &str = "((\
    t.org_id = {org} AND t.project_id = {project}) OR (t.org_id IS NULL AND EXISTS (\
        SELECT 1 FROM source_control_sessions s \
        LEFT JOIN factory_project_repositories pr ON pr.id = s.project_repository_id::uuid \
        LEFT JOIN factory_project_source_control_connections c \
            ON c.id = pr.connection_id::uuid \
        WHERE s.session_id = t.id AND s.org_id = {org} \
            AND COALESCE(s.factory_project_id, c.factory_project_id)::uuid = {project})))";

#[derive(sqlx::FromRow)]
struct StoredThread {
    id: String,
    resource_id: String,
    metadata: Option<Value>,
    updated_at_ms: i64,
}

impl From<StoredThread> for ThreadRow {
    fn from(row: StoredThread) -> Self {
        let metadata = match row.metadata {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        Self {
            id: row.id,
            resource_id: row.resource_id,
            metadata,
            updated_at_ms: row.updated_at_ms,
        }
    }
}

pub(super) async fn lookup_thread(
    conn: &mut PgConnection,
    thread: &str,
    resource: &str,
    scope: Option<&ProjectScope>,
) -> Result<Option<ThreadRow>, sqlx::Error> {
    let Some(scope) = scope else {
        return lookup_thread_unscoped(conn, thread, resource).await;
    };
    let sql = format!(
        "SELECT t.id, t.\"resourceId\" AS resource_id, \
         CASE WHEN t.\"resourceId\" = $2 THEN t.metadata ELSE NULL END AS metadata, \
         CAST(EXTRACT(EPOCH FROM date_trunc('milliseconds', \
             COALESCE(t.\"updatedAtZ\", t.\"updatedAt\" AT TIME ZONE 'UTC'))) * 1000 AS bigint) AS updated_at_ms \
         FROM scarlett_threads t WHERE t.id = $1 AND {predicate} FOR SHARE OF t",
        predicate = THREAD_SCOPE_PREDICATE
            .replace("{org}", "$3")
            .replace("{project}", "$4")
    );
    sqlx::query_as::<_, StoredThread>(&sql)
        .bind(thread)
        .bind(resource)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(conn)
        .await
        .map(|row| row.map(ThreadRow::from))
}

async fn lookup_thread_unscoped(
    conn: &mut PgConnection,
    thread: &str,
    resource: &str,
) -> Result<Option<ThreadRow>, sqlx::Error> {
    sqlx::query_as::<_, StoredThread>(r#"SELECT id, "resourceId" AS resource_id,
        CASE WHEN "resourceId" = $2 THEN metadata ELSE NULL END AS metadata,
        CAST(EXTRACT(EPOCH FROM date_trunc('milliseconds', COALESCE("updatedAtZ", "updatedAt" AT TIME ZONE 'UTC'))) * 1000 AS bigint) AS updated_at_ms
        FROM scarlett_threads WHERE id = $1 FOR SHARE"#)
        .bind(thread).bind(resource).fetch_optional(conn).await.map(|row| row.map(ThreadRow::from))
}

pub(super) async fn latest_thread(
    conn: &mut PgConnection,
    resource: &str,
    tags: &Map<String, Value>,
    scope: Option<&ProjectScope>,
) -> Result<Option<ThreadRow>, sqlx::Error> {
    let Some(scope) = scope else {
        return latest_thread_unscoped(conn, resource, tags).await;
    };
    let sql = format!(
        "SELECT t.id, t.\"resourceId\" AS resource_id, t.metadata, \
         CAST(EXTRACT(EPOCH FROM date_trunc('milliseconds', \
             COALESCE(t.\"updatedAtZ\", t.\"updatedAt\" AT TIME ZONE 'UTC'))) * 1000 AS bigint) AS updated_at_ms \
         FROM scarlett_threads t WHERE t.\"resourceId\" = $1 \
         AND COALESCE(t.metadata, '{{}}'::jsonb) @> $2::jsonb \
         AND {predicate} \
         AND NOT COALESCE(t.metadata @> '{{\"forkedSubagent\":true}}'::jsonb, false) \
         ORDER BY t.\"updatedAt\" DESC, t.id DESC LIMIT 1 FOR SHARE OF t",
        predicate = THREAD_SCOPE_PREDICATE
            .replace("{org}", "$3")
            .replace("{project}", "$4")
    );
    sqlx::query_as::<_, StoredThread>(&sql)
        .bind(resource)
        .bind(sqlx::types::Json(tags))
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(conn)
        .await
        .map(|row| row.map(ThreadRow::from))
}

async fn latest_thread_unscoped(
    conn: &mut PgConnection,
    resource: &str,
    scope: &Map<String, Value>,
) -> Result<Option<ThreadRow>, sqlx::Error> {
    sqlx::query_as::<_, StoredThread>(r#"SELECT id, "resourceId" AS resource_id, metadata,
        CAST(EXTRACT(EPOCH FROM date_trunc('milliseconds', COALESCE("updatedAtZ", "updatedAt" AT TIME ZONE 'UTC'))) * 1000 AS bigint) AS updated_at_ms
        FROM scarlett_threads WHERE "resourceId" = $1
        AND COALESCE(metadata, '{}'::jsonb) @> $2::jsonb
        AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
        ORDER BY "updatedAt" DESC, id DESC LIMIT 1 FOR SHARE"#)
        .bind(resource).bind(sqlx::types::Json(scope)).fetch_optional(conn).await.map(|row| row.map(ThreadRow::from))
}

pub(super) async fn insert_thread(
    conn: &mut PgConnection,
    thread: Option<&str>,
    resource: &str,
    metadata: Map<String, Value>,
    scope: Option<&ProjectScope>,
) -> Result<String, CreateError> {
    let inserted = sqlx::query_scalar::<_, String>(r#"WITH stamp AS (
        SELECT date_trunc('milliseconds', clock_timestamp()) AS at
    ) INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ", org_id, project_id)
        SELECT COALESCE($1, gen_random_uuid()::text), $2, '', $3, at AT TIME ZONE 'UTC', at AT TIME ZONE 'UTC', at, at, $4, $5
        FROM stamp ON CONFLICT (id) DO NOTHING RETURNING id"#)
        .bind(thread)
        .bind(resource)
        .bind(Value::Object(metadata))
        .bind(scope.map(ProjectScope::org_id))
        .bind(scope.map(ProjectScope::project_id))
        .fetch_optional(&mut *conn)
        .await?;
    if let Some(id) = inserted {
        return Ok(id);
    }
    let Some(id) = thread else {
        return Err(CreateError::Database(sqlx::Error::RowNotFound));
    };
    match lookup_thread(conn, id, resource, scope).await? {
        Some(row) if row.resource_id == resource => Ok(row.id),
        _ => Err(CreateError::ForeignThread(id.to_owned())),
    }
}
