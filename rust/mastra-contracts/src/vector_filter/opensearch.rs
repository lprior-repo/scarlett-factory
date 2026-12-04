use serde_json::{Map, Value, json};

const SUPPORTED: &[&str] = &[
    "$and", "$or", "$not", "$eq", "$ne", "$gt", "$gte", "$lt", "$lte", "$in", "$nin", "$all",
    "$exists", "$regex",
];

/// Translates the provider's JSON filter into OpenSearch query DSL.
/// `None` is JS undefined; `Some(Value::Null)` is explicitly passed null.
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else { return Ok(None) };
    if is_empty(filter) {
        return Ok(None);
    }
    super::base::validate(filter, SUPPORTED)?;
    translate_node(filter).map(Some)
}

fn is_empty(value: &Value) -> bool {
    value.is_null()
        || value.as_object().is_some_and(Map::is_empty)
        || value.as_array().is_some_and(Vec::is_empty)
}

fn is_operator(key: &str) -> bool {
    key.starts_with('$')
}
fn is_logical(key: &str) -> bool {
    matches!(key, "$and" | "$or" | "$not")
}
fn is_basic(key: &str) -> bool {
    matches!(key, "$eq" | "$ne")
}
fn is_numeric(key: &str) -> bool {
    matches!(key, "$gt" | "$gte" | "$lt" | "$lte")
}
fn is_array_operator(key: &str) -> bool {
    matches!(key, "$in" | "$nin" | "$all")
}
fn is_string(value: &Value) -> bool {
    value.is_string()
}
fn keyword(field: &str, value: &Value) -> String {
    let strings = value
        .as_array()
        .is_some_and(|items| items.iter().all(Value::is_string));
    if is_string(value) || strings {
        format!("{field}.keyword")
    } else {
        field.to_owned()
    }
}
fn normalized(value: &Value) -> Value {
    if value.as_f64().is_some_and(|number| number == 0.0) {
        json!(0)
    } else {
        value.clone()
    }
}
fn entries(value: &Value) -> Result<&Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| "TypeError: expected an object".to_owned())
}

#[derive(Clone, Copy)]
enum Combine<'a> {
    Root {
        logical: usize,
        fields: usize,
        has_logical: bool,
    },
    Nested {
        count: usize,
    },
    Logical {
        operator: &'a str,
        count: usize,
    },
    Conditions {
        count: usize,
    },
    Negate,
}

enum Action<'a> {
    Node(&'a Value),
    Field(String, &'a Value, bool),
    Term(String, &'a Value),
    Nested(String, &'a Map<String, Value>),
    Conditions(String, &'a Map<String, Value>),
    Logical(&'a str, &'a Value),
    Operator(&'a str, &'a Value, Option<String>),
    Combine(Combine<'a>),
}

fn take_results(results: &mut Vec<Value>, count: usize) -> Result<Vec<Value>, String> {
    let start = results
        .len()
        .checked_sub(count)
        .ok_or_else(|| "Error: missing translation result".to_owned())?;
    Ok(results.split_off(start))
}

fn finish(combine: Combine<'_>, results: &mut Vec<Value>) -> Result<(), String> {
    let value = match combine {
        Combine::Root {
            logical,
            fields,
            has_logical,
        } => {
            let count = logical
                .checked_add(fields)
                .ok_or_else(|| "Error: too many conditions".to_owned())?;
            let conditions = take_results(results, count)?;
            if has_logical {
                json!({"bool":{"must":conditions}})
            } else {
                combine_root(conditions)?
            }
        }
        Combine::Nested { count } => json!({"bool":{"must":take_results(results, count)?}}),
        Combine::Logical { operator, count } => {
            let conditions = take_results(results, count)?;
            match operator {
                "$and" if conditions.is_empty() => json!({"match_all":{}}),
                "$and" => json!({"bool":{"must":conditions}}),
                "$or" if conditions.is_empty() => json!({"bool":{"must_not":[{"match_all":{}}]}}),
                "$or" => json!({"bool":{"should":conditions}}),
                "$not" => json!({"bool":{"must_not":conditions}}),
                _ => json!({}),
            }
        }
        Combine::Conditions { count } => {
            let conditions = take_results(results, count)?;
            if conditions.len() == 1 {
                conditions
                    .into_iter()
                    .next()
                    .ok_or_else(|| "Error: missing condition".to_owned())?
            } else {
                json!({"bool":{"must":conditions}})
            }
        }
        Combine::Negate => {
            let condition = results
                .pop()
                .ok_or_else(|| "Error: missing negated condition".to_owned())?;
            json!({"bool":{"must_not":[condition]}})
        }
    };
    results.push(value);
    Ok(())
}

fn combine_root(conditions: Vec<Value>) -> Result<Value, String> {
    match conditions.len() {
        0 => Ok(json!({"match_all":{}})),
        1 => conditions
            .into_iter()
            .next()
            .ok_or_else(|| "Error: missing field query".to_owned()),
        _ => Ok(json!({"bool":{"must":conditions}})),
    }
}

fn translate_node(node: &Value) -> Result<Value, String> {
    let mut actions = vec![Action::Node(node)];
    let mut results = Vec::new();
    while let Some(action) = actions.pop() {
        match action {
            Action::Node(node) => expand_node(node, &mut actions, &mut results)?,
            Action::Field(field, value, arrays_as_terms) => {
                expand_field(&field, value, arrays_as_terms, &mut actions, &mut results)
            }
            Action::Term(field, value) => {
                results.push(json!({"term":{keyword(&field, value):value}}))
            }
            Action::Nested(field, object) => expand_nested(&field, object, &mut actions)?,
            Action::Conditions(field, conditions) => {
                expand_conditions(&field, conditions, &mut actions, &mut results)?
            }
            Action::Logical(operator, value) => expand_logical(operator, value, &mut actions)?,
            Action::Operator(operator, value, field) => {
                expand_operator(operator, value, field, &mut actions, &mut results)?
            }
            Action::Combine(combine) => finish(combine, &mut results)?,
        }
    }
    if results.len() != 1 {
        return Err("Error: invalid translation result".to_owned());
    }
    results
        .pop()
        .ok_or_else(|| "Error: missing translation result".to_owned())
}

fn expand_node<'a>(
    node: &'a Value,
    actions: &mut Vec<Action<'a>>,
    results: &mut Vec<Value>,
) -> Result<(), String> {
    if node.is_null()
        || node.is_string()
        || node.is_number()
        || node.is_boolean()
        || node.is_array()
    {
        results.push(node.clone());
        return Ok(());
    }
    let object = entries(node)?;
    let (logical, fields): (Vec<_>, Vec<_>) = object.iter().partition(|(key, _)| is_logical(key));
    if logical.len() == 1 && fields.is_empty() {
        let (operator, value) = logical[0];
        if !value.is_array() && !value.is_object() {
            return Err(format!(
                "Error: Invalid logical operator structure: {operator} must have an array or object value"
            ));
        }
        actions.push(Action::Logical(operator, value));
        return Ok(());
    }
    actions.push(Action::Combine(Combine::Root {
        logical: logical.len(),
        fields: fields.len(),
        has_logical: !logical.is_empty(),
    }));
    fields.iter().rev().for_each(|(key, value)| {
        actions.push(Action::Field(format!("metadata.{key}"), value, true))
    });
    logical
        .iter()
        .rev()
        .for_each(|(operator, value)| actions.push(Action::Operator(operator, value, None)));
    Ok(())
}

fn expand_field<'a>(
    field: &str,
    value: &'a Value,
    arrays_as_terms: bool,
    actions: &mut Vec<Action<'a>>,
    results: &mut Vec<Value>,
) {
    if let Some(nested) = value.as_object() {
        if nested.keys().any(|key| is_operator(key)) {
            actions.push(Action::Conditions(field.to_owned(), nested));
        } else {
            actions.push(Action::Nested(field.to_owned(), nested));
        }
    } else if value.is_array() && arrays_as_terms {
        results.push(json!({"terms":{keyword(field, value):value}}));
    } else {
        results.push(json!({"term":{keyword(field, value):value}}));
    }
}

fn expand_nested<'a>(
    field: &str,
    object: &'a Map<String, Value>,
    actions: &mut Vec<Action<'a>>,
) -> Result<(), String> {
    actions.push(Action::Combine(Combine::Nested {
        count: object.len(),
    }));
    object.iter().rev().for_each(|(key, value)| {
        if is_operator(key) {
            actions.push(Action::Operator(key, value, Some(field.to_owned())));
        } else {
            actions.push(Action::Field(format!("{field}.{key}"), value, false));
        }
    });
    Ok(())
}

fn expand_logical<'a>(
    operator: &'a str,
    value: &'a Value,
    actions: &mut Vec<Action<'a>>,
) -> Result<(), String> {
    let count = value.as_array().map_or(1, Vec::len);
    actions.push(Action::Combine(Combine::Logical { operator, count }));
    if let Some(items) = value.as_array() {
        items
            .iter()
            .rev()
            .for_each(|item| actions.push(Action::Node(item)));
    } else {
        actions.push(Action::Node(value));
    }
    Ok(())
}

fn expand_conditions<'a>(
    field: &str,
    conditions: &'a Map<String, Value>,
    actions: &mut Vec<Action<'a>>,
    results: &mut Vec<Value>,
) -> Result<(), String> {
    if !conditions.is_empty() && conditions.keys().all(|key| is_numeric(key)) {
        let range: Map<String, Value> = conditions
            .iter()
            .map(|(key, value)| (key.trim_start_matches('$').to_owned(), normalized(value)))
            .collect();
        results.push(json!({"range":{field:range}}));
        return Ok(());
    }
    actions.push(Action::Combine(Combine::Conditions {
        count: conditions.len(),
    }));
    conditions.iter().rev().for_each(|(operator, value)| {
        if is_operator(operator) {
            actions.push(Action::Operator(operator, value, Some(field.to_owned())));
        } else {
            actions.push(Action::Term(format!("{field}.{operator}"), value));
        }
    });
    Ok(())
}

fn expand_operator<'a>(
    operator: &'a str,
    value: &'a Value,
    field: Option<String>,
    actions: &mut Vec<Action<'a>>,
    results: &mut Vec<Value>,
) -> Result<(), String> {
    if !SUPPORTED.contains(&operator) {
        return Err(format!("Error: Unsupported operator: {operator}"));
    }
    if operator == "$not"
        && let Some(field) = field.as_deref()
    {
        if value.is_null() {
            results.push(json!({"exists":{"field":field}}));
            return Ok(());
        }
        if let Some(inner) = value.as_object() {
            if matches!(inner.get("$eq"), Some(Value::Null)) {
                results.push(json!({"exists":{"field":field}}));
                return Ok(());
            }
            if matches!(inner.get("$ne"), Some(Value::Null)) {
                results.push(json!({"bool":{"must_not":[{"exists":{"field":field}}]}}));
                return Ok(());
            }
            if !inner.is_empty() && inner.keys().all(|key| is_operator(key)) {
                actions.push(Action::Combine(Combine::Negate));
                actions.push(Action::Conditions(field.to_owned(), inner));
                return Ok(());
            }
        }
    }
    if is_logical(operator) {
        actions.push(Action::Logical(operator, value));
        return Ok(());
    }
    let Some(field) = field.as_deref() else {
        results.push(value.clone());
        return Ok(());
    };
    results.push(translate_leaf_operator(operator, value, field)?);
    Ok(())
}

fn translate_leaf_operator(operator: &str, value: &Value, field: &str) -> Result<Value, String> {
    if is_basic(operator) {
        if value.is_null() {
            return Ok(if operator == "$eq" {
                json!({"bool":{"must_not":[{"exists":{"field":field}}]}})
            } else {
                json!({"exists":{"field":field}})
            });
        }
        let target = json!({"term":{keyword(field, value):normalized(value)}});
        return Ok(if operator == "$eq" {
            target
        } else {
            json!({"bool":{"must_not":[target]}})
        });
    }
    if is_numeric(operator) {
        return Ok(json!({"range":{field:{operator.trim_start_matches('$'):normalized(value)}}}));
    }
    if is_array_operator(operator) {
        let Some(items) = value.as_array() else {
            return Err(format!(
                "Error: Invalid array operator value: {operator} requires an array value"
            ));
        };
        let vals: Vec<Value> = items.iter().map(normalized).collect();
        let key = keyword(field, value);
        return match operator {
            "$in" => Ok(json!({"terms":{key:vals}})),
            "$nin" if vals.is_empty() => Ok(json!({"match_all":{}})),
            "$nin" => Ok(json!({"bool":{"must_not":[{"terms":{key:vals}}]}})),
            "$all" if vals.is_empty() => Ok(json!({"bool":{"must_not":[{"match_all":{}}]}})),
            "$all" => Ok(
                json!({"bool":{"must":vals.iter().map(|item| json!({"term":{key.as_str():item}})).collect::<Vec<_>>()}}),
            ),
            _ => Ok(json!({"terms":{key:vals}})),
        };
    }
    if operator == "$exists" {
        return Ok(if matches!(value.as_bool(), Some(true)) {
            json!({"exists":{"field":field}})
        } else {
            json!({"bool":{"must_not":[{"exists":{"field":field}}]}})
        });
    }
    if operator == "$regex" {
        return regex(field, value);
    }
    Ok(json!({"term":{keyword(field, value):value}}))
}

fn regex(field: &str, value: &Value) -> Result<Value, String> {
    let original = value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_number().map(|number| number.to_string()))
        .or_else(|| value.as_bool().map(|boolean| boolean.to_string()))
        .ok_or_else(|| "TypeError: regex value has no toString method".to_owned())?;
    if original.contains(['\n', '\r']) {
        return Ok(json!({"match":{field:value}}));
    }
    let start = original.starts_with('^');
    let end = original.ends_with('$');
    if start || end {
        let slice = &original[usize::from(start)..original.len() - usize::from(end)];
        let pattern = format!(
            "{}{slice}{}",
            if start { "" } else { "*" },
            if end { "" } else { "*" }
        );
        return Ok(json!({"wildcard":{field:pattern}}));
    }
    Ok(json!({"regexp":{field:original.replace('\\', "\\\\")}}))
}
