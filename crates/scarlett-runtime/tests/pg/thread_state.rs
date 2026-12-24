use std::error::Error;
use std::future::Future;

use scarlett_runtime::pg::thread_state::{ThreadStateStore, initialize_thread_state_in};
use serde_json::json;
use sqlx::{PgPool, postgres::PgPoolOptions};

type TestResult = Result<(), Box<dyn Error>>;

async fn fresh_store() -> Result<(PgPool, String, ThreadStateStore), Box<dyn Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL")
        .map_err(|_| "SCARLETT_PG_TEST_URL must be set to run this ignored test")?;
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let schema = format!("thread_state_{}_{nanos}", std::process::id());
    initialize_thread_state_in(&pool, &schema).await?;
    let store = ThreadStateStore::new(pool.clone(), &schema)?;
    Ok((pool, schema, store))
}

async fn drop_schema(pool: &PgPool, schema: &str) -> Result<(), sqlx::Error> {
    sqlx::query(&format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"))
        .execute(pool)
        .await?;
    Ok(())
}

/// A scratch database carrying both the memory thread tables and the public
/// scarlett_thread_state table, with two threads seeded.
async fn with_threads<F, Fut>(body: F) -> TestResult
where
    F: FnOnce(PgPool) -> Fut,
    Fut: Future<Output = TestResult>,
{
    let schema = format!(
        "{}{}",
        crate::support::MEMORY_THREADS_SCHEMA,
        crate::support::THREAD_STATE_DDL
    );
    crate::support::with_scratch_database(&schema, |pool| async move {
        for (thread, resource) in [("thread-a", "resource-a"), ("thread-b", "resource-b")] {
            sqlx::query(
                r#"INSERT INTO public.scarlett_threads (id, "resourceId", title, "createdAt", "updatedAt")
                   VALUES ($1, $2, 't', now(), now())"#,
            )
            .bind(thread)
            .bind(resource)
            .execute(&pool)
            .await?;
        }
        body(pool).await
    })
    .await
}

fn public_state(pool: &PgPool) -> Result<ThreadStateStore, Box<dyn Error>> {
    Ok(ThreadStateStore::new(pool.clone(), "public")?)
}

/// Deleting a memory thread must remove that thread's scarlett_thread_state
/// rows in the same sweep, and only that thread's rows.
#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn delete_thread_state_rows_with_the_thread() -> TestResult {
    with_threads(|pool| async move {
        let public = public_state(&pool)?;
        public
            .set_state("thread-a", "goal", &json!({"done": false}))
            .await?;
        public
            .set_state("thread-a", "task", &json!({"kind": "a"}))
            .await?;
        public
            .set_state("thread-b", "goal", &json!({"done": true}))
            .await?;

        scarlett_runtime::pg::memory_threads::delete_thread(&pool, "thread-a").await?;

        assert_eq!(public.get_state("thread-a", "goal").await?, None);
        assert_eq!(public.get_state("thread-a", "task").await?, None);
        assert_eq!(
            public.get_state("thread-b", "goal").await?,
            Some(json!({"done": true}))
        );
        Ok(())
    })
    .await
}

/// A successful locked delete must likewise sweep the thread's state rows and
/// leave another thread's rows alone.
#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn locked_delete_removes_only_the_deleted_threads_state_rows() -> TestResult {
    with_threads(|pool| async move {
        let public = public_state(&pool)?;
        public
            .set_state("thread-a", "goal", &json!({"done": false}))
            .await?;
        public
            .set_state("thread-b", "goal", &json!({"done": true}))
            .await?;

        assert!(
            scarlett_runtime::pg::memory_threads::delete_thread_locked(
                &pool,
                "thread-a",
                Some("resource-a"),
            )
            .await?
        );

        assert_eq!(public.get_state("thread-a", "goal").await?, None);
        assert_eq!(
            public.get_state("thread-b", "goal").await?,
            Some(json!({"done": true}))
        );
        Ok(())
    })
    .await
}

/// A locked delete refused on the resource scope must leave the thread's
/// state rows alone.
#[tokio::test]
#[ignore = "requires the disposable PostgreSQL lab"]
async fn refused_locked_delete_keeps_the_state_rows() -> TestResult {
    with_threads(|pool| async move {
        let public = public_state(&pool)?;
        public
            .set_state("thread-a", "goal", &json!({"done": false}))
            .await?;

        let refused = scarlett_runtime::pg::memory_threads::delete_thread_locked(
            &pool,
            "thread-a",
            Some("resource-b"),
        )
        .await;
        assert!(
            refused.is_err(),
            "a scoped delete must refuse the wrong owner"
        );

        assert_eq!(
            public.get_state("thread-a", "goal").await?,
            Some(json!({"done": false}))
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL"]
async fn missing_and_null_state_read_as_absent() -> TestResult {
    let (pool, schema, store) = fresh_store().await?;
    let outcome = async {
        assert_eq!(store.get_state("thread-a", "goal").await?, None);
        store.set_state("thread-a", "goal", &json!(null)).await?;
        assert_eq!(store.get_state("thread-a", "goal").await?, None);
        Ok::<(), Box<dyn Error>>(())
    }
    .await;
    drop_schema(&pool, &schema).await?;
    outcome
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL"]
async fn overwrite_replaces_value_and_keeps_created_at() -> TestResult {
    let (pool, schema, store) = fresh_store().await?;
    let outcome = async {
        store.set_state("thread-a", "goal", &json!({"objective": "first"})).await?;
        let created_before: (String,) = sqlx::query_as(&format!(
            "SELECT \"createdAt\"::text FROM \"{schema}\".\"scarlett_thread_state\" WHERE \"threadId\" = 'thread-a'"
        ))
        .fetch_one(&pool)
        .await?;
        store.set_state("thread-a", "goal", &json!({"objective": "second"})).await?;
        assert_eq!(
            store.get_state("thread-a", "goal").await?,
            Some(json!({"objective": "second"}))
        );
        let created_after: (String,) = sqlx::query_as(&format!(
            "SELECT \"createdAt\"::text FROM \"{schema}\".\"scarlett_thread_state\" WHERE \"threadId\" = 'thread-a'"
        ))
        .fetch_one(&pool)
        .await?;
        assert_eq!(created_before, created_after);
        Ok::<(), Box<dyn Error>>(())
    }
    .await;
    drop_schema(&pool, &schema).await?;
    outcome
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL"]
async fn state_is_keyed_by_thread_and_type() -> TestResult {
    let (pool, schema, store) = fresh_store().await?;
    let outcome = async {
        store
            .set_state("thread-a", "goal", &json!({"v": "g"}))
            .await?;
        store.set_state("thread-a", "task", &json!(["t"])).await?;
        store
            .set_state("thread-b", "goal", &json!({"v": "other"}))
            .await?;
        assert_eq!(
            store.get_state("thread-a", "goal").await?,
            Some(json!({"v": "g"}))
        );
        assert_eq!(
            store.get_state("thread-a", "task").await?,
            Some(json!(["t"]))
        );
        assert_eq!(
            store.get_state("thread-b", "goal").await?,
            Some(json!({"v": "other"}))
        );
        Ok::<(), Box<dyn Error>>(())
    }
    .await;
    drop_schema(&pool, &schema).await?;
    outcome
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL"]
async fn delete_removes_only_the_addressed_row() -> TestResult {
    let (pool, schema, store) = fresh_store().await?;
    let outcome = async {
        store
            .set_state("thread-a", "goal", &json!({"v": "g"}))
            .await?;
        store
            .set_state("thread-a", "task", &json!({"v": "t"}))
            .await?;
        store
            .set_state("thread-b", "goal", &json!({"v": "other"}))
            .await?;
        store.delete_state("thread-a", "goal").await?;
        store.delete_state("thread-a", "goal").await?;
        assert_eq!(store.get_state("thread-a", "goal").await?, None);
        assert_eq!(
            store.get_state("thread-a", "task").await?,
            Some(json!({"v": "t"}))
        );
        assert_eq!(
            store.get_state("thread-b", "goal").await?,
            Some(json!({"v": "other"}))
        );
        Ok::<(), Box<dyn Error>>(())
    }
    .await;
    drop_schema(&pool, &schema).await?;
    outcome
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL"]
async fn jsonb_string_scalar_is_reparsed_as_json_text() -> TestResult {
    let (pool, schema, store) = fresh_store().await?;
    let outcome = async {
        store.set_state("thread-c", "goal", &json!("42")).await?;
        assert_eq!(store.get_state("thread-c", "goal").await?, Some(json!(42)));
        store.set_state("thread-c", "goal", &json!("g")).await?;
        assert!(store.get_state("thread-c", "goal").await.is_err());
        Ok::<(), Box<dyn Error>>(())
    }
    .await;
    drop_schema(&pool, &schema).await?;
    outcome
}
