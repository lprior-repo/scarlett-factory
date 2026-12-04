use serde_json::{Number, Value};

const SUPPORTED: &[&str] = &[
    "$and",
    "$or",
    "$not",
    "$nor",
    "$eq",
    "$ne",
    "$gt",
    "$gte",
    "$lt",
    "$lte",
    "$all",
    "$in",
    "$nin",
    "$elemMatch",
    "$exists",
    "$regex",
    "$size",
];

/// Translate a MongoDB vector filter while preserving undefined separately from JSON null.
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else {
        return Ok(None);
    };
    if is_empty(filter) {
        return Ok(Some(filter.clone()));
    }
    super::base::validate(filter, SUPPORTED)?;
    translate_iterative(filter).map(Some)
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(entries) => entries.is_empty(),
        Value::Array(entries) => entries.is_empty(),
        _ => false,
    }
}

enum Work<'a> {
    Node(&'a Value),
    Operator(&'a str, &'a Value),
    FinishObject(Vec<String>),
    FinishArray(usize),
}

fn translate_iterative(node: &Value) -> Result<Value, String> {
    let mut work = vec![Work::Node(node)];
    let mut values = Vec::new();

    while let Some(next) = work.pop() {
        match next {
            Work::Node(Value::Object(entries)) => {
                let keys = entries.keys().cloned().collect::<Vec<_>>();
                work.push(Work::FinishObject(keys));
                for (key, value) in entries.iter().rev() {
                    if key.starts_with('$') {
                        work.push(Work::Operator(key, value));
                    } else {
                        work.push(Work::Node(value));
                    }
                }
            }
            Work::Node(other) => values.push(other.clone()),
            Work::Operator(operator, value) => {
                schedule_operator(operator, value, &mut work, &mut values)?;
            }
            Work::FinishObject(keys) => {
                let Some(start) = values.len().checked_sub(keys.len()) else {
                    return Err(error("Invalid translation work stack"));
                };
                let children = values.split_off(start);
                values.push(Value::Object(keys.into_iter().zip(children).collect()));
            }
            Work::FinishArray(length) => {
                let Some(start) = values.len().checked_sub(length) else {
                    return Err(error("Invalid translation work stack"));
                };
                let children = values.split_off(start);
                values.push(Value::Array(children));
            }
        }
    }

    match values.pop() {
        Some(result) if values.is_empty() => Ok(result),
        _ => Err(error("Invalid translation result stack")),
    }
}

fn schedule_operator<'a>(
    operator: &'a str,
    value: &'a Value,
    work: &mut Vec<Work<'a>>,
    values: &mut Vec<Value>,
) -> Result<(), String> {
    if is_logical_operator(operator) {
        return schedule_logical_operator(operator, value, work);
    }
    schedule_value_operator(operator, value, work, values)
}

fn schedule_logical_operator<'a>(
    operator: &'a str,
    value: &'a Value,
    work: &mut Vec<Work<'a>>,
) -> Result<(), String> {
    if operator == "$not" {
        if !matches!(value, Value::Object(_)) {
            return Err(error("$not operator requires an object"));
        }
        if is_empty(value) {
            return Err(error("$not operator cannot be empty"));
        }
        work.push(Work::Node(value));
        return Ok(());
    }
    let Value::Array(items) = value else {
        return Err(error(&format!(
            "Value for logical operator {operator} must be an array"
        )));
    };
    work.push(Work::FinishArray(items.len()));
    for item in items.iter().rev() {
        work.push(Work::Node(item));
    }
    Ok(())
}

fn schedule_value_operator<'a>(
    operator: &'a str,
    value: &'a Value,
    work: &mut Vec<Work<'a>>,
    values: &mut Vec<Value>,
) -> Result<(), String> {
    if is_basic_or_numeric_operator(operator) {
        values.push(normalize_comparison_value(value));
        return Ok(());
    }
    if operator == "$elemMatch" {
        if !matches!(value, Value::Object(_)) {
            return Err(error("Value for $elemMatch operator must be an object"));
        }
        work.push(Work::Node(value));
        return Ok(());
    }
    if is_array_operator(operator) {
        let Value::Array(items) = value else {
            return Err(error(&format!(
                "Value for array operator {operator} must be an array"
            )));
        };
        values.push(Value::Array(
            items.iter().map(normalize_comparison_value).collect(),
        ));
        return Ok(());
    }
    if operator == "$exists" {
        if !matches!(value, Value::Bool(_)) {
            return Err(error("Value for $exists operator must be a boolean"));
        }
        values.push(value.clone());
        return Ok(());
    }
    if operator == "$regex" {
        if !matches!(value, Value::String(_)) {
            return Err(error(
                "Value for $regex operator must be a RegExp or string",
            ));
        }
        values.push(value.clone());
        return Ok(());
    }
    if operator == "$size" {
        let is_nonnegative_integer = value
            .as_f64()
            .is_some_and(|number| number >= 0.0 && number.fract() == 0.0);
        if !is_nonnegative_integer {
            return Err(error(
                "Value for $size operator must be a non-negative integer",
            ));
        }
        values.push(value.clone());
        return Ok(());
    }
    Err(error(&format!("Unsupported operator: {operator}")))
}

fn normalize_comparison_value(value: &Value) -> Value {
    let is_negative_zero = value
        .as_f64()
        .is_some_and(|number| number == 0.0 && number.is_sign_negative());
    if is_negative_zero {
        return Value::Number(Number::from(0));
    }
    value.clone()
}

fn is_logical_operator(operator: &str) -> bool {
    matches!(operator, "$and" | "$or" | "$not" | "$nor")
}

fn is_basic_or_numeric_operator(operator: &str) -> bool {
    matches!(operator, "$eq" | "$ne" | "$gt" | "$gte" | "$lt" | "$lte")
}

fn is_array_operator(operator: &str) -> bool {
    matches!(operator, "$all" | "$in" | "$nin")
}

fn error(message: &str) -> String {
    format!("Error: {message}")
}
