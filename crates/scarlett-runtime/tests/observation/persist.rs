use std::{
    error::Error,
    future::Future,
    io,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use scarlett_runtime::observation::observe::{
    persist::{AbortCheck, PersistInput, persist_thread},
    temporal::TemporalMessage,
    thread_metadata::ExtractorSlot,
};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};

type TestResult = Result<(), Box<dyn Error>>;

const LAB_MARKER_URL: &str = "postgres://factory:factory@127.0.0.1:54339/scarlett_pg_workflow_test";
const ADMIN_URL: &str = "postgres://factory:factory@127.0.0.1:54339/postgres";
const SCHEMA: &str = r#"
CREATE TABLE public.scarlett_threads (
    id text NOT NULL PRIMARY KEY,
    "resourceId" text NOT NULL,
    title text,
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now()
);
"#;
static NEXT_DATABASE: AtomicU64 = AtomicU64::new(0);

async fn with_database<F, Fut>(body: F) -> TestResult
where
    F: FnOnce(PgPool) -> Fut,
    Fut: Future<Output = TestResult>,
{
    if std::env::var("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB").as_deref() != Ok("yes")
        || std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL").as_deref() != Ok(LAB_MARKER_URL)
    {
        return Err(io::Error::other("persist tests require the disposable PostgreSQL lab").into());
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let name = format!(
        "persist_{}_{nanos}_{}",
        std::process::id(),
        NEXT_DATABASE.fetch_add(1, Ordering::Relaxed)
    );
    let mut admin = PgConnection::connect(ADMIN_URL).await?;
    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(&mut admin)
        .await?;
    let options: PgConnectOptions = ADMIN_URL.parse::<PgConnectOptions>()?.database(&name);
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await?;
    sqlx::raw_sql(SCHEMA).execute(&pool).await?;

    let outcome = body(pool.clone()).await;
    pool.close().await;
    sqlx::query(&format!("DROP DATABASE \"{name}\" WITH (FORCE)"))
        .execute(&mut admin)
        .await?;
    outcome
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn persist_thread_writes_the_planned_title_and_metadata() -> TestResult {
    with_database(|pool| async move {
        sqlx::query(
            r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt")
               VALUES ('thread-persist', 'resource-persist', 'Old', '{"titlePinned": false, "keep": 1}',
                       now(), now())"#,
        )
        .execute(&pool)
        .await?;
        let messages = [TemporalMessage {
            id: "m2".to_owned(),
            created_at_ms: 2000.0,
            part_created_at_ms: Vec::new(),
            metadata: Value::Null,
        }];
        let extracted = [("topic".to_owned(), json!("rust"))];
        let extractors = [ExtractorSlot {
            slug: "topic",
            metadata_key_path: Some("extracted.topic"),
        }];
        let input = PersistInput {
            thread_title: Some("  Plan the rollout  "),
            suggested_continuation: Some("continue"),
            current_task: Some("ship it"),
            extracted_values: &extracted,
            extractors: &extractors,
            messages: &messages,
        };

        let persisted = persist_thread(&pool, 9_000, "thread-persist", "resource-persist", &input, None)
            .await?
            .ok_or("thread missing")?;
        assert_eq!(persisted.old_title.as_deref(), Some("Old"));
        assert_eq!(persisted.thread.title.as_deref(), Some("Plan the rollout"));
        assert_eq!(persisted.thread.updated_at_ms, 9_000);
        assert_eq!(persisted.thread.metadata["keep"], json!(1));
        assert_eq!(
            persisted.thread.metadata["scarlett"]["om"]["extracted"],
            json!({ "topic": "rust" })
        );
        assert_eq!(
            persisted.thread.metadata["scarlett"]["om"]["lastObservedMessageCursor"],
            json!({ "createdAt": "1970-01-01T00:00:02.000Z", "id": "m2" })
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn persist_thread_of_an_unknown_thread_writes_nothing() -> TestResult {
    with_database(|pool| async move {
        let input = PersistInput {
            thread_title: Some("Anything"),
            suggested_continuation: None,
            current_task: None,
            extracted_values: &[],
            extractors: &[],
            messages: &[],
        };
        #[derive(Debug)]
        struct Aborted;
        impl AbortCheck for Aborted {
            fn reason(&self) -> Option<Value> {
                Some(json!("stop"))
            }
        }
        let aborted = Aborted;
        assert!(
            persist_thread(
                &pool,
                1,
                "missing",
                "resource-persist",
                &input,
                Some(&aborted)
            )
            .await?
            .is_none()
        );
        Ok(())
    })
    .await
}
