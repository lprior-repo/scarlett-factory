//! The session-title transcript reads a thread's messages by thread id alone, as the original
//! controller does. The resource-scoped reader must not hide them when the request's resource
//! differs from the resource stored on the messages.

use mastra_pg::mastra_memory::{Order, list_messages, list_thread_messages};
use sqlx::{PgPool, postgres::PgPoolOptions};

const DDL: &str = include_str!("fixtures/memory_threads_ddl.sql");
const RESET: &str = "DROP TABLE IF EXISTS public.mastra_threads, public.mastra_messages, \
    public.mastra_memory_run_fences, public.memory_messages_3 CASCADE";

async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(RESET).execute(pool).await?;
    sqlx::raw_sql(DDL).execute(pool).await?;
    sqlx::raw_sql(
        r#"INSERT INTO public.mastra_messages (id, thread_id, content, role, type, "createdAt", "resourceId") VALUES
        ('m1', 't1', '{"format":2,"parts":[{"type":"text","text":"name me"}]}', 'user', 'v2', '2026-01-01 00:00:00', 'user-a'),
        ('m2', 't1', '{"format":2,"parts":[{"type":"text","text":"ok"}]}', 'assistant', 'v2', '2026-01-01 00:00:01', 'user-a')"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL; the test drops tables"]
async fn thread_read_ignores_resource_id_that_resource_scoped_read_requires()
-> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL").unwrap_or_default();
    assert!(
        !url.is_empty(),
        "SCARLETT_PG_TEST_URL must name a disposable PostgreSQL database; the test drops tables"
    );
    let pool = PgPoolOptions::new().max_connections(2).connect(&url).await?;
    seed(&pool).await?;

    let by_thread = list_thread_messages(&pool, "t1", 0, 20, Order::Desc).await?;
    let ids: Vec<&str> = by_thread.iter().filter_map(|m| m["id"].as_str()).collect();
    assert_eq!(ids, ["m2", "m1"], "thread read must return the whole thread, newest first");

    let owner = list_messages(&pool, "t1", "user-a", 0, 20, Order::Desc).await?;
    assert_eq!(owner.len(), 2, "resource-scoped read with the owning resource");

    let other = list_messages(&pool, "t1", "user-b", 0, 20, Order::Desc).await?;
    assert!(other.is_empty(), "resource-scoped read hides a thread from another resource");
    Ok(())
}
