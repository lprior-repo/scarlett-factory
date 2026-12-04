use serde_json::{Map, Value};

const SUPPORTED: &[&str] = &[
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
    "$and",
    "$or",
    "$not",
    "$nor",
    "$exists",
    "$regex",
    "$options",
    "$contains",
    "$size",
];
const ARRAY_OPERATORS: &[&str] = &["$in", "$nin", "$all", "$elemMatch"];
const LOGICAL_OPERATORS: &[&str] = &["$and", "$or", "$not", "$nor"];

/// Translate a PG vector filter. `None` is JavaScript `undefined`; `Some(null)` remains null.
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else { return Ok(None) };
    if is_empty(filter) {
        return Ok(Some(filter.clone()));
    }
    super::base::validate(filter, SUPPORTED)?;
    translate_node(filter).map(Some)
}

fn is_empty(value: &Value) -> bool {
    matches!(value, Value::Null) || matches!(value, Value::Object(object) if object.is_empty())
}

fn is_operator(key: &str) -> bool {
    key.starts_with('$')
}

fn is_logical(key: &str) -> bool {
    LOGICAL_OPERATORS.contains(&key)
}

fn is_array_operator(key: &str) -> bool {
    ARRAY_OPERATORS.contains(&key)
}

enum Task<'a> {
    Evaluate(&'a Value, String),
    Emit(Value),
    MakeArray(usize),
    BuildObject(Vec<Action>),
}

enum Action {
    Insert(String),
    Merge,
}

/// Evaluates a recursive JS transform with explicit work and result stacks.
fn translate_node(root: &Value) -> Result<Value, String> {
    let mut tasks = vec![Task::Evaluate(root, String::new())];
    let mut values = Vec::new();
    while let Some(task) = tasks.pop() {
        match task {
            Task::Evaluate(node, path) => evaluate(node, path, &mut tasks)?,
            Task::Emit(value) => values.push(value),
            Task::MakeArray(count) => make_array(count, &mut values)?,
            Task::BuildObject(actions) => build_object(actions, &mut values)?,
        }
    }
    match values.pop() {
        Some(value) if values.is_empty() => Ok(value),
        _ => Err("TypeError: Cannot convert undefined or null to object".to_owned()),
    }
}

fn evaluate<'a>(node: &'a Value, path: String, tasks: &mut Vec<Task<'a>>) -> Result<(), String> {
    if node.is_null() || node.is_string() || node.is_number() || node.is_boolean() {
        let mut comparison = Map::new();
        comparison.insert("$eq".to_owned(), normalize_comparison(node));
        tasks.push(Task::Emit(with_path(Value::Object(comparison), &path)));
        return Ok(());
    }
    if let Value::Array(items) = node {
        let mut comparison = Map::new();
        comparison.insert(
            "$in".to_owned(),
            Value::Array(items.iter().map(normalize_comparison).collect()),
        );
        tasks.push(Task::Emit(with_path(Value::Object(comparison), &path)));
        return Ok(());
    }
    let Value::Object(entries) = node else {
        return Err("TypeError: Cannot convert undefined or null to object".to_owned());
    };
    if entries.contains_key("$options") && !entries.contains_key("$regex") {
        return Err("Error: $options is not valid without $regex".to_owned());
    }
    if let Some(pattern) = entries.get("$regex") {
        let options = entries.get("$options").filter(|value| !is_js_falsy(value));
        tasks.push(Task::Emit(regex_result(pattern, options, &path)?));
        return Ok(());
    }
    let entries: Vec<(&str, &Value)> = entries
        .iter()
        .filter(|(key, _)| key.as_str() != "$options")
        .map(|(key, value)| (key.as_str(), value))
        .collect();
    let mut actions = Vec::with_capacity(entries.len());
    let mut child_groups = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        let mut group = Vec::new();
        if is_logical(key) {
            actions.push(Action::Insert(key.to_owned()));
            if let Value::Array(items) = value {
                group.extend(items.iter().map(|item| Task::Evaluate(item, String::new())));
                group.push(Task::MakeArray(items.len()));
            } else {
                group.push(Task::Evaluate(value, String::new()));
            }
        } else if is_operator(key) {
            actions.push(Action::Insert(key.to_owned()));
            let translated = if is_array_operator(key) && !value.is_array() && key != "$elemMatch" {
                Value::Array(vec![value.clone()])
            } else {
                value.clone()
            };
            group.push(Task::Emit(translated));
        } else {
            let field_path = join_path(&path, key);
            match value {
                Value::Object(nested)
                    if nested.keys().any(|nested_key| is_operator(nested_key)) =>
                {
                    actions.push(Action::Insert(field_path));
                    group.push(Task::Evaluate(value, String::new()));
                }
                Value::Object(_) => {
                    actions.push(Action::Merge);
                    group.push(Task::Evaluate(value, field_path));
                }
                _ => {
                    actions.push(Action::Insert(field_path));
                    group.push(Task::Evaluate(value, String::new()));
                }
            }
        }
        child_groups.push(group);
    }
    tasks.push(Task::BuildObject(actions));
    for group in child_groups.into_iter().rev() {
        tasks.extend(group.into_iter().rev());
    }
    Ok(())
}

fn make_array(count: usize, values: &mut Vec<Value>) -> Result<(), String> {
    let split = values
        .len()
        .checked_sub(count)
        .ok_or_else(|| "TypeError: Cannot convert undefined or null to object".to_owned())?;
    let items = values.drain(split..).collect();
    values.push(Value::Array(items));
    Ok(())
}

fn build_object(actions: Vec<Action>, values: &mut Vec<Value>) -> Result<(), String> {
    let split = values
        .len()
        .checked_sub(actions.len())
        .ok_or_else(|| "TypeError: Cannot convert undefined or null to object".to_owned())?;
    let children = values.drain(split..).collect::<Vec<_>>();
    let mut result = Map::new();
    for (action, child) in actions.into_iter().zip(children) {
        match action {
            Action::Insert(key) => {
                result.insert(key, child);
            }
            Action::Merge => {
                let Value::Object(fields) = child else {
                    return Err("TypeError: Cannot convert undefined or null to object".to_owned());
                };
                result.extend(fields);
            }
        }
    }
    values.push(Value::Object(result));
    Ok(())
}

fn normalize_comparison(value: &Value) -> Value {
    match value {
        Value::Number(number)
            if number
                .as_f64()
                .is_some_and(|number| number == 0.0 && number.is_sign_negative()) =>
        {
            Value::from(0)
        }
        _ => value.clone(),
    }
}

fn with_path(value: Value, path: &str) -> Value {
    if path.is_empty() {
        return value;
    }
    let mut result = Map::new();
    result.insert(path.to_owned(), value);
    Value::Object(result)
}

fn join_path(parent: &str, key: &str) -> String {
    if parent.is_empty() {
        key.to_owned()
    } else {
        format!("{parent}.{key}")
    }
}

fn is_js_falsy(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(value) => !value,
        Value::Number(value) => value
            .as_f64()
            .is_some_and(|number| number == 0.0 || number.is_nan()),
        Value::String(value) => value.is_empty(),
        _ => false,
    }
}

fn regex_result(pattern: &Value, options: Option<&Value>, path: &str) -> Result<Value, String> {
    let Some(options) = options else {
        let mut regex = Map::new();
        regex.insert("$regex".to_owned(), pattern.clone());
        return Ok(with_path(Value::Object(regex), path));
    };
    let Some(options) = options.as_str() else {
        return Err("TypeError: options.split is not a function".to_owned());
    };
    let flags: String = options
        .chars()
        .filter(|flag| "imsux".contains(*flag))
        .collect();
    let expression = if flags.is_empty() {
        pattern
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| js_string(pattern))
    } else {
        format!("(?{flags}){}", js_string(pattern))
    };
    let mut regex = Map::new();
    regex.insert("$regex".to_owned(), Value::String(expression));
    Ok(with_path(Value::Object(regex), path))
}

fn js_string(value: &Value) -> String {
    enum Part<'a> {
        Value(&'a Value, bool),
        Comma,
    }
    let mut parts = vec![Part::Value(value, false)];
    let mut output = String::new();
    while let Some(part) = parts.pop() {
        match part {
            Part::Comma => output.push(','),
            Part::Value(Value::Null, true) => {}
            Part::Value(Value::Null, false) => output.push_str("null"),
            Part::Value(Value::Bool(value), _) => output.push_str(&value.to_string()),
            Part::Value(Value::Number(value), _) => output.push_str(&value.to_string()),
            Part::Value(Value::String(value), _) => output.push_str(value),
            Part::Value(Value::Object(_), _) => output.push_str("[object Object]"),
            Part::Value(Value::Array(values), _) => {
                for (index, item) in values.iter().enumerate().rev() {
                    parts.push(Part::Value(item, true));
                    if index > 0 {
                        parts.push(Part::Comma);
                    }
                }
            }
        }
    }
    output
}
