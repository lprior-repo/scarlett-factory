use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::contracts::workflow_recovery::timer_duration_from_ms;

const ENGINE_VERSION: &str = "scarlett-v1";
const MAX_TOP_LEVEL: usize = 512;
const MAX_LEAVES: usize = 1024;

pub fn admit(definition: &Value) -> Result<(), String> {
    let object = definition
        .as_object()
        .ok_or_else(|| "Workflow definition must be an object.".to_owned())?;
    if let Some(marker) = object.get("metadata").and_then(|m| m.get("scarlettEngine")) {
        let version = marker
            .as_str()
            .ok_or_else(|| "metadata.scarlettEngine must be a string.".to_owned())?;
        if version != ENGINE_VERSION {
            return Err(format!("Unknown Scarlett workflow engine {version:?}."));
        }
    }
    let graph = object
        .get("graph")
        .and_then(Value::as_array)
        .ok_or_else(|| "Scarlett workflow graph must be an array.".to_owned())?;
    validate_graph(graph)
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
        validate_entry(entry, &format!("graph.{index}"), &mut ids, &mut leaves)?;
    }
    Ok(())
}

fn validate_entry<'a>(
    entry: &'a Value,
    path: &str,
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
    let allowed = allowed_keys(kind, path)?;
    reject_unknown(object, allowed, path)?;
    validate_id(object, kind, path, ids)?;
    count_leaf(kind, path, leaves)?;
    validate_kind(object, kind, path, ids, leaves)
}

fn unsupported_kind(path: &str, kind: &str) -> String {
    format!("{path} uses unsupported Scarlett entry type {kind:?}.")
}

fn allowed_keys(kind: &str, path: &str) -> Result<&'static [&'static str], String> {
    match kind {
        "mapping" => Ok(&["type", "id", "mapConfig", "description", "metadata"]),
        "sleep" => Ok(&["type", "id", "duration"]),
        "sleepUntil" => Ok(&["type", "id", "date"]),
        "parallel" => Ok(&["type", "id", "description", "metadata", "steps"]),
        _ => Err(unsupported_kind(path, kind)),
    }
}

fn validate_id<'a>(
    object: &'a Map<String, Value>,
    kind: &str,
    path: &str,
    ids: &mut HashSet<&'a str>,
) -> Result<(), String> {
    let id_value = object.get("id");
    if kind != "parallel" && id_value.is_none() {
        return Err(format!("{path}.id must be a non-empty string."));
    }
    let Some(value) = id_value else {
        return Ok(());
    };
    let id = value
        .as_str()
        .ok_or_else(|| format!("{path}.id must be a non-empty string."))?;
    if id.trim().is_empty() || id == "input" || !ids.insert(id) {
        return Err(format!(
            "{path}.id must be unique, non-empty, and not reserved."
        ));
    }
    Ok(())
}

fn count_leaf(kind: &str, path: &str, leaves: &mut usize) -> Result<(), String> {
    if kind == "parallel" {
        return Ok(());
    }
    if *leaves >= MAX_LEAVES {
        return Err(format!(
            "Scarlett workflow graph may contain at most {MAX_LEAVES} leaves."
        ));
    }
    *leaves += 1;
    Ok(())
}

fn validate_kind<'a>(
    object: &'a Map<String, Value>,
    kind: &str,
    path: &str,
    ids: &mut HashSet<&'a str>,
    leaves: &mut usize,
) -> Result<(), String> {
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
                validate_entry(child, &format!("{path}.steps.{index}"), ids, leaves)?;
            }
        }
        _ => return Err(unsupported_kind(path, kind)),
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
    admit(definition)?;
    let mut selected = BTreeMap::new();
    for field in [
        "id",
        "graph",
        "inputSchema",
        "outputSchema",
        "stateSchema",
        "requestContextSchema",
    ] {
        if let Some(value) = definition.get(field) {
            selected.insert(field, canonical(value, MAX_CANONICAL_DEPTH)?);
        }
    }
    selected.insert("engine", Value::String(ENGINE_VERSION.to_owned()));
    let bytes = serde_json::to_vec(&selected).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

const MAX_CANONICAL_DEPTH: usize = 128;
fn canonical(value: &Value, remaining: usize) -> Result<Value, String> {
    let next = || {
        remaining
            .checked_sub(1)
            .ok_or_else(|| "workflow nesting exceeds 128 levels".to_owned())
    };
    Ok(match value {
        Value::Object(object) => {
            let mut sorted = serde_json::Map::new();
            let mut keys = object.keys().collect::<Vec<_>>();
            keys.sort();
            for key in keys {
                if let Some(value) = object.get(key) {
                    sorted.insert(key.clone(), canonical(value, next()?)?);
                }
            }
            Value::Object(sorted)
        }
        Value::Array(values) => Value::Array(
            values
                .iter()
                .map(|v| canonical(v, next()?))
                .collect::<Result<_, _>>()?,
        ),
        _ => value.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::{MAX_LEAVES, admit, fingerprint};
    use serde_json::json;

    #[test]
    fn marker_does_not_change_the_fingerprint_or_admission_rules() {
        let mut definition =
            json!({"id":"test","graph":[{"type":"sleep","id":"wait","duration":2}]});
        let digest = fingerprint(&definition).expect("unmarked workflow");
        definition["metadata"] = json!({"scarlettEngine":"scarlett-v1"});
        assert_eq!(fingerprint(&definition), Ok(digest));
        for marker in [json!(null), json!([]), json!("future-v2")] {
            definition["metadata"]["scarlettEngine"] = marker;
            assert!(fingerprint(&definition).is_err());
        }
    }

    #[test]
    fn parallel_timers_share_the_leaf_limit_before_date_parsing() {
        let steps: Vec<_> = (0..MAX_LEAVES - 2)
            .map(|i| json!({"type":"sleepUntil","id":format!("date-{i}"),"date":"2030-01-01T00:00:00Z"}))
            .collect();
        let mut definition = json!({
            "graph":[
                {"type":"mapping","id":"data","mapConfig":"{}"},
                {"type":"sleep","id":"short","duration":1},
                {"type":"parallel","steps":steps}
            ]
        });
        assert_eq!(admit(&definition), Ok(()));
        let excess = json!({"type":"sleepUntil","id":"excess","date":"invalid"});
        definition["graph"][2]["steps"]
            .as_array_mut()
            .expect("parallel steps")
            .push(excess);
        assert_eq!(
            admit(&definition),
            Err(format!(
                "Scarlett workflow graph may contain at most {MAX_LEAVES} leaves."
            ))
        );
        definition["graph"][2]["steps"][MAX_LEAVES - 2]["date"] = json!("2030-01-01T00:00:00Z");
        assert!(admit(&definition).is_err());
    }
}
