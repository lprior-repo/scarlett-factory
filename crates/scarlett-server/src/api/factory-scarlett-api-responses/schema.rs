use serde_json::{Map, Value, json};

const MAX_DEPTH: usize = 64;
const MIN_SAFE_INTEGER: i64 = -9_007_199_254_740_991;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

const DROPPED_KEYWORDS: [&str; 15] = [
    "contains",
    "minContains",
    "maxContains",
    "minProperties",
    "maxProperties",
    "patternProperties",
    "propertyNames",
    "unevaluatedItems",
    "unevaluatedProperties",
    "not",
    "if",
    "then",
    "else",
    "dependentRequired",
    "dependentSchemas",
];

pub(super) struct Prepared {
    pub schema: Value,
    pub strict: bool,
}

pub(super) fn prepare(schema: &Value) -> Result<Prepared, String> {
    if has_free_form_object(schema, 0)? {
        return Ok(Prepared {
            schema: schema.clone(),
            strict: false,
        });
    }
    let required = ensure_all_properties_required(schema, 0)?;
    let no_additional = ensure_additional_properties_false(&required, 0)?;
    let stripped = strip_unsupported(&no_additional, 0)?;
    Ok(Prepared {
        schema: stripped,
        strict: true,
    })
}

fn depth_error() -> String {
    format!("schema nesting exceeds the supported depth of {MAX_DEPTH}")
}

fn has_free_form_object(schema: &Value, depth: usize) -> Result<bool, String> {
    if depth > MAX_DEPTH {
        return Err(depth_error());
    }
    let Some(node) = schema.as_object() else {
        return Ok(false);
    };
    if let Some(additional) = node.get("additionalProperties") {
        if additional.as_bool() == Some(true) || additional.is_object() || additional.is_array() {
            return Ok(true);
        }
    }
    if node.contains_key("patternProperties") || node.contains_key("propertyNames") {
        return Ok(true);
    }
    let mut subschemas: Vec<&Value> = Vec::new();
    for key in ["properties", "$defs", "definitions"] {
        if let Some(map) = node.get(key).and_then(Value::as_object) {
            subschemas.extend(map.values());
        }
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(list) = node.get(key).and_then(Value::as_array) {
            subschemas.extend(list);
        }
    }
    match node.get("items") {
        Some(Value::Array(items)) => subschemas.extend(items),
        Some(other) => subschemas.push(other),
        None => {}
    }
    if let Some(prefix) = node.get("prefixItems").and_then(Value::as_array) {
        subschemas.extend(prefix);
    }
    for sub in subschemas {
        if has_free_form_object(sub, depth + 1)? {
            return Ok(true);
        }
    }
    Ok(false)
}

type Transform = fn(&Value, usize) -> Result<Value, String>;

fn apply_to_definitions(
    node: &mut Map<String, Value>,
    depth: usize,
    transform: Transform,
) -> Result<(), String> {
    for def_key in ["$defs", "definitions"] {
        let Some(Value::Object(defs)) = node.get(def_key) else {
            continue;
        };
        let mut new_defs: Map<String, Value> = Map::new();
        for (key, value) in defs {
            let new_value = if value.is_object() {
                transform(value, depth + 1)?
            } else {
                value.clone()
            };
            new_defs.insert(key.clone(), new_value);
        }
        node.insert(def_key.to_string(), json!(new_defs));
    }
    Ok(())
}

fn ensure_all_properties_required(schema: &Value, depth: usize) -> Result<Value, String> {
    if depth > MAX_DEPTH {
        return Err(depth_error());
    }
    let Some(node) = schema.as_object() else {
        return Ok(schema.clone());
    };
    let mut result = node.clone();
    if result.get("type").and_then(Value::as_str) == Some("object") {
        if let Some(Value::Object(properties)) = result.get("properties").cloned() {
            let required: Vec<Value> = properties.keys().map(|key| json!(key)).collect();
            result.insert("required".to_string(), json!(required));
            let mut new_properties: Map<String, Value> = Map::new();
            for (key, value) in properties {
                new_properties.insert(
                    key.clone(),
                    ensure_all_properties_required(&value, depth + 1)?,
                );
            }
            result.insert("properties".to_string(), json!(new_properties));
        }
    }
    if let Some(items) = result.get("items").cloned() {
        if let Value::Array(list) = &items {
            let mut new_items = Vec::new();
            for item in list {
                new_items.push(ensure_all_properties_required(item, depth + 1)?);
            }
            result.insert("items".to_string(), json!(new_items));
        } else if items.is_object() {
            let new_items = ensure_all_properties_required(&items, depth + 1)?;
            result.insert("items".to_string(), new_items);
        }
    }
    if let Some(Value::Object(additional)) = result.get("additionalProperties").cloned() {
        let new_additional = ensure_all_properties_required(&Value::Object(additional), depth + 1)?;
        result.insert("additionalProperties".to_string(), new_additional);
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(Value::Array(list)) = result.get(key) {
            let mut new_list = Vec::new();
            for sub in list {
                new_list.push(ensure_all_properties_required(sub, depth + 1)?);
            }
            result.insert(key.to_string(), json!(new_list));
        }
    }
    apply_to_definitions(&mut result, depth, ensure_all_properties_required)?;
    Ok(Value::Object(result))
}

fn ensure_additional_properties_false(schema: &Value, depth: usize) -> Result<Value, String> {
    if depth > MAX_DEPTH {
        return Err(depth_error());
    }
    let Some(node) = schema.as_object() else {
        return Ok(schema.clone());
    };
    let mut result = node.clone();
    if result.get("type").and_then(Value::as_str) == Some("object")
        || result.contains_key("properties")
    {
        result.insert("additionalProperties".to_string(), json!(false));
        if let Some(Value::Object(properties)) = result.get("properties") {
            let mut new_properties: Map<String, Value> = Map::new();
            for (key, value) in properties {
                new_properties.insert(
                    key.clone(),
                    ensure_additional_properties_false(value, depth + 1)?,
                );
            }
            result.insert("properties".to_string(), json!(new_properties));
        }
        if let Some(items) = result.get("items").cloned() {
            if let Value::Array(list) = &items {
                let mut new_items = Vec::new();
                for item in list {
                    new_items.push(ensure_additional_properties_false(item, depth + 1)?);
                }
                result.insert("items".to_string(), json!(new_items));
            } else if items.is_object() {
                let new_items = ensure_additional_properties_false(&items, depth + 1)?;
                result.insert("items".to_string(), new_items);
            }
        }
        for key in ["anyOf", "oneOf", "allOf"] {
            if let Some(Value::Array(list)) = result.get(key) {
                let mut new_list = Vec::new();
                for sub in list {
                    new_list.push(ensure_additional_properties_false(sub, depth + 1)?);
                }
                result.insert(key.to_string(), json!(new_list));
            }
        }
    }
    apply_to_definitions(&mut result, depth, ensure_additional_properties_false)?;
    Ok(Value::Object(result))
}

fn constraint_number(value: &Value) -> String {
    if let Some(f) = value.as_f64() {
        if f == f.trunc() && f.abs() < 9_007_199_254_740_992.0 {
            format!("{}", f as i64)
        } else {
            format!("{}", f)
        }
    } else {
        value.to_string()
    }
}

fn number_equals(value: &Value, target: i64) -> bool {
    if let Some(n) = value.as_i64() {
        n == target
    } else if let Some(f) = value.as_f64() {
        f == target as f64
    } else {
        false
    }
}

fn append_constraints_to_description(existing: Option<&str>, constraints: &[String]) -> String {
    if constraints.is_empty() {
        return existing.unwrap_or_default().to_string();
    }
    let joined = constraints.join(", ");
    match existing {
        Some(description) if !description.is_empty() => format!("{description} ({joined})"),
        _ => joined,
    }
}

fn is_deep_equal(a: &Value, b: &Value) -> bool {
    a == b
}

fn merge_all_of(target: &mut Map<String, Value>, subschemas: &[Value]) -> Result<(), String> {
    let mut merged_props: Map<String, Value> = match target.get("properties") {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    let mut required_set: Vec<Value> = Vec::new();
    if let Some(Value::Array(list)) = target.get("required") {
        for name in list {
            if !required_set.iter().any(|existing| existing == name) {
                required_set.push(name.clone());
            }
        }
    }
    let mut descriptions: Vec<String> = Vec::new();
    if let Some(Value::String(desc)) = target.get("description") {
        if !desc.is_empty() {
            descriptions.push(desc.clone());
        }
    }
    for sub in subschemas {
        let Some(sub_node) = sub.as_object() else {
            continue;
        };
        for (key, value) in sub_node {
            match key.as_str() {
                "properties" => {
                    if let Value::Object(props) = value {
                        for (prop_name, prop_schema) in props {
                            if let Some(existing) = merged_props.get(prop_name) {
                                if !is_deep_equal(existing, prop_schema) {
                                    return Err(format!(
                                        "Cannot flatten allOf for OpenAI strict mode: property \"{prop_name}\" is defined differently in multiple branches"
                                    ));
                                }
                            }
                            merged_props.insert(prop_name.clone(), prop_schema.clone());
                        }
                    }
                }
                "required" => {
                    if let Value::Array(list) = value {
                        for name in list {
                            if !required_set.iter().any(|existing| existing == name) {
                                required_set.push(name.clone());
                            }
                        }
                    }
                }
                "additionalProperties" => {
                    if value.as_bool() == Some(false) {
                        target.insert("additionalProperties".to_string(), json!(false));
                    }
                }
                "description" => {
                    if let Some(desc) = value.as_str() {
                        if !desc.is_empty() {
                            descriptions.push(desc.to_string());
                        }
                    }
                }
                _ => match target.get(key) {
                    None => {
                        target.insert(key.clone(), value.clone());
                    }
                    Some(existing) => {
                        if !is_deep_equal(existing, value) {
                            return Err(format!(
                                "Cannot flatten allOf for OpenAI strict mode: conflicting \"{key}\" values across branches"
                            ));
                        }
                    }
                },
            }
        }
    }
    if !merged_props.is_empty() {
        target.insert("properties".to_string(), json!(merged_props));
    }
    if !required_set.is_empty() {
        target.insert("required".to_string(), json!(required_set));
    }
    if !descriptions.is_empty() {
        target.insert("description".to_string(), json!(descriptions.join(" ")));
    }
    Ok(())
}

fn strip_unsupported(schema: &Value, depth: usize) -> Result<Value, String> {
    if depth > MAX_DEPTH {
        return Err(depth_error());
    }
    let Some(node) = schema.as_object() else {
        return Ok(schema.clone());
    };
    let mut result = node.clone();
    let mut constraints: Vec<String> = Vec::new();
    if let (Some(min_items), Some(max_items)) = (result.get("minItems"), result.get("maxItems")) {
        if min_items == max_items {
            constraints.push(format!("exact length {}", constraint_number(min_items)));
        } else {
            constraints.push(format!("minimum length {}", constraint_number(min_items)));
            constraints.push(format!("maximum length {}", constraint_number(max_items)));
        }
        result.remove("minItems");
        result.remove("maxItems");
    }
    if result.get("uniqueItems").and_then(Value::as_bool) == Some(true) {
        constraints.push("all items must be unique".to_string());
        result.remove("uniqueItems");
    }
    if let Some(min_length) = result.get("minLength") {
        constraints.push(format!("minimum length {}", constraint_number(min_length)));
        result.remove("minLength");
    }
    if let Some(max_length) = result.get("maxLength") {
        constraints.push(format!("maximum length {}", constraint_number(max_length)));
        result.remove("maxLength");
    }
    if let Some(format) = result.get("format").and_then(Value::as_str) {
        constraints.push(format!("a valid {format}"));
        result.remove("format");
    }
    if let Some(pattern) = result.get("pattern").and_then(Value::as_str) {
        constraints.push(format!("input must match this regex {pattern}"));
        result.remove("pattern");
    }
    if let Some(minimum) = result.get("minimum") {
        if !number_equals(minimum, MIN_SAFE_INTEGER) {
            constraints.push(format!(
                "greater than or equal to {}",
                constraint_number(minimum)
            ));
        }
        result.remove("minimum");
    }
    if let Some(maximum) = result.get("maximum") {
        if !number_equals(maximum, MAX_SAFE_INTEGER) {
            constraints.push(format!(
                "lower than or equal to {}",
                constraint_number(maximum)
            ));
        }
        result.remove("maximum");
    }
    if let Some(exclusive_minimum) = result.get("exclusiveMinimum") {
        constraints.push(format!(
            "greater than {}",
            constraint_number(exclusive_minimum)
        ));
        result.remove("exclusiveMinimum");
    }
    if let Some(exclusive_maximum) = result.get("exclusiveMaximum") {
        constraints.push(format!(
            "lower than {}",
            constraint_number(exclusive_maximum)
        ));
        result.remove("exclusiveMaximum");
    }
    if let Some(multiple_of) = result.get("multipleOf") {
        constraints.push(format!("multiple of {}", constraint_number(multiple_of)));
        result.remove("multipleOf");
    }
    if !constraints.is_empty() {
        let description = result.get("description").and_then(Value::as_str);
        result.insert(
            "description".to_string(),
            json!(append_constraints_to_description(description, &constraints)),
        );
    }
    for keyword in DROPPED_KEYWORDS {
        result.remove(keyword);
    }
    if let Some(Value::Object(properties)) = result.get("properties") {
        let mut new_properties: Map<String, Value> = Map::new();
        for (key, value) in properties {
            new_properties.insert(key.clone(), strip_unsupported(value, depth + 1)?);
        }
        result.insert("properties".to_string(), json!(new_properties));
    }
    if let Some(items) = result.get("items").cloned() {
        if let Value::Array(list) = &items {
            let mut new_items = Vec::new();
            for item in list {
                new_items.push(strip_unsupported(item, depth + 1)?);
            }
            result.insert("items".to_string(), json!(new_items));
        } else if items.is_object() {
            let new_items = strip_unsupported(&items, depth + 1)?;
            result.insert("items".to_string(), new_items);
        }
    }
    if let Some(Value::Object(additional)) = result.get("additionalProperties").cloned() {
        let new_additional = strip_unsupported(&Value::Object(additional), depth + 1)?;
        result.insert("additionalProperties".to_string(), new_additional);
    }
    if let Some(Value::Array(any_of)) = result.get("anyOf") {
        let mut new_any_of = Vec::new();
        for sub in any_of {
            new_any_of.push(strip_unsupported(sub, depth + 1)?);
        }
        result.insert("anyOf".to_string(), json!(new_any_of));
    }
    if result.get("oneOf").is_some() {
        return Err("Cannot flatten oneOf for OpenAI strict mode; use anyOf instead".to_string());
    }
    if let Some(Value::Array(all_of)) = result.get("allOf") {
        let mut merged_subs: Vec<Value> = Vec::new();
        for sub in all_of {
            merged_subs.push(strip_unsupported(sub, depth + 1)?);
        }
        result.remove("allOf");
        merge_all_of(&mut result, &merged_subs)?;
    }
    apply_to_definitions(&mut result, depth, strip_unsupported)?;
    Ok(Value::Object(result))
}
