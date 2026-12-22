use sqlx::{PgConnection, PgPool};

const OBSERVATION_INDEX_PREFIX: &str = "memory_observations";
const DEFAULT_NAMESPACE: &str = "default";

#[derive(sqlx::FromRow)]
struct LegacySession {
    org_id: String,
    user_id: String,
    factory_project_id: Option<String>,
    private: bool,
    shared: bool,
    migrate: bool,
    check_visibility: bool,
}

pub(crate) async fn migrate_sessions(pool: &PgPool) -> sqlx::Result<()> {
    let ids = sqlx::query_scalar::<_, String>(
        "SELECT session_id FROM source_control_sessions
         WHERE resources_migrated_at IS NULL OR visibility_checked_at IS NULL",
    )
    .fetch_all(pool)
    .await?;
    for id in ids {
        if let Err(error) = migrate_session(pool, &id).await {
            tracing::warn!(session_id = %id, %error, "Session resource migration will retry on the next boot");
        }
    }
    Ok(())
}

async fn migrate_session(pool: &PgPool, id: &str) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    let Some(session) = sqlx::query_as::<_, LegacySession>(
        "SELECT org_id, user_id, factory_project_id, visibility IS NOT DISTINCT FROM 'private' AS private,
            origin_session_id IS NOT NULL OR starts_with(branch,'slack/') AS shared,
            resources_migrated_at IS NULL AS migrate, visibility_checked_at IS NULL AS check_visibility
         FROM source_control_sessions WHERE session_id=$1
            AND (resources_migrated_at IS NULL OR visibility_checked_at IS NULL) FOR UPDATE"
    ).bind(id).fetch_optional(&mut *tx).await? else { return Ok(()) };
    let items = sqlx::query_as::<_, (String, String)>(
        "SELECT DISTINCT org_id, work_item_id FROM factory_run_bindings WHERE session_id=$1",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let project = session.factory_project_id.as_deref();
    let personal = items.is_empty() && (session.private || !session.shared);
    let mut destination = if personal {
        Some(session.user_id.as_str())
    } else {
        project
    };
    let mut isolate = false;
    let mut unresolved_binding = false;
    for (org, item) in items {
        if org != session.org_id {
            isolate = true;
            break;
        }
        match super::factory_session_repository::resource_can_be_shared(
            &mut tx, &org, project, &item,
        )
        .await?
        {
            Some(true) => {}
            Some(false) => {
                isolate = true;
                break;
            }
            None => unresolved_binding = true,
        }
    }
    if unresolved_binding && !isolate {
        tracing::warn!(session_id = %id, "Session resource migration is waiting for a bound Factory project");
        return Ok(());
    }
    if isolate {
        destination = Some(id);
    }
    let Some(resource) = destination.filter(|resource| !resource.is_empty()) else {
        return Ok(());
    };
    if session.migrate && resource != id {
        let own_only = session.private && project == Some(resource);
        let threads = sqlx::query_scalar::<_, String>(
            r#"SELECT id FROM scarlett_threads
               WHERE ("resourceId"=$1 AND (NOT $3 OR id=$1))
                  OR ("resourceId"=$2 AND metadata::jsonb @> jsonb_build_object(
                        'factorySessionId',$1::text,'factoryResourceMovePending',true))
               ORDER BY id FOR UPDATE"#,
        )
        .bind(id)
        .bind(resource)
        .bind(own_only)
        .fetch_all(&mut *tx)
        .await?;
        for thread in threads {
            reassign(&mut tx, &thread, resource).await?;
            move_observation_vectors(&mut tx, &thread, resource).await?;
            sqlx::query("UPDATE scarlett_threads SET metadata = COALESCE(metadata::jsonb,'{}') ||
                jsonb_build_object('factorySessionId',$2::text,'factoryResourceMovePending',false) WHERE id=$1")
                .bind(thread).bind(id).execute(&mut *tx).await?;
        }
        sqlx::query(
            "UPDATE factory_run_bindings SET resource_id=$2 WHERE session_id=$1 AND resource_id=$1",
        )
        .bind(id)
        .bind(resource)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE integration_subscriptions SET resource_id=$2 WHERE resource_id=$1 AND org_id=$3")
            .bind(id).bind(resource).bind(&session.org_id).execute(&mut *tx).await?;
    }
    let privatize = session.check_visibility
        && !session.private
        && personal
        && sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS (SELECT 1 FROM scarlett_threads WHERE id=$1 AND "resourceId"=$2)"#,
        )
        .bind(id)
        .bind(&session.user_id)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE source_control_sessions SET
        resources_migrated_at=COALESCE(resources_migrated_at,now()),
        visibility_checked_at=COALESCE(visibility_checked_at,now()),
        visibility=CASE WHEN $2 THEN 'private' ELSE visibility END,
        updated_at=CASE WHEN $2 THEN now() ELSE updated_at END WHERE session_id=$1",
    )
    .bind(id)
    .bind(privatize)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

pub(super) async fn threads_to_move(
    pool: &PgPool,
    user_id: &str,
    factory_project_id: Option<&str>,
    session_id: &str,
    resource_id: &str,
) -> Result<Vec<String>, sqlx::Error> {
    let movable: Vec<&str> = std::iter::once(user_id).chain(factory_project_id).collect();
    sqlx::query_scalar::<_, String>(
        "SELECT t.id FROM scarlett_threads t \
         WHERE (t.id = $1 OR t.metadata::jsonb @> jsonb_build_object('factorySessionId', $1)) \
           AND t.\"resourceId\" = ANY($2) AND t.\"resourceId\" <> $3",
    )
    .bind(session_id)
    .bind(movable)
    .bind(resource_id)
    .fetch_all(pool)
    .await
}

pub(super) async fn any_active_run(
    pool: &PgPool,
    thread_ids: &[String],
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM factory_run_bindings \
         WHERE status = 'active' AND thread_id = ANY($1))",
    )
    .bind(thread_ids)
    .fetch_one(pool)
    .await
}

pub(super) async fn move_threads(
    pool: &PgPool,
    thread_ids: &[String],
    resource_id: &str,
) -> Result<(), sqlx::Error> {
    for thread_id in thread_ids {
        move_thread(pool, thread_id, resource_id).await?;
    }
    Ok(())
}

async fn move_thread(pool: &PgPool, thread_id: &str, resource_id: &str) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let current: Option<String> =
        sqlx::query_scalar("SELECT \"resourceId\" FROM scarlett_threads WHERE id = $1 FOR UPDATE")
            .bind(thread_id)
            .fetch_optional(&mut *tx)
            .await?;
    let current = current.ok_or(sqlx::Error::RowNotFound)?;
    if current != resource_id {
        reassign(&mut tx, thread_id, resource_id).await?;
    }
    move_observation_vectors(&mut tx, thread_id, resource_id).await?;
    tx.commit().await
}

async fn reassign(conn: &mut PgConnection, thread_id: &str, resource_id: &str) -> sqlx::Result<()> {
    sqlx::query(
            "UPDATE scarlett_threads SET \"resourceId\" = $2, \"updatedAt\" = NOW(), \"updatedAtZ\" = NOW() \
             WHERE id = $1",
        )
        .bind(thread_id)
        .bind(resource_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("UPDATE scarlett_messages SET \"resourceId\" = $2 WHERE thread_id = $1")
        .bind(thread_id)
        .bind(resource_id)
        .execute(conn)
        .await?;
    Ok(())
}

async fn move_observation_vectors(
    conn: &mut PgConnection,
    thread_id: &str,
    resource_id: &str,
) -> Result<(), sqlx::Error> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT t.table_name::text FROM information_schema.tables t \
         WHERE t.table_schema = ANY(current_schemas(false)) \
           AND starts_with(t.table_name, $1) \
           AND EXISTS (SELECT 1 FROM information_schema.columns c \
             WHERE c.table_schema = t.table_schema AND c.table_name = t.table_name \
               AND c.column_name = 'vector_id' AND c.data_type = 'text') \
           AND EXISTS (SELECT 1 FROM information_schema.columns c \
             WHERE c.table_schema = t.table_schema AND c.table_name = t.table_name \
               AND c.column_name = 'embedding' AND c.udt_name IN ('vector', 'halfvec', 'bit', 'sparsevec'))",
    )
    .bind(OBSERVATION_INDEX_PREFIX)
    .fetch_all(&mut *conn)
    .await?;
    for table in tables {
        let quoted = format!("\"{}\"", table.replace('"', "\"\""));
        let sql = format!(
            "UPDATE {quoted} SET metadata = metadata || jsonb_build_object('resource_id', $2::text) \
             WHERE namespace = $3 AND metadata->>'thread_id' = $1 \
               AND jsonb_typeof(metadata->'resource_id') <> 'null' \
               AND metadata->>'resource_id' <> $2"
        );
        sqlx::query(&sql)
            .bind(thread_id)
            .bind(resource_id)
            .bind(DEFAULT_NAMESPACE)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}
