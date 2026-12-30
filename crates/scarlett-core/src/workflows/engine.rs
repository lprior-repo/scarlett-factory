use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::contracts::workflow_recovery::timer_duration_from_ms;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Legacy,
    ScarlettV1,
}

const MAX_TOP_LEVEL: usize = 512;
const MAX_LEAVES: usize = 1024;

pub fn select_engine(metadata: Option<&Value>) -> Result<Engine, String> {
    match metadata
        .and_then(Value::as_object)
        .and_then(|m| m.get("scarlettEngine"))
    {
        None => Ok(Engine::Legacy),
        Some(Value::String(value)) if value == "scarlett-v1" => Ok(Engine::ScarlettV1),
        Some(Value::String(value)) => Err(format!("Unknown Scarlett workflow engine {value:?}.")),
        Some(_) => Err("metadata.scarlettEngine must be a string.".to_owned()),
    }
}

pub fn admit(definition: &Value) -> Result<Engine, String> {
    let object = definition
        .as_object()
        .ok_or_else(|| "Workflow definition must be an object.".to_owned())?;
    let engine = select_engine(object.get("metadata"))?;
    if engine == Engine::Legacy {
        return Ok(engine);
    }
    let graph = object
        .get("graph")
        .and_then(Value::as_array)
        .ok_or_else(|| "Scarlett workflow graph must be an array.".to_owned())?;
    validate_graph(graph)?;
    Ok(engine)
}

pub fn validate_graph(graph: &[Value]) -> Result<(), String> {
    if !(1..=MAX_TOP_LEVEL).contains(&graph.len()) {
        return Err(format!(
            "Scarlett workflow graph must contain 1..={MAX_TOP_LEVEL} top-level entries."
        ));
    }
    let mut ids = HashSet::new();
    let mut leaves = 0usize;
    for (index, entry) in graph.iter().enumerate() {
        validate_entry(
            entry,
            &format!("graph.{index}"),
            true,
            &mut ids,
            &mut leaves,
        )?;
    }
    Ok(())
}

fn validate_entry<'a>(
    entry: &'a Value,
    path: &str,
    top_level: bool,
    ids: &mut HashSet<&'a str>,
    leaves: &mut usize,
) -> Result<(), String> {
    let object = entry
        .as_object()
        .ok_or_else(|| format!("{path} must be an object."))?;
    let kind = object
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{path}.type must be a string."))?;
    if !top_level && kind == "mapping" {
        return Err(format!("{path}: mapping entries must be top-level."));
    }
    let allowed: &[&str] = match kind {
        "mapping" => &["type", "id", "mapConfig", "description", "metadata"],
        "sleep" => &["type", "id", "duration"],
        "sleepUntil" => &["type", "id", "date"],
        "parallel" => &["type", "id", "description", "metadata", "steps"],
        _ => {
            return Err(format!(
                "{path} uses unsupported Scarlett entry type {kind:?}."
            ));
        }
    };
    reject_unknown(object, allowed, path)?;
    let id_value = object.get("id");
    if !matches!(kind, "parallel") && id_value.is_none() {
        return Err(format!("{path}.id must be a non-empty string."));
    }
    if let Some(value) = id_value {
        let id = value
            .as_str()
            .ok_or_else(|| format!("{path}.id must be a non-empty string."))?;
        if id.trim().is_empty() || id == "input" || !ids.insert(id) {
            return Err(format!(
                "{path}.id must be unique, non-empty, and not reserved."
            ));
        }
    }
    if kind != "parallel" {
        if *leaves >= MAX_LEAVES {
            return Err(format!(
                "Scarlett workflow graph may contain at most {MAX_LEAVES} leaves."
            ));
        }
        *leaves += 1;
    }
    match kind {
        "mapping" => {
            let raw = object
                .get("mapConfig")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{path}.mapConfig must be a JSON object string."))?;
            let parsed: Value = serde_json::from_str(raw)
                .map_err(|_| format!("{path}.mapConfig must be valid JSON."))?;
            if !parsed.is_object() {
                return Err(format!("{path}.mapConfig must be a JSON object."));
            }
        }
        "sleep" => {
            let duration = object
                .get("duration")
                .and_then(Value::as_f64)
                .ok_or_else(|| format!("{path}.duration must be a finite non-negative number."))?;
            timer_duration_from_ms(duration).map_err(|e| format!("{path}.duration: {e}"))?;
        }
        "sleepUntil" => {
            let date = object
                .get("date")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{path}.date must be an RFC3339 timestamp."))?;
            chrono::DateTime::parse_from_rfc3339(date)
                .map_err(|_| format!("{path}.date must be an RFC3339 timestamp."))?;
        }
        "parallel" => {
            let steps = object
                .get("steps")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("{path}.steps must be an array."))?;
            if steps.is_empty() {
                return Err(format!("{path}.steps must not be empty."));
            }
            for (index, child) in steps.iter().enumerate() {
                if !matches!(
                    child.get("type").and_then(Value::as_str),
                    Some("sleep" | "sleepUntil")
                ) {
                    return Err(format!(
                        "{path}.steps.{index} must be a sleep or sleepUntil leaf."
                    ));
                }
                validate_entry(child, &format!("{path}.steps.{index}"), false, ids, leaves)?;
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn reject_unknown(object: &Map<String, Value>, allowed: &[&str], path: &str) -> Result<(), String> {
    object
        .keys()
        .find(|key| !allowed.contains(&key.as_str()))
        .map_or(Ok(()), |key| {
            Err(format!("{path}.{key} is not a recognized field."))
        })
}

pub fn fingerprint(definition: &Value) -> Result<String, String> {
    let engine = admit(definition)?;
    let object = definition
        .as_object()
        .ok_or_else(|| "Workflow definition must be an object.".to_owned())?;
    let mut selected = BTreeMap::new();
    for field in [
        "id",
        "graph",
        "inputSchema",
        "outputSchema",
        "stateSchema",
        "requestContextSchema",
    ] {
        if let Some(value) = object.get(field) {
            selected.insert(field, canonical(value));
        }
    }
    selected.insert(
        "engine",
        Value::String(
            match engine {
                Engine::Legacy => "legacy",
                Engine::ScarlettV1 => "scarlett-v1",
            }
            .to_owned(),
        ),
    );
    let bytes = serde_json::to_vec(&selected).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let mut sorted = serde_json::Map::new();
            let mut keys = object.keys().collect::<Vec<_>>();
            keys.sort();
            for key in keys {
                if let Some(value) = object.get(key) {
                    sorted.insert(key.clone(), canonical(value));
                }
            }
            Value::Object(sorted)
        }
        Value::Array(values) => Value::Array(values.iter().map(canonical).collect()),
        _ => value.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Engine, MAX_LEAVES, admit};
    use serde_json::json;

    #[test]
    fn parallel_timers_share_the_leaf_limit_before_date_parsing() {
        let steps: Vec<_> = (0..MAX_LEAVES - 2)
            .map(|i| json!({"type":"sleepUntil","id":format!("date-{i}"),"date":"2030-01-01T00:00:00Z"}))
            .collect();
        let mut definition = json!({
            "metadata":{"scarlettEngine":"scarlett-v1"},
            "graph":[
                {"type":"mapping","id":"data","mapConfig":"{}"},
                {"type":"sleep","id":"short","duration":1},
                {"type":"parallel","steps":steps}
            ]
        });
        assert_eq!(admit(&definition), Ok(Engine::ScarlettV1));
        let excess = json!({"type":"sleepUntil","id":"excess","date":"invalid"});
        definition["graph"][2]["steps"].as_array_mut().expect("parallel steps").push(excess);
        assert_eq!(
            admit(&definition),
            Err(format!("Scarlett workflow graph may contain at most {MAX_LEAVES} leaves."))
        );
        definition["graph"][2]["steps"][MAX_LEAVES - 2]["date"] = json!("2030-01-01T00:00:00Z");
        assert!(admit(&definition).is_err());
    }
}
