use serde_json::{Map, Number, Value};

const SUPPORTED: &[&str] = &[
    "$and",
    "$not",
    "$nor",
    "$or",
    "$eq",
    "$ne",
    "$gt",
    "$gte",
    "$lt",
    "$lte",
    "$in",
    "$nin",
    "$all",
    "$elemMatch",
    "$exists",
    "$contains",
    "$size",
];

enum Action<'a> {
    Visit {
        node: &'a Value,
        path: String,
        output: usize,
    },
    Finish {
        output: usize,
        fields: Vec<PendingField>,
    },
    FinishArray {
        output: usize,
        children: Vec<usize>,
    },
}
enum JsonAction<'a> {
    Visit(&'a Value, usize),
    FinishArray(usize, Vec<usize>),
    FinishObject(usize, Vec<(String, usize)>),
}

struct PendingField {
    key: Option<String>,
    output: usize,
    merge: bool,
}

/// Translate one JSON filter; `None` represents JavaScript `undefined`.
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else {
        return Ok(None);
    };
    if is_empty(filter) {
        return Ok(Some(filter.clone()));
    }
    super::base::validate(filter, SUPPORTED)?;
    translate_node(filter).map(Some)
}

fn translate_node(root: &Value) -> Result<Value, String> {
    let mut outputs = Vec::<Option<Value>>::new();
    outputs.push(None);
    let mut actions = vec![Action::Visit {
        node: root,
        path: String::new(),
        output: 0,
    }];
    while let Some(action) = actions.pop() {
        match action {
            Action::Visit { node, path, output } => match node {
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                    let mut comparison = Map::new();
                    comparison.insert("$eq".to_owned(), normalize(node));
                    put_output(
                        &mut outputs,
                        output,
                        with_path(Value::Object(comparison), &path),
                    )?;
                }
                Value::Array(items) => {
                    let mut comparison = Map::new();
                    comparison.insert(
                        "$in".to_owned(),
                        Value::Array(items.iter().map(normalize).collect()),
                    );
                    put_output(
                        &mut outputs,
                        output,
                        with_path(Value::Object(comparison), &path),
                    )?;
                }
                Value::Object(object) => {
                    let entries = ordered_entries(object);
                    let mut fields = Vec::with_capacity(entries.len());
                    let mut pending_actions = Vec::new();
                    for (key, value) in entries {
                        let new_path = join_path(&path, key);
                        if is_logical(key) {
                            let child = add_output(&mut outputs);
                            fields.push(PendingField {
                                key: Some(key.clone()),
                                output: child,
                                merge: false,
                            });
                            if let Value::Array(filters) = value {
                                let child_outputs = filters
                                    .iter()
                                    .map(|filter| {
                                        let output = add_output(&mut outputs);
                                        pending_actions.push(Action::Visit {
                                            node: filter,
                                            path: String::new(),
                                            output,
                                        });
                                        output
                                    })
                                    .collect::<Vec<_>>();
                                pending_actions.push(Action::FinishArray {
                                    output: child,
                                    children: child_outputs,
                                });
                            } else {
                                pending_actions.push(Action::Visit {
                                    node: value,
                                    path: String::new(),
                                    output: child,
                                });
                            }
                        } else if is_operator(key) {
                            let child = add_output(&mut outputs);
                            put_output(&mut outputs, child, translate_operator(key, value)?)?;
                            fields.push(PendingField {
                                key: Some(key.clone()),
                                output: child,
                                merge: false,
                            });
                        } else if let Value::Object(nested) = value {
                            if nested.keys().any(|nested_key| is_operator(nested_key)) {
                                let child = add_output(&mut outputs);
                                fields.push(PendingField {
                                    key: Some(new_path),
                                    output: child,
                                    merge: false,
                                });
                                pending_actions.push(Action::Visit {
                                    node: value,
                                    path: String::new(),
                                    output: child,
                                });
                            } else {
                                let child = add_output(&mut outputs);
                                fields.push(PendingField {
                                    key: None,
                                    output: child,
                                    merge: true,
                                });
                                pending_actions.push(Action::Visit {
                                    node: value,
                                    path: new_path,
                                    output: child,
                                });
                            }
                        } else {
                            let child = add_output(&mut outputs);
                            fields.push(PendingField {
                                key: Some(new_path),
                                output: child,
                                merge: false,
                            });
                            pending_actions.push(Action::Visit {
                                node: value,
                                path: String::new(),
                                output: child,
                            });
                        }
                    }
                    actions.push(Action::Finish { output, fields });
                    actions.extend(pending_actions.into_iter().rev());
                }
            },
            Action::Finish { output, fields } => {
                let mut result = Map::new();
                for field in fields {
                    let value = take_output(&mut outputs, field.output)?;
                    if field.merge {
                        if let Value::Object(merged) = value {
                            result.extend(merged);
                        }
                    } else if let Some(key) = field.key {
                        result.insert(key, value);
                    }
                }
                put_output(&mut outputs, output, Value::Object(result))?;
            }
            Action::FinishArray { output, children } => {
                let values = children
                    .into_iter()
                    .map(|child| take_output(&mut outputs, child))
                    .collect::<Result<Vec<_>, _>>()?;
                put_output(&mut outputs, output, Value::Array(values))?;
            }
        }
    }
    take_output(&mut outputs, 0)
}

fn add_output(outputs: &mut Vec<Option<Value>>) -> usize {
    let output = outputs.len();
    outputs.push(None);
    output
}

fn put_output(outputs: &mut [Option<Value>], output: usize, value: Value) -> Result<(), String> {
    let slot = outputs
        .get_mut(output)
        .ok_or_else(|| "Internal translation output slot is missing".to_owned())?;
    *slot = Some(value);
    Ok(())
}

fn take_output(outputs: &mut [Option<Value>], output: usize) -> Result<Value, String> {
    outputs
        .get_mut(output)
        .and_then(Option::take)
        .ok_or_else(|| "Internal translation output is missing".to_owned())
}

fn translate_operator(key: &str, value: &Value) -> Result<Value, String> {
    if is_array_operator(key) && !matches!(value, Value::Array(_)) && key != "$elemMatch" {
        return Ok(Value::Array(vec![value.clone()]));
    }
    if is_basic(key) && matches!(value, Value::Array(_)) {
        return serde_json::to_string(&json_stringify_value(value)?)
            .map(Value::String)
            .map_err(|error| error.to_string());
    }
    Ok(value.clone())
}

fn normalize(value: &Value) -> Value {
    match value.as_number().and_then(Number::as_f64) {
        Some(number) if number == 0.0 && number.is_sign_negative() => {
            Value::Number(Number::from(0_i64))
        }
        _ => value.clone(),
    }
}

fn json_stringify_value(root: &Value) -> Result<Value, String> {
    let mut outputs = Vec::<Option<Value>>::new();
    outputs.push(None);
    let mut actions = vec![JsonAction::Visit(root, 0)];
    while let Some(action) = actions.pop() {
        match action {
            JsonAction::Visit(value, output) => match value {
                Value::Array(items) => {
                    let mut children = Vec::with_capacity(items.len());
                    let mut visits = Vec::with_capacity(items.len());
                    for item in items {
                        let child = add_output(&mut outputs);
                        children.push(child);
                        visits.push(JsonAction::Visit(item, child));
                    }
                    actions.push(JsonAction::FinishArray(output, children));
                    actions.extend(visits.into_iter().rev());
                }
                Value::Object(object) => {
                    let mut children = Vec::with_capacity(object.len());
                    let mut visits = Vec::with_capacity(object.len());
                    for (key, child_value) in ordered_entries(object) {
                        let child = add_output(&mut outputs);
                        children.push((key.clone(), child));
                        visits.push(JsonAction::Visit(child_value, child));
                    }
                    actions.push(JsonAction::FinishObject(output, children));
                    actions.extend(visits.into_iter().rev());
                }
                Value::Number(number) => {
                    put_output(&mut outputs, output, normalize_json_number(number))?;
                }
                _ => put_output(&mut outputs, output, value.clone())?,
            },
            JsonAction::FinishArray(output, children) => {
                let values = children
                    .into_iter()
                    .map(|child| take_output(&mut outputs, child))
                    .collect::<Result<Vec<_>, _>>()?;
                put_output(&mut outputs, output, Value::Array(values))?;
            }
            JsonAction::FinishObject(output, children) => {
                let mut object = Map::new();
                for (key, child) in children {
                    object.insert(key, take_output(&mut outputs, child)?);
                }
                put_output(&mut outputs, output, Value::Object(object))?;
            }
        }
    }
    take_output(&mut outputs, 0)
}

fn normalize_json_number(number: &Number) -> Value {
    let Some(value) = number.as_f64() else {
        return Value::Number(number.clone());
    };
    if value == 0.0 && value.is_sign_negative() {
        return Value::Number(Number::from(0_i64));
    }
    if value.fract() == 0.0
        && value.abs() < 1.0e21
        && let Ok(integer) = format!("{value:.0}").parse::<Number>()
    {
        return Value::Number(integer);
    }
    Value::Number(number.clone())
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(object) => object.is_empty(),
        _ => false,
    }
}

fn with_path(value: Value, path: &str) -> Value {
    if path.is_empty() {
        return value;
    }
    let mut wrapped = Map::new();
    wrapped.insert(path.to_owned(), value);
    Value::Object(wrapped)
}

fn join_path(parent: &str, key: &str) -> String {
    if parent.is_empty() {
        return key.to_owned();
    }
    format!("{parent}.{key}")
}

fn is_operator(key: &str) -> bool {
    key.starts_with('$')
}

fn is_logical(key: &str) -> bool {
    matches!(key, "$and" | "$or" | "$not" | "$nor")
}

fn is_basic(key: &str) -> bool {
    matches!(key, "$eq" | "$ne")
}

fn is_array_operator(key: &str) -> bool {
    matches!(key, "$all" | "$in" | "$nin" | "$elemMatch")
}

fn ordered_entries(object: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut entries = object.iter().collect::<Vec<_>>();
    entries.sort_by(
        |(left, _), (right, _)| match (array_index(left), array_index(right)) {
            (Some(left_index), Some(right_index)) => left_index.cmp(&right_index),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        },
    );
    entries
}

fn array_index(key: &str) -> Option<u32> {
    let index = key.parse::<u32>().ok()?;
    (index != u32::MAX && index.to_string() == key).then_some(index)
}
