use serde_json::{Map, Number, Value};

const SUPPORTED: &[&str] = &[
    "$and", "$or", "$eq", "$ne", "$gt", "$gte", "$lt", "$lte", "$in", "$nin", "$exists",
];

/// Translates the S3 Vectors provider's JSON-compatible filter values without recursive calls.
/// `None` represents JavaScript `undefined`; `Some(Value::Null)` represents `null`.
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else {
        return Ok(None);
    };
    if is_empty(filter) {
        return Ok(Some(filter.clone()));
    }
    let translated = translate_iterative(filter)?;
    super::base::validate(&translated, SUPPORTED)?;
    Ok(Some(translated))
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(object) => object.is_empty(),
        Value::Array(array) => array.is_empty(),
        _ => false,
    }
}

enum Work<'a> {
    Node(&'a Value, bool),
    Operator(&'a str, &'a Value),
    FinishObject(Vec<&'a str>, bool),
    FinishArray(usize),
}

fn translate_iterative(root: &Value) -> Result<Value, String> {
    let mut work = vec![Work::Node(root, false)];
    let mut values = Vec::new();
    while let Some(item) = work.pop() {
        match item {
            Work::Node(node, in_field_value) => match node {
                Value::Null if in_field_value => {
                    return Err(error(
                        "S3 Vectors does not support null/undefined for equality",
                    ));
                }
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                    values.push(node.clone());
                }
                Value::Array(_) if in_field_value => {
                    return Err(error(
                        "Array equality is not supported in S3 Vectors. Use $in / $nin operators.",
                    ));
                }
                Value::Array(_) => values.push(node.clone()),
                Value::Object(object) => {
                    let entries = ordered_entries(object);
                    if in_field_value
                        && (entries.is_empty() || entries.iter().any(|(key, _)| !is_operator(key)))
                    {
                        return Err(error(
                            "Invalid equality value. Only string, number, or boolean are supported by S3 Vectors",
                        ));
                    }
                    let keys = entries.iter().map(|(key, _)| *key).collect::<Vec<_>>();
                    work.push(Work::FinishObject(keys, !in_field_value));
                    entries.into_iter().rev().for_each(|(key, value)| {
                        work.push(if in_field_value || is_operator(key) {
                            Work::Operator(key, value)
                        } else {
                            Work::Node(value, true)
                        });
                    });
                }
            },
            Work::Operator(operator, value) => match operator {
                "$and" | "$or" => match value {
                    Value::Array(items) if !items.is_empty() => {
                        work.push(Work::FinishArray(items.len()));
                        items
                            .iter()
                            .rev()
                            .for_each(|item| work.push(Work::Node(item, false)));
                    }
                    _ => {
                        return Err(error(&format!(
                            "Value for logical operator {operator} must be a non-empty array"
                        )));
                    }
                },
                "$eq" | "$ne" => values.push(primitive(value, operator)?),
                "$gt" | "$gte" | "$lt" | "$lte" => values.push(number(value, operator)?),
                "$in" | "$nin" => match value {
                    Value::Array(items) if !items.is_empty() => {
                        let normalized = items
                            .iter()
                            .map(|item| primitive(item, operator))
                            .collect::<Result<Vec<_>, _>>()?;
                        values.push(Value::Array(normalized));
                    }
                    _ => {
                        return Err(error(&format!(
                            "Value for array operator {operator} must be a non-empty array"
                        )));
                    }
                },
                "$exists" => match value {
                    Value::Bool(_) => values.push(value.clone()),
                    _ => return Err(error("Value for $exists operator must be a boolean")),
                },
                _ => return Err(error(&format!("Unsupported operator: {operator}"))),
            },
            Work::FinishArray(count) => {
                let start = values
                    .len()
                    .checked_sub(count)
                    .ok_or_else(|| error("Invalid translation state"))?;
                let array = values.drain(start..).collect::<Vec<_>>();
                values.push(Value::Array(array));
            }
            Work::FinishObject(keys, normalize_and) => {
                let start = values
                    .len()
                    .checked_sub(keys.len())
                    .ok_or_else(|| error("Invalid translation state"))?;
                let translated_values = values.drain(start..).collect::<Vec<_>>();
                let mut translated = Map::new();
                keys.into_iter()
                    .zip(translated_values)
                    .for_each(|(key, value)| {
                        translated.insert(key.to_owned(), value);
                    });
                let has_logical = translated.keys().any(|key| key == "$and" || key == "$or");
                if normalize_and && !has_logical && translated.len() > 1 {
                    let clauses = translated
                        .into_iter()
                        .map(|(key, value)| {
                            let mut clause = Map::new();
                            clause.insert(key, value);
                            Value::Object(clause)
                        })
                        .collect();
                    let mut output = Map::new();
                    output.insert("$and".to_owned(), Value::Array(clauses));
                    values.push(Value::Object(output));
                } else {
                    values.push(Value::Object(translated));
                }
            }
        }
    }
    values
        .pop()
        .ok_or_else(|| error("Invalid translation result"))
}

fn primitive(value: &Value, operator: &str) -> Result<Value, String> {
    match value {
        Value::String(_) | Value::Bool(_) => Ok(value.clone()),
        Value::Number(number) => Ok(normalize_zero(number)),
        Value::Null | Value::Array(_) | Value::Object(_) => Err(error(&format!(
            "Value for {operator} must be string, number, or boolean"
        ))),
    }
}

fn number(value: &Value, operator: &str) -> Result<Value, String> {
    match value {
        Value::Number(number) => Ok(normalize_zero(number)),
        _ => Err(error(&format!("Value for {operator} must be a number"))),
    }
}

fn normalize_zero(number: &Number) -> Value {
    if number.as_f64().is_some_and(|value| value == 0.0) {
        Value::Number(Number::from(0))
    } else {
        Value::Number(number.clone())
    }
}

fn is_operator(key: &str) -> bool {
    key.starts_with('$')
}

fn ordered_entries(object: &Map<String, Value>) -> Vec<(&str, &Value)> {
    let mut entries: Vec<_> = object
        .iter()
        .map(|(key, value)| (key.as_str(), value))
        .collect();
    entries.sort_by(
        |(left, _), (right, _)| match (array_index(left), array_index(right)) {
            (Some(left), Some(right)) => left.cmp(&right),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        },
    );
    entries
}

fn array_index(key: &str) -> Option<u32> {
    let index = key.parse::<u32>().ok()?;
    (index < u32::MAX && index.to_string() == key).then_some(index)
}

fn error(message: &str) -> String {
    format!("Error: {message}")
}
