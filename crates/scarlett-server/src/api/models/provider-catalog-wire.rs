use serde_json::{Map, Value, json};

fn string_field(object: &Map<String, Value>, field: &str) -> Option<String> {
    object.get(field)?.as_str().map(str::to_owned)
}

fn optional_string(object: &Map<String, Value>, field: &str) -> Result<Option<String>, ()> {
    match object.get(field) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(()),
    }
}

pub(super) fn providers(registry: &Value) -> Result<Value, ()> {
    let providers = registry
        .get("toolProviders")
        .and_then(Value::as_object)
        .ok_or(())?;
    let providers = providers
        .values()
        .filter(|provider| provider.get("enabled").and_then(Value::as_bool) != Some(false))
        .map(provider)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({"providers": providers}))
}

fn provider(value: &Value) -> Result<Value, ()> {
    let object = value.as_object().ok_or(())?;
    let info = object.get("info").and_then(Value::as_object).ok_or(())?;
    let id = string_field(info, "id").ok_or(())?;
    let name = string_field(info, "name").ok_or(())?;
    let mut result = Map::new();
    result.insert("id".into(), Value::String(id));
    if let Some(description) = optional_string(info, "description")? {
        result.insert("description".into(), Value::String(description));
    }
    let display_name = optional_string(object, "displayName")?.unwrap_or_else(|| name.clone());
    result.insert("displayName".into(), Value::String(display_name));
    result.insert("name".into(), Value::String(name));
    result.insert(
        "capabilities".into(),
        capabilities_value(object.get("capabilities"))?,
    );
    Ok(Value::Object(result))
}

fn capabilities_value(value: Option<&Value>) -> Result<Value, ()> {
    if value.is_some_and(|value| !value.is_object()) {
        return Err(());
    }
    let mut normalized = Map::new();
    for field in [
        "multipleConnectionsPerToolkit",
        "batchConnectionStatus",
        "reauthorizeReusesConnectionId",
        "supportsRevoke",
    ] {
        let enabled = match value.and_then(|value| value.get(field)) {
            Some(value) => value.as_bool().ok_or(())?,
            None if field == "supportsRevoke" => continue,
            None => false,
        };
        normalized.insert(field.into(), Value::Bool(enabled));
    }
    Ok(Value::Object(normalized))
}
