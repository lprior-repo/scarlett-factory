use factory_processors::js::{length_prefixed, number_to_string};
use factory_processors::process_input::{ProcessInputError, process_input};
use factory_processors::task_state::{TaskSignal, TaskSignalInput, compute_signal};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/task-state-missing-list.json");
const VECTORS: &str = include_str!("fixtures/task-state-vectors.json");

fn signal_json(signal: &TaskSignal) -> Value {
    let (cache_key, mode, contents) = match signal {
        TaskSignal::Snapshot {
            cache_key,
            contents,
            ..
        } => (cache_key, "snapshot", contents),
        TaskSignal::Delta {
            cache_key,
            contents,
            ..
        } => (cache_key, "delta", contents),
    };
    json!({
        "cacheKey": cache_key,
        "mode": mode,
        "contents": contents,
        "metadata": signal.metadata(),
    })
}

/// Runs one oracle vector. A JS TypeError from the dist maps to `{"error": "TypeError"}`.
fn run_vector(input: &Value) -> Value {
    let deltas = input
        .get("deltas")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let last_snapshot = input.get("snapshot").filter(|value| !value.is_null());
    let signal = compute_signal(&TaskSignalInput {
        last_snapshot,
        deltas_since_snapshot: &deltas,
        carried: input.get("carried"),
        stored: input.get("store"),
        context_has_snapshot: input["hasSnapshot"].as_bool() == Some(true),
    });
    match signal {
        Ok(None) => Value::Null,
        Ok(Some(signal)) => signal_json(&signal),
        Err(_) => json!({"error": "TypeError"}),
    }
}

#[test]
fn task_state_vectors_match_dist_output() -> Result<(), String> {
    let vectors: Vec<Value> = serde_json::from_str(VECTORS).map_err(|error| error.to_string())?;
    assert_eq!(vectors.len(), 20);
    for vector in vectors {
        let name = vector["name"].as_str().unwrap_or_default().to_owned();
        let actual = run_vector(&vector["input"]);
        let expected = &vector["output"];
        if actual != *expected {
            return Err(format!("{name}: expected {expected}, got {actual}"));
        }
    }
    Ok(())
}

#[test]
fn input_phase_matches_oracle_output_byte_for_byte() -> Result<(), String> {
    let input = json!({"phase": "input", "messages": [], "systemMessages": [], "state": {}});
    let output = process_input(&input).map_err(|error| format!("{error:?}"))?;
    let expected: Value = serde_json::from_str(FIXTURE).map_err(|error| error.to_string())?;
    assert_eq!(output.to_string(), expected.to_string());
    Ok(())
}

#[test]
fn input_phase_fails_closed_on_non_empty_messages() {
    let input = json!({"phase": "input", "messages": [{"role": "user"}], "systemMessages": []});
    assert_eq!(
        process_input(&input),
        Err(ProcessInputError::NonEmptyMessages)
    );
}

#[test]
fn cache_key_counts_utf16_units_not_bytes() -> Result<(), String> {
    // U+1F600 is 2 UTF-16 units and 4 UTF-8 bytes.
    assert_eq!(
        length_prefixed(Some(&json!("\u{1F600}"))).map_err(|error| error.0.to_owned())?,
        "2:\u{1F600}"
    );
    Ok(())
}

#[test]
fn js_number_strings_match_number_to_string() {
    assert_eq!(number_to_string(7.0), "7");
    assert_eq!(number_to_string(-0.0), "0");
    assert_eq!(number_to_string(1.5), "1.5");
    assert_eq!(number_to_string(0.000001), "0.000001");
    assert_eq!(number_to_string(1e-7), "1e-7");
    assert_eq!(number_to_string(1e21), "1e+21");
    assert_eq!(
        number_to_string(123456789012345680000.0),
        "123456789012345680000"
    );
}
