use serde_json::{Map, Value};

const SUPPORTED: &[&str] = &["$eq", "$ne", "$gt", "$gte", "$lt", "$lte", "$in", "$nin"];

enum Completion {
    Root,
    Assign(String),
    Flatten,
}

struct TranslateFrame<'a> {
    entries: serde_json::map::Iter<'a>,
    current_path: String,
    result: Map<String, Value>,
    completion: Completion,
}

impl<'a> TranslateFrame<'a> {
    fn new(entries: &'a Map<String, Value>, current_path: String, completion: Completion) -> Self {
        Self {
            entries: entries.iter(),
            current_path,
            result: Map::new(),
            completion,
        }
    }
}

pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else {
        return Ok(None);
    };
    if is_empty(filter) {
        return Ok(Some(filter.clone()));
    }
    if let Some(clauses) = top_level_and(filter) {
        return merge_clauses(clauses).map(Some);
    }
    super::base::validate(filter, SUPPORTED)?;
    translate_node(filter, "").map(Some)
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

fn top_level_and(filter: &Value) -> Option<&[Value]> {
    let fields = filter.as_object()?;
    if fields.len() != 1 {
        return None;
    }
    fields.get("$and")?.as_array().map(Vec::as_slice)
}

fn merge_clauses(clauses: &[Value]) -> Result<Value, String> {
    let mut merged: Map<String, Value> = Map::new();
    for clause in flatten_and(clauses) {
        if clause.is_null() {
            continue;
        }
        if !clause.is_object() {
            return Err("Error: Vectorize $and clause must be a filter object".to_owned());
        }
        if is_empty(clause) {
            continue;
        }
        super::base::validate(clause, SUPPORTED)?;
        let Value::Object(translated) = translate_node(clause, "")? else {
            return Err("Error: Vectorize $and clause must be a filter object".to_owned());
        };
        merge_fields(&mut merged, translated)?;
    }
    Ok(Value::Object(merged))
}

fn flatten_and(clauses: &[Value]) -> impl Iterator<Item = &Value> {
    let mut stack = vec![clauses.iter()];
    std::iter::from_fn(move || {
        while let Some(frame) = stack.last_mut() {
            match frame.next() {
                Some(clause) => match top_level_and(clause) {
                    Some(children) => stack.push(children.iter()),
                    None => return Some(clause),
                },
                None => {
                    stack.pop();
                }
            }
        }
        None
    })
}

fn merge_fields(
    merged: &mut Map<String, Value>,
    translated: Map<String, Value>,
) -> Result<(), String> {
    for (field, condition) in translated {
        let condition = condition
            .as_object()
            .ok_or_else(|| "Error: Vectorize $and clause must be a filter object".to_owned())?;
        let Some(existing_value) = merged.get(&field) else {
            merged.insert(field, Value::Object(condition.clone()));
            continue;
        };
        let Some(existing) = existing_value.as_object() else {
            merged.insert(field, Value::Object(condition.clone()));
            continue;
        };
        for (operator, value) in condition {
            if existing.contains_key(operator) && !same_value(existing.get(operator), Some(value)) {
                return Err(format!(
                    "Error: Vectorize $and clauses on {field} set {operator} to different values"
                ));
            }
        }
        let operators =
            existing
                .keys()
                .chain(condition.keys())
                .fold(Vec::new(), |mut keys, key| {
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                    keys
                });
        if operators.len() > 1 && !is_range_pair(&operators) {
            let joined = operators
                .iter()
                .map(|operator| operator.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "Error: Vectorize $and clauses on {field} can only combine one lower and one upper bound; got {joined}"
            ));
        }
        let combined =
            existing
                .iter()
                .chain(condition.iter())
                .fold(Map::new(), |mut output, (key, value)| {
                    output.insert(key.clone(), value.clone());
                    output
                });
        merged.insert(field, Value::Object(combined));
    }
    Ok(())
}

fn is_range_pair(operators: &[&String]) -> bool {
    if operators.len() != 2 {
        return false;
    }
    let lower = operators
        .iter()
        .filter(|operator| matches!(operator.as_str(), "$gt" | "$gte"))
        .count();
    let upper = operators
        .iter()
        .filter(|operator| matches!(operator.as_str(), "$lt" | "$lte"))
        .count();
    lower == 1 && upper == 1
}

fn same_value(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (Some(Value::Array(left)), Some(Value::Array(right))) => {
            left.len() == right.len() && left.iter().zip(right).all(|(a, b)| same_primitive(a, b))
        }
        (Some(left), Some(right)) => same_primitive(left, right),
        _ => false,
    }
}

fn same_primitive(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        _ => false,
    }
}

fn translate_node(node: &Value, current_path: &str) -> Result<Value, String> {
    if let Some(value) = translate_simple(node) {
        return Ok(value);
    }
    let Some(entries) = node.as_object() else {
        return Ok(Value::Null);
    };
    if entries.is_empty() {
        return Ok(Value::Object(Map::new()));
    }

    let mut stack = vec![TranslateFrame::new(
        entries,
        current_path.to_owned(),
        Completion::Root,
    )];
    let mut final_result = None;
    while let Some(frame) = stack.last_mut() {
        if let Some((key, value)) = frame.entries.next() {
            if is_operator(key) {
                frame.result.insert(key.clone(), normalize(value));
                continue;
            }
            let new_path = append_path(&frame.current_path, key);
            match value.as_object() {
                Some(nested) if nested.is_empty() => {
                    frame.result.insert(new_path, Value::Object(Map::new()));
                }
                Some(nested) if nested.keys().any(|nested_key| is_operator(nested_key)) => {
                    push_translation(
                        &mut stack,
                        value,
                        String::new(),
                        Completion::Assign(new_path),
                    );
                }
                Some(_) => push_translation(&mut stack, value, new_path, Completion::Flatten),
                None => push_translation(
                    &mut stack,
                    value,
                    String::new(),
                    Completion::Assign(new_path),
                ),
            }
            continue;
        }
        let completed = stack
            .pop()
            .map(|finished| (Value::Object(finished.result), finished.completion));
        if let Some((value, completion)) = completed {
            match completion {
                Completion::Root => final_result = Some(value),
                Completion::Assign(key) => {
                    if let Some(parent) = stack.last_mut() {
                        parent.result.insert(key, value);
                    }
                }
                Completion::Flatten => {
                    if let (Some(parent), Value::Object(fields)) = (stack.last_mut(), value) {
                        parent.result.extend(fields);
                    }
                }
            }
        }
    }
    Ok(match final_result {
        Some(value) => value,
        None => Value::Object(Map::new()),
    })
}

fn push_translation<'a>(
    stack: &mut Vec<TranslateFrame<'a>>,
    node: &'a Value,
    current_path: String,
    completion: Completion,
) {
    if let Some(value) = translate_simple(node) {
        if let Some(parent) = stack.last_mut() {
            match completion {
                Completion::Assign(key) => {
                    parent.result.insert(key, value);
                }
                Completion::Flatten => {
                    if let Value::Object(fields) = value {
                        parent.result.extend(fields);
                    }
                }
                Completion::Root => {}
            }
        }
        return;
    }
    match node.as_object() {
        Some(entries) => stack.push(TranslateFrame::new(entries, current_path, completion)),
        None => {
            if let Some(parent) = stack.last_mut() {
                match completion {
                    Completion::Assign(key) => {
                        parent.result.insert(key, Value::Null);
                    }
                    Completion::Flatten => {}
                    Completion::Root => {}
                }
            }
        }
    }
}

fn translate_simple(node: &Value) -> Option<Value> {
    if let Some(value) = normalized_primitive(node) {
        return Some(single("$eq", value));
    }
    if let Some(items) = node.as_array() {
        return Some(single(
            "$in",
            Value::Array(items.iter().map(normalize).collect()),
        ));
    }
    let entries = node.as_object()?;
    if entries.len() == 1
        && let Some((operator, value)) = entries.iter().next()
        && is_operator(operator)
    {
        return Some(single(operator, normalize(value)));
    }
    None
}

fn append_path(current_path: &str, key: &str) -> String {
    if current_path.is_empty() {
        key.to_owned()
    } else {
        format!("{current_path}.{key}")
    }
}

fn normalized_primitive(value: &Value) -> Option<Value> {
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) | Value::Number(_) => {
            Some(normalize(value))
        }
        _ => None,
    }
}

fn normalize(value: &Value) -> Value {
    match value.as_number() {
        Some(number) if number.as_f64() == Some(-0.0) => Value::from(0),
        _ => value.clone(),
    }
}

fn single(operator: &str, value: Value) -> Value {
    let mut result = Map::new();
    result.insert(operator.to_owned(), value);
    Value::Object(result)
}

fn is_operator(key: &str) -> bool {
    key.starts_with('$')
}
