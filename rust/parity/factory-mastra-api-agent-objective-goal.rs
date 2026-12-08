//! Goal record over the thread-state row `(threadId, type = 'goal')` for the objective routes.
//! Original: `state-processor-B9kxpM53.js:7-108` (set, update, get, clear) and
//! `run-registry-CCh16a_c.js:88477` (update is a no-op without a record). The record's `maxRuns`
//! defaults to 50 on read when unset (lab-measured for `code-agent`).

use chrono::Utc;
use mastra_pg::thread_state::{
    ThreadStateError, delete_thread_state, get_thread_state, set_thread_state,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

const SCHEMA: &str = "public";
const GOAL_TYPE: &str = "goal";
const DEFAULT_MAX_RUNS: u64 = 50;

/// `maxRuns` only counts when positive; zero and non-numbers are dropped.
fn positive_max_runs(value: Option<&Value>) -> Option<Value> {
    value
        .filter(|value| value.as_f64().is_some_and(|number| number > 0.0))
        .cloned()
}

/// Replaces the goal with a fresh record and returns it as written.
pub(super) async fn put_goal(
    pool: &PgPool,
    thread_id: &str,
    body: &Value,
) -> Result<Value, ThreadStateError> {
    let now = Utc::now().timestamp_millis();
    let id: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await?;
    let mut record = Map::new();
    record.insert("id".into(), json!(id));
    record.insert(
        "objective".into(),
        body.get("objective").cloned().unwrap_or(Value::Null),
    );
    record.insert("status".into(), json!("active"));
    record.insert("runsUsed".into(), json!(0));
    record.insert("activeDurationMs".into(), json!(0));
    record.insert("startedAt".into(), json!(now));
    record.insert("updatedAt".into(), json!(now));
    if let Some(max_runs) = positive_max_runs(body.get("maxRuns")) {
        record.insert("maxRuns".into(), max_runs);
    }
    if let Some(judge) = body.get("judgeModelId") {
        record.insert("judgeModelId".into(), judge.clone());
    }
    let record = Value::Object(record);
    set_thread_state(pool, SCHEMA, thread_id, GOAL_TYPE, &record).await?;
    Ok(record)
}

/// Merges the patch into an existing goal and returns the stored record; `None` when there is no goal.
pub(super) async fn patch_goal(
    pool: &PgPool,
    thread_id: &str,
    body: &Value,
) -> Result<Option<Value>, ThreadStateError> {
    let Some(mut record) = get_thread_state(pool, SCHEMA, thread_id, GOAL_TYPE).await? else {
        return Ok(None);
    };
    if let Value::Object(map) = &mut record {
        for key in ["judgeModelId", "status"] {
            if let Some(value) = body.get(key) {
                map.insert(key.into(), value.clone());
            }
        }
        if let Some(max_runs) = positive_max_runs(body.get("maxRuns")) {
            map.insert("maxRuns".into(), max_runs);
        }
        map.insert("updatedAt".into(), json!(Utc::now().timestamp_millis()));
    }
    set_thread_state(pool, SCHEMA, thread_id, GOAL_TYPE, &record).await?;
    get_thread_state(pool, SCHEMA, thread_id, GOAL_TYPE).await
}

pub(super) async fn get_goal(
    pool: &PgPool,
    thread_id: &str,
) -> Result<Option<Value>, ThreadStateError> {
    get_thread_state(pool, SCHEMA, thread_id, GOAL_TYPE).await
}

pub(super) async fn delete_goal(pool: &PgPool, thread_id: &str) -> Result<(), ThreadStateError> {
    delete_thread_state(pool, SCHEMA, thread_id, GOAL_TYPE).await
}

/// `{goal}` with the effective `maxRuns`, or `{}` when there is no goal.
pub(super) fn goal_response(record: Option<Value>) -> Value {
    let Some(mut record) = record else {
        return json!({});
    };
    if let Value::Object(map) = &mut record {
        map.entry("maxRuns")
            .or_insert_with(|| json!(DEFAULT_MAX_RUNS));
    }
    json!({ "goal": record })
}
