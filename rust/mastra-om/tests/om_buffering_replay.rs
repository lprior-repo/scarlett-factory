//! Replays `tests/fixtures/buffering/replay.json`: the steps of `plan.json` as the shipped
//! `BufferingCoordinator` ran them (`generate.mjs`, dist `src-CHDmfrJu.js:33133-33345`), against
//! `mastra_om::buffering_state` in one process-wide state, in the same order.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mastra_om::buffering_state::{
    BUFFERING_OBSERVATION_OP, BufferState, CommitWork, ObservationRecord, OpId, ReflectionHandle,
    await_buffering, decide_observation_trigger, is_async_observation_enabled,
    is_async_reflection_enabled, lock_state, om_lock_key, reconcile_reflection_buffer_head,
};
use mastra_om::commit_queue::{AbortSignal, Held, Priority, Rejected, Started};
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
    commit_specs: HashMap<String, CommitSpec>,
    held: HashMap<String, (String, u64)>,
    signals: HashMap<String, AbortSignal>,
    queued: HashMap<String, (String, String, u64)>,
    events: Vec<Value>,
    settled: Map<String, Value>,
}

/// A commit op's step: `hold` keeps it running until its `commitRelease`; `throws` fails it.
struct CommitSpec {
    hold: bool,
    throws: bool,
    value: Tagged,
    nest: Option<Nest>,
}

/// A commit an op enqueues while it runs, as `nestCommit` in the generator does.
#[derive(Clone)]
struct Nest {
    name: String,
    key: String,
    value: Value,
}

fn nest_of(step: &Value) -> Result<Nest, Box<dyn std::error::Error>> {
    Ok(Nest {
        name: text(step, "name")?.to_owned(),
        key: text(step, "key")?.to_owned(),
        value: step["value"].clone(),
    })
}

/// A value as `generate.mjs` encodes it: `undefined`, a number (maybe NaN or infinite), or JSON.
enum Tagged {
    Undef,
    Num(f64),
    Json(Value),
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

fn tagged(value: Option<&Value>) -> Tagged {
    match value {
        None => Tagged::Undef,
        Some(v) if v.get("$undef").is_some() => Tagged::Undef,
        Some(v) => match v.get("$num").and_then(Value::as_str) {
            Some("NaN") => Tagged::Num(f64::NAN),
            Some("Infinity") => Tagged::Num(f64::INFINITY),
            Some("-Infinity") => Tagged::Num(f64::NEG_INFINITY),
            _ => Tagged::Json(v.clone()),
        },
    }
}

fn tagged_json(value: &Tagged) -> Value {
    match value {
        Tagged::Undef => json!({"$undef": true}),
        Tagged::Num(n) if n.is_nan() => json!({"$num": "NaN"}),
        Tagged::Num(n) if n.is_infinite() => {
            let label = if n.is_sign_negative() {
                "-Infinity"
            } else {
                "Infinity"
            };
            json!({"$num": label})
        }
        Tagged::Num(n) => json!(*n),
        Tagged::Json(v) => v.clone(),
    }
}

fn number_input(step: &Value, field: &str) -> Result<f64, Box<dyn std::error::Error>> {
    match tagged(step.get(field)) {
        Tagged::Num(n) => Ok(n),
        Tagged::Json(v) => v
            .as_f64()
            .ok_or_else(|| format!("step field {field} is not a number").into()),
        Tagged::Undef => Err(format!("step field {field} missing").into()),
    }
}

fn commit_result(names: &Names, mark: usize) -> Value {
    json!({"events": names.events[mark..].to_vec(), "settled": names.settled})
}

/// The op's settle, as `runOMCommit` reports it: its value, or the error it threw.
fn settle_op(names: &mut Names, name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let spec = names
        .commit_specs
        .get(name)
        .ok_or("commit spec recorded before its op")?;
    let settled = if spec.throws {
        names.events.push(json!(["throw", name]));
        json!({"err": format!("boom {name}")})
    } else {
        names.events.push(json!(["end", name]));
        json!({"ok": tagged_json(&spec.value)})
    };
    names.settled.insert(name.to_owned(), settled);
    Ok(())
}

/// Runs the commit that now holds its key, then each commit it hands the key to, as the dist's
/// `runOMCommit` does. A held op stops here until its `commitRelease`.
fn drive(
    state: &Arc<Mutex<BufferState>>,
    names: &mut Names,
    first: Option<Started<CommitWork>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut next = first;
    while let Some(Started {
        key,
        token,
        payload,
        held,
    }) = next
    {
        match payload {
            CommitWork::SetBufferingObservationFlag { record_id, flag } => {
                names.events.push(json!(["flag", record_id, flag]));
            }
            CommitWork::Op(name) => {
                names.events.push(json!(["start", name]));
                let (hold, nest) = {
                    let spec = names
                        .commit_specs
                        .get(&name)
                        .ok_or("commit spec recorded before its op")?;
                    (spec.hold, spec.nest.clone())
                };
                if let Some(nest) = nest {
                    run_nest(state, names, &held, nest)?;
                }
                if hold {
                    names.held.insert(name, (key, token));
                    return Ok(());
                }
                settle_op(names, &name)?;
            }
        }
        next = lock_state(state).finish_commit(&key, token);
    }
    Ok(())
}

/// The commit a running op enqueues on its own key, or on a key it holds (the dist rejects that).
fn run_nest(
    state: &Arc<Mutex<BufferState>>,
    names: &mut Names,
    held: &Held,
    nest: Nest,
) -> Result<(), Box<dyn std::error::Error>> {
    names.commit_specs.insert(
        nest.name.clone(),
        CommitSpec {
            hold: false,
            throws: false,
            value: tagged(Some(&nest.value)),
            nest: None,
        },
    );
    let enqueued = lock_state(state).enqueue_commit(
        &nest.key,
        Priority::Normal,
        CommitWork::Op(nest.name.clone()),
        held,
        None,
    );
    match enqueued {
        Err(rejected) => {
            names
                .settled
                .insert(nest.name, json!({"err": rejected.to_string()}));
            Ok(())
        }
        Ok(enq) if enq.started.is_none() => Err("nested commit queued behind another op".into()),
        Ok(enq) => drive(state, names, enq.started),
    }
}

async fn run_step(
    step: &Value,
    state: &Arc<Mutex<BufferState>>,
    names: &mut Names,
) -> Result<Value, Box<dyn std::error::Error>> {
    let op = text(step, "op")?;
    let mark = names.events.len();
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
        "commitStart" => {
            let name = text(step, "name")?.to_owned();
            let key = text(step, "key")?;
            let priority = match step["priority"].as_str() {
                Some("reflection") => Priority::Reflection,
                _ => Priority::Normal,
            };
            let signal_name = step["signal"].as_str();
            let signal = match signal_name {
                Some(s) => Some(names.signals.get(s).cloned().ok_or("unknown signal")?),
                None => None,
            };
            names.commit_specs.insert(
                name.clone(),
                CommitSpec {
                    hold: step["hold"].as_bool().unwrap_or(false),
                    throws: step["throws"].as_bool().unwrap_or(false),
                    value: tagged(step.get("value")),
                    nest: step.get("nest").map(nest_of).transpose()?,
                },
            );
            let enqueued = lock_state(state).enqueue_commit(
                key,
                priority,
                CommitWork::Op(name.clone()),
                &Held::default(),
                signal.as_ref(),
            );
            match enqueued {
                Err(Rejected::Aborted { reason }) => {
                    names.settled.insert(name, json!({"err": reason}));
                }
                Err(rejected) => return Err(rejected.into()),
                Ok(enq) => {
                    if let (Some(signal_name), None) = (signal_name, &enq.started) {
                        names
                            .queued
                            .insert(signal_name.to_owned(), (name, key.to_owned(), enq.token));
                    }
                    drive(state, names, enq.started)?;
                }
            }
            commit_result(names, mark)
        }
        "commitRelease" => {
            let name = text(step, "name")?;
            let (key, token) = names
                .held
                .remove(name)
                .ok_or("releasing an op that is not held")?;
            settle_op(names, name)?;
            let next = lock_state(state).finish_commit(&key, token);
            drive(state, names, next)?;
            commit_result(names, mark)
        }
        "trigger" => {
            let record = &step["record"];
            let id = text(record, "id")?;
            let active = step["activeOp"].as_bool().unwrap_or(false);
            let storage = step["storage"].as_bool().unwrap_or(false);
            if active {
                lock_state(state).register_op(id, BUFFERING_OBSERVATION_OP);
            }
            let (trigger, flag_write) = {
                let mut s = lock_state(state);
                let outcome = decide_observation_trigger(
                    &mut s,
                    text(step, "lockKey")?,
                    storage,
                    step["bufferTokens"].as_f64(),
                    step["messageTokensThreshold"].as_f64(),
                    number_input(step, "currentTokens")?,
                    ObservationRecord {
                        id,
                        is_buffering_observation: record["isBufferingObservation"]
                            .as_bool()
                            .unwrap_or(false),
                        last_buffered_at_tokens: record["lastBufferedAtTokens"].as_f64(),
                    },
                )?;
                (outcome.trigger, outcome.flag_write)
            };
            if active {
                lock_state(state).unregister_op(id, BUFFERING_OBSERVATION_OP);
            }
            drive(state, names, flag_write.and_then(|enq| enq.started))?;
            let flag_cleared: Vec<Value> = names.events[mark..]
                .iter()
                .filter(|e| e[0] == "flag")
                .map(|e| json!({"id": e[1], "flag": e[2]}))
                .collect();
            json!({"trigger": trigger, "flagCleared": flag_cleared})
        }
        "newSignal" => {
            names
                .signals
                .insert(text(step, "name")?.to_owned(), AbortSignal::new());
            Value::Null
        }
        "abortSignal" => {
            let name = text(step, "name")?;
            let reason = text(step, "reason")?;
            names
                .signals
                .get(name)
                .ok_or("unknown signal")?
                .abort(reason);
            if let Some((commit, key, token)) = names.queued.remove(name)
                && lock_state(state).abort_commit(&key, token)
            {
                names.settled.insert(commit, json!({"err": reason}));
            }
            commit_result(names, mark)
        }
        "advanceTime" => {
            let started = lock_state(state).advance_commit_clock(step["ms"].as_u64().ok_or("ms")?);
            for op in started {
                drive(state, names, Some(op))?;
            }
            commit_result(names, mark)
        }
        other => return Err(format!("unknown replay op {other}").into()),
    };
    Ok(result)
}

#[tokio::test]
async fn buffering_coordinator_matches_the_shipped_replay() -> TestResult {
    let replay: Value = serde_json::from_str(REPLAY)?;
    let steps = replay["steps"].as_array().ok_or("replay has no steps")?;
    assert_eq!(steps.len(), 126);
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
