use super::*;
fn compare_nodes(state: &State, expected: &Value) -> Res<()> {
    let graph = state.live().graph();
    let completions: Vec<_> = state.completions().collect();
    match expected {
        Value::Array(values) => {
            if values.len() != completions.len() {
                return Err("state.nodes: length mismatch".to_owned());
            }
            for (position, (value, (node, generation, attempt, outcome))) in
                values.iter().zip(completions.iter()).enumerate()
            {
                let name = graph
                    .nodes
                    .get(node.as_usize())
                    .map(|node| node.name.as_str())
                    .ok_or_else(|| format!("state.nodes[{position}].node: unknown"))?;
                compare_array_node(
                    value,
                    name,
                    *generation,
                    *attempt,
                    outcome,
                    &format!("state.nodes[{position}]"),
                )?;
            }
        }
        Value::Object(values) => {
            if values.len() != completions.len() {
                return Err("state.nodes: object length mismatch".to_owned());
            }
            for (node, _, _, _) in completions {
                let name = graph
                    .nodes
                    .get(node.as_usize())
                    .map(|node| node.name.as_str())
                    .ok_or_else(|| "state.nodes: unknown node".to_owned())?;
                let result = state
                    .result(node)
                    .ok_or_else(|| format!("state.nodes.{name}: missing result"))?;
                compare_node(
                    values
                        .get(name)
                        .ok_or_else(|| format!("state.nodes.{name}: missing"))?,
                    result,
                    &format!("state.nodes.{name}"),
                )?;
            }
        }
        _ => return Err("state.nodes: expected array or object".to_owned()),
    }
    Ok(())
}
fn field<'a>(value: &'a Value, name: &str) -> Res<&'a Value> {
    value
        .as_object()
        .and_then(|object| object.get(name))
        .ok_or_else(|| format!("state.{name}: missing"))
}
fn status_value(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Success => "success",
        RunStatus::Failed => "failed",
        RunStatus::Cancelled => "cancelled",
    }
}
fn compare_node(expected: &Value, result: &NodeResult, path: &str) -> Res<()> {
    let object = expected
        .as_object()
        .ok_or_else(|| format!("{path}: expected object"))?;
    let has_success_like = object.contains_key("success_like");
    if object.len() != if has_success_like { 5 } else { 4 }
        || !object.contains_key("status")
        || !object.contains_key("output")
        || !object.contains_key("generation")
        || !object.contains_key("attempts")
    {
        return Err(format!("{path}: fields mismatch"));
    }
    let status = object
        .get("status")
        .and_then(Value::as_str)
        .and_then(normalize_status)
        .ok_or_else(|| format!("{path}.status: invalid"))?;
    if status != result.status.as_str()
        || object.get("output") != Some(&result.output)
        || object.get("generation").and_then(Value::as_u64) != Some(u64::from(result.generation))
        || object.get("attempts").and_then(Value::as_u64) != Some(u64::from(result.attempts))
        || (has_success_like
            && object.get("success_like").and_then(Value::as_bool) != Some(result.status.success()))
    {
        return Err(format!("{path}: mismatch"));
    }
    Ok(())
}
fn normalize_status(value: &str) -> Option<&str> {
    match value {
        "Success" | "success" => Some("success"),
        "PartialSuccess" | "partial_success" => Some("partial_success"),
        "Failure" | "failure" | "Failed" | "failed" => Some("failure"),
        "TimedOut" | "timed_out" => Some("timed_out"),
        "Skipped" | "skipped" => Some("skipped"),
        "Cancelled" | "Canceled" | "cancelled" | "canceled" => Some("cancelled"),
        _ => None,
    }
}
fn expected_failure(value: &Value, path: &str) -> Res<()> {
    let fields = value
        .as_object()
        .ok_or_else(|| format!("{path}: expected object"))?;
    if fields.len() != 2
        || fields.get("message").and_then(Value::as_str).is_none()
        || fields.get("class").and_then(Value::as_str).is_none()
    {
        return Err(format!("{path}: malformed failure"));
    }
    Ok(())
}
fn expected_node_status(value: &Value) -> Res<&str> {
    if let Some(status) = value.as_str() {
        return normalize_status(status).ok_or_else(|| "invalid status tag".to_owned());
    }
    let object = value
        .as_object()
        .ok_or_else(|| "invalid status tag".to_owned())?;
    if object.len() != 1 {
        return Err("malformed status tag".to_owned());
    }
    let (tag, payload) = object
        .iter()
        .next()
        .ok_or_else(|| "malformed status tag".to_owned())?;
    match tag.as_str() {
        "failure" => {
            expected_failure(payload, "status.failure")?;
            Ok("failure")
        }
        "partial_success" => {
            let fields = payload
                .as_object()
                .ok_or_else(|| "status.partial_success: malformed payload".to_owned())?;
            if fields.len() > 1 {
                return Err("status.partial_success: malformed payload".to_owned());
            }
            if let Some(underlying) = fields.get("underlying") {
                if underlying.as_str() != Some("timed_out") {
                    let nested = underlying
                        .as_object()
                        .and_then(|value| value.get("failure"))
                        .ok_or_else(|| "status.partial_success: malformed underlying".to_owned())?;
                    expected_failure(nested, "status.partial_success.underlying.failure")?;
                }
            }
            Ok("partial_success")
        }
        _ => Err("unknown status tag".to_owned()),
    }
}
fn compare_array_node(
    expected: &Value,
    name: &str,
    generation: u32,
    attempt: u32,
    outcome: &Outcome,
    path: &str,
) -> Res<()> {
    let object = expected
        .as_object()
        .ok_or_else(|| format!("{path}: expected object"))?;
    if object.len() != 5
        || !object.contains_key("node")
        || !object.contains_key("status")
        || !object.contains_key("generation")
        || !object.contains_key("attempt")
        || !object.contains_key("output")
    {
        return Err(format!("{path}: fields mismatch"));
    }
    let expected_status = object
        .get("status")
        .ok_or_else(|| format!("{path}.status: missing"))?;
    if object.get("node").and_then(Value::as_str) != Some(name)
        || expected_node_status(expected_status)
            .map_err(|error| format!("{path}.status: {error}"))?
            != outcome.status.as_str()
        || object.get("generation").and_then(Value::as_u64) != Some(u64::from(generation))
        || object.get("attempt").and_then(Value::as_u64) != Some(u64::from(attempt))
        || object.get("output") != Some(&outcome.output)
    {
        return Err(format!("{path}: mismatch"));
    }
    compare_tagged_outcome(expected_status, Some(outcome), path)
}
fn compare_tagged_outcome(expected: &Value, actual: Option<&Outcome>, path: &str) -> Res<()> {
    let Some(object) = expected.as_object() else {
        return Ok(());
    };
    let Some((tag, payload)) = object.iter().next() else {
        return Ok(());
    };
    let outcome = actual.ok_or_else(|| format!("{path}: missing outcome"))?;
    match tag.as_str() {
        "failure" => {
            let class = payload
                .get("class")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{path}.failure: missing class"))?;
            if outcome.status != Status::Failure || outcome.class.as_deref() != Some(class) {
                return Err(format!("{path}.failure: mismatch"));
            }
        }
        "partial_success" => {
            if outcome.status != Status::PartialSuccess {
                return Err(format!("{path}.partial_success: mismatch"));
            }
            let underlying = payload.get("underlying");
            let original = outcome.original.as_deref();
            if underlying.is_none() != original.is_none() {
                return Err(format!("{path}.partial_success.underlying: mismatch"));
            }
            let (Some(underlying), Some(original)) = (underlying, original) else {
                return Ok(());
            };
            if underlying.as_str() == Some("timed_out") {
                if original.status != Status::TimedOut || original.class.is_some() {
                    return Err(format!("{path}.partial_success.underlying: mismatch"));
                }
            } else {
                let failure = underlying
                    .get("failure")
                    .ok_or_else(|| format!("{path}.partial_success.underlying: malformed"))?;
                let class = failure
                    .get("class")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        format!("{path}.partial_success.underlying.failure: missing class")
                    })?;
                if original.status != Status::Failure || original.class.as_deref() != Some(class) {
                    return Err(format!(
                        "{path}.partial_success.underlying.failure: mismatch"
                    ));
                }
            }
        }
        _ => return Err(format!("{path}: unknown status tag")),
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tagged_failure_class_mismatch_is_rejected() {
        let expected = json!({"failure": {"message": "ignored", "class": "network"}});
        let mut actual = Outcome::new(Status::Failure, Value::Null);
        actual.class = Some("permission".to_owned());
        assert!(compare_tagged_outcome(&expected, Some(&actual), "status").is_err());
    }
    #[test]
    fn partial_success_empty_underlying_pair_is_valid() {
        let expected = json!({"partial_success": {}});
        let actual = Outcome::new(Status::PartialSuccess, Value::Null);
        assert!(compare_tagged_outcome(&expected, Some(&actual), "status").is_ok());
    }
    #[test]
    fn partial_success_rejects_unexpected_original() {
        let expected = json!({"partial_success": {}});
        let mut actual = Outcome::new(Status::PartialSuccess, Value::Null);
        actual.original = Some(Box::new(Outcome::new(Status::TimedOut, Value::Null)));
        assert!(compare_tagged_outcome(&expected, Some(&actual), "status").is_err());
    }
    #[test]
    fn partial_success_rejects_missing_original() {
        let expected = json!({"partial_success": {"underlying": "timed_out"}});
        let actual = Outcome::new(Status::PartialSuccess, Value::Null);
        assert!(compare_tagged_outcome(&expected, Some(&actual), "status").is_err());
    }
}

fn normalize_run_status(value: &str) -> Option<&str> {
    match value {
        "Success" | "success" => Some("success"),
        "Failed" | "failed" | "Failure" | "failure" => Some("failed"),
        "Cancelled" | "Canceled" | "cancelled" | "canceled" => Some("cancelled"),
        _ => None,
    }
}
fn compare_kv(state: &State, expected: &Value) -> Res<()> {
    let object = expected
        .as_object()
        .ok_or_else(|| "state.kv: expected object".to_owned())?;
    if object.len() != state.kv().len() {
        return Err("state.kv: length mismatch".to_owned());
    }
    for (key, actual) in state.kv() {
        if object.get(key) != Some(actual) {
            return Err(format!("state.kv.{key}: mismatch"));
        }
    }
    Ok(())
}
fn compare_held(state: &State, expected: &Value) -> Res<()> {
    let actual: Vec<u32> = state.held().map(|scope| scope.get()).collect();
    match expected {
        Value::Array(values) => {
            let wanted = values
                .iter()
                .map(|value| {
                    value
                        .as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or_else(|| "state.held_scopes: invalid id".to_owned())
                })
                .collect::<Res<Vec<_>>>()?;
            if wanted != actual {
                return Err("state.held_scopes: mismatch".to_owned());
            }
        }
        Value::Object(values) => {
            if values.len() != actual.len() {
                return Err("state.held_scopes: object length mismatch".to_owned());
            }
            for id in actual {
                let scope = state
                    .live()
                    .graph()
                    .scopes
                    .get(id as usize)
                    .ok_or_else(|| "state.held_scopes: unknown id".to_owned())?;
                if values.get(&scope.name) != Some(&Value::Bool(true)) {
                    return Err(format!("state.held_scopes.{}: mismatch", scope.name));
                }
            }
        }
        _ => return Err("state.held_scopes: expected array or object".to_owned()),
    }
    Ok(())
}
fn error_name(error: ErrorKind) -> &'static str {
    match error {
        ErrorKind::UnknownFiring => "UnknownFiring",
        ErrorKind::UnknownEntryNode => "UnknownEntryNode",
        ErrorKind::UnknownNode => "UnknownNode",
        ErrorKind::WrongAttempt => "AttemptMismatch",
        ErrorKind::DecisionMismatch => "DecisionMismatch",
        ErrorKind::UnexpectedRetry => "UnexpectedRetry",
        ErrorKind::UnknownDecision => "UnknownDecision",
        ErrorKind::InvalidRouting => "InvalidRouting",
        ErrorKind::InvalidEvent => "InvalidEvent",
        ErrorKind::AfterFinish => "AlreadyFinished",
        ErrorKind::AlreadyFinished => "AlreadyFinished",
        ErrorKind::Evaluation => "Eval",
        ErrorKind::Budget => "BudgetExceeded",
        ErrorKind::AdmissionBlocked => "AdmissionBlocked",
        ErrorKind::RoutingBlocked => "RoutingBlocked",
        ErrorKind::Fallthrough => "NoArmMatched",
        ErrorKind::ScopeFailed => "ScopeFailed",
        ErrorKind::WorkspaceCheckpoint => "WorkspaceCheckpoint",
        ErrorKind::Expansion => "ItemsNotArray",
        ErrorKind::Limit => "Limit",
        ErrorKind::RestartLimit => "RestartLimit",
        ErrorKind::QuorumUnreachable { .. } => "QuorumUnreachable",
        ErrorKind::UnsupportedRules => "UnsupportedRules",
    }
}
fn expected_error_kind(value: &Value) -> Res<&str> {
    const KINDS: [&str; 21] = [
        "UnknownFiring",
        "UnknownEntryNode",
        "UnknownNode",
        "AttemptMismatch",
        "UnexpectedRetry",
        "UnknownDecision",
        "InvalidRouting",
        "InvalidEvent",
        "AlreadyFinished",
        "Eval",
        "BudgetExceeded",
        "DecisionMismatch",
        "AdmissionBlocked",
        "RoutingBlocked",
        "Fallthrough",
        "ScopeFailed",
        "ItemsNotArray",
        "Limit",
        "RestartLimit",
        "NoArmMatched",
        "UnsupportedRules",
    ];
    let name = if let Some(name) = value.as_str() {
        name
    } else if let Some(object) = value.as_object() {
        if object.len() != 1 {
            return Err("state.errors: malformed error".to_owned());
        }
        let (name, payload) = object
            .iter()
            .next()
            .ok_or_else(|| "state.errors: malformed error".to_owned())?;
        if !(payload.is_number() || payload.is_string() || payload.is_object()) {
            return Err("state.errors: malformed error".to_owned());
        }
        name.as_str()
    } else {
        return Err("state.errors: malformed error".to_owned());
    };
    if KINDS.contains(&name) {
        Ok(name)
    } else {
        Err("state.errors: unknown error".to_owned())
    }
}
fn compare_errors(state: &State, expected: &Value) -> Res<()> {
    let values = expected
        .as_array()
        .ok_or_else(|| "state.errors: expected array".to_owned())?;
    if values.len() != state.errors().len() {
        return Err("state.errors: length mismatch".to_owned());
    }
    for (index, (value, error)) in values.iter().zip(state.errors()).enumerate() {
        let expected = expected_error_kind(value)?;
        let actual = error_name(*error);
        if expected != actual {
            return Err(format!(
                "state.errors[{index}]: expected {expected}, actual {actual}"
            ));
        }
    }
    Ok(())
}
pub(super) fn compare(state: &State, expected: &Value) -> Res<()> {
    let object = expected
        .as_object()
        .ok_or_else(|| "state: expected object".to_owned())?;
    const FIELDS: [&str; 6] = ["status", "finished", "nodes", "kv", "held_scopes", "errors"];
    if object.len() != FIELDS.len() || object.keys().any(|key| !FIELDS.contains(&key.as_str())) {
        return Err("state: fields mismatch".to_owned());
    }
    if field(expected, "status")?
        .as_str()
        .and_then(normalize_run_status)
        != Some(status_value(state.status()))
    {
        return Err("state.status: mismatch".to_owned());
    }
    if field(expected, "finished")?.as_bool() != Some(state.finished()) {
        return Err("state.finished: mismatch".to_owned());
    }
    compare_nodes(state, field(expected, "nodes")?)?;
    compare_kv(state, field(expected, "kv")?)?;
    compare_held(state, field(expected, "held_scopes")?)?;
    compare_errors(state, field(expected, "errors")?)
}
