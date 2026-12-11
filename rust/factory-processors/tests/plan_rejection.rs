use factory_processors::plan_rejection::plan_rejection_abort;
use serde_json::{Value, json};

const VECTORS: &str = include_str!("fixtures/plan-rejection-abort-vectors.json");

/// Runs one dist vector; the output is `{"abort": reason | null}`.
fn run_vector(input: &Value) -> Value {
    let messages = input["messages"].as_array().map_or(&[][..], Vec::as_slice);
    let abort = plan_rejection_abort(messages, input.get("stepNumber"));
    json!({ "abort": abort })
}

#[test]
fn plan_rejection_vectors_match_dist_output() -> Result<(), String> {
    let vectors: Vec<Value> = serde_json::from_str(VECTORS).map_err(|error| error.to_string())?;
    assert_eq!(vectors.len(), 28);
    for vector in vectors {
        let name = vector["name"].as_str().unwrap_or_default().to_owned();
        assert_eq!(
            run_vector(&vector["input"]),
            vector["output"],
            "vector {name}"
        );
    }
    Ok(())
}
