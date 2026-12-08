//! Whether a thread holds a user-authored message, against PostgreSQL. Ported from
//! `firstUserMessages` in `@mastra/core`'s agent controller: a message counts when it is a `user`
//! row, or a `signal` row whose `metadata.signal.type` is `user` or `user-message` (a live session
//! persists chat messages and steers as signals).

use sqlx::PgPool;

/// True when `mastra_messages` holds a user-authored message for `thread_id`. The original reads
/// the thread's messages in `createdAt` order and takes the first authored one; the existence
/// check gives the same answer without ordering.
pub async fn thread_has_user_message(pool: &PgPool, thread_id: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM mastra_messages
               WHERE thread_id = $1
                 AND (role = 'user'
                      OR (role = 'signal'
                          AND content::jsonb #>> '{metadata,signal,type}' IN ('user', 'user-message')))
           )"#,
    )
    .bind(thread_id)
    .fetch_one(pool)
    .await
}
