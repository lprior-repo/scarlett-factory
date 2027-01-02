use serde_json::{Map, Value, json};

use super::native::Machine;

pub fn inspect(records: &[Value]) -> Result<Value, String> {
    let (_, mut summary) = restore(records)?;
    let mut steps = Map::new();
    for event in records {
        if event["type"] == "progress" && let (Some(key), Some(step)) = (event["key"].as_str(), event.get("step")) {
            steps.insert(key.to_owned(), step.clone());
        }
    }
    if !steps.is_empty() { summary["steps"] = Value::Object(steps); }
    Ok(summary)
}

pub fn restore(records: &[Value]) -> Result<(Machine, Value), String> {
    let first = records
        .first()
        .ok_or_else(|| "journal is empty".to_owned())?;
    let admitted = object(first, "admitted record must be an object")?;
    if string(admitted, "type")? != "admitted" {
        return Err("journal must begin with admitted".to_owned());
    }
    if string(admitted, "version")? != "scarlett-v1" {
        return Err("Scarlett workflow has unsupported version".to_owned());
    }
    if !admitted.contains_key("input") {
        return Err("admitted record must contain input".to_owned());
    }
    let graph = admitted
        .get("graph")
        .and_then(Value::as_array)
        .ok_or_else(|| "admitted graph must be an array".to_owned())?;
    let mut machine = Machine::start(graph)?;
    let mut completed = 0_u64;
    let mut started: Option<usize> = None;
    let mut final_result: Option<&Value> = None;
    let mut final_error: Option<&Value> = None;
    let mut canceled = false;
    let mut terminal = false;

    for record in &records[1..] {
        let event = object(record, "journal record must be an object")?;
        let kind = string(event, "type")?;
        if terminal {
            return Err("journal contains an event after terminal status".to_owned());
        }
        match kind {
            "started" => {
                if started.is_some() {
                    return Err("duplicate started event".to_owned());
                }
                let index = index(event)?;
                let expected = machine
                    .next()?
                    .ok_or_else(|| "started event follows successful workflow".to_owned())?;
                if index != expected {
                    return Err(format!(
                        "started index {index} does not match next index {expected}"
                    ));
                }
                started = Some(index);
            }
            "progress" => {
                let position = index(event)?;
                let instance = string(event, "instancePath")?;
                if started != Some(position) || instance.split('/').next() != Some(position.to_string().as_str())
                    || instance.split('/').any(|part| part.parse::<usize>().is_err())
                    || record["startedAtMs"].as_i64().is_none()
                {
                    return Err("invalid progress for active operation".into());
                }
                if let Some(step) = event.get("step") {
                    string(event, "id")?;
                    string(event, "key")?;
                    if step["status"] != "success" || step["instancePath"] != instance || step.get("output").is_none() {
                        return Err("invalid stored step outcome".into());
                    }
                }
            }
            "completed" => {
                let started_index = started
                    .take()
                    .ok_or_else(|| "completed event has no matching started event".to_owned())?;
                let index = index(event)?;
                if index != started_index {
                    return Err(format!(
                        "completed index {index} does not match started index {started_index}"
                    ));
                }
                let output = event
                    .get("output")
                    .ok_or_else(|| "completed record must contain output".to_owned())?;
                machine.complete(index, Ok(output))?;
                completed += 1;
                final_result = Some(output);
            }
            "failed" => {
                let started_index = started
                    .take()
                    .ok_or_else(|| "failed event has no matching started event".to_owned())?;
                let index = index(event)?;
                if index != started_index {
                    return Err(format!(
                        "failed index {index} does not match started index {started_index}"
                    ));
                }
                let error = event
                    .get("error")
                    .ok_or_else(|| "failed record must contain error".to_owned())?;
                machine.complete(index, Err(error))?;
                completed += 1;
                final_error = Some(error);
                terminal = true;
            }
            "canceled" => {
                if started.is_none() && machine.next()?.is_none() {
                    return Err("canceled event follows successful workflow".to_owned());
                }
                machine.cancel()?;
                canceled = true;
                terminal = true;
            }
            _ => return Err(format!("unknown journal event type {kind}")),
        }
    }

    let (status, next_index) = if canceled {
        ("canceled", None)
    } else if final_error.is_some() {
        ("failed", None)
    } else if started.is_some() {
        ("in_flight", machine.next()?.map(|index| index as u64))
    } else if machine.next()?.is_none() {
        ("success", None)
    } else {
        ("ready", machine.next()?.map(|index| index as u64))
    };

    let mut result = Map::new();
    result.insert("status".to_owned(), json!(status));
    result.insert("completed".to_owned(), json!(completed));
    result.insert(
        "nextIndex".to_owned(),
        next_index.map_or(Value::Null, |index| json!(index)),
    );
    if status == "success" {
        if let Some(value) = final_result {
            result.insert("result".to_owned(), value.clone());
        }
    }
    if let Some(value) = final_error {
        result.insert("error".to_owned(), value.clone());
    }
    Ok((machine, Value::Object(result)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn admitted() -> Value {
        json!({"type":"admitted","version":"scarlett-v1","input":null,"graph":[{"type":"sleep","id":"pause","duration":0}]})
    }

    #[test]
    fn missing_input_is_rejected() {
        let error =
            inspect(&[json!({"type":"admitted","version":"scarlett-v1","graph":[]})]).unwrap_err();
        assert!(error.contains("contain input"));
    }

    #[test]
    fn uncertain_start_is_in_flight() {
        let result = inspect(&[admitted(), json!({"type":"started","index":0})]).unwrap();
        assert_eq!(result["status"], "in_flight");
        assert_eq!(result["nextIndex"], 0);
        assert_eq!(result["completed"], 0);
    }

    #[test]
    fn failed_step_is_terminal() {
        let result = inspect(&[
            admitted(),
            json!({"type":"started","index":0}),
            json!({"type":"failed","index":0,"error":{"kind":"timeout"}}),
        ])
        .unwrap();
        assert_eq!(result["status"], "failed");
        assert_eq!(result["error"]["kind"], "timeout");
        assert_eq!(result["completed"], 1);
    }

    #[test]
    fn complete_step_is_success() {
        let result = inspect(&[
            admitted(),
            json!({"type":"started","index":0}),
            json!({"type":"completed","index":0,"output":{"ok":true}}),
        ])
        .unwrap();
        assert_eq!(result["status"], "success");
        assert_eq!(result["result"]["ok"], true);
        assert_eq!(result["completed"], 1);
    }

    #[test]
    fn cancel_while_ready_is_terminal_without_progress() {
        let result = inspect(&[admitted(), json!({"type": "canceled"})]).unwrap();
        assert_eq!(result["status"], "canceled");
        assert_eq!(result["nextIndex"], Value::Null);
        assert_eq!(result["completed"], 0);
        assert!(result.get("result").is_none());
        assert!(result.get("error").is_none());
    }

    #[test]
    fn cancel_while_in_flight_is_terminal() {
        let result = inspect(&[
            admitted(),
            json!({"type": "started", "index": 0}),
            json!({"type": "canceled"}),
        ])
        .unwrap();
        assert_eq!(result["status"], "canceled");
        assert_eq!(result["nextIndex"], Value::Null);
        assert_eq!(result["completed"], 0);
    }

    #[test]
    fn cancel_after_success_is_rejected() {
        let error = inspect(&[
            admitted(),
            json!({"type": "started", "index": 0}),
            json!({"type": "completed", "index": 0, "output": {"ok": true}}),
            json!({"type": "canceled"}),
        ])
        .unwrap_err();
        assert!(error.contains("canceled event follows successful workflow"));
    }

    #[test]
    fn events_after_cancel_are_rejected() {
        let error = inspect(&[
            admitted(),
            json!({"type": "canceled"}),
            json!({"type": "started", "index": 0}),
        ])
        .unwrap_err();
        assert!(error.contains("after terminal status"));
    }

    #[test]
    fn wrong_index_is_rejected() {
        let error = inspect(&[admitted(), json!({"type":"started","index":1})]).unwrap_err();
        assert!(error.contains("does not match next index"));
    }
}

fn object<'a>(value: &'a Value, message: &str) -> Result<&'a Map<String, Value>, String> {
    value.as_object().ok_or_else(|| message.to_owned())
}

fn string<'a>(object: &'a Map<String, Value>, field: &str) -> Result<&'a str, String> {
    object
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("journal record field {field} must be a string"))
}

fn index(object: &Map<String, Value>) -> Result<usize, String> {
    let number = object
        .get("index")
        .and_then(Value::as_u64)
        .ok_or_else(|| "journal index must be a non-negative integer".to_owned())?;
    usize::try_from(number).map_err(|_| "journal index is too large".to_owned())
}
