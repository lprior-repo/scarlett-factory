use factory_processors::goal_state::{
    Carry, GoalSignal, GoalSignalInput, Store, compute_goal_signal,
};
use serde_json::{Value, json};

const VECTORS: &str = include_str!("fixtures/goal-state-vectors.json");

fn signal_json(signal: &GoalSignal) -> Value {
    json!({
        "cacheKey": signal.cache_key(),
        "contents": signal.contents(),
        "attributes": {"status": signal.status()},
        "metadata": signal.metadata(),
    })
}

/// Runs one oracle vector. A JS TypeError from the dist maps to `{"error": "TypeError"}`.
///
/// Input encoding: `carry` absent = key unset, `{"cleared": true}` = key set to `undefined`,
/// `{"value": X}` = key set to `X`. `store` absent = no thread store, `{"read": X}` = `getState`
/// returns `X`, `{}` = returns `undefined`.
fn run_vector(input: &Value) -> Value {
    let carry = match input.get("carry") {
        None => Carry::Absent,
        Some(carry) => match carry.get("value") {
            Some(value) => Carry::Set(value),
            None => Carry::Cleared,
        },
    };
    let store = match input.get("store") {
        None => Store::Unavailable,
        Some(store) => Store::Read(store.get("read")),
    };
    let result = compute_goal_signal(&GoalSignalInput {
        last_snapshot: input.get("lastSnapshot"),
        thread_id: input.get("threadId").and_then(Value::as_str),
        carry,
        cache: input.get("cache"),
        store,
        context_has_snapshot: input["hasSnapshot"].as_bool() == Some(true),
    });
    match result {
        Ok(None) => Value::Null,
        Ok(Some(signal)) => signal_json(&signal),
        Err(_) => json!({"error": "TypeError"}),
    }
}

#[test]
fn goal_state_vectors_match_dist_output() -> Result<(), String> {
    let vectors: Vec<Value> = serde_json::from_str(VECTORS).map_err(|error| error.to_string())?;
    assert_eq!(vectors.len(), 44);
    for vector in vectors {
        let name = vector["name"].as_str().unwrap_or_default().to_owned();
        let actual = run_vector(&vector["input"]);
        assert_eq!(actual, vector["output"], "vector {name}");
    }
    Ok(())
}
