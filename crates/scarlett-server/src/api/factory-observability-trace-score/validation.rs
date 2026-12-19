use serde_json::{Value, json};

use super::MAX_TARGETS;

pub(super) struct Request {
    pub scorer_name: String,
    pub targets: Vec<Target>,
}

pub(super) struct Target {
    pub trace_id: String,
    pub span_id: Option<String>,
}

pub(super) fn parse(body: Option<Value>) -> Result<Request, String> {
    let Some(body) = body else {
        return Err("Invalid request body".to_owned());
    };
    let object = body
        .as_object()
        .ok_or_else(|| "Invalid request body".to_owned())?;
    let scorer_name = object
        .get("scorerName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "Invalid scorerName".to_owned())?;
    let targets = object
        .get("targets")
        .and_then(Value::as_array)
        .filter(|targets| !targets.is_empty() && targets.len() <= MAX_TARGETS)
        .ok_or_else(|| "Invalid targets".to_owned())?;
    let parsed = targets
        .iter()
        .map(|target| {
            let target = target
                .as_object()
                .ok_or_else(|| "Invalid trace target".to_owned())?;
            let trace_id = target
                .get("traceId")
                .and_then(Value::as_str)
                .ok_or_else(|| "Invalid traceId".to_owned())?;
            let span_id = match target.get("spanId") {
                None => None,
                Some(Value::String(value)) => Some(value.clone()),
                Some(_) => return Err("Invalid spanId".to_owned()),
            };
            Ok(Target {
                trace_id: trace_id.to_owned(),
                span_id,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Request {
        scorer_name: scorer_name.to_owned(),
        targets: parsed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_nonempty_targets_and_string_identifiers() {
        assert!(parse(Some(json!({"scorerName":"s","targets":[]}))).is_err());
        assert!(parse(Some(json!({"scorerName":"s","targets":[{"traceId":""}]}))).is_ok());
        assert!(parse(Some(json!({"scorerName":"s","targets":[{"traceId":1}]}))).is_err());
        assert!(
            parse(Some(
                json!({"scorerName":"s","targets":[{"traceId":"t","spanId":null}]})
            ))
            .is_err()
        );
    }

    #[test]
    fn enforces_a_hard_target_count_before_allocating_targets() {
        let targets = (0..=MAX_TARGETS)
            .map(|_| json!({"traceId":"t"}))
            .collect::<Vec<_>>();
        assert!(parse(Some(json!({"scorerName":"s","targets":targets}))).is_err());
    }
}

pub(super) fn unavailable() -> Value {
    json!({"error":"Trace scoring is not supported by this storage configuration"})
}
