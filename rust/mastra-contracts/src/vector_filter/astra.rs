use serde_json::{Map, Number, Value, map};

const SUPPORTED_OPERATORS: &[&str] = &[
    "$eq", "$ne", "$gt", "$gte", "$lt", "$lte", "$all", "$in", "$nin", "$exists", "$and", "$or",
    "$not", "$size",
];

/// Translate an Astra vector filter, retaining the distinction between undefined and JSON null.
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else {
        return Ok(None);
    };
    if is_empty(filter) {
        return Ok(Some(filter.clone()));
    }

    super::base::validate(filter, SUPPORTED_OPERATORS)?;
    translate_node(filter).map(Some)
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(values) => values.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
    }
}

struct Frame<'a> {
    fields: map::Iter<'a>,
    output: Map<String, Value>,
    parent_key: Option<String>,
}

fn translate_node(value: &Value) -> Result<Value, String> {
    let Value::Object(fields) = value else {
        return Ok(value.clone());
    };

    let mut stack = vec![Frame {
        fields: fields.iter(),
        output: Map::new(),
        parent_key: None,
    }];
    while !stack.is_empty() {
        let next_field = match stack.last_mut() {
            Some(frame) => frame.fields.next(),
            None => None,
        };
        match next_field {
            Some((key, field_value)) => {
                if key.starts_with('$') && is_comparison_operator(key) {
                    if let Some(frame) = stack.last_mut() {
                        frame
                            .output
                            .entry(key.to_owned())
                            .or_insert_with(|| normalize_comparison(field_value));
                    }
                } else if key.starts_with('$') && is_array_operator(key) {
                    if let Value::Array(values) = field_value {
                        if let Some(frame) = stack.last_mut() {
                            frame.output.entry(key.to_owned()).or_insert_with(|| {
                                Value::Array(values.iter().map(normalize_comparison).collect())
                            });
                        }
                    } else {
                        push_or_copy(&mut stack, key, field_value)?;
                    }
                } else {
                    push_or_copy(&mut stack, key, field_value)?;
                }
            }
            None => {
                let Some(frame) = stack.pop() else {
                    return Err("Astra filter traversal lost its active frame".to_owned());
                };
                let translated = Value::Object(frame.output);
                match frame.parent_key {
                    Some(parent_key) => {
                        if let Some(parent) = stack.last_mut() {
                            parent.output.entry(parent_key).or_insert(translated);
                        } else {
                            return Err("Astra filter traversal lost its parent frame".to_owned());
                        }
                    }
                    None => return Ok(translated),
                }
            }
        }
    }
    Err("Astra filter traversal ended without a result".to_owned())
}

fn push_or_copy<'a>(stack: &mut Vec<Frame<'a>>, key: &str, value: &'a Value) -> Result<(), String> {
    match value {
        Value::Object(fields) => stack.push(Frame {
            fields: fields.iter(),
            output: Map::new(),
            parent_key: Some(key.to_owned()),
        }),
        _ => {
            let Some(frame) = stack.last_mut() else {
                return Err("Astra filter traversal lost its active frame".to_owned());
            };
            frame.output.entry(key.to_owned()).or_insert(value.clone());
        }
    }
    Ok(())
}

fn is_comparison_operator(operator: &str) -> bool {
    matches!(operator, "$eq" | "$ne" | "$gt" | "$gte" | "$lt" | "$lte")
}

fn is_array_operator(operator: &str) -> bool {
    matches!(operator, "$all" | "$in" | "$nin")
}

fn normalize_comparison(value: &Value) -> Value {
    let Value::Number(number) = value else {
        return value.clone();
    };
    if is_negative_zero(number) {
        return Value::Number(Number::from(0));
    }
    value.clone()
}

fn is_negative_zero(number: &Number) -> bool {
    number.is_f64()
        && number
            .as_f64()
            .is_some_and(|value| value == 0.0 && value.is_sign_negative())
}
