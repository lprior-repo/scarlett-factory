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

fn item(value: &Value, optional_fields: &[&str]) -> Result<Value, ()> {
    let object = value.as_object().ok_or(())?;
    let slug = match object.get("slug") {
        Some(Value::String(slug)) => slug.clone(),
        Some(_) => return Err(()),
        None => string_field(object, "id").ok_or(())?,
    };
    let name = string_field(object, "name").ok_or(())?;
    let mut normalized = Map::new();
    normalized.insert("slug".into(), Value::String(slug));
    normalized.insert("name".into(), Value::String(name));
    for field in optional_fields {
        if let Some(value) = optional_string(object, field)? {
            normalized.insert((*field).into(), Value::String(value));
        }
    }
    Ok(Value::Object(normalized))
}

fn catalog(value: &Value, optional_fields: &[&str]) -> Result<Value, ()> {
    let object = value.as_object().ok_or(())?;
    let data = object.get("data").and_then(Value::as_array).ok_or(())?;
    let data = data
        .iter()
        .map(|entry| item(entry, optional_fields))
        .collect::<Result<Vec<_>, _>>()?;
    let mut result = Map::new();
    result.insert("data".into(), Value::Array(data));
    if let Some(pagination) = object.get("pagination") {
        let pagination = pagination.as_object().ok_or(())?;
        let has_more = pagination.get("hasMore").and_then(Value::as_bool).ok_or(())?;
        let mut normalized = Map::new();
        normalized.insert("hasMore".into(), Value::Bool(has_more));
        for field in ["total", "page", "perPage"] {
            if let Some(value) = pagination.get(field) {
                if !value.is_number() {
                    return Err(());
                }
                normalized.insert(field.into(), value.clone());
            }
        }
        result.insert("pagination".into(), Value::Object(normalized));
    }
    Ok(Value::Object(result))
}

pub(super) fn toolkits(value: &Value) -> Result<Value, ()> {
    catalog(value, &["description", "icon"])
}

pub(super) fn tools(value: &Value) -> Result<Value, ()> {
    catalog(value, &["description", "toolkit"])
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
    result.insert("name".into(), Value::String(name));
    if let Some(description) = optional_string(info, "description")? {
        result.insert("description".into(), Value::String(description));
    }
    if let Some(display_name) = optional_string(object, "displayName")? {
        result.insert("displayName".into(), Value::String(display_name));
    }
    if let Some(capabilities) = object.get("capabilities")
        && let Some(capabilities) = capabilities.as_object()
        && let Some(normalized) = capabilities_value(capabilities)
    {
        result.insert("capabilities".into(), normalized);
    }
    Ok(Value::Object(result))
}

fn capabilities_value(value: &Map<String, Value>) -> Option<Value> {
    let required = [
        "multipleConnectionsPerToolkit",
        "batchConnectionStatus",
        "reauthorizeReusesConnectionId",
    ];
    if required.iter().any(|field| !value.get(*field).is_some_and(Value::is_boolean)) {
        return None;
    }
    let mut normalized = Map::new();
    for field in required.into_iter().chain(["supportsRevoke"]) {
        if let Some(capability) = value.get(field).filter(|capability| capability.is_boolean()) {
            normalized.insert(field.into(), capability.clone());
        }
    }
    Some(Value::Object(normalized))
}
