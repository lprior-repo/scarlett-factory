use scarlett_runtime::processors::environment::{
    EnvironmentSignalInput, RepositoryPatch, SessionEnvironments,
};
use scarlett_runtime::processors::signal::previous_cache_key;
use serde_json::{Map, Value, json};

const VECTORS: &str = include_str!("vectors/environment-vectors.json");

fn apply_op(store: &mut SessionEnvironments, op: &Value) -> Result<bool, String> {
    let session = op["sessionId"].as_str().unwrap_or_default();
    match op["op"].as_str() {
        Some("record") => {
            let state = op["state"].as_object().cloned().unwrap_or_default();
            let teardown = op
                .get("teardown")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            store.record(session, state, teardown);
            Ok(false)
        }
        Some("update") => {
            let patch = &op["patch"];
            let result = store.update_repository(
                session,
                op["slug"].as_str().unwrap_or_default(),
                RepositoryPatch {
                    branch: patch.get("branch").cloned(),
                    change_request_url: patch.get("changeRequestUrl").cloned(),
                },
            );
            Ok(result.is_err())
        }
        Some("note") => {
            store.set_note(session, op.get("note").cloned());
            Ok(false)
        }
        Some("clear") => {
            store.clear(session);
            Ok(false)
        }
        other => Err(format!("unknown op {other:?}")),
    }
}

#[test]
fn environment_vectors_match_dist() -> Result<(), String> {
    let vectors: Value = serde_json::from_str(VECTORS).map_err(|e| e.to_string())?;
    let cases = vectors["cases"].as_array().ok_or("no cases")?;
    assert!(!cases.is_empty());
    for case in cases {
        let name = case["name"].as_str().unwrap_or_default();
        let mut store = SessionEnvironments::new();
        let ops = case["ops"].as_array().ok_or("ops")?;
        let op_threw = case["opThrew"].as_array().ok_or("opThrew")?;
        for (op, want_threw) in ops.iter().zip(op_threw) {
            let threw = apply_op(&mut store, op)?;
            if Some(threw) != want_threw.as_bool() {
                return Err(format!("{name}: op threw={threw}, dist threw={want_threw}"));
            }
        }
        let calls = case["calls"].as_array().ok_or("calls")?;
        let expected = case["signals"].as_array().ok_or("signals")?;
        for (call, want) in calls.iter().zip(expected) {
            let tracking = call.get("tracking").and_then(Value::as_str);
            let meta = call.get("meta").and_then(Value::as_str);
            let base = call["base"].as_bool() == Some(true);
            let ctx_has = call["ctxHas"].as_bool() == Some(true);
            let input = EnvironmentSignalInput {
                session_id: call["sessionId"].as_str(),
                untrusted: call["untrusted"].as_bool() == Some(true),
                has_base: base && ctx_has,
                previous_cache_key: previous_cache_key(tracking, meta),
            };
            let got = match store.compute_signal(input) {
                Err(_) => json!({ "threw": true }),
                Ok(None) => Value::Null,
                Ok(Some(signal)) => signal.to_json(),
            };
            if !same_json(&got, want) {
                return Err(format!("{name}: got {got}\nwant {want}"));
            }
        }
        let peeked = case["peeked"].as_object().cloned().unwrap_or_else(Map::new);
        for (session, want) in &peeked {
            let got = store
                .peek(session)
                .map_or(Value::Null, |state| Value::Object(state.clone()));
            if !same_json(&got, want) {
                return Err(format!("{name}: peek {session} got {got} want {want}"));
            }
        }
        let teardown = case["teardown"]
            .as_object()
            .cloned()
            .unwrap_or_else(Map::new);
        for (session, want) in &teardown {
            let got = Value::Array(store.peek_teardown(session).to_vec());
            if !same_json(&got, want) {
                return Err(format!("{name}: teardown {session} got {got} want {want}"));
            }
        }
    }
    Ok(())
}

fn same_json(got: &Value, want: &Value) -> bool {
    format!("{got}") == format!("{want}")
}
