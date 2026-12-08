//! Replays `tests/fixtures/buffering/replay.json`: the steps of `plan.json` as the shipped
//! `BufferingCoordinator` ran them (`generate.mjs`, dist `src-CHDmfrJu.js:33133-33345`), against
//! `mastra_om::buffering_state` in one process-wide state, in the same order.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mastra_om::buffering_state::{
    BUFFERING_OBSERVATION_OP, BufferState, ObservationRecord, OpId, ReflectionHandle,
    await_buffering, decide_observation_trigger, is_async_observation_enabled,
    is_async_reflection_enabled, lock_state, om_lock_key, reconcile_reflection_buffer_head,
};
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const REPLAY: &str = include_str!("fixtures/buffering/replay.json");
const DEFAULT_AWAIT_MS: u64 = 30_000;

#[derive(Default)]
struct Names {
    ops: HashMap<String, OpId>,
    op_names: HashMap<OpId, String>,
    owners: HashMap<String, ReflectionHandle>,
    releases: HashMap<String, (String, u64)>,
}

fn text<'a>(step: &'a Value, field: &str) -> Result<&'a str, Box<dyn std::error::Error>> {
    step[field]
        .as_str()
        .ok_or_else(|| format!("step field {field} missing").into())
}

fn named_op(names: &Names, step: &Value, field: &str) -> Result<OpId, Box<dyn std::error::Error>> {
    let name = text(step, field)?;
    names
        .ops
        .get(name)
        .copied()
        .ok_or_else(|| format!("unknown op {name}").into())
}

fn snapshot_json(state: &BufferState, names: &Names, key: &str) -> Value {
    let snap = state.snapshot(key);
    json!({
        "boundary": snap.boundary,
        "boundaryOwner": snap.boundary_owner.and_then(|op| names.op_names.get(&op).cloned()),
        "atTime": snap.at_time_ms,
        "cycle": snap.cycle_id,
        "reflOwner": snap.reflection_owner
            .map(|(record_id, retired)| json!({"recordId": record_id, "retired": retired})),
        "inProgress": snap.in_progress,
        "pending": snap.pending_chunk_write,
    })
}

/// Numbers compare as f64: JSON `500` and `500.0` are the same value.
fn canon(value: &Value) -> Value {
    match value {
        Value::Number(n) => json!(n.as_f64()),
        Value::Array(items) => Value::Array(items.iter().map(canon).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), canon(v)))
                .collect::<Map<String, Value>>(),
        ),
        other => other.clone(),
    }
}

async fn run_step(
    step: &Value,
    state: &Arc<Mutex<BufferState>>,
    names: &mut Names,
) -> Result<Value, Box<dyn std::error::Error>> {
    let op = text(step, "op")?;
    let result = match op {
        "lockKey" => json!(om_lock_key(
            text(step, "scope")?,
            step["threadId"].as_str(),
            step["resourceId"].as_str(),
        )),
        "enabled" => json!({
            "obs": is_async_observation_enabled(step["bufferTokens"].as_f64()),
            "refl": is_async_reflection_enabled(step["bufferActivation"].as_f64()),
        }),
        "setBoundary" => {
            let owner = match step["owner"].as_str() {
                Some(_) => Some(named_op(names, step, "owner")?),
                None => None,
            };
            lock_state(state).set_observation_boundary(
                text(step, "key")?,
                step["tokens"].as_f64().ok_or("tokens")?,
                owner,
            );
            Value::Null
        }
        "setAtTime" => {
            lock_state(state)
                .set_buffered_at_ms(text(step, "key")?, step["value"].as_i64().ok_or("value")?);
            Value::Null
        }
        "setCycle" => {
            lock_state(state).set_reflection_cycle_id(text(step, "key")?, text(step, "cycleId")?);
            Value::Null
        }
        "opStart" => {
            let name = text(step, "name")?.to_owned();
            let id = lock_state(state).start_op(text(step, "key")?);
            names.ops.insert(name.clone(), id);
            names.op_names.insert(id, name);
            Value::Null
        }
        "opEnd" => {
            let id = named_op(names, step, "name")?;
            lock_state(state).finish_op(text(step, "key")?, id);
            Value::Null
        }
        "startRefl" => {
            let handle = lock_state(state).start_reflection_buffer(
                text(step, "key")?,
                step["tokens"].as_f64().ok_or("tokens")?,
                text(step, "recordId")?,
            );
            names.owners.insert(text(step, "name")?.to_owned(), handle);
            Value::Null
        }
        "retireRefl" => {
            lock_state(state).retire_reflection_buffer(text(step, "key")?, text(step, "recordId")?);
            Value::Null
        }
        "finishRefl" => {
            let handle = *names
                .owners
                .get(text(step, "owner")?)
                .ok_or("unknown reflection owner")?;
            lock_state(state).finish_reflection_buffer(text(step, "key")?, handle);
            Value::Null
        }
        "consumeRefl" => json!(
            lock_state(state)
                .consume_reflection_buffer(text(step, "key")?, text(step, "recordId")?)
        ),
        "reconcile" => {
            let key = text(step, "key")?;
            let head = text(step, "headId")?;
            let live = step["liveHead"].as_str().map(str::to_owned);
            let replace = step.get("replaceDuring").filter(|v| v.is_object());
            let started: Cell<Option<(String, ReflectionHandle)>> = Cell::new(None);
            let started_ref = &started;
            let read_performed =
                reconcile_reflection_buffer_head(state, key, head, move || async move {
                    if let Some(rep) = replace {
                        let handle = lock_state(state).start_reflection_buffer(
                            key,
                            rep["tokens"].as_f64().unwrap_or_default(),
                            rep["recordId"].as_str().unwrap_or_default(),
                        );
                        let name = rep["name"].as_str().unwrap_or_default().to_owned();
                        started_ref.set(Some((name, handle)));
                    }
                    live
                })
                .await;
            if let Some((name, handle)) = started.take() {
                names.owners.insert(name, handle);
            }
            json!({"readCalls": u8::from(read_performed)})
        }
        "trackChunk" => {
            let key = text(step, "key")?;
            let token = lock_state(state).track_chunk_write(key);
            names
                .releases
                .insert(text(step, "name")?.to_owned(), (key.to_owned(), token));
            Value::Null
        }
        "release" => {
            if let Some((key, token)) = names.releases.get(text(step, "name")?).cloned() {
                lock_state(state).release_chunk_write(&key, token);
            }
            Value::Null
        }
        "awaitBuffering" => {
            if let Some(ms) = step["endOpAfterMs"].as_u64() {
                let key = text(step, "endOpKey")?.to_owned();
                let id = named_op(names, step, "endOpName")?;
                let shared = Arc::clone(state);
                drop(tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    lock_state(&shared).finish_op(&key, id);
                }));
            }
            let lock_key = om_lock_key(
                text(step, "scope")?,
                step["threadId"].as_str(),
                step["resourceId"].as_str(),
            );
            let timeout = step["timeoutMs"].as_u64().unwrap_or(DEFAULT_AWAIT_MS);
            await_buffering(state, &lock_key, Duration::from_millis(timeout)).await;
            json!({"returned": true})
        }
        "snapshot" => {
            let s = lock_state(state);
            snapshot_json(&s, names, text(step, "key")?)
        }
        "cleanup" => {
            let lock_key = om_lock_key(
                text(step, "scope")?,
                step["threadId"].as_str(),
                step["resourceId"].as_str(),
            );
            let activated = step["activated"].as_bool().unwrap_or(false);
            lock_state(state).cleanup_static_maps(&lock_key, activated);
            Value::Null
        }
        "trigger" => {
            let record = &step["record"];
            let id = text(record, "id")?;
            let active = step["activeOp"].as_bool().unwrap_or(false);
            if active {
                lock_state(state).register_op(id, BUFFERING_OBSERVATION_OP);
            }
            let outcome = {
                let s = lock_state(state);
                decide_observation_trigger(
                    &s,
                    text(step, "lockKey")?,
                    step["bufferTokens"].as_f64(),
                    step["messageTokensThreshold"].as_f64(),
                    step["currentTokens"].as_f64().ok_or("currentTokens")?,
                    ObservationRecord {
                        id,
                        is_buffering_observation: record["isBufferingObservation"]
                            .as_bool()
                            .unwrap_or(false),
                        last_buffered_at_tokens: record["lastBufferedAtTokens"].as_f64(),
                    },
                )
            };
            if active {
                lock_state(state).unregister_op(id, BUFFERING_OBSERVATION_OP);
            }
            let storage = step["storage"].as_bool().unwrap_or(false);
            let flag_cleared = if storage && outcome.clear_stale_flag {
                json!([{"id": id, "flag": false}])
            } else {
                json!([])
            };
            json!({"trigger": outcome.trigger, "flagCleared": flag_cleared})
        }
        other => return Err(format!("unknown replay op {other}").into()),
    };
    Ok(result)
}

#[tokio::test]
async fn buffering_coordinator_matches_the_shipped_replay() -> TestResult {
    let replay: Value = serde_json::from_str(REPLAY)?;
    let steps = replay["steps"].as_array().ok_or("replay has no steps")?;
    assert_eq!(steps.len(), 84);
    let state = Arc::new(Mutex::new(BufferState::default()));
    let mut names = Names::default();
    for (index, step) in steps.iter().enumerate() {
        let actual = run_step(step, &state, &mut names).await?;
        assert_eq!(
            canon(&actual),
            canon(&step["result"]),
            "step {index} ({})",
            step["op"]
        );
    }
    Ok(())
}
