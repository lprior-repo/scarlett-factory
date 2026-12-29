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
    if leaves > MAX_LEAVES {
        return Err(format!(
            "Scarlett workflow graph may contain at most {MAX_LEAVES} leaves."
        ));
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
    match kind {
        "mapping" => {
            if !top_level {
                return Err(format!("{path}: mappings must be top-level."));
            }
            let raw = object
                .get("mapConfig")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{path}.mapConfig must be a JSON object string."))?;
            let parsed: Value = serde_json::from_str(raw)
                .map_err(|_| format!("{path}.mapConfig must be valid JSON."))?;
            if !parsed.is_object() {
                return Err(format!("{path}.mapConfig must be a JSON object."));
            }
            *leaves = leaves
                .checked_add(1)
                .filter(|count| *count <= MAX_LEAVES)
                .ok_or_else(|| {
                    format!("Scarlett workflow graph may contain at most {MAX_LEAVES} leaves.")
                })?;
        }
        "sleep" => {
            let duration = object
                .get("duration")
                .and_then(Value::as_f64)
                .ok_or_else(|| format!("{path}.duration must be a finite non-negative number."))?;
            timer_duration_from_ms(duration).map_err(|e| format!("{path}.duration: {e}"))?;
            *leaves = leaves
                .checked_add(1)
                .filter(|count| *count <= MAX_LEAVES)
                .ok_or_else(|| {
                    format!("Scarlett workflow graph may contain at most {MAX_LEAVES} leaves.")
                })?;
        }
        "sleepUntil" => {
            let date = object
                .get("date")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{path}.date must be an RFC3339 timestamp."))?;
            chrono::DateTime::parse_from_rfc3339(date)
                .map_err(|_| format!("{path}.date must be an RFC3339 timestamp."))?;
            *leaves = leaves
                .checked_add(1)
                .ok_or_else(|| "Leaf count overflow.".to_owned())?;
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
