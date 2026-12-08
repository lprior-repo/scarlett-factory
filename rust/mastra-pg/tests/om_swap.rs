//! `swapBufferedToActive` and `raiseRunFence` (`@mastra/pg` `dist/index.js:15992-16125` and the
//! run-fence helpers), checked against rows and results recorded from the shipped dist by
//! `tests/fixtures/om_swap/generate.mjs`. Each step runs the same operation with the recorded
//! clock instant and inputs, then compares the result and the whole table. The
//! `lastBufferedAtTimeZ` column is stripped from both sides: the dist's insert never writes it, so
//! it is the column default `now()`.

use std::{
    error::Error,
    future::Future,
    io,
    str::FromStr,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use mastra_memory::om::record::ObservationalMemoryRecord;
use mastra_pg::{
    om_lifecycle::FixedClock,
    om_record::insert_observational_memory_record,
    om_run_fence::raise_run_fence,
    om_swap::{OmSwapError, SwapInput, SwapResult, swap_buffered_to_active},
    workflow_write_fence::RunWriteFence,
};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};

const LAB_MARKER_URL: &str = "postgres://factory:factory@127.0.0.1:54339/scarlett_pg_workflow_test";
const ADMIN_URL: &str = "postgres://factory:factory@127.0.0.1:54339/postgres";
const SCHEMA: &str = include_str!("fixtures/om_swap/schema.sql");
const REPLAY: &str = include_str!("fixtures/om_swap/replay.json");

static NEXT_DATABASE: AtomicU64 = AtomicU64::new(0);

type R<T> = Result<T, Box<dyn Error>>;

/// Runs `body` against a fresh UTC database with the recorded schema, then drops it.
async fn with_database<F, Fut>(body: F) -> R<()>
where
    F: FnOnce(PgPool) -> Fut,
    Fut: Future<Output = R<()>>,
{
    if std::env::var("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB").as_deref() != Ok("yes")
        || std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL").as_deref() != Ok(LAB_MARKER_URL)
    {
        return Err(io::Error::other("om swap tests require the disposable PostgreSQL lab").into());
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let name = format!(
        "om_swap_{}_{nanos}_{}",
        std::process::id(),
        NEXT_DATABASE.fetch_add(1, Ordering::Relaxed)
    );
    let mut admin = PgConnection::connect(ADMIN_URL).await?;
    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(&mut admin)
        .await?;
    sqlx::query(&format!("ALTER DATABASE \"{name}\" SET timezone TO 'UTC'"))
        .execute(&mut admin)
        .await?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(PgConnectOptions::from_str(ADMIN_URL)?.database(&name))
        .await?;
    let outcome: R<()> = async {
        sqlx::raw_sql(SCHEMA).execute(&pool).await?;
        body(pool.clone()).await
    }
    .await;
    pool.close().await;
    sqlx::query(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
        .execute(&mut admin)
        .await?;
    outcome
}

fn strip_db_clock(mut row: Value) -> Value {
    if let Some(object) = row.as_object_mut() {
        object.remove("lastBufferedAtTimeZ");
    }
    row
}

async fn table_rows(pool: &PgPool) -> R<Value> {
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(t) FROM public.mastra_observational_memory t ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    Ok(Value::Array(rows.into_iter().map(strip_db_clock).collect()))
}

/// Integral floats become integers so that `200.0` from the database equals `200` in the fixture.
fn normalize(value: Value) -> Value {
    match value {
        Value::Number(number) => match number.as_f64() {
            Some(float) if number.is_f64() && float.fract() == 0.0 && float.abs() < 9.0e15 => {
                json!(float as i64)
            }
            _ => Value::Number(number),
        },
        Value::Array(items) => Value::Array(items.into_iter().map(normalize).collect()),
        Value::Object(map) => {
            Value::Object(map.into_iter().map(|(k, v)| (k, normalize(v))).collect())
        }
        other => other,
    }
}

fn req_str(value: &Value, key: &str) -> R<String> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("fixture field `{key}` is not a string").into())
}

fn opt_str(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().map(str::to_owned)
}

fn req_i64(value: &Value, key: &str) -> R<i64> {
    value[key]
        .as_i64()
        .ok_or_else(|| format!("fixture field `{key}` is not an integer").into())
}

fn opt_i64(value: &Value, key: &str) -> Option<i64> {
    value[key].as_i64()
}

fn req_f64(value: &Value, key: &str) -> R<f64> {
    value[key]
        .as_f64()
        .ok_or_else(|| format!("fixture field `{key}` is not a number").into())
}

fn req_bool(value: &Value, key: &str) -> R<bool> {
    value[key]
        .as_bool()
        .ok_or_else(|| format!("fixture field `{key}` is not a boolean").into())
}

fn opt_value(value: &Value, key: &str) -> Option<Value> {
    (!value[key].is_null()).then(|| value[key].clone())
}

/// Builds the record the dist's `insert` received (`replayRecord` in `generate.mjs`).
fn record_from(v: &Value) -> R<ObservationalMemoryRecord> {
    Ok(ObservationalMemoryRecord {
        id: req_str(v, "id")?,
        scope: req_str(v, "scope")?,
        thread_id: opt_str(v, "threadId"),
        resource_id: req_str(v, "resourceId")?,
        created_at_ms: req_i64(v, "createdAt")?,
        updated_at_ms: req_i64(v, "updatedAt")?,
        last_observed_at_ms: opt_i64(v, "lastObservedAt"),
        origin_type: req_str(v, "originType")?,
        generation_count: req_i64(v, "generationCount")?,
        active_observations: req_str(v, "activeObservations")?,
        buffered_observation_chunks: opt_value(v, "bufferedObservationChunks"),
        buffered_observations: opt_str(v, "bufferedObservations"),
        buffered_observation_tokens: opt_i64(v, "bufferedObservationTokens"),
        buffered_reflection: opt_str(v, "bufferedReflection"),
        buffered_reflection_tokens: opt_i64(v, "bufferedReflectionTokens"),
        buffered_reflection_input_tokens: opt_i64(v, "bufferedReflectionInputTokens"),
        reflected_observation_line_count: opt_i64(v, "reflectedObservationLineCount"),
        total_tokens_observed: req_i64(v, "totalTokensObserved")?,
        observation_token_count: req_i64(v, "observationTokenCount")?,
        pending_message_tokens: req_i64(v, "pendingMessageTokens")?,
        is_reflecting: req_bool(v, "isReflecting")?,
        is_observing: req_bool(v, "isObserving")?,
        is_buffering_observation: req_bool(v, "isBufferingObservation")?,
        is_buffering_reflection: req_bool(v, "isBufferingReflection")?,
        last_buffered_at_tokens: req_i64(v, "lastBufferedAtTokens")?,
        last_buffered_at_time_ms: opt_i64(v, "lastBufferedAtTime"),
        config: v["config"].clone(),
        metadata: opt_value(v, "metadata"),
        observed_message_ids: opt_value(v, "observedMessageIds"),
        observed_timezone: opt_str(v, "observedTimezone"),
        superseded_by: opt_str(v, "supersededBy"),
    })
}

/// A fence as the dist records it: `{ runId, generation, ownerId }`, or `null`.
fn fence_of(v: &Value) -> R<Option<(String, i64, String)>> {
    if v.is_null() {
        return Ok(None);
    }
    Ok(Some((
        req_str(v, "runId")?,
        req_i64(v, "generation")?,
        req_str(v, "ownerId")?,
    )))
}

/// The dist's error text: a database failure carries the PostgreSQL message verbatim.
fn swap_error_text(error: OmSwapError) -> String {
    match error {
        OmSwapError::Database(sqlx::Error::Database(db)) => db.message().to_owned(),
        other => other.to_string(),
    }
}

/// `SwapResult` in the shape `generate.mjs` records the dist's return value.
fn swap_json(result: &SwapResult) -> Value {
    let mut out = json!({
        "chunksActivated": result.chunks_activated,
        "messageTokensActivated": result.message_tokens_activated,
        "observationTokensActivated": result.observation_tokens_activated,
        "messagesActivated": result.messages_activated,
        "activatedCycleIds": result.activated_cycle_ids,
        "activatedMessageIds": result.activated_message_ids,
    });
    if result.retired {
        out["retired"] = json!(true);
    }
    if let Some(activated) = &result.activated {
        out["observations"] = json!(activated.observations);
        out["perChunk"] = activated
            .per_chunk
            .iter()
            .map(|chunk| {
                let mut entry = json!({
                    "cycleId": chunk.cycle_id,
                    "messageTokens": chunk.message_tokens,
                    "messageCount": chunk.message_count,
                });
                // An absent key is `undefined` in the dist and is omitted from its JSON.
                if let Some(tokens) = &chunk.observation_tokens {
                    entry["observationTokens"] = tokens.clone();
                }
                if let Some(observations) = &chunk.observations {
                    entry["observations"] = observations.clone();
                }
                entry
            })
            .collect();
        if let Some(continuation) = &activated.suggested_continuation {
            out["suggestedContinuation"] = continuation.clone();
        }
        if let Some(task) = &activated.current_task {
            out["currentTask"] = task.clone();
        }
    }
    out
}

fn outcome<T>(result: Result<T, String>, to_value: impl FnOnce(T) -> Value) -> Value {
    match result {
        Ok(value) => json!({"ok": true, "value": to_value(value)}),
        Err(error) => json!({"ok": false, "error": error}),
    }
}

/// Runs one recorded step with its recorded clock instant and inputs, in the shape the
/// fixture stores `result` in.
async fn run_step(pool: &PgPool, step: &Value) -> R<Value> {
    let at_ms = req_i64(step, "atMs")?;
    let input = &step["input"];
    let clock = FixedClock(at_ms);
    Ok(match input["kind"].as_str() {
        Some("insert") => {
            let record = record_from(&input["record"])?;
            let result = insert_observational_memory_record(pool, &record)
                .await
                .map_err(|error| error.to_string());
            outcome(result, |()| Value::Null)
        }
        Some("swap") => {
            let args = &input["input"];
            let refreshed: Vec<(String, f64)> = match args["bufferedChunks"].as_array() {
                Some(chunks) => chunks
                    .iter()
                    .map(|chunk| Ok((req_str(chunk, "id")?, req_f64(chunk, "messageTokens")?)))
                    .collect::<R<_>>()?,
                None => Vec::new(),
            };
            let refreshed: Vec<(&str, f64)> = refreshed
                .iter()
                .map(|(id, tokens)| (id.as_str(), *tokens))
                .collect();
            let id = req_str(args, "id")?;
            let fence = fence_of(&input["fence"])?;
            let fence = fence
                .as_ref()
                .map(|(run_id, generation, owner_id)| RunWriteFence {
                    run_id,
                    generation: *generation,
                    owner_id,
                });
            let swap = SwapInput {
                id: &id,
                activation_ratio: req_f64(args, "activationRatio")?,
                message_tokens_threshold: req_f64(args, "messageTokensThreshold")?,
                current_pending_tokens: req_f64(args, "currentPendingTokens")?,
                force_max_activation: args["forceMaxActivation"].as_bool().unwrap_or(false),
                last_observed_at_ms: opt_i64(args, "lastObservedAt"),
                refreshed: &refreshed,
            };
            let result = swap_buffered_to_active(pool, swap, fence, &clock)
                .await
                .map_err(swap_error_text);
            outcome(result, |value| swap_json(&value))
        }
        Some("raise") => {
            let fence = fence_of(&input["fence"])?.ok_or("raise step without a fence")?;
            let result = raise_run_fence(
                pool,
                RunWriteFence {
                    run_id: &fence.0,
                    generation: fence.1,
                    owner_id: &fence.2,
                },
            )
            .await
            .map_err(|error| error.to_string());
            outcome(result, Value::Bool)
        }
        other => return Err(format!("unknown fixture step kind {other:?}").into()),
    })
}

#[tokio::test]
async fn replay_matches_recorded_dist_results_and_rows_after_every_step() -> R<()> {
    with_database(|pool| async move {
        let replay: Value = serde_json::from_str(REPLAY)?;
        let steps = replay["steps"].as_array().ok_or("fixture has no steps")?;
        let mut mismatches = Vec::new();
        for step in steps {
            let name = step["name"].as_str().unwrap_or("?");
            let actual = run_step(&pool, step).await?;
            let expected = step["result"].clone();
            if normalize(actual.clone()) != normalize(expected.clone()) {
                mismatches.push(format!(
                    "{name}: result actual={actual} expected={expected}"
                ));
            }
            let expected_rows = normalize(Value::Array(
                step["rows"]
                    .as_array()
                    .ok_or("step has no rows")?
                    .iter()
                    .cloned()
                    .map(strip_db_clock)
                    .collect(),
            ));
            if normalize(table_rows(&pool).await?) != expected_rows {
                mismatches.push(format!("{name}: rows differ"));
            }
        }
        assert!(
            mismatches.is_empty(),
            "{} of {} steps diverged:\n{}",
            mismatches.len(),
            steps.len(),
            mismatches.join("\n")
        );
        Ok(())
    })
    .await
}
