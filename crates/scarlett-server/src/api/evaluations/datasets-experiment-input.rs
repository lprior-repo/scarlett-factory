use serde_json::{Value, json};

use super::super::super::{
    factory_js_text::js_number, agents::agent_is_registered,
    scores::scorer_is_registered,
    workflows::workflow_is_registered,
};
use super::super::json_type_name;

pub(in super::super) fn decode_json(bytes: &[u8]) -> Option<Value> {
    serde_json::from_slice(bytes).ok()
}

pub(super) fn create_experiment_version(value: &Value, legacy_trial: bool) -> Result<Option<i32>, Vec<Value>> {
    if !value.is_object() {
        return Err(vec![
            json!({"field":"root","message":format!("Invalid input: expected object, received {}", json_type_name(Some(value)))}),
        ]);
    }
    let mut issues = Vec::new();
    if let Some(issue) = scorer_version_issue(value) {
        issues.push(issue);
    }
    let protocol = value.pointer("/metadata/trialProtocol");
    let trial = value.pointer("/grouping/trialIndex").and_then(Value::as_i64)
        .and_then(|index| i32::try_from(index).ok()).is_some_and(|index| index >= 0);
    if (trial && !legacy_trial) || protocol.is_some() {
        for field in ["claim", "workload", "incumbent", "intervention", "metric", "guardrails", "budget", "stoppingRule"] {
            if protocol.and_then(|protocol| protocol.get(field)).and_then(Value::as_str).is_none_or(|text| text.trim().is_empty() || text.len() > 4096) {
                issues.push(json!({"field":format!("metadata.trialProtocol.{field}"),"code":"trial_protocol_required","message":"Expected a non-empty string of at most 4096 bytes"}));
            }
        }
    }
    if let Some(start) = value.get("start").filter(|start| !start.is_boolean()) {
        issues.push(json!({"field":"start","message":format!("Invalid input: expected boolean, received {}", json_type_name(Some(start)))}));
    }
    if value.get("targetType").is_some_and(|target| {
        !matches!(
            target.as_str(),
            Some("agent" | "agent-controller" | "workflow" | "scorer")
        )
    }) {
        issues.push(json!({"field":"targetType","message":"Invalid option: expected one of \"agent\"|\"agent-controller\"|\"workflow\"|\"scorer\""}));
    }
    if let Some(target_id) = value.get("targetId").filter(|target| !target.is_string()) {
        issues.push(json!({"field":"targetId","message":format!("Invalid input: expected string, received {}", json_type_name(Some(target_id)))}));
    }
    if let Some(scorers) = value.get("scorerIds") {
        match scorers.as_array() {
            Some(items) => {
                for (index, item) in items.iter().enumerate().filter(|(_, item)| !item.is_string()) {
                    issues.push(json!({"field":format!("scorerIds.{index}"),"message":format!("Invalid input: expected string, received {}", json_type_name(Some(item)))}));
                }
            }
            None => issues.push(json!({"field":"scorerIds","message":format!("Invalid input: expected array, received {}", json_type_name(Some(scorers)))})),
        }
    }
    let version = match value.get("version").map(parse_version).transpose() {
        Ok(version) => version,
        Err(message) => {
            issues.push(json!({"field":"version","message":message}));
            None
        }
    };
    if let Some(grouping) = value.get("grouping") {
        if !grouping.is_object() {
            issues.push(json!({"field":"grouping","message":"Expected an object"}));
        } else {
            for field in ["experimentSetId", "comparisonId", "variantId", "goalId"] {
                if grouping.get(field).is_some_and(|item| {
                    item.as_str().is_none_or(|text| text.trim().is_empty() || text.len() > 128)
                }) {
                    issues.push(json!({"field":format!("grouping.{field}"),"message":"Expected a non-empty string of at most 128 bytes"}));
                }
            }
        }
    }
    if let Some(trial) = value.pointer("/grouping/trialIndex")
        && trial
            .as_i64()
            .and_then(|index| i32::try_from(index).ok())
            .is_none_or(|index| index < 0)
    {
        issues.push(json!({"field":"grouping.trialIndex","message":"Expected a non-negative 32-bit integer"}));
    }
    if let Some(model) = value.get("agentModel") {
        issues.extend(agent_model_issues(model, value));
    }
    if issues.is_empty() {
        Ok(version)
    } else {
        Err(issues)
    }
}

fn scorer_version_issue(value: &Value) -> Option<Value> {
    let pins = value.get("scorerVersions").filter(|pins| !pins.is_null())?;
    let valid = pins.as_object().is_some_and(|pins| {
        pins.len() <= 8 && pins.iter().all(|(id, version)| {
            !id.is_empty() && id.len() <= 256 && !id.contains('\0')
                && version.as_str().is_some_and(|v| !v.is_empty() && v.len() <= 256 && !v.contains('\0'))
                && value["scorerIds"].as_array().is_some_and(|ids| ids.iter().any(|entry| entry.as_str() == Some(id.as_str())))
        })
    });
    (!valid).then(|| json!({"field":"scorerVersions","message":"Expected up to eight scorer version IDs keyed by scorerIds"}))
}

fn agent_model_issues(model: &Value, input: &Value) -> Vec<Value> {
    if !model.is_object() {
        return vec![
            json!({"field":"agentModel","message":format!("Invalid input: expected object, received {}", json_type_name(Some(model)))}),
        ];
    }
    let issues: Vec<_> = ["provider", "modelId"]
        .into_iter()
        .filter_map(|field| {
            let raw = model.get(field);
            let message = match raw.and_then(Value::as_str) {
                None => format!(
                    "Invalid input: expected string, received {}",
                    json_type_name(raw)
                ),
                Some("") => "Too small: expected string to have >=1 characters".to_owned(),
                Some(_) => return None,
            };
            Some(json!({"field":format!("agentModel.{field}"),"message":message}))
        })
        .collect();
    if !issues.is_empty() {
        return issues;
    }
    [
        (
            !matches!(
                input.get("targetType").and_then(Value::as_str),
                Some("agent" | "agent-controller")
            ),
            "agentModel is only supported when targetType is \"agent\" or \"agent-controller\"",
        ),
        (
            input.get("start").and_then(Value::as_bool) == Some(false),
            "agentModel is not supported for create-only experiments (start: false)",
        ),
    ]
    .into_iter()
    .filter(|&(invalid, _)| invalid)
    .map(|(_, message)| json!({"field":"agentModel","message":message}))
    .collect()
}

fn parse_version(value: &Value) -> Result<i32, &'static str> {
    let number = match value {
        Value::Null => 0.0,
        Value::Bool(value) => f64::from(u8::from(*value)),
        Value::Number(value) => value.as_f64().map_or(f64::NAN, |number| number),
        Value::String(value) => js_number(Some(value)),
        Value::Array(items) if items.is_empty() => 0.0,
        Value::Array(items) if items.len() == 1 => match items.first() {
            Some(Value::String(value)) => js_number(Some(value)),
            Some(Value::Number(value)) => value.as_f64().map_or(f64::NAN, |number| number),
            Some(Value::Null) => 0.0,
            _ => f64::NAN,
        },
        _ => f64::NAN,
    };
    if !number.is_finite() {
        return Err("Invalid input: expected number, received NaN");
    }
    if number.fract() != 0.0 {
        return Err("Invalid input: expected int, received number");
    }
    if number < f64::from(i32::MIN) || number > f64::from(i32::MAX) {
        return Err("Dataset version is outside the supported 32-bit integer range");
    }
    // Number is finite, integral, and inside i32's exactly representable range.
    Ok(number as i32)
}

pub(in super::super) fn agent_controller_is_registered(target_id: &str) -> bool {
    target_id == "code"
}

pub(super) fn target_exists(target_type: &str, target_id: &str) -> bool {
    match target_type {
        "agent" => agent_is_registered(target_id),
        "agent-controller" => agent_controller_is_registered(target_id),
        "workflow" => workflow_is_registered(target_id),
        "scorer" => scorer_is_registered(target_id),
        _ => false,
    }
}

pub(super) fn missing_scorer_ids(value: &Value) -> Vec<&str> {
    let mut missing: Vec<&str> = Vec::new();
    for id in value
        .get("scorerIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !missing.contains(&id) && !scorer_is_registered(id) {
            missing.push(id);
        }
    }
    missing
}
