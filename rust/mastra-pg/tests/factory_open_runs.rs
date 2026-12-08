//! Replays reads captured by executing the installed Factory `OpenRunsStorage`
//! against synthetic low-level storage rows, then checks them against PostgreSQL.
//!
//! Tests require a disposable database over a private Unix socket. Set
//! `SCARLETT_PG_TEST_DISPOSABLE=yes`, `SCARLETT_PG_TEST_SOCKET_DIR` to its
//! absolute socket directory, and the `SCARLETT_PG_TEST_USER` and
//! `SCARLETT_PG_TEST_PASSWORD` credentials. The database name is fixed below.

use std::{
    collections::HashSet,
    error::Error,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use mastra_pg::factory_open_runs::{get, known, list_by_thread, list_running};
use serde_json::{Value, json};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};

const DATABASE: &str = "factory_open_runs_disposable";

static NEXT_SCHEMA_ID: AtomicU64 = AtomicU64::new(0);
const DDL: &str = include_str!("fixtures/factory_open_runs_ddl.sql");
const CORPUS: &str = include_str!("fixtures/factory_open_runs_reads.json");

struct PgFixture {
    pool: PgPool,
    schema: String,
    corpus: Value,
}

impl PgFixture {
    async fn destroy(self) -> Result<(), Box<dyn Error>> {
        let drop_result = sqlx::query(&format!("DROP SCHEMA IF EXISTS {} CASCADE", self.schema))
            .execute(&self.pool)
            .await;
        self.pool.close().await;
        drop_result?;
        Ok(())
    }
}

type TestResult = Result<(), Box<dyn Error>>;

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn scenario_known_matches_unique_run_and_import_membership() -> TestResult {
    // Given: run rows in every lifecycle state and legacy-import markers are in the fixture.
    let fixture = prepare_fixture().await?;
    // When: known is called with empty, repeated, imported, closed, and missing IDs.
    let replay = replay_known(&fixture.pool, &fixture.corpus).await;
    // Then: SQL results match the captured JavaScript Set membership.
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn scenario_get_distinguishes_missing_open_ended_closed_and_partial_rows() -> TestResult {
    // Given: imported-only, open, ended, closed, and partial-end rows are seeded.
    let fixture = prepare_fixture().await?;
    // When: each kickoff is read independently, including missing and imported-only IDs.
    let replay = replay_get(&fixture.pool, &fixture.corpus).await;
    // Then: row/end presence and nullable camelCase fields match the original adapter.
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn scenario_list_keeps_ended_rows_excludes_closed_and_sorts_by_created_then_kickoff()
-> TestResult {
    // Given: the same thread has open, ended, closed, and tie-timestamp rows.
    let fixture = prepare_fixture().await?;
    // When: each captured thread is listed from the ledger.
    let replay = replay_lists(&fixture.pool, &fixture.corpus).await;
    // Then: ended rows remain, closed/other-thread rows do not, and ties use kickoff order.
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database over a private Unix socket"]
async fn scenario_list_running_matches_captured_filter_and_order() -> TestResult {
    // Given: open, ended, closed, partial-end, other-thread, and tied rows are seeded.
    let fixture = prepare_fixture().await?;
    // When: listRunning reads the thread.
    let replay = replay_list_running(&fixture.pool, &fixture.corpus).await;
    // Then: only ended_at-null, closed_at-null rows match the captured result in order.
    let cleanup = fixture.destroy().await;
    replay?;
    cleanup?;
    Ok(())
}

async fn prepare_fixture() -> Result<PgFixture, Box<dyn Error>> {
    let corpus = serde_json::from_str(CORPUS)?;
    let (pool, schema) = fresh_pool().await?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    seed_rows(&pool, &corpus).await?;
    Ok(PgFixture {
        pool,
        schema,
        corpus,
    })
}

async fn fresh_pool() -> Result<(PgPool, String), Box<dyn Error>> {
    let options = socket_options()?;
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone())
        .await?;
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let sequence = NEXT_SCHEMA_ID.fetch_add(1, Ordering::Relaxed);
    let schema = format!(
        "factory_open_runs_{}_{}_{}",
        std::process::id(),
        nonce,
        sequence
    );
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    admin.close().await;

    let search_path = schema.clone();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(move |connection, _metadata| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {search_path}"))
                    .execute(&mut *connection)
                    .await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?;
    Ok((pool, schema))
}

fn socket_options() -> Result<PgConnectOptions, Box<dyn Error>> {
    if std::env::var("SCARLETT_PG_TEST_DISPOSABLE")?.as_str() != "yes" {
        return Err("SCARLETT_PG_TEST_DISPOSABLE must be yes".into());
    }
    let socket_dir = std::env::var("SCARLETT_PG_TEST_SOCKET_DIR")?;
    let path = Path::new(&socket_dir);
    if !path.is_absolute() || !path.is_dir() {
        return Err(
            "SCARLETT_PG_TEST_SOCKET_DIR must be an existing absolute Unix socket directory".into(),
        );
    }
    let username = std::env::var("SCARLETT_PG_TEST_USER")?;
    let password = std::env::var("SCARLETT_PG_TEST_PASSWORD")?;
    Ok(PgConnectOptions::new()
        .host(&socket_dir)
        .database(DATABASE)
        .username(&username)
        .password(&password))
}

async fn seed_rows(pool: &PgPool, corpus: &Value) -> Result<(), Box<dyn Error>> {
    let runs = corpus["input"]["runs"].as_array().ok_or("fixture runs")?;
    for row in runs {
        seed_run(pool, row).await?;
    }
    let imports = corpus["input"]["imports"]
        .as_array()
        .ok_or("fixture imports")?;
    for row in imports {
        sqlx::query(
            "INSERT INTO factory_open_run_imports (kickoff_id, imported_at) \
             VALUES ($1, $2::timestamptz)",
        )
        .bind(string_field(row, "kickoff_id")?)
        .bind(string_field(row, "imported_at")?)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn seed_run(pool: &PgPool, row: &Value) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        "INSERT INTO factory_open_runs \
         (kickoff_id, binding_id, role, started_by, org_id, factory_project_id, work_item_id, \
          work_item_name, session_id, thread_id, branch, owner_id, heartbeat_at, started_at, \
          end_reason, ended_at, closed_at, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, \
                 $18::timestamptz)",
    )
    .bind(string_field(row, "kickoff_id")?)
    .bind(string_field(row, "binding_id")?)
    .bind(string_field(row, "role")?)
    .bind(string_field(row, "started_by")?)
    .bind(string_field(row, "org_id")?)
    .bind(string_field(row, "factory_project_id")?)
    .bind(string_field(row, "work_item_id")?)
    .bind(optional_string_field(row, "work_item_name")?)
    .bind(string_field(row, "session_id")?)
    .bind(string_field(row, "thread_id")?)
    .bind(string_field(row, "branch")?)
    .bind(optional_string_field(row, "owner_id")?)
    .bind(optional_integer_field(row, "heartbeat_at")?)
    .bind(optional_integer_field(row, "started_at")?)
    .bind(optional_string_field(row, "end_reason")?)
    .bind(optional_integer_field(row, "ended_at")?)
    .bind(optional_integer_field(row, "closed_at")?)
    .bind(string_field(row, "created_at")?)
    .execute(pool)
    .await?;
    Ok(())
}

async fn replay_known(pool: &PgPool, corpus: &Value) -> TestResult {
    let scenarios = scenarios_for(corpus, "known")?;
    assert_eq!(scenarios.len(), 2);
    for scenario in scenarios {
        let requested = string_array(&scenario["args"]["kickoffIds"])?;
        let actual = known(pool, &requested)
            .await?
            .into_iter()
            .collect::<HashSet<_>>();
        assert_eq!(
            actual,
            captured_known_ids(scenario)?,
            "{}",
            scenario["name"]
        );
    }
    Ok(())
}

async fn replay_get(pool: &PgPool, corpus: &Value) -> TestResult {
    let scenarios = scenarios_for(corpus, "get")?;
    assert_eq!(scenarios.len(), 7);
    for scenario in scenarios {
        let kickoff_id = string_field(&scenario["args"], "kickoffId")?;
        let actual = match get(pool, kickoff_id).await? {
            Some(view) => serde_json::to_value(view)?,
            None => json!({"$undefined":true}),
        };
        assert_eq!(
            actual, scenario["outcome"]["result"],
            "{}",
            scenario["name"]
        );
    }
    Ok(())
}

async fn replay_lists(pool: &PgPool, corpus: &Value) -> TestResult {
    let scenarios = scenarios_for(corpus, "listByThread")?;
    assert_eq!(scenarios.len(), 2);
    for scenario in scenarios {
        let thread_id = string_field(&scenario["args"], "threadId")?;
        let actual = serde_json::to_value(list_by_thread(pool, thread_id).await?)?;
        assert_eq!(
            actual, scenario["outcome"]["result"],
            "{}",
            scenario["name"]
        );
    }
    Ok(())
}

async fn replay_list_running(pool: &PgPool, corpus: &Value) -> TestResult {
    let scenarios = scenarios_for(corpus, "listRunning")?;
    assert_eq!(scenarios.len(), 2);
    for scenario in scenarios {
        let thread_id = string_field(&scenario["args"], "threadId")?;
        let actual = serde_json::to_value(list_running(pool, thread_id).await?)?;
        assert_eq!(
            actual, scenario["outcome"]["result"],
            "{}",
            scenario["name"]
        );
    }
    Ok(())
}

fn scenarios_for<'a>(corpus: &'a Value, op: &str) -> Result<Vec<&'a Value>, Box<dyn Error>> {
    Ok(corpus["scenarios"]
        .as_array()
        .ok_or("fixture scenarios")?
        .iter()
        .filter(|scenario| scenario["op"].as_str() == Some(op))
        .collect())
}

fn captured_known_ids(scenario: &Value) -> Result<HashSet<String>, Box<dyn Error>> {
    Ok(string_array(&scenario["outcome"]["result"]["$set"])?
        .into_iter()
        .collect())
}

fn string_array(value: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    value
        .as_array()
        .ok_or("fixture value is not an array")?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or("fixture item is not a string".into())
        })
        .collect()
}

fn string_field<'a>(row: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    row.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("fixture field {key} is not a string").into())
}

fn optional_string_field<'a>(row: &'a Value, key: &str) -> Result<Option<&'a str>, Box<dyn Error>> {
    match row.get(key) {
        Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        _ => Err(format!("fixture field {key} is not nullable text").into()),
    }
}

fn optional_integer_field(row: &Value, key: &str) -> Result<Option<i64>, Box<dyn Error>> {
    match row.get(key) {
        Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| format!("fixture field {key} is not an i64").into()),
        _ => Err(format!("fixture field {key} is not nullable i64").into()),
    }
}
