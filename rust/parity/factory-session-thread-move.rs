//! Thread movement for `PUT /web/user-sessions/:id/visibility`: `sessionThreadsToMove`
//! (session-threads.js:67-72), the memory `updateThreadResourceId` it drives through
//! `moveThread` (factory.js:1473), and the observation-vector re-tag of
//! `moveObservationVectors` (@mastra/memory). Message vectors are not re-embedded: the
//! factory's memory runs with semantic recall off, so the original skips that step too.

use sqlx::PgPool;

const OBSERVATION_INDEX_PREFIX: &str = "memory_observations";
const DEFAULT_NAMESPACE: &str = "default";

/// The threads a session's visibility change moves: its own thread (id = session id) and the
/// threads stamped `factorySessionId` with it, on the owner's or Factory's resource, and not
/// already on `resource_id`.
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

/// Whether any of `thread_ids` has an active run in the durable `factory_run_bindings` rows.
/// Kept beside the in-process registry until the native runtime feeds that registry, so the
/// `visibility-denied-run-bound` oracle case keeps its 409.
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

/// `moveThread` for each thread, in order; the first failure stops the move and surfaces.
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

/// `updateThreadResourceId` (@mastra/pg): row-locked thread, then its messages, then its
/// observation vectors. A missing thread is an error, as the original throws.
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

/// Re-tags the thread's observation vectors so recall under the new resource still finds them.
/// Only vectors whose `resource_id` is present, non-null and different are rewritten, and the
/// rest of each metadata object is kept, as `moveObservationVectors` does per vector.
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
