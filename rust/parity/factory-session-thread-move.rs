
use sqlx::PgPool;

const OBSERVATION_INDEX_PREFIX: &str = "memory_observations";
const DEFAULT_NAMESPACE: &str = "default";

pub(super) async fn threads_to_move(
    pool: &PgPool,
    user_id: &str,
    factory_project_id: Option<&str>,
    session_id: &str,
    resource_id: &str,
) -> Result<Vec<String>, sqlx::Error> {
    let movable: Vec<&str> = std::iter::once(user_id).chain(factory_project_id).collect();
    sqlx::query_scalar::<_, String>(
        "SELECT t.id FROM mastra_threads t \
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
        sqlx::query_scalar("SELECT \"resourceId\" FROM mastra_threads WHERE id = $1 FOR UPDATE")
            .bind(thread_id)
            .fetch_optional(&mut *tx)
            .await?;
    let current = current.ok_or(sqlx::Error::RowNotFound)?;
    if current != resource_id {
        sqlx::query(
            "UPDATE mastra_threads SET \"resourceId\" = $2, \"updatedAt\" = NOW(), \"updatedAtZ\" = NOW() \
             WHERE id = $1",
        )
        .bind(thread_id)
        .bind(resource_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE mastra_messages SET \"resourceId\" = $2 WHERE thread_id = $1")
            .bind(thread_id)
            .bind(resource_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    move_observation_vectors(pool, thread_id, resource_id).await
}

async fn move_observation_vectors(
    pool: &PgPool,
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
    .fetch_all(pool)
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
            .execute(pool)
            .await?;
    }
    Ok(())
}
