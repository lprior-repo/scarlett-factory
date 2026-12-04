use serde_json::Value;

const MATCH_NONE: &str = "(id eq '__mastra_none__' and id ne '__mastra_none__')";

/// Translate a JSON-representable Azure AI Search filter using the original OData rules.
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else {
        return Ok(None);
    };
    if !js_truthy(filter) {
        return Ok(None);
    }
    let translated = translate_filter(filter)?.trim().to_owned();
    Ok((!translated.is_empty()).then(|| Value::String(translated)))
}

fn translate_filter(filter: &Value) -> Result<String, String> {
    let mut frames = vec![filter_frame(filter)?];
    let mut completed: Option<String> = None;
    loop {
        let Some(mut frame) = frames.pop() else {
            return completed.ok_or_else(|| "Invalid filter traversal state".to_owned());
        };
        if let Some(result) = completed.take() {
            match &mut frame {
                Frame::Filter {
                    clauses, waiting, ..
                } => match waiting.take().ok_or_else(invalid_state)? {
                    FilterWait::And => {
                        if !result.is_empty() {
                            clauses.push(format!("({result})"));
                        }
                    }
                    FilterWait::Or => clauses.push(if result.is_empty() {
                        MATCH_NONE.to_owned()
                    } else {
                        format!("({result})")
                    }),
                    FilterWait::Not => {
                        if !result.is_empty() {
                            clauses.push(format!("not ({result})"));
                        }
                    }
                    FilterWait::Field => {
                        if !result.is_empty() {
                            clauses.push(result);
                        }
                    }
                },
                Frame::List {
                    clauses, waiting, ..
                } => {
                    if !*waiting {
                        return Err(invalid_state());
                    }
                    *waiting = false;
                    if !result.is_empty() {
                        clauses.push(result);
                    }
                }
                Frame::Field {
                    clauses, waiting, ..
                } => {
                    if !*waiting {
                        return Err(invalid_state());
                    }
                    *waiting = false;
                    if !result.is_empty() {
                        clauses.push(format!("not ({})", result));
                    }
                }
                Frame::Done(_) => return Err(invalid_state()),
            }
        }
        match frame {
            Frame::Done(result) => {
                completed = Some(result);
            }
            Frame::Filter {
                entries,
                mut index,
                clauses,
                waiting,
            } => {
                if waiting.is_some() {
                    return Err(invalid_state());
                }
                let Some((key, value)) =
                    entries.get(index).map(|(key, value)| (key.clone(), *value))
                else {
                    completed = Some(clauses.join(" and "));
                    continue;
                };
                index += 1;
                match key.as_str() {
                    "$and" if value.is_array() => {
                        frames.push(Frame::Filter {
                            entries,
                            index,
                            clauses,
                            waiting: Some(FilterWait::And),
                        });
                        frames.push(list_frame(value, " and ")?);
                    }
                    "$or" if value.is_array() => {
                        frames.push(Frame::Filter {
                            entries,
                            index,
                            clauses,
                            waiting: Some(FilterWait::Or),
                        });
                        frames.push(list_frame(value, " or ")?);
                    }
                    "$not" if value.is_object() || value.is_array() => {
                        frames.push(Frame::Filter {
                            entries,
                            index,
                            clauses,
                            waiting: Some(FilterWait::Not),
                        });
                        frames.push(filter_frame(value)?);
                    }
                    _ if key.starts_with('$') => {
                        return Err(format!(
                            "Unsupported filter operator '{}'. Azure AI Search supports $and, $or, and $not.",
                            key
                        ));
                    }
                    _ => {
                        frames.push(Frame::Filter {
                            entries,
                            index,
                            clauses,
                            waiting: Some(FilterWait::Field),
                        });
                        frames.push(field_frame(&key, value)?);
                    }
                }
            }
            Frame::List {
                items,
                mut index,
                clauses,
                separator,
                waiting,
            } => {
                if waiting {
                    return Err(invalid_state());
                }
                let Some(item) = items.get(index) else {
                    completed = Some(clauses.join(separator));
                    continue;
                };
                index += 1;
                frames.push(Frame::List {
                    items,
                    index,
                    clauses,
                    separator,
                    waiting: true,
                });
                frames.push(filter_frame(item)?);
            }
            Frame::Field {
                field,
                entries,
                mut index,
                mut clauses,
                waiting,
            } => {
                if waiting {
                    return Err(invalid_state());
                }
                let Some((operator, operand)) = entries
                    .get(index)
                    .map(|(operator, operand)| (operator.clone(), *operand))
                else {
                    completed = Some(clauses.join(" and "));
                    continue;
                };
                index += 1;
                if operator == "$not" {
                    frames.push(Frame::Field {
                        field: field.clone(),
                        entries,
                        index,
                        clauses,
                        waiting: true,
                    });
                    frames.push(field_frame(&field, operand)?);
                    continue;
                }
                let clause = field_operator(&field, &operator, operand)?;
                if !clause.is_empty() {
                    clauses.push(clause);
                }
                frames.push(Frame::Field {
                    field,
                    entries,
                    index,
                    clauses,
                    waiting: false,
                });
            }
        }
    }
}

fn filter_frame(filter: &Value) -> Result<Frame<'_>, String> {
    if filter.as_str().is_some_and(|text| !text.is_empty()) {
        return Err("Invalid field name for OData filter: '0'".to_owned());
    }
    if filter.is_null() {
        return Err("TypeError: Cannot convert undefined or null to object".to_owned());
    }
    Ok(Frame::Filter {
        entries: entries(filter),
        index: 0,
        clauses: Vec::new(),
        waiting: None,
    })
}

fn list_frame<'a>(value: &'a Value, separator: &'static str) -> Result<Frame<'a>, String> {
    let items = value.as_array().ok_or_else(invalid_state)?;
    Ok(Frame::List {
        items,
        index: 0,
        clauses: Vec::new(),
        separator,
        waiting: false,
    })
}

fn field_frame<'a>(field: &str, value: &'a Value) -> Result<Frame<'a>, String> {
    if let Some(values) = value.as_array() {
        return Ok(Frame::Done(format_in_clause(field, values)?));
    }
    if !value.is_object() {
        return Ok(Frame::Done(format!(
            "{} eq {}",
            escape_field(field)?,
            format_value(value)
        )));
    }
    Ok(Frame::Field {
        field: field.to_owned(),
        entries: entries(value),
        index: 0,
        clauses: Vec::new(),
        waiting: false,
    })
}

fn field_operator(field: &str, operator: &str, operand: &Value) -> Result<String, String> {
    let op = match operator {
        "$eq" => "eq",
        "$ne" => "ne",
        "$gt" => "gt",
        "$gte" => "ge",
        "$lt" => "lt",
        "$lte" => "le",
        "$in" | "$nin" => {
            let values = operand
                .as_array()
                .ok_or_else(|| format!("{operator} on field '{field}' requires an array"))?;
            if operator == "$in" {
                return format_in_clause(field, values);
            }
            return if values.is_empty() {
                Ok(String::new())
            } else {
                Ok(format!("not {}", format_in_clause(field, values)?))
            };
        }
        "$exists" => {
            return Ok(format!(
                "{} {} null",
                escape_field(field)?,
                if js_truthy(operand) { "ne" } else { "eq" }
            ));
        }
        _ => {
            return Err(format!(
                "Unsupported filter operator '{operator}' on field '{field}'. Azure AI Search supports $eq, $ne, $gt, $gte, $lt, $lte, $in, $nin, $exists, $not."
            ));
        }
    };
    Ok(format!(
        "{} {op} {}",
        escape_field(field)?,
        format_value(operand)
    ))
}

fn format_in_clause(field: &str, values: &[Value]) -> Result<String, String> {
    let escaped = escape_field(field)?;
    if values.is_empty() {
        return Ok(MATCH_NONE.to_owned());
    }
    let clauses = values
        .iter()
        .map(|value| format!("{escaped} eq {}", format_value(value)))
        .collect::<Vec<_>>();
    Ok(format!("({})", clauses.join(" or ")))
}

fn escape_field(field: &str) -> Result<&str, String> {
    let mut chars = field.bytes();
    let valid_first = chars
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_');
    let valid_rest = field
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'/');
    if valid_first && valid_rest {
        Ok(field)
    } else {
        Err(format!("Invalid field name for OData filter: '{field}'"))
    }
}

fn format_value(value: &Value) -> String {
    let mut output = String::new();
    let mut tasks = vec![ValueTask::Value(value, false)];
    while let Some(task) = tasks.pop() {
        match task {
            ValueTask::Value(Value::Array(items), _) => tasks.push(ValueTask::Array(items, 0)),
            ValueTask::Value(Value::String(text), _) => {
                output.push('\'');
                output.push_str(&text.replace('\'', "''"));
                output.push('\'');
            }
            ValueTask::Value(Value::Bool(boolean), _) => {
                output.push_str(if *boolean { "true" } else { "false" })
            }
            ValueTask::Value(Value::Null, true) => {}
            ValueTask::Value(Value::Null, false) => output.push_str("null"),
            ValueTask::Value(Value::Number(number), _) => output.push_str(&number.to_string()),
            ValueTask::Value(Value::Object(_), _) => output.push_str("[object Object]"),
            ValueTask::Array(items, index) => {
                if index < items.len() {
                    if index > 0 {
                        output.push(',');
                    }
                    tasks.push(ValueTask::Array(items, index + 1));
                    if let Some(item) = items.get(index) {
                        tasks.push(ValueTask::Value(item, true));
                    }
                }
            }
        }
    }
    output
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(boolean) => *boolean,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn entries(value: &Value) -> Vec<(String, &Value)> {
    let Some(object) = value.as_object() else {
        return value.as_array().map_or_else(Vec::new, |items| {
            items
                .iter()
                .enumerate()
                .map(|(index, item)| (index.to_string(), item))
                .collect()
        });
    };
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_by_key(|key| (!is_array_index(key), array_index(key)));
    keys.into_iter()
        .filter_map(|key| object.get(key).map(|value| (key.to_owned(), value)))
        .collect()
}

fn is_array_index(key: &str) -> bool {
    array_index(key).is_some()
}

fn array_index(key: &str) -> Option<u32> {
    let parsed = key.parse::<u32>().ok()?;
    (parsed != u32::MAX && parsed.to_string() == key).then_some(parsed)
}

fn invalid_state() -> String {
    "Invalid filter traversal state".to_owned()
}

enum FilterWait {
    And,
    Or,
    Not,
    Field,
}
enum Frame<'a> {
    Filter {
        entries: Vec<(String, &'a Value)>,
        index: usize,
        clauses: Vec<String>,
        waiting: Option<FilterWait>,
    },
    List {
        items: &'a [Value],
        index: usize,
        clauses: Vec<String>,
        separator: &'static str,
        waiting: bool,
    },
    Field {
        field: String,
        entries: Vec<(String, &'a Value)>,
        index: usize,
        clauses: Vec<String>,
        waiting: bool,
    },
    Done(String),
}
enum ValueTask<'a> {
    Value(&'a Value, bool),
    Array(&'a [Value], usize),
}
