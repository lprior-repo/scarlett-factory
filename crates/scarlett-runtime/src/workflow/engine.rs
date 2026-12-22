use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq)]
pub struct StepRun<'a> {
    pub input: Option<Value>,
    pub steps: Map<String, Value>,
    pub path: Vec<&'a str>,
    pub outcome: Result<Value, Value>,
}

pub fn run_steps<'a>(
    step_ids: &[&'a str],
    input: Option<Value>,
    mut now: impl FnMut() -> i64,
    mut hook: impl FnMut(&str, Option<&Value>) -> Result<Value, Value>,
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
        match hook(step_id, input.as_ref()) {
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
