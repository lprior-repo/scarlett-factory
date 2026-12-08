//! Replays the thread step of `ObservationStrategy.persist` against
//! `fixtures/persist-plan-dist-vectors.json`. Each `expected` is produced by the dist's own
//! `setThreadOMMetadata`/`resolveThreadTitleUpdate` (see `dump-persist-plan-vectors.mjs`), never
//! typed by hand.

use std::{
    error::Error,
    future::Future,
    io,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use mastra_om::observe::{
    persist::{AbortCheck, PersistInput, persist_thread, plan_thread_patch},
    temporal::TemporalMessage,
    thread_metadata::ExtractorSlot,
};
use mastra_pg::thread_store::Thread;
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};

type TestResult = Result<(), Box<dyn Error>>;

const LAB_MARKER_URL: &str = "postgres://factory:factory@127.0.0.1:54339/scarlett_pg_workflow_test";
const ADMIN_URL: &str = "postgres://factory:factory@127.0.0.1:54339/postgres";
/// `mastra_threads` as `@mastra/pg` creates it (same DDL as `mastra-pg/tests/thread_store.rs`).
const SCHEMA: &str = r#"
CREATE TABLE public.mastra_threads (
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

fn vectors() -> Result<Vec<Value>, serde_json::Error> {
    serde_json::from_str(include_str!("fixtures/persist-plan-dist-vectors.json"))
}

/// `metadataKeyPath: false` is `None`, the dist's skipped slot.
fn slots(list: &Value) -> Result<Vec<ExtractorSlot<'_>>, Box<dyn Error>> {
    list.as_array()
        .ok_or("extractors")?
        .iter()
        .map(|slot| {
            let slug = slot["slug"].as_str().ok_or("slug")?;
            let metadata_key_path = match &slot["metadataKeyPath"] {
                Value::String(path) => Some(path.as_str()),
                Value::Bool(false) => None,
                other => return Err(format!("unexpected metadataKeyPath {other}").into()),
            };
            Ok(ExtractorSlot {
                slug,
                metadata_key_path,
            })
        })
        .collect()
}

fn messages(list: &Value) -> Result<Vec<TemporalMessage>, Box<dyn Error>> {
    list.as_array()
        .ok_or("messages")?
        .iter()
        .map(|message| {
            Ok(TemporalMessage {
                id: message["id"].as_str().ok_or("id")?.to_owned(),
                created_at_ms: message["createdAtMs"].as_f64().ok_or("createdAtMs")?,
                part_created_at_ms: Vec::new(),
                metadata: Value::Null,
            })
        })
        .collect()
}

/// The `processed.extractors` override takes the place of the config list when present.
fn resolved_extractors(case: &Value) -> &Value {
    case["processed"]
        .get("extractors")
        .unwrap_or(&case["extractors"])
}

fn extracted_values(case: &Value) -> Vec<(String, Value)> {
    // An absent `extractedValues` is `undefined` to the dist, which reads no values.
    case["processed"]["extractedValues"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(slug, value)| (slug.clone(), value.clone()))
        .collect()
}

fn thread_of(case: &Value) -> Thread {
    Thread {
        id: "thread-persist".to_owned(),
        resource_id: "resource-persist".to_owned(),
        title: case["thread"]["title"].as_str().map(str::to_owned),
        metadata: case["thread"]["metadata"].clone(),
        created_at_ms: 0,
        updated_at_ms: 0,
    }
}

#[test]
fn plan_matches_dist_for_every_vector() -> TestResult {
    let cases = vectors()?;
    assert_eq!(cases.len(), 6);
    for case in &cases {
        let name = case["name"].as_str().ok_or("name")?;
        let extractors = slots(resolved_extractors(case))?;
        let extracted = extracted_values(case);
        let messages = messages(&case["messages"])?;
        let input = PersistInput {
            thread_title: case["processed"]["threadTitle"].as_str(),
            suggested_continuation: case["processed"]["suggestedContinuation"].as_str(),
            current_task: case["processed"]["currentTask"].as_str(),
            extracted_values: &extracted,
            extractors: &extractors,
            messages: &messages,
        };
        let patch = plan_thread_patch(&thread_of(case), &input)?;
        let expected = &case["expected"];
        assert_eq!(
            patch.title.as_deref(),
            expected["title"].as_str(),
            "title of {name:?}"
        );
        assert_eq!(
            Value::Object(patch.metadata),
            expected["metadata"],
            "metadata of {name:?}"
        );
    }
    Ok(())
}

/// Runs `body` against a fresh database with the recorded schema, then drops it.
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
async fn persist_thread_writes_the_planned_title_and_metadata() -> TestResult {
    with_database(|pool| async move {
        sqlx::query(
            r#"INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt")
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

        let persisted = persist_thread(&pool, 9_000, "thread-persist", &input, None)
            .await?
            .ok_or("thread missing")?;
        assert_eq!(persisted.old_title.as_deref(), Some("Old"));
        assert_eq!(persisted.thread.title.as_deref(), Some("Plan the rollout"));
        assert_eq!(persisted.thread.updated_at_ms, 9_000);
        assert_eq!(persisted.thread.metadata["keep"], json!(1));
        assert_eq!(
            persisted.thread.metadata["mastra"]["om"]["extracted"],
            json!({ "topic": "rust" })
        );
        assert_eq!(
            persisted.thread.metadata["mastra"]["om"]["lastObservedMessageCursor"],
            json!({ "createdAt": "1970-01-01T00:00:02.000Z", "id": "m2" })
        );
        Ok(())
    })
    .await
}

#[tokio::test]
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
            persist_thread(&pool, 1, "missing", &input, Some(&aborted))
                .await?
                .is_none()
        );
        Ok(())
    })
    .await
}
