//! Stale run-binding sweep against a real PostgreSQL server, replaying the rows and outputs that
//! the shipped `revokeStaleRunBindings` produced (`parity/factory-run-bindings-sweep.json`).
//!
//! Run with `SCARLETT_PG_TEST_URL=postgres://user:pass@127.0.0.1:PORT/db cargo test -- --ignored`.
//! The variable must be set: the test is `#[ignore]`d and fails loudly without it. Each run uses its own schema.

use std::collections::HashMap;
use std::error::Error;
use std::sync::Mutex;
use std::time::Duration;

use mastra_pg::factory_run_bindings::{
    CardState, RunBinding, RunBindingJudge, RunBindingListRequest, RunBindingRevocation,
    RunBindingSessionAddress, RunBindingSessionLookup, RunBindingWorkItems,
    TerminalDecisionSupersession, TerminalDecisionSupersessionResult, find_run_binding_by_session,
    list_run_bindings, revoke_run_binding, revoke_run_bindings_for_work_item,
    revoke_stale_run_bindings, supersede_terminal_decisions_for_work_item,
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
CREATE TABLE factory_deferred_decisions (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    evaluation_id text NOT NULL,
    work_item_id text,
    source_key text,
    idempotency_key text NOT NULL,
    causal_chain jsonb NOT NULL,
    actor jsonb,
    decision jsonb NOT NULL,
    status text NOT NULL,
    attempts integer NOT NULL,
    delivery_generation integer NOT NULL DEFAULT 0,
    failure_occurrence integer NOT NULL DEFAULT 0,
    available_at timestamptz NOT NULL,
    lease_owner text,
    lease_expires_at timestamptz,
    last_error text,
    failure_code text,
    approved_at timestamptz,
    approved_by text,
    completed_at timestamptz,
    created_at timestamptz NOT NULL,
    updated_at timestamptz NOT NULL
);
CREATE TABLE factory_attention_receipts (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    user_id text NOT NULL,
    kind text NOT NULL,
    source_id text NOT NULL,
    occurrence bigint NOT NULL,
    state text NOT NULL,
    read_at timestamptz NOT NULL,
    archived_at timestamptz,
    created_at timestamptz NOT NULL,
    updated_at timestamptz NOT NULL
);
";

const FIXTURE: &str = include_str!("../parity/factory-run-bindings-sweep.json");
const TERMINAL_FIXTURE: &str = include_str!("../parity/factory-terminal-cleanup.json");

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
fn optional_string_field(row: &Value, key: &str) -> Result<Option<String>, Box<dyn Error>> {
    match &row[key] {
        Value::Null => Ok(None),
        value => value
            .as_str()
            .map(str::to_owned)
            .map(Some)
            .ok_or_else(|| format!("fixture field {key} is not a string").into()),
    }
}

fn required_time_field(row: &Value, key: &str) -> Result<f64, Box<dyn Error>> {
    Ok(
        ms_field(row, key)?.ok_or_else(|| format!("fixture field {key} is not a timestamp"))?
            as f64,
    )
}

fn optional_time_field(row: &Value, key: &str) -> Result<Option<f64>, Box<dyn Error>> {
    Ok(ms_field(row, key)?.map(|value| value as f64))
}

async fn seed_terminal_fixture(pool: &PgPool, fixture: &Value) -> TestResult {
    for row in fixture["input"]["bindings"]
        .as_array()
        .ok_or("fixture bindings")?
    {
        sqlx::query(
            "INSERT INTO factory_run_bindings (
                id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id,
                session_id, branch, status, created_at, revoked_at)
             VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, $9, $10,
                     to_timestamp($11::float8 / 1000::float8),
                     to_timestamp($12::float8 / 1000::float8))",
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
        .bind(required_time_field(row, "created_at_ms")?)
        .bind(optional_time_field(row, "revoked_at_ms")?)
        .execute(pool)
        .await?;
    }
    for row in fixture["input"]["decisions"]
        .as_array()
        .ok_or("fixture decisions")?
    {
        sqlx::query(
            "INSERT INTO factory_deferred_decisions (
                id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key,
                causal_chain, decision, status, attempts, delivery_generation, failure_occurrence,
                available_at, last_error, failure_code, completed_at, created_at, updated_at)
             VALUES ($1::uuid, $2, $3, $4, $5, $6, $7::jsonb, $8::jsonb, $9, $10, $11, $12,
                     to_timestamp($13::float8 / 1000::float8), $14, $15,
                     to_timestamp($16::float8 / 1000::float8),
                     to_timestamp($17::float8 / 1000::float8),
                     to_timestamp($18::float8 / 1000::float8))",
        )
        .bind(str_field(row, "id")?)
        .bind(str_field(row, "org_id")?)
        .bind(str_field(row, "factory_project_id")?)
        .bind(str_field(row, "evaluation_id")?)
        .bind(str_field(row, "work_item_id")?)
        .bind(str_field(row, "idempotency_key")?)
        .bind(row["causal_chain"].clone())
        .bind(row["decision"].clone())
        .bind(str_field(row, "status")?)
        .bind(row["attempts"].as_i64().ok_or("decision attempts")?)
        .bind(
            row["delivery_generation"]
                .as_i64()
                .ok_or("decision delivery generation")?,
        )
        .bind(
            row["failure_occurrence"]
                .as_i64()
                .ok_or("decision failure occurrence")?,
        )
        .bind(required_time_field(row, "available_at_ms")?)
        .bind(optional_string_field(row, "last_error")?)
        .bind(optional_string_field(row, "failure_code")?)
        .bind(optional_time_field(row, "completed_at_ms")?)
        .bind(required_time_field(row, "created_at_ms")?)
        .bind(required_time_field(row, "updated_at_ms")?)
        .execute(pool)
        .await?;
    }
    for row in fixture["input"]["receipts"]
        .as_array()
        .ok_or("fixture receipts")?
    {
        sqlx::query(
            "INSERT INTO factory_attention_receipts (
                id, org_id, factory_project_id, user_id, kind, source_id, occurrence, state,
                read_at, archived_at, created_at, updated_at)
             VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8,
                     to_timestamp($9::float8 / 1000::float8),
                     to_timestamp($10::float8 / 1000::float8),
                     to_timestamp($11::float8 / 1000::float8),
                     to_timestamp($12::float8 / 1000::float8))",
        )
        .bind(str_field(row, "id")?)
        .bind(str_field(row, "org_id")?)
        .bind(str_field(row, "factory_project_id")?)
        .bind(str_field(row, "user_id")?)
        .bind(str_field(row, "kind")?)
        .bind(str_field(row, "source_id")?)
        .bind(row["occurrence"].as_i64().ok_or("receipt occurrence")?)
        .bind(str_field(row, "state")?)
        .bind(required_time_field(row, "read_at_ms")?)
        .bind(optional_time_field(row, "archived_at_ms")?)
        .bind(required_time_field(row, "created_at_ms")?)
        .bind(required_time_field(row, "updated_at_ms")?)
        .execute(pool)
        .await?;
    }
    Ok(())
}

fn terminal_binding_value(
    binding: &mastra_pg::factory_run_bindings::TerminalRunBindingRecord,
) -> Value {
    json!({
        "id": binding.id,
        "org_id": binding.org_id,
        "factory_project_id": binding.factory_project_id,
        "work_item_id": binding.work_item_id,
        "role": binding.role,
        "thread_id": binding.thread_id,
        "resource_id": binding.resource_id,
        "session_id": binding.session_id,
        "branch": binding.branch,
        "status": binding.status,
        "created_at_ms": binding.created_at_ms,
        "revoked_at_ms": binding.revoked_at_ms,
    })
}

fn terminal_session_address<'a>(
    fixture: &'a Value,
    name: &str,
) -> Result<RunBindingSessionAddress<'a>, Box<dyn Error>> {
    let address = &fixture["input"]["addresses"][name];
    Ok(RunBindingSessionAddress {
        factory_project_id: str_field(address, "factory_project_id")?,
        thread_id: str_field(address, "thread_id")?,
        resource_id: str_field(address, "resource_id")?,
        session_id: str_field(address, "session_id")?,
    })
}

async fn terminal_binding_states(pool: &PgPool) -> Result<Vec<Value>, Box<dyn Error>> {
    let rows = sqlx::query(
        "SELECT id::text AS id, status,
                FLOOR(EXTRACT(EPOCH FROM created_at) * 1000)::bigint AS created_at_ms,
                FLOOR(EXTRACT(EPOCH FROM revoked_at) * 1000)::bigint AS revoked_at_ms
         FROM factory_run_bindings ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    let mut result = Vec::new();
    for row in &rows {
        result.push(json!({
            "id": sqlx::Row::try_get::<String, _>(row, "id")?,
            "status": sqlx::Row::try_get::<String, _>(row, "status")?,
            "created_at_ms": sqlx::Row::try_get::<i64, _>(row, "created_at_ms")?,
            "revoked_at_ms": sqlx::Row::try_get::<Option<i64>, _>(row, "revoked_at_ms")?,
        }));
    }
    Ok(result)
}

fn expected_terminal_decision_rows(fixture: &Value) -> Result<Vec<Value>, Box<dyn Error>> {
    let decisions = fixture["input"]["decisions"]
        .as_array()
        .ok_or("fixture decisions")?;
    let updates = fixture["expected"]["decisions_after"]
        .as_array()
        .ok_or("expected decision states")?;
    let mut result = Vec::with_capacity(decisions.len());
    for decision in decisions {
        let mut expected = decision.clone();
        let id = str_field(decision, "id")?;
        let update = updates
            .iter()
            .find(|row| row["id"] == id)
            .ok_or("expected decision state missing")?;
        let object = expected
            .as_object_mut()
            .ok_or("fixture decision is not an object")?;
        object.insert("source_key".to_owned(), Value::Null);
        object.insert("status".to_owned(), update["status"].clone());
        object.insert(
            "failure_occurrence".to_owned(),
            update["failure_occurrence"].clone(),
        );
        object.insert(
            "completed_at_ms".to_owned(),
            update["completed_at_ms"].clone(),
        );
        object.insert("updated_at_ms".to_owned(), update["updated_at_ms"].clone());
        result.push(expected);
    }
    result.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    Ok(result)
}

async fn terminal_decision_rows(pool: &PgPool) -> Result<Vec<Value>, Box<dyn Error>> {
    let rows = sqlx::query(
        "SELECT id::text AS id, org_id, factory_project_id, evaluation_id, work_item_id,
                source_key, idempotency_key, causal_chain, actor, decision, status, attempts,
                delivery_generation, failure_occurrence,
                FLOOR(EXTRACT(EPOCH FROM available_at) * 1000)::bigint AS available_at_ms,
                lease_owner,
                FLOOR(EXTRACT(EPOCH FROM lease_expires_at) * 1000)::bigint AS lease_expires_at_ms,
                last_error, failure_code,
                FLOOR(EXTRACT(EPOCH FROM approved_at) * 1000)::bigint AS approved_at_ms,
                approved_by,
                FLOOR(EXTRACT(EPOCH FROM completed_at) * 1000)::bigint AS completed_at_ms,
                FLOOR(EXTRACT(EPOCH FROM created_at) * 1000)::bigint AS created_at_ms,
                FLOOR(EXTRACT(EPOCH FROM updated_at) * 1000)::bigint AS updated_at_ms
         FROM factory_deferred_decisions ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    let mut result = Vec::new();
    for row in &rows {
        let actor: Option<Value> = sqlx::Row::try_get(row, "actor")?;
        result.push(json!({
            "id": sqlx::Row::try_get::<String, _>(row, "id")?,
            "org_id": sqlx::Row::try_get::<String, _>(row, "org_id")?,
            "factory_project_id": sqlx::Row::try_get::<String, _>(row, "factory_project_id")?,
            "evaluation_id": sqlx::Row::try_get::<String, _>(row, "evaluation_id")?,
            "work_item_id": sqlx::Row::try_get::<Option<String>, _>(row, "work_item_id")?,
            "source_key": sqlx::Row::try_get::<Option<String>, _>(row, "source_key")?,
            "idempotency_key": sqlx::Row::try_get::<String, _>(row, "idempotency_key")?,
            "causal_chain": sqlx::Row::try_get::<Value, _>(row, "causal_chain")?,
            "actor": actor.map_or(Value::Null, |value| value),
            "decision": sqlx::Row::try_get::<Value, _>(row, "decision")?,
            "status": sqlx::Row::try_get::<String, _>(row, "status")?,
            "attempts": sqlx::Row::try_get::<i32, _>(row, "attempts")?,
            "delivery_generation": sqlx::Row::try_get::<i32, _>(row, "delivery_generation")?,
            "failure_occurrence": sqlx::Row::try_get::<i32, _>(row, "failure_occurrence")?,
            "available_at_ms": sqlx::Row::try_get::<i64, _>(row, "available_at_ms")?,
            "lease_owner": sqlx::Row::try_get::<Option<String>, _>(row, "lease_owner")?,
            "lease_expires_at_ms": sqlx::Row::try_get::<Option<i64>, _>(row, "lease_expires_at_ms")?,
            "last_error": sqlx::Row::try_get::<Option<String>, _>(row, "last_error")?,
            "failure_code": sqlx::Row::try_get::<Option<String>, _>(row, "failure_code")?,
            "approved_at_ms": sqlx::Row::try_get::<Option<i64>, _>(row, "approved_at_ms")?,
            "approved_by": sqlx::Row::try_get::<Option<String>, _>(row, "approved_by")?,
            "completed_at_ms": sqlx::Row::try_get::<Option<i64>, _>(row, "completed_at_ms")?,
            "created_at_ms": sqlx::Row::try_get::<i64, _>(row, "created_at_ms")?,
            "updated_at_ms": sqlx::Row::try_get::<i64, _>(row, "updated_at_ms")?,
        }));
    }
    Ok(result)
}

async fn terminal_receipt_ids(pool: &PgPool) -> Result<Vec<String>, Box<dyn Error>> {
    let rows = sqlx::query("SELECT id::text AS id FROM factory_attention_receipts ORDER BY id")
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| Ok(sqlx::Row::try_get::<String, _>(row, "id")?))
        .collect()
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn terminal_cleanup_matches_pinned_work_items_storage() -> TestResult {
    let pool = fresh_pool("run_bindings_terminal_cleanup").await?;
    let fixture: Value = serde_json::from_str(TERMINAL_FIXTURE)?;
    seed_terminal_fixture(&pool, &fixture).await?;
    let scope = &fixture["input"]["scope"];
    let expected = &fixture["expected"];

    let request = RunBindingListRequest {
        org_id: str_field(scope, "org_id")?,
        factory_project_id: str_field(scope, "factory_project_id")?,
        work_items: RunBindingWorkItems::One(str_field(scope, "work_item_id")?),
    };
    let bindings = list_run_bindings(&pool, request).await?;
    let binding_list = bindings
        .iter()
        .map(terminal_binding_value)
        .collect::<Vec<_>>();
    assert_eq!(
        binding_list,
        expected["binding_list"]
            .as_array()
            .ok_or("binding list expected")?
            .to_vec()
    );

    for (work_items, sessions) in [
        (
            RunBindingWorkItems::All,
            &[
                "session-item-1",
                "session-item-2",
                "session-item-3",
                "session-item-4",
                "session-other-item",
            ][..],
        ),
        (
            RunBindingWorkItems::Many(&["item-other", "item-terminal", "item-other"]),
            &[
                "session-item-1",
                "session-item-2",
                "session-item-3",
                "session-item-4",
                "session-other-item",
            ][..],
        ),
        (
            RunBindingWorkItems::Many(&["missing", "item-other"]),
            &["session-other-item"][..],
        ),
        (RunBindingWorkItems::Many(&[]), &[][..]),
    ] {
        let found = list_run_bindings(
            &pool,
            RunBindingListRequest {
                work_items,
                ..request
            },
        )
        .await?;
        assert!(
            found
                .iter()
                .map(|binding| binding.session_id.as_str())
                .eq(sessions.iter().copied())
        );
    }

    let active_first =
        find_run_binding_by_session(&pool, terminal_session_address(&fixture, "active_first")?)
            .await?;
    let active_first = match active_first {
        RunBindingSessionLookup::Found(binding) => binding,
        other => return Err(format!("active session lookup was {other:?}").into()),
    };
    assert_eq!(
        terminal_binding_value(&active_first),
        expected["session_lookups"]["active_first"]
    );

    let foreign_only =
        find_run_binding_by_session(&pool, terminal_session_address(&fixture, "foreign_only")?)
            .await?;
    let foreign_only = match foreign_only {
        RunBindingSessionLookup::Found(binding) => binding,
        other => return Err(format!("single-organization session lookup was {other:?}").into()),
    };
    assert_eq!(
        terminal_binding_value(&foreign_only),
        expected["session_lookups"]["foreign_only"]
    );

    assert_eq!(
        find_run_binding_by_session(&pool, terminal_session_address(&fixture, "not_found")?,)
            .await?,
        RunBindingSessionLookup::NotFound
    );
    assert_eq!(
        find_run_binding_by_session(
            &pool,
            terminal_session_address(&fixture, "cross_org_ambiguous")?,
        )
        .await?,
        RunBindingSessionLookup::Ambiguous {
            organization_count: 2
        }
    );

    let revoked = revoke_run_bindings_for_work_item(
        &pool,
        RunBindingRevocation {
            org_id: str_field(scope, "org_id")?,
            factory_project_id: str_field(scope, "factory_project_id")?,
            work_item_id: str_field(scope, "work_item_id")?,
            revoked_at_ms: ms_field(scope, "revoked_at_ms")?.ok_or("revoked_at_ms")?,
        },
    )
    .await?;
    assert_eq!(
        revoked,
        expected["revoke_count"].as_u64().ok_or("revoke_count")?
    );
    assert_eq!(
        terminal_binding_states(&pool).await?,
        expected["bindings_after"]
            .as_array()
            .ok_or("binding states")?
            .to_vec()
    );

    let superseded = supersede_terminal_decisions_for_work_item(
        &pool,
        TerminalDecisionSupersession {
            org_id: str_field(scope, "org_id")?,
            factory_project_id: str_field(scope, "factory_project_id")?,
            work_item_id: str_field(scope, "work_item_id")?,
            superseded_at_ms: ms_field(scope, "superseded_at_ms")?.ok_or("superseded_at_ms")?,
        },
    )
    .await?;
    assert_eq!(
        superseded,
        TerminalDecisionSupersessionResult {
            proposed_updated: 1,
            failed_updated: 1,
            stale_skipped: 0,
        }
    );
    assert_eq!(
        terminal_decision_rows(&pool).await?,
        expected_terminal_decision_rows(&fixture)?
    );
    assert_eq!(
        terminal_receipt_ids(&pool).await?,
        sorted_strings(&expected["receipt_ids_after"])?
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn terminal_decision_supersession_skips_a_stale_locked_candidate() -> TestResult {
    let pool = fresh_pool("run_bindings_terminal_stale").await?;
    let decision_id = "00000000-0000-4000-8000-000000000099";
    let fixture = json!({
        "input": {
            "bindings": [],
            "decisions": [{
                "id": decision_id,
                "org_id": "org-stale",
                "factory_project_id": "project-stale",
                "evaluation_id": "eval-stale",
                "work_item_id": "item-stale",
                "idempotency_key": "key-stale",
                "causal_chain": ["root", "stale"],
                "actor": null,
                "decision": {"type": "invokeSkill", "role": "worker"},
                "status": "proposed",
                "attempts": 0,
                "delivery_generation": 0,
                "failure_occurrence": 0,
                "available_at_ms": 1000,
                "lease_owner": null,
                "lease_expires_at_ms": null,
                "last_error": null,
                "failure_code": null,
                "approved_at_ms": null,
                "approved_by": null,
                "completed_at_ms": null,
                "created_at_ms": 1500,
                "updated_at_ms": 1700
            }],
            "receipts": []
        }
    });
    seed_terminal_fixture(&pool, &fixture).await?;

    let mut blocker = pool.begin().await?;
    sqlx::query("UPDATE factory_deferred_decisions SET status = 'proposed' WHERE id = $1::uuid")
        .bind(decision_id)
        .execute(&mut *blocker)
        .await?;
    let task_pool = pool.clone();
    let handle = tokio::spawn(async move {
        supersede_terminal_decisions_for_work_item(
            &task_pool,
            TerminalDecisionSupersession {
                org_id: "org-stale",
                factory_project_id: "project-stale",
                work_item_id: "item-stale",
                superseded_at_ms: 9100,
            },
        )
        .await
    });
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let monitor = PgPool::connect(&url).await?;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let waiting = loop {
        let waiting = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (
                SELECT 1 FROM pg_stat_activity
                WHERE datname = current_database() AND wait_event_type = 'Lock'
                  AND query LIKE 'SELECT status, COALESCE(failure_occurrence%'
            )",
        )
        .fetch_one(&monitor)
        .await?;
        if waiting {
            break true;
        }
        if std::time::Instant::now() >= deadline {
            break false;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    if !waiting {
        blocker.rollback().await?;
        handle.abort();
        monitor.close().await;
        return Err("terminal supersession did not wait on the locked candidate".into());
    }
    sqlx::query("UPDATE factory_deferred_decisions SET status = 'failed' WHERE id = $1::uuid")
        .bind(decision_id)
        .execute(&mut *blocker)
        .await?;
    blocker.commit().await?;

    assert_eq!(
        handle.await??,
        TerminalDecisionSupersessionResult {
            proposed_updated: 0,
            failed_updated: 0,
            stale_skipped: 1,
        }
    );
    let row = sqlx::query(
        "SELECT status,
                FLOOR(EXTRACT(EPOCH FROM updated_at) * 1000)::bigint AS updated_at_ms,
                FLOOR(EXTRACT(EPOCH FROM completed_at) * 1000)::bigint AS completed_at_ms
         FROM factory_deferred_decisions WHERE id = $1::uuid",
    )
    .bind(decision_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(sqlx::Row::try_get::<String, _>(&row, "status")?, "failed");
    assert_eq!(sqlx::Row::try_get::<i64, _>(&row, "updated_at_ms")?, 1700);
    assert_eq!(
        sqlx::Row::try_get::<Option<i64>, _>(&row, "completed_at_ms")?,
        None
    );
    monitor.close().await;
    Ok(())
}
