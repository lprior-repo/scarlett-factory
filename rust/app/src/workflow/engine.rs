//! Linear step-graph executor for the code-agent processor workflows.
//!
//! Steps run in order; the first failure ends the run and the executed path stops at
//! the failing step. Each executed step is recorded with its timing, as the installed
//! step runner does (run-registry-CCh16a_c.js:7875-8160).

use serde_json::{Map, Value, json};

/// Outcome of one linear run.
#[derive(Debug, Clone, PartialEq)]
pub struct StepRun<'a> {
    /// Workflow input as received; `None` when the request carried no input.
    pub input: Option<Value>,
    /// Executed steps keyed by step id, plus `input` when present.
    pub steps: Map<String, Value>,
    /// Executed step ids in order, including the failing step.
    pub path: Vec<&'a str>,
    /// Last step output on success, the failing step's error otherwise.
    pub outcome: Result<Value, Value>,
}

/// Runs `step_ids` in order. Every step receives the workflow input and returns its
/// output or the serialized error that fails the run. `now` supplies epoch milliseconds.
pub fn run_steps<'a>(
    step_ids: &[&'a str],
    input: Option<Value>,
    now: impl FnMut() -> i64,
    mut hook: impl FnMut(&str, Option<&Value>) -> Result<Value, Value>,
) -> StepRun<'a> {
    run_steps_with_state(step_ids, input, &mut (), now, |step_id, input, ()| {
        hook(step_id, input)
    })
}

/// Runs `step_ids` in order with one `state` value shared by every step. Processor steps
/// share one `MessageList` this way: each step reads and mutates the list the previous
/// step left behind (run-registry-CCh16a_c.js:7779).
pub fn run_steps_with_state<'a, S>(
    step_ids: &[&'a str],
    input: Option<Value>,
    state: &mut S,
    mut now: impl FnMut() -> i64,
    mut hook: impl FnMut(&str, Option<&Value>, &mut S) -> Result<Value, Value>,
) -> StepRun<'a> {
    let mut steps = Map::new();
    if let Some(input) = &input {
        steps.insert("input".to_owned(), input.clone());
    }
    let mut path = Vec::with_capacity(step_ids.len());
    let mut outcome = Ok(Value::Null);
    for &step_id in step_ids {
        let started_at = now();
        path.push(step_id);
        match hook(step_id, input.as_ref(), state) {
            Ok(output) => {
                let record = json!({
                    "endedAt": now(),
                    "output": output.clone(),
                    "startedAt": started_at,
                    "status": "success"
                });
                steps.insert(step_id.to_owned(), record);
                outcome = Ok(output);
            }
            Err(error) => {
                let record = json!({
                    "endedAt": now(),
                    "error": error.clone(),
                    "startedAt": started_at,
                    "status": "failed"
                });
                steps.insert(step_id.to_owned(), record);
                outcome = Err(error);
                break;
            }
        }
    }
    StepRun {
        input,
        steps,
        path,
        outcome,
    }
}

/// Renders a run as the start-async response body.
pub fn response(run_id: &str, run: StepRun<'_>) -> Value {
    let mut body = Map::new();
    let status = match run.outcome {
        Ok(result) => {
            if let Some(input) = run.input {
                body.insert("input".to_owned(), input);
            }
            body.insert("result".to_owned(), result);
            "success"
        }
        Err(error) => {
            body.insert("error".to_owned(), error);
            if let Some(input) = run.input {
                body.insert("input".to_owned(), input);
            }
            "failed"
        }
    };
    body.insert("runId".to_owned(), json!(run_id));
    body.insert("status".to_owned(), json!(status));
    body.insert("stepExecutionPath".to_owned(), json!(run.path));
    body.insert("steps".to_owned(), Value::Object(run.steps));
    Value::Object(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_stops_later_steps_and_keeps_executed_path() {
        let run = run_steps(
            &["a", "b", "c"],
            Some(json!({})),
            || 1,
            |id, _| {
                if id == "b" {
                    Err(json!({"message": "boom"}))
                } else {
                    Ok(json!({}))
                }
            },
        );
        let body = response("r", run);
        assert_eq!(body["status"], "failed");
        assert_eq!(body["error"], json!({"message": "boom"}));
        assert_eq!(body["stepExecutionPath"], json!(["a", "b"]));
        assert_eq!(body["steps"]["b"]["status"], "failed");
        assert!(body["steps"].get("c").is_none());
    }

    #[test]
    fn missing_input_fails_first_step_without_input_key() {
        let run = run_steps(
            &["a", "b"],
            None,
            || 1,
            |_, io| {
                io.map(|_| json!({}))
                    .ok_or_else(|| json!({"message": "no input"}))
            },
        );
        let body = response("r", run);
        assert!(body.get("input").is_none());
        assert_eq!(body["stepExecutionPath"], json!(["a"]));
        assert!(body["steps"].get("b").is_none());
    }

    #[test]
    fn shared_state_carries_each_step_mutation_to_the_next() {
        let mut seen: Vec<usize> = Vec::new();
        let mut list = Vec::<Value>::new();
        let run = run_steps_with_state(
            &["a", "b", "c"],
            Some(json!({})),
            &mut list,
            || 1,
            |id, _, list| {
                list.push(json!(id));
                seen.push(list.len());
                Ok(json!({"len": list.len()}))
            },
        );
        assert_eq!(seen, vec![1, 2, 3]);
        assert_eq!(list, vec![json!("a"), json!("b"), json!("c")]);
        assert_eq!(run.outcome, Ok(json!({"len": 3})));
    }

    #[test]
    fn success_result_is_last_step_output() {
        let run = run_steps(
            &["a", "b"],
            Some(json!({"x": 1})),
            || 1,
            |id, _| Ok(json!({"id": id})),
        );
        let body = response("r", run);
        assert_eq!(body["status"], "success");
        assert_eq!(body["result"], json!({"id": "b"}));
        assert_eq!(body["input"], json!({"x": 1}));
    }
}
