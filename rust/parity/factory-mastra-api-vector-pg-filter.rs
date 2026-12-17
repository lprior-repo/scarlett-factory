use serde_json::{Map, Value, json};

use super::VectorPgError;

#[derive(Clone, Debug)]
pub(super) enum FilterBind {
    Text(String),
    Number(f64),
    Json(String),
    TextArray(Vec<String>),
    JsonArray(Vec<String>),
}

pub(super) struct FilterPlan {
    pub sql: String,
    pub values: Vec<FilterBind>,
}

const LOGICAL_OPERATORS: [&str; 4] = ["$and", "$or", "$not", "$nor"];
const BASIC_OPERATORS: [&str; 2] = ["$eq", "$ne"];
const NUMERIC_OPERATORS: [&str; 4] = ["$gt", "$gte", "$lt", "$lte"];
const ARRAY_OPERATORS: [&str; 4] = ["$in", "$nin", "$all", "$elemMatch"];
const ELEMENT_OPERATORS: [&str; 1] = ["$exists"];
const REGEX_OPERATORS: [&str; 2] = ["$regex", "$options"];
const CUSTOM_OPERATORS: [&str; 2] = ["$contains", "$size"];

fn is_operator(key: &str) -> bool {
    key.starts_with('$')
}

fn is_logical_operator(key: &str) -> bool {
    LOGICAL_OPERATORS.contains(&key)
}

fn is_array_operator(key: &str) -> bool {
    ARRAY_OPERATORS.contains(&key)
}

fn is_field_operator(key: &str) -> bool {
    is_operator(key) && !is_logical_operator(key)
}

fn is_valid_operator(key: &str) -> bool {
    LOGICAL_OPERATORS
        .iter()
        .chain(BASIC_OPERATORS.iter())
        .chain(NUMERIC_OPERATORS.iter())
        .chain(ARRAY_OPERATORS.iter())
        .chain(ELEMENT_OPERATORS.iter())
        .chain(REGEX_OPERATORS.iter())
        .chain(CUSTOM_OPERATORS.iter())
        .any(|candidate| *candidate == key)
}

fn is_primitive(value: &Value) -> bool {
    value.is_null() || value.is_string() || value.is_number() || value.is_boolean()
}

fn is_empty_value(value: &Value) -> bool {
    value.is_object() && value.as_object().is_some_and(Map::is_empty)
}

fn normalize_comparison_value(value: &Value) -> Value {
    if let Some(number) = value.as_f64() {
        if number == 0.0 && number.is_sign_negative() {
            return json!(0.0);
        }
    }
    value.clone()
}

fn js_entries(value: &Value) -> Vec<(String, Value)> {
    match value {
        Value::Object(map) => map
            .iter()
            .map(|(key, item)| (key.clone(), item.clone()))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item.clone()))
            .collect(),
        Value::String(text) => text
            .chars()
            .enumerate()
            .map(|(index, character)| (index.to_string(), json!(character.to_string())))
            .collect(),
        _ => Vec::new(),
    }
}

fn stringify_operand(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn escape_like_pattern(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '%' | '_' | '\\') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn parse_field_key(key: &str) -> Result<(), VectorPgError> {
    if key.is_empty() {
        return Err(VectorPgError::new(
            500,
            "Field key cannot be empty".to_owned(),
        ));
    }
    for segment in key.split('.') {
        if !sql_identifier(segment) || segment.len() > 63 {
            return Err(VectorPgError::new(
                500,
                format!("Invalid field key segment: {segment} in {key}"),
            ));
        }
    }
    Ok(())
}

fn sql_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn json_path_key(key: &str) -> Result<String, VectorPgError> {
    if key.is_empty() {
        return Ok(String::new());
    }
    parse_field_key(key)?;
    Ok(key.replace('.', ","))
}

fn json_extract_expr(key: &str) -> Result<String, VectorPgError> {
    let path = json_path_key(key)?;
    if key.contains('.') {
        Ok(format!("metadata#>'{{{path}}}'"))
    } else {
        Ok(format!("metadata->'{path}'"))
    }
}

fn text_extract_expr(key: &str) -> Result<String, VectorPgError> {
    let path = json_path_key(key)?;
    if key.contains('.') {
        Ok(format!("metadata#>>'{path}'"))
    } else {
        Ok(format!("metadata->>'{path}'"))
    }
}

fn resolve_json_type(value: &Value) -> &'static str {
    if value.is_null() {
        "null"
    } else if value.is_boolean() {
        "boolean"
    } else if value.is_number() {
        "number"
    } else if value.is_string() {
        "string"
    } else if value.is_array() {
        "array"
    } else {
        "object"
    }
}

struct TypedPredicate {
    sql: String,
    bound: Option<FilterBind>,
}

fn build_typed_expression(
    json_expr: &str,
    text_expr: &str,
    param_index: usize,
    value: &Value,
) -> TypedPredicate {
    let kind = resolve_json_type(value);
    match kind {
        "null" => TypedPredicate {
            sql: format!("jsonb_typeof({json_expr}) = 'null'"),
            bound: None,
        },
        "string" | "boolean" => TypedPredicate {
            sql: format!(
                "(jsonb_typeof({json_expr}) = '{kind}' AND {text_expr} = ${param_index}::text)"
            ),
            bound: Some(FilterBind::Text(stringify_operand(value))),
        },
        _ => TypedPredicate {
            sql: format!(
                "(jsonb_typeof({json_expr}) = '{kind}' AND {json_expr} = ${param_index}::jsonb)"
            ),
            bound: Some(FilterBind::Json(stringify_operand(value))),
        },
    }
}

fn present_guard(json_expr: &str) -> String {
    format!("jsonb_typeof({json_expr}) <> 'null'")
}

struct OperatorResult {
    sql: String,
    needs_value: bool,
    binds: Vec<FilterBind>,
}

fn basic_operator(symbol: &str, key: &str, param_index: usize, value: &Value) -> Result<OperatorResult, VectorPgError> {
    let json_expr = json_extract_expr(key)?;
    let text_expr = text_extract_expr(key)?;
    let predicate = build_typed_expression(&json_expr, &text_expr, param_index, value);
    let sql = if symbol == "=" {
        predicate.sql
    } else {
        format!(
            "({} AND NOT ({}))",
            present_guard(&json_expr),
            predicate.sql
        )
    };
    Ok(OperatorResult {
        sql,
        needs_value: predicate.bound.is_some(),
        binds: predicate.bound.into_iter().collect(),
    })
}

fn numeric_operator(symbol: &str, key: &str, param_index: usize, value: &Value) -> Result<OperatorResult, VectorPgError> {
    let text_expr = text_extract_expr(key)?;
    let json_expr = json_extract_expr(key)?;
    let numeric_string = value.as_str().is_some_and(|text| {
        !text.trim().is_empty() && text.trim().parse::<f64>().is_ok()
    });
    if value.is_number() || numeric_string {
        let bound = if let Some(number) = value.as_f64() {
            FilterBind::Number(number)
        } else {
            FilterBind::Text(stringify_operand(value))
        };
        return Ok(OperatorResult {
            sql: format!(
                "(CASE WHEN jsonb_typeof({json_expr}) = 'number' THEN ({text_expr})::numeric {symbol} ${param_index}::numeric ELSE NULL END)"
            ),
            needs_value: true,
            binds: vec![bound],
        });
    }
    let bound = match value {
        Value::Number(number) => FilterBind::Number(number.as_f64().unwrap_or(0.0)),
        Value::String(text) => FilterBind::Text(text.clone()),
        _ => FilterBind::Text(stringify_operand(value)),
    };
    Ok(OperatorResult {
        sql: format!("{text_expr} {symbol} ${param_index}::text"),
        needs_value: true,
        binds: vec![bound],
    })
}

fn membership_operands(
    json_expr: &str,
    text_expr: &str,
    param_index: usize,
    value: &Value,
) -> Result<(String, String, Vec<FilterBind>), VectorPgError> {
    let operands: Vec<Value> = match value {
        Value::Array(items) => items.clone(),
        single => vec![single.clone()],
    };
    let mut strings: Vec<String> = Vec::new();
    let mut booleans: Vec<String> = Vec::new();
    let mut json_operands: Vec<String> = Vec::new();
    for operand in &operands {
        match operand {
            Value::String(text) => strings.push(text.clone()),
            Value::Bool(flag) => booleans.push(flag.to_string()),
            _ => json_operands.push(stringify_operand(operand)),
        }
    }
    let mut bound_values: Vec<FilterBind> = Vec::new();
    let mut scalar_parts: Vec<String> = Vec::new();
    let mut element_parts: Vec<String> = Vec::new();
    if !strings.is_empty() {
        bound_values.push(FilterBind::TextArray(strings.clone()));
        let index = param_index + bound_values.len() - 1;
        scalar_parts.push(format!(
            "(jsonb_typeof({json_expr}) = 'string' AND {text_expr} = ANY(${index}::text[]))"
        ));
        element_parts.push(format!(
            "(jsonb_typeof(arr_elem) = 'string' AND arr_elem #>> '{{}}' = ANY(${index}::text[]))"
        ));
    }
    if !booleans.is_empty() {
        bound_values.push(FilterBind::TextArray(booleans.clone()));
        let index = param_index + bound_values.len() - 1;
        scalar_parts.push(format!(
            "(jsonb_typeof({json_expr}) = 'boolean' AND {text_expr} = ANY(${index}::text[]))"
        ));
        element_parts.push(format!(
            "(jsonb_typeof(arr_elem) = 'boolean' AND arr_elem #>> '{{}}' = ANY(${index}::text[]))"
        ));
    }
    if !json_operands.is_empty() {
        bound_values.push(FilterBind::JsonArray(json_operands.clone()));
        let index = param_index + bound_values.len() - 1;
        scalar_parts.push(format!("({json_expr} = ANY(${index}::jsonb[]))"));
        element_parts.push(format!("(arr_elem = ANY(${index}::jsonb[]))"));
    }
    let scalar_sql = format!("({})", scalar_parts.join(" OR "));
    let element_sql = format!("({})", element_parts.join(" OR "));
    Ok((scalar_sql, element_sql, bound_values))
}

fn membership_operator(
    negated: bool,
    key: &str,
    param_index: usize,
    value: &Value,
) -> Result<OperatorResult, VectorPgError> {
    let json_expr = json_extract_expr(key)?;
    let text_expr = text_extract_expr(key)?;
    let operands: Vec<Value> = match value {
        Value::Array(items) => items.clone(),
        single => vec![single.clone()],
    };
    if operands.is_empty() {
        let sql = if negated {
            present_guard(&json_expr)
        } else {
            "FALSE".to_owned()
        };
        return Ok(OperatorResult {
            sql,
            needs_value: false,
            binds: Vec::new(),
        });
    }
    let (scalar_sql, element_sql, bound_values) =
        membership_operands(&json_expr, &text_expr, param_index, value)?;
    let sql = if negated {
        format!(
            "(CASE WHEN jsonb_typeof({json_expr}) = 'array' THEN NOT EXISTS (SELECT 1 FROM jsonb_array_elements({json_expr}) as arr_elem WHERE {element_sql}) ELSE ({guard} AND NOT ({scalar_sql})) END)",
            guard = present_guard(&json_expr)
        )
    } else {
        format!(
            "(CASE WHEN jsonb_typeof({json_expr}) = 'array' THEN EXISTS (SELECT 1 FROM jsonb_array_elements({json_expr}) as arr_elem WHERE {element_sql}) ELSE {scalar_sql} END)"
        )
    };
    Ok(OperatorResult {
        sql,
        needs_value: !bound_values.is_empty(),
        binds: bound_values,
    })
}

fn all_operator(key: &str, param_index: usize, value: &Value) -> Result<OperatorResult, VectorPgError> {
    let json_expr = json_extract_expr(key)?;
    let operands: Vec<Value> = match value {
        Value::Array(items) => items.clone(),
        single => vec![single.clone()],
    };
    let text_values: Vec<String> = operands.iter().map(stringify_operand).collect();
    Ok(OperatorResult {
        sql: format!(
            "CASE WHEN array_length(${param_index}::text[], 1) IS NULL THEN false ELSE ({json_expr})::jsonb ?& ${param_index}::text[] END"
        ),
        needs_value: true,
        binds: vec![FilterBind::TextArray(text_values)],
    })
}

fn elem_match_operator(
    key: &str,
    param_index: usize,
    value: &Value,
) -> Result<OperatorResult, VectorPgError> {
    if !value.is_object() || value.is_array() {
        return Err(VectorPgError::new(
            500,
            "$elemMatch requires an object with conditions".to_owned(),
        ));
    }
    let json_expr = json_extract_expr(key)?;
    let mut conditions: Vec<String> = Vec::new();
    let mut elem_values: Vec<FilterBind> = Vec::new();
    for (field, field_value) in js_entries(value) {
        let operators: Vec<(String, Value)> = if field.starts_with('$') {
            vec![(field.clone(), field_value.clone())]
        } else if field_value.is_object() && !field_value.is_array() {
            js_entries(&field_value)
        } else {
            vec![("$eq".to_owned(), field_value.clone())]
        };
        if operators.is_empty() {
            return Err(VectorPgError::new(
                500,
                format!("$elemMatch field {field} requires at least one operator"),
            ));
        }
        for (operator, operator_value) in operators {
            let element_sql = build_field_condition(
                &field,
                &operator,
                &operator_value,
                param_index + elem_values.len(),
                &mut elem_values,
            )?;
            conditions.push(element_sql);
        }
    }
    Ok(OperatorResult {
        sql: format!(
            "(CASE WHEN jsonb_typeof({json_expr}) = 'array' THEN EXISTS (SELECT 1 FROM jsonb_array_elements({json_expr}) as elem WHERE {}) ELSE FALSE END)",
            conditions.join(" AND ")
        ),
        needs_value: true,
        binds: elem_values,
    })
}

fn build_field_condition(
    field: &str,
    operator: &str,
    operator_value: &Value,
    param_index: usize,
    elem_values: &mut Vec<FilterBind>,
) -> Result<String, VectorPgError> {
    if operator == "$not" {
        let nested = js_entries(operator_value);
        if nested.is_empty() {
            return Err(VectorPgError::new(
                500,
                "$not requires at least one operator".to_owned(),
            ));
        }
        let mut parts: Vec<String> = Vec::new();
        for (nested_op, nested_value) in nested {
            let result = dispatch_operator(&nested_op, field, param_index + elem_values.len(), &nested_value)?;
            elem_values.extend(result.binds);
            parts.push(result.sql);
        }
        return Ok(format!("NOT (COALESCE({}, FALSE))", parts.join(" AND ")));
    }
    let result = dispatch_operator(operator, field, param_index, operator_value)?;
    let sql = result
        .sql
        .replace("metadata->>", "elem->>")
        .replace("metadata->", "elem->")
        .replace("metadata#>>", "elem#>>")
        .replace("metadata#>", "elem#>")
        .replace("metadata ?", "elem ?");
    elem_values.extend(result.binds);
    Ok(sql)
}

fn exists_operator(key: &str, value: &Value) -> Result<OperatorResult, VectorPgError> {
    let exists_sql = if key.contains('.') {
        format!("{} IS NOT NULL", json_extract_expr(key)?)
    } else {
        format!("metadata ? '{}'", json_path_key(key)?)
    };
    let sql = if value == &json!(false) {
        format!("NOT ({exists_sql})")
    } else {
        exists_sql
    };
    Ok(OperatorResult {
        sql,
        needs_value: false,
        binds: Vec::new(),
    })
}

fn regex_operator(key: &str, param_index: usize, value: &Value) -> Result<OperatorResult, VectorPgError> {
    let text_expr = text_extract_expr(key)?;
    Ok(OperatorResult {
        sql: format!("{text_expr} ~ ${param_index}"),
        needs_value: true,
        binds: vec![FilterBind::Text(stringify_operand(value))],
    })
}

fn contains_operator(key: &str, param_index: usize, value: &Value) -> Result<OperatorResult, VectorPgError> {
    let text_expr = text_extract_expr(key)?;
    let json_expr = json_extract_expr(key)?;
    if let Value::Array(items) = value {
        let text_values: Vec<String> = items.iter().map(stringify_operand).collect();
        return Ok(OperatorResult {
            sql: format!("({json_expr}) ?& ${param_index}"),
            needs_value: true,
            binds: vec![FilterBind::TextArray(text_values)],
        });
    }
    if let Value::String(text) = value {
        return Ok(OperatorResult {
            sql: format!("{text_expr} ILIKE '%' || ${param_index} || '%' ESCAPE '\\'"),
            needs_value: true,
            binds: vec![FilterBind::Text(escape_like_pattern(text))],
        });
    }
    let bound = match value {
        Value::Number(number) => FilterBind::Number(number.as_f64().unwrap_or(0.0)),
        _ => FilterBind::Text(stringify_operand(value)),
    };
    Ok(OperatorResult {
        sql: format!("{text_expr} = ${param_index}"),
        needs_value: true,
        binds: vec![bound],
    })
}

fn size_operator(key: &str, param_index: usize, value: &Value) -> Result<OperatorResult, VectorPgError> {
    let json_expr = json_extract_expr(key)?;
    let bound = match value {
        Value::Number(number) => FilterBind::Number(number.as_f64().unwrap_or(0.0)),
        _ => FilterBind::Text(stringify_operand(value)),
    };
    Ok(OperatorResult {
        sql: format!(
            "(CASE WHEN jsonb_typeof({json_expr}) = 'array' THEN jsonb_array_length({json_expr}) = ${param_index} ELSE FALSE END)"
        ),
        needs_value: true,
        binds: vec![bound],
    })
}

fn dispatch_operator(
    operator: &str,
    key: &str,
    param_index: usize,
    value: &Value,
) -> Result<OperatorResult, VectorPgError> {
    match operator {
        "$eq" => basic_operator("=", key, param_index, value),
        "$ne" => basic_operator("!=", key, param_index, value),
        "$gt" => numeric_operator(">", key, param_index, value),
        "$gte" => numeric_operator(">=", key, param_index, value),
        "$lt" => numeric_operator("<", key, param_index, value),
        "$lte" => numeric_operator("<=", key, param_index, value),
        "$in" => membership_operator(false, key, param_index, value),
        "$nin" => membership_operator(true, key, param_index, value),
        "$all" => all_operator(key, param_index, value),
        "$elemMatch" => elem_match_operator(key, param_index, value),
        "$exists" => exists_operator(key, value),
        "$regex" => regex_operator(key, param_index, value),
        "$contains" => contains_operator(key, param_index, value),
        "$size" => size_operator(key, param_index, value),
        "$and" | "$or" | "$not" | "$nor" => Ok(OperatorResult {
            sql: "true".to_owned(),
            needs_value: false,
            binds: Vec::new(),
        }),
        _ => Err(VectorPgError::new(
            500,
            format!("Invalid operator: {operator}"),
        )),
    }
}

fn translate_regex_pattern(pattern: &Value, options: &str) -> Value {
    if options.is_empty() {
        return json!({ "$regex": pattern.clone() });
    }
    let flags: String = options
        .chars()
        .filter(|flag| "imsux".contains(*flag))
        .collect();
    if flags.is_empty() {
        return json!({ "$regex": pattern.clone() });
    }
    let pattern_text = pattern.as_str().unwrap_or_default();
    json!({ "$regex": format!("(?{flags}){pattern_text}") })
}

fn translate_node(node: &Value, current_path: &str) -> Result<Value, VectorPgError> {
    let with_path = |result: Value| -> Value {
        if current_path.is_empty() {
            result
        } else {
            json!({ current_path: result })
        }
    };
    if is_primitive(node) {
        return Ok(with_path(json!({ "$eq": normalize_comparison_value(node) })));
    }
    if let Value::Array(items) = node {
        let normalized: Vec<Value> = items
            .iter()
            .map(normalize_comparison_value)
            .collect();
        return Ok(with_path(json!({ "$in": normalized })));
    }
    let Some(object) = node.as_object() else {
        return Ok(node.clone());
    };
    if object.contains_key("$options") && !object.contains_key("$regex") {
        return Err(VectorPgError::new(
            500,
            "$options is not valid without $regex".to_owned(),
        ));
    }
    if let Some(regex) = object.get("$regex") {
        let options = object.get("$options").and_then(Value::as_str).unwrap_or_default();
        return Ok(with_path(translate_regex_pattern(regex, options)));
    }
    let mut result = Map::new();
    for (key, value) in object {
        if key == "$options" {
            continue;
        }
        let new_path = if current_path.is_empty() {
            key.clone()
        } else {
            format!("{current_path}.{key}")
        };
        if is_logical_operator(key) {
            let translated = if let Value::Array(items) = value {
                let mut mapped = Vec::with_capacity(items.len());
                for item in items {
                    mapped.push(translate_node(item, current_path)?);
                }
                Value::Array(mapped)
            } else {
                translate_node(value, current_path)?
            };
            result.insert(key.clone(), translated);
        } else if is_operator(key) {
            if is_array_operator(key) && !value.is_array() && key != "$elemMatch" {
                result.insert(key.clone(), json!([value]));
            } else {
                result.insert(key.clone(), value.clone());
            }
        } else if value.is_object() && !value.is_null() {
            let has_operator = value
                .as_object()
                .is_some_and(|map| map.keys().any(|nested| is_operator(nested)));
            if has_operator {
                result.insert(new_path, translate_node(value, current_path)?);
            } else {
                let nested = translate_node(value, &new_path)?;
                if let Value::Object(nested_map) = nested {
                    result.extend(nested_map);
                } else {
                    result.insert(new_path, nested);
                }
            }
        } else {
            result.insert(new_path, translate_node(value, current_path)?);
        }
    }
    Ok(Value::Object(result))
}

struct ValidationState {
    supported: bool,
    messages: Vec<String>,
}

fn validate_filter_support(node: &Value, path: &str) -> ValidationState {
    if is_primitive(node) || is_empty_value(node) {
        return ValidationState {
            supported: true,
            messages: Vec::new(),
        };
    }
    if let Value::Array(items) = node {
        let mut supported = true;
        let mut messages = Vec::new();
        for item in items {
            let nested = validate_filter_support(item, path);
            supported &= nested.supported;
            messages.extend(nested.messages);
        }
        return ValidationState { supported, messages };
    }
    let Some(object) = node.as_object() else {
        return ValidationState {
            supported: true,
            messages: Vec::new(),
        };
    };
    let mut state = ValidationState {
        supported: true,
        messages: Vec::new(),
    };
    for (key, value) in object {
        let new_path = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        if is_operator(key) {
            if !is_valid_operator(key) {
                state.supported = false;
                state.messages.push(format!("Unsupported operator: {key}"));
                continue;
            }
            if path.is_empty() && !is_logical_operator(key) {
                state.supported = false;
                state
                    .messages
                    .push(format!("Invalid top-level operator: {key}"));
                continue;
            }
            if key == "$elemMatch" && (!value.is_object() || value.is_array()) {
                state.supported = false;
                state
                    .messages
                    .push("$elemMatch requires an object with conditions".to_owned());
                continue;
            }
            if is_logical_operator(key) {
                if key == "$not" {
                    if value.is_array() || !value.is_object() {
                        state.supported = false;
                        state
                            .messages
                            .push("$not operator requires an object".to_owned());
                        continue;
                    }
                    if is_empty_value(value) {
                        state.supported = false;
                        state
                            .messages
                            .push("$not operator cannot be empty".to_owned());
                        continue;
                    }
                    continue;
                }
                let parent_last = path.split('.').last().unwrap_or_default();
                if !path.is_empty() && !is_logical_operator(parent_last) {
                    state.supported = false;
                    state.messages.push(format!(
                        "Logical operator {key} cannot be used at field level: {new_path}"
                    ));
                    continue;
                }
                if let Value::Array(items) = value {
                    let direct_operator = items.iter().any(|item| {
                        item.as_object().is_some_and(|map| {
                            map.len() == 1
                                && map.keys().next().is_some_and(|first| is_field_operator(first))
                        })
                    });
                    if direct_operator {
                        state.supported = false;
                        state.messages.push(format!(
                            "Logical operators must contain field conditions, not direct operators: {new_path}"
                        ));
                        continue;
                    }
                }
            }
        }
        let nested = validate_filter_support(value, &new_path);
        if !nested.supported {
            state.supported = false;
            state.messages.extend(nested.messages);
        }
    }
    state
}

fn build_condition(
    key: &str,
    value: &Value,
    parent_path: &str,
    values: &mut Vec<FilterBind>,
) -> Result<String, VectorPgError> {
    if is_logical_operator(key) {
        return handle_logical_operator(key, value, parent_path, values);
    }
    if !value.is_object() || value.is_null() {
        let param_index = values.len() + 1;
        let json_expr = json_extract_expr(key)?;
        let text_expr = text_extract_expr(key)?;
        let predicate = build_typed_expression(&json_expr, &text_expr, param_index, value);
        if let Some(bound) = predicate.bound {
            values.push(bound);
        }
        return Ok(predicate.sql);
    }
    let entries = js_entries(value);
    if entries.len() > 1 {
        let mut parts: Vec<String> = Vec::with_capacity(entries.len());
        for (operator, operator_value) in entries {
            if operator == "$not" {
                parts.push(build_not_condition(&operator_value, key, values)?);
                continue;
            }
            let param_index = values.len() + 1;
            let result = dispatch_operator(&operator, key, param_index, &operator_value)?;
            values.extend(result.binds);
            parts.push(result.sql);
        }
        return Ok(parts.join(" AND "));
    }
    let Some((operator, operator_value)) = entries.first() else {
        let param_index = values.len() + 1;
        let result = dispatch_operator("undefined", key, param_index, &Value::Null)?;
        values.extend(result.binds);
        return Ok(result.sql);
    };
    if operator == "$not" {
        return build_not_condition(&operator_value, key, values);
    }
    let param_index = values.len() + 1;
    let result = dispatch_operator(&operator, key, param_index, &operator_value)?;
    values.extend(result.binds);
    Ok(result.sql)
}

fn build_not_condition(
    operator_value: &Value,
    key: &str,
    values: &mut Vec<FilterBind>,
) -> Result<String, VectorPgError> {
    let nested = js_entries(operator_value);
    let mut parts: Vec<String> = Vec::with_capacity(nested.len());
    for (nested_op, nested_value) in nested {
        let param_index = values.len() + 1;
        let result = dispatch_operator(&nested_op, key, param_index, &nested_value)?;
        values.extend(result.binds);
        parts.push(result.sql);
    }
    Ok(format!("NOT ({})", parts.join(" AND ")))
}

fn handle_logical_operator(
    key: &str,
    value: &Value,
    parent_path: &str,
    values: &mut Vec<FilterBind>,
) -> Result<String, VectorPgError> {
    if key == "$not" {
        let nested = js_entries(value);
        let mut parts: Vec<String> = Vec::with_capacity(nested.len());
        for (field_key, field_value) in nested {
            parts.push(build_condition(&field_key, &field_value, key, values)?);
        }
        return Ok(format!("NOT ({})", parts.join(" AND ")));
    }
    let Value::Array(items) = value else {
        if value.is_null() || (value.is_object() && is_empty_value(value)) {
            return Ok(match key {
                "$or" => "false".to_owned(),
                _ => "true".to_owned(),
            });
        }
        return Err(VectorPgError::new(500, "value.map is not a function".to_owned()));
    };
    if items.is_empty() {
        return Ok(match key {
            "$or" => "false".to_owned(),
            _ => "true".to_owned(),
        });
    }
    let join_operator = if key == "$or" || key == "$nor" {
        "OR"
    } else {
        "AND"
    };
    let mut branches: Vec<String> = Vec::with_capacity(items.len());
    for item in items {
        let entries = js_entries(item);
        if entries.is_empty() {
            branches.push(String::new());
            continue;
        }
        let mut branch_conditions: Vec<String> = Vec::with_capacity(entries.len());
        for (field_key, field_value) in entries {
            branch_conditions.push(build_condition(&field_key, &field_value, parent_path, values)?);
        }
        if branch_conditions.len() == 1 {
            branches.push(branch_conditions[0].clone());
        } else {
            branches.push(format!("({})", branch_conditions.join(" AND ")));
        }
    }
    let joined = branches
        .into_iter()
        .filter(|branch| !branch.is_empty())
        .collect::<Vec<_>>()
        .join(&format!(" {join_operator} "));
    if key == "$nor" {
        return Ok(format!("NOT ({joined})"));
    }
    Ok(format!("({joined})"))
}

pub(super) fn build_filter_query(
    filter: &Value,
    min_score: f64,
    top_k: i64,
) -> Result<FilterPlan, VectorPgError> {
    let mut values: Vec<FilterBind> = vec![FilterBind::Number(min_score), FilterBind::Number(top_k as f64)];
    if filter.is_null() || is_empty_value(filter) {
        return Ok(FilterPlan {
            sql: String::new(),
            values,
        });
    }
    let Some(object) = filter.as_object() else {
        return Ok(FilterPlan {
            sql: String::new(),
            values,
        });
    };
    let mut conditions: Vec<String> = Vec::with_capacity(object.len());
    for (key, value) in object {
        let condition = build_condition(key, value, "", &mut values)?;
        if !condition.is_empty() {
            conditions.push(condition);
        }
    }
    let sql = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };
    Ok(FilterPlan { sql, values })
}

pub(super) fn translate_filter(filter: &Value) -> Result<Value, VectorPgError> {
    if filter.is_null() || is_empty_value(filter) {
        return Ok(filter.clone());
    }
    let validation = validate_filter_support(filter, "");
    if !validation.supported {
        return Err(VectorPgError::new(500, validation.messages.join(", ")));
    }
    translate_node(filter, "")
}