use factory_processors::cyber_refusal::{
    ApiErrorRecovery, CONTINUE_REASON, OutputStepAction, process_api_error, process_output_step,
};
use serde_json::{Value, json};

const VECTORS: &str = include_str!("fixtures/cyber-refusal-handler-vectors.json");

/// Runs one dist vector. API-error output is `{signal, result}`; output-step output is
/// `{abort, returned}`, with `returned` the message list the dist passes through.
fn run_vector(kind: &str, input: &Value) -> Value {
    match kind {
        "api_error" => {
            let error = input.get("error").unwrap_or(&Value::Null);
            let retry_count = input["retryCount"].as_u64().unwrap_or_default();
            match process_api_error(error, retry_count) {
                ApiErrorRecovery::Pass => json!({"signal": null, "result": null}),
                ApiErrorRecovery::RetryWithContinue => json!({
                    "signal": {"type": "reactive", "tagName": "system-reminder", "contents": "continue"},
                    "result": {"retry": true},
                }),
            }
        }
        "output_step" => {
            let finish = input.get("finishReason").and_then(Value::as_str);
            let metadata = input.get("providerMetadata");
            let retry_count = input["retryCount"].as_u64().unwrap_or_default();
            match process_output_step(finish, metadata, retry_count) {
                OutputStepAction::PassThrough => {
                    json!({"abort": null, "returned": {"messageList": "sentinel"}})
                }
                OutputStepAction::AbortAndRetry => json!({
                    "abort": {"reason": CONTINUE_REASON, "options": {"retry": true}},
                    "returned": null,
                }),
            }
        }
        other => json!({"unknown_kind": other}),
    }
}

#[test]
fn cyber_refusal_vectors_match_dist_output() -> Result<(), String> {
    let vectors: Vec<Value> = serde_json::from_str(VECTORS).map_err(|error| error.to_string())?;
    assert_eq!(vectors.len(), 41);
    for vector in vectors {
        let name = vector["name"].as_str().unwrap_or_default().to_owned();
        let kind = vector["kind"].as_str().unwrap_or_default();
        assert_eq!(
            run_vector(kind, &vector["input"]),
            vector["output"],
            "vector {name}"
        );
    }
    Ok(())
}
