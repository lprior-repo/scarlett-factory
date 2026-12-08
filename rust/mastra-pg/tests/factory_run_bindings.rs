//! Stale run-binding sweep against a real PostgreSQL server, replaying the rows and outputs that
//! the shipped `revokeStaleRunBindings` produced (`parity/factory-run-bindings-sweep.json`).
//!
//! Run with `SCARLETT_PG_TEST_URL=postgres://user:pass@127.0.0.1:PORT/db cargo test -- --ignored`.
//! The variable must be set: the test is `#[ignore]`d and fails loudly without it. Each run uses its own schema.

use std::collections::HashMap;
use std::error::Error;
use std::sync::Mutex;

use mastra_pg::factory_run_bindings::{
    CardState, RunBinding, RunBindingJudge, revoke_run_binding, revoke_stale_run_bindings,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

type TestResult = Result<(), Box<dyn Error>>;

const DDL: &str = "
CREATE TABLE factory_run_bindings (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    role text NOT NULL,
    thread_id text NOT NULL,
    resource_id text NOT NULL,
    session_id text NOT NULL,
    branch text NOT NULL,
    status text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    revoked_at timestamp with time zone,
    stop_requested_at timestamp with time zone
);
";

const FIXTURE: &str = include_str!("../parity/factory-run-bindings-sweep.json");

/// The original's keep predicate in the capture: keeps only the `keep-me` role, and records each call.
/// Card reads return no card, as `WorkItemsStorage.get` does for items absent from the store.
struct CapturedJudge {
    keep_calls: Mutex<Vec<String>>,
}

impl RunBindingJudge for CapturedJudge {
    type CardError = std::convert::Infallible;

    async fn keep(&self, binding: &RunBinding) -> bool {
        if let Ok(mut calls) = self.keep_calls.lock() {
            calls.push(binding.id.clone());
        }
        binding.role == "keep-me"
    }

    async fn card(
        &self,
        _org_id: &str,
        _work_item_id: &str,
    ) -> Result<Option<CardState>, Self::CardError> {
        Ok(None)
    }
}

async fn fresh_pool(schema: &str) -> Result<PgPool, Box<dyn Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL")
        .map_err(|_| "SCARLETT_PG_TEST_URL must name a disposable PostgreSQL database")?;
    let admin = PgPool::connect(&url).await?;
    sqlx::query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(&admin)
        .await?;
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    admin.close().await;

    let search_path = schema.to_owned();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(move |conn, _meta| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {search_path}"))
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    Ok(pool)
}

fn str_field<'a>(row: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    row[key]
        .as_str()
        .ok_or_else(|| format!("fixture field {key} is not a string").into())
}

fn ms_field(row: &Value, key: &str) -> Result<Option<i64>, Box<dyn Error>> {
    match &row[key] {
        Value::Null => Ok(None),
        value => {
            Ok(Some(value.as_i64().ok_or_else(|| {
                format!("fixture field {key} is not an integer")
            })?))
        }
    }
}

fn sorted_strings(value: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    let mut items = value
        .as_array()
        .ok_or("fixture list is not an array")?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or("fixture list item is not a string")
        })
        .collect::<Result<Vec<_>, _>>()?;
    items.sort();
    Ok(items)
}

async fn seed_rows(pool: &PgPool, fixture: &Value) -> Result<(), Box<dyn Error>> {
    for row in fixture["input"].as_array().ok_or("input")? {
        sqlx::query(
            "INSERT INTO factory_run_bindings
             (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id,
              session_id, branch, status, created_at, revoked_at, stop_requested_at)
             VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, $9, $10,
                     to_timestamp($11::float8 / 1000::float8),
                     CASE WHEN $12::float8 IS NULL THEN NULL
                          ELSE to_timestamp($12::float8 / 1000::float8) END,
                     NULL)",
        )
        .bind(str_field(row, "id")?)
        .bind(str_field(row, "org_id")?)
        .bind(str_field(row, "factory_project_id")?)
        .bind(str_field(row, "work_item_id")?)
        .bind(str_field(row, "role")?)
        .bind(str_field(row, "thread_id")?)
        .bind(str_field(row, "resource_id")?)
        .bind(str_field(row, "session_id")?)
        .bind(str_field(row, "branch")?)
        .bind(str_field(row, "status")?)
        .bind(ms_field(row, "created_at")?.ok_or("created_at")? as f64)
        .bind(ms_field(row, "revoked_at")?.map(|ms| ms as f64))
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn assert_expected_rows(pool: &PgPool, expected: &Value) -> Result<(), Box<dyn Error>> {
    let rows = sqlx::query(
        "SELECT id::text AS id, status,
                FLOOR(EXTRACT(EPOCH FROM revoked_at) * 1000)::bigint AS revoked_at_ms
         FROM factory_run_bindings ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    let mut actual_rows = Vec::new();
    for row in &rows {
        let id: String = sqlx::Row::try_get(row, "id")?;
        let status: String = sqlx::Row::try_get(row, "status")?;
        let revoked_at_ms: Option<i64> = sqlx::Row::try_get(row, "revoked_at_ms")?;
        actual_rows.push(json!({"id": id, "status": status, "revoked_at": revoked_at_ms}));
    }
    let mut expected_rows = expected["rows"]
        .as_array()
        .ok_or("expected rows")?
        .iter()
        .map(|row| {
            Ok(json!({
                "id": str_field(row, "id")?,
                "status": str_field(row, "status")?,
                "revoked_at": ms_field(row, "revoked_at")?,
            }))
        })
        .collect::<Result<Vec<Value>, Box<dyn Error>>>()?;
    expected_rows.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    assert_eq!(actual_rows, expected_rows);
    Ok(())
}

fn binding_from_row(row: &Value) -> Result<RunBinding, Box<dyn Error>> {
    Ok(RunBinding {
        id: str_field(row, "id")?.to_owned(),
        org_id: str_field(row, "org_id")?.to_owned(),
        factory_project_id: str_field(row, "factory_project_id")?.to_owned(),
        work_item_id: str_field(row, "work_item_id")?.to_owned(),
        role: str_field(row, "role")?.to_owned(),
        thread_id: str_field(row, "thread_id")?.to_owned(),
        resource_id: str_field(row, "resource_id")?.to_owned(),
        session_id: str_field(row, "session_id")?.to_owned(),
        branch: str_field(row, "branch")?.to_owned(),
        created_at_ms: ms_field(row, "created_at")?.ok_or("created_at")?,
    })
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn sweep_matches_shipped_revoke_stale_run_bindings() -> TestResult {
    let pool = fresh_pool("run_bindings_sweep").await?;
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let older_than_ms = fixture["olderThanMs"].as_i64().ok_or("olderThanMs")?;
    let now_ms = fixture["nowMs"].as_i64().ok_or("nowMs")?;
    seed_rows(&pool, &fixture).await?;

    let judge = CapturedJudge {
        keep_calls: Mutex::new(Vec::new()),
    };
    let mut revoked_ids = Vec::new();
    let revoked = revoke_stale_run_bindings(&pool, &judge, older_than_ms, now_ms, |binding| {
        revoked_ids.push(binding.id.clone());
    })
    .await?;

    let expected = &fixture["expected"];
    assert_eq!(
        revoked,
        expected["revokedCount"].as_u64().ok_or("revokedCount")? as usize
    );
    revoked_ids.sort();
    assert_eq!(revoked_ids, sorted_strings(&expected["revokedIds"])?);

    let mut keep_calls = judge
        .keep_calls
        .lock()
        .map_err(|_| "keep calls lock poisoned")?
        .clone();
    keep_calls.sort();
    assert_eq!(keep_calls, sorted_strings(&expected["keepCalls"])?);
    assert_expected_rows(&pool, expected).await?;
    assert_already_revoked_stays(&pool, &fixture, now_ms).await
}

async fn assert_already_revoked_stays(pool: &PgPool, fixture: &Value, now_ms: i64) -> TestResult {
    let already_revoked = fixture["input"]
        .as_array()
        .ok_or("input")?
        .iter()
        .find(|row| row["status"] == "revoked")
        .ok_or("fixture has no revoked row")?;
    let already = binding_from_row(already_revoked)?;
    assert!(!revoke_run_binding(pool, &already, now_ms).await?);
    Ok(())
}

const LIVE_FIXTURE: &str = include_str!("../parity/factory-run-bindings-live-cards.json");

/// Keeps only the `keep-me` role and answers card reads from the fixture's cards. A card is terminal
/// when it sits in the `done` stage, the predicate the capture installed with `useTerminalPhasePredicate`.
struct LiveCardJudge {
    cards: HashMap<(String, String), CardState>,
    keep_calls: Mutex<Vec<String>>,
}

impl RunBindingJudge for LiveCardJudge {
    type CardError = std::convert::Infallible;

    async fn keep(&self, binding: &RunBinding) -> bool {
        if let Ok(mut calls) = self.keep_calls.lock() {
            calls.push(binding.id.clone());
        }
        binding.role == "keep-me"
    }

    async fn card(
        &self,
        org_id: &str,
        work_item_id: &str,
    ) -> Result<Option<CardState>, Self::CardError> {
        Ok(self
            .cards
            .get(&(org_id.to_owned(), work_item_id.to_owned()))
            .cloned())
    }
}

fn live_card_judge(fixture: &Value) -> Result<LiveCardJudge, Box<dyn Error>> {
    let mut cards = HashMap::new();
    for card in fixture["cards"].as_array().ok_or("fixture cards")? {
        let stages = card["stages"].as_array().ok_or("card stages")?;
        let state = CardState {
            factory_project_id: str_field(card, "factoryProjectId")?.to_owned(),
            stage_count: stages.len(),
            terminal: stages.iter().any(|stage| stage == "done"),
        };
        cards.insert(
            (
                str_field(card, "orgId")?.to_owned(),
                str_field(card, "id")?.to_owned(),
            ),
            state,
        );
    }
    Ok(LiveCardJudge {
        cards,
        keep_calls: Mutex::new(Vec::new()),
    })
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn sweep_keeps_live_cards_and_matches_shipped_card_rules() -> TestResult {
    let pool = fresh_pool("run_bindings_live").await?;
    let fixture: Value = serde_json::from_str(LIVE_FIXTURE)?;
    let older_than_ms = fixture["olderThanMs"].as_i64().ok_or("olderThanMs")?;
    let now_ms = fixture["nowMs"].as_i64().ok_or("nowMs")?;
    seed_rows(&pool, &fixture).await?;

    let judge = live_card_judge(&fixture)?;
    let mut revoked_ids = Vec::new();
    let revoked = revoke_stale_run_bindings(&pool, &judge, older_than_ms, now_ms, |binding| {
        revoked_ids.push(binding.id.clone());
    })
    .await?;

    let expected = &fixture["expected"];
    assert_eq!(
        revoked,
        expected["revokedCount"].as_u64().ok_or("revokedCount")? as usize
    );
    revoked_ids.sort();
    assert_eq!(revoked_ids, sorted_strings(&expected["revokedIds"])?);

    let mut keep_calls = judge
        .keep_calls
        .lock()
        .map_err(|_| "keep calls lock poisoned")?
        .clone();
    keep_calls.sort();
    assert_eq!(keep_calls, sorted_strings(&expected["keepCalls"])?);
    assert_expected_rows(&pool, expected).await
}
