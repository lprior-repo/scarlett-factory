use serde_json::{Map, Number, Value};
use std::borrow::Cow;

use super::base::ObjectFields;

const NUMERIC_TYPES: &str = "('UBIGINT', 'BIGINT', 'DOUBLE')";

pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let filter = match input {
        Some(value) => value,
        None => &Value::Null,
    };
    let clause = build_filter(filter)?;
    let mut result = Map::new();
    result.insert("clause".to_owned(), Value::String(clause));
    result.insert("params".to_owned(), Value::Array(Vec::new()));
    Ok(Some(Value::Object(result)))
}

enum FilterWork<'a> {
    Evaluate(&'a Value),
    Condition(Cow<'a, str>, &'a Value),
    JoinFilter(usize),
    JoinList(usize, &'static str, bool),
    Negate,
}

fn build_filter(filter: &Value) -> Result<String, String> {
    let mut work = vec![FilterWork::Evaluate(filter)];
    let mut results = Vec::<Option<String>>::new();
    while let Some(task) = work.pop() {
        match task {
            FilterWork::Evaluate(value) => {
                if let Value::String(text) = value
                    && !text.is_empty()
                {
                    results.push(Some(string_filter(text)?));
                    continue;
                }
                let fields = entries(value);
                if is_falsy(value) || fields.is_empty() {
                    results.push(Some("1=1".to_owned()));
                    continue;
                }
                work.push(FilterWork::JoinFilter(fields.len()));
                for (key, value) in fields.into_iter().rev() {
                    work.push(FilterWork::Condition(key, value));
                }
            }
            FilterWork::Condition(key, value) => match key.as_ref() {
                "$and" => schedule_list(&mut work, value, " AND ", false, &mut results),
                "$or" => schedule_list(&mut work, value, " OR ", false, &mut results),
                "$nor" => schedule_list(&mut work, value, " OR ", true, &mut results),
                "$not" if value.is_object() || value.is_array() => {
                    work.push(FilterWork::Negate);
                    work.push(FilterWork::Evaluate(value));
                }
                "$not" => results.push(None),
                _ => results.push(field_condition(&key, value)?),
            },
            FilterWork::JoinFilter(count) => {
                let values = take_results(&mut results, count)?;
                let conditions = values.into_iter().flatten().collect::<Vec<_>>();
                results.push(Some(if conditions.is_empty() {
                    "1=1".to_owned()
                } else {
                    conditions.join(" AND ")
                }));
            }
            FilterWork::JoinList(count, separator, negate) => {
                let clauses = take_results(&mut results, count)?
                    .into_iter()
                    .flatten()
                    .map(|clause| format!("({clause})"))
                    .collect::<Vec<_>>()
                    .join(separator);
                results.push(Some(if negate {
                    format!("NOT ({clauses})")
                } else {
                    format!("({clauses})")
                }));
            }
            FilterWork::Negate => {
                let clause = results
                    .pop()
                    .flatten()
                    .ok_or_else(|| "Invalid filter work stack".to_owned())?;
                results.push(Some(format!("NOT ({clause})")));
            }
        }
    }
    results
        .pop()
        .flatten()
        .ok_or_else(|| "Invalid filter work stack".to_owned())
}

fn schedule_list<'a>(
    work: &mut Vec<FilterWork<'a>>,
    value: &'a Value,
    separator: &'static str,
    negate: bool,
    results: &mut Vec<Option<String>>,
) {
    let Some(values) = value.as_array().filter(|values| !values.is_empty()) else {
        results.push(None);
        return;
    };
    work.push(FilterWork::JoinList(values.len(), separator, negate));
    work.extend(values.iter().rev().map(FilterWork::Evaluate));
}

fn take_results(
    results: &mut Vec<Option<String>>,
    count: usize,
) -> Result<Vec<Option<String>>, String> {
    if results.len() < count {
        return Err("Invalid filter work stack".to_owned());
    }
    let start = results.len() - count;
    Ok(results.drain(start..).collect())
}

fn field_condition(field: &str, value: &Value) -> Result<Option<String>, String> {
    let path = json_path(field);
    if value.is_null() {
        return Ok(Some(format!("{path} IS NULL")));
    }
    if value.is_object() {
        return operator_condition(field, value);
    }
    if is_scalar(value) {
        return Ok(Some(scalar_equality(field, value)));
    }
    Ok(Some(format!("{path} = {}", sql_literal(value))))
}

enum OperatorWork<'a> {
    Evaluate(&'a Value),
    Apply(Cow<'a, str>, &'a Value),
    Join(usize),
    Negate,
}

fn operator_condition(field: &str, operators: &Value) -> Result<Option<String>, String> {
    let path = json_path(field);
    let mut work = vec![OperatorWork::Evaluate(operators)];
    let mut results = Vec::<Option<String>>::new();
    while let Some(task) = work.pop() {
        match task {
            OperatorWork::Evaluate(value) => {
                let operators = entries(value);
                work.push(OperatorWork::Join(operators.len()));
                for (op, value) in operators.into_iter().rev() {
                    work.push(OperatorWork::Apply(op, value));
                }
            }
            OperatorWork::Apply(op, value) if op == "$not" => {
                if value.is_object() || value.is_array() {
                    work.push(OperatorWork::Negate);
                    work.push(OperatorWork::Evaluate(value));
                } else {
                    results.push(None);
                }
            }
            OperatorWork::Apply(op, value) => {
                results.push(operator(field, &path, &op, value)?);
            }
            OperatorWork::Join(count) => {
                let conditions = take_results(&mut results, count)?
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>();
                results.push((!conditions.is_empty()).then(|| conditions.join(" AND ")));
            }
            OperatorWork::Negate => {
                let condition = results
                    .pop()
                    .flatten()
                    .map(|clause| format!("NOT ({clause})"));
                results.push(condition);
            }
        }
    }
    results
        .pop()
        .ok_or_else(|| "Invalid operator work stack".to_owned())
}

fn operator(field: &str, path: &str, op: &str, value: &Value) -> Result<Option<String>, String> {
    let type_path = json_type_path(field);
    let condition = match op {
        "$eq" => Some(if value.is_null() {
            format!("{path} IS NULL")
        } else if is_scalar(value) {
            scalar_equality(field, value)
        } else {
            format!("{path} = {}", sql_literal(value))
        }),
        "$ne" => Some(if value.is_null() {
            format!("{path} IS NOT NULL")
        } else if is_scalar(value) {
            format!(
                "({path} IS NOT NULL AND NOT {})",
                scalar_equality(field, value)
            )
        } else {
            format!("{path} != {}", sql_literal(value))
        }),
        "$gt" | "$gte" | "$lt" | "$lte" => {
            let comparator = match op {
                "$gt" => ">",
                "$gte" => ">=",
                "$lt" => "<",
                _ => "<=",
            };
            Some(format!(
                "({type_path} IN {NUMERIC_TYPES} AND TRY_CAST({path} AS DOUBLE) {comparator} {})",
                sql_literal(value)
            ))
        }
        "$in" => Some(in_condition(field, path, value)),
        "$nin" => nin_condition(field, path, value),
        "$exists" => Some(if is_truthy(value) {
            format!("{path} IS NOT NULL")
        } else {
            format!("{path} IS NULL")
        }),
        "$contains" => Some(contains_condition(field, path, value)),
        "$all" => all_condition(field, value),
        "$not" => None,
        _ => return Err(format!("Error: Unsupported operator: {op}")),
    };
    Ok(condition)
}

fn in_condition(field: &str, path: &str, value: &Value) -> String {
    let values = value.as_array().filter(|values| !values.is_empty());
    let Some(values) = values else {
        return "1=0".to_owned();
    };
    let json = raw_json_path(field);
    let strings = values
        .iter()
        .map(js_string)
        .map(|v| sql_literal(&Value::String(v)))
        .collect::<Vec<_>>()
        .join(", ");
    let equality = values
        .iter()
        .map(|v| {
            if is_scalar(v) {
                scalar_equality(field, v)
            } else {
                format!("{path} = {}", sql_literal(v))
            }
        })
        .collect::<Vec<_>>()
        .join(" OR ");
    format!("(list_has_any(TRY_CAST({json} AS VARCHAR[]), [{strings}]) OR ({equality}))")
}

fn nin_condition(field: &str, path: &str, value: &Value) -> Option<String> {
    let values = value.as_array().filter(|values| !values.is_empty())?;
    let equality = values
        .iter()
        .map(|v| {
            if is_scalar(v) {
                scalar_equality(field, v)
            } else {
                format!("{path} = {}", sql_literal(v))
            }
        })
        .collect::<Vec<_>>()
        .join(" OR ");
    Some(format!("({path} IS NOT NULL AND NOT ({equality}))"))
}

fn contains_condition(field: &str, path: &str, value: &Value) -> String {
    if let Some(text) = value.as_str() {
        let pattern = text
            .replace('!', "!!")
            .replace('%', "!%")
            .replace('_', "!_");
        return format!("{path} LIKE '%{}%' ESCAPE '!'", escape(&pattern));
    }
    if let Some(values) = value.as_array() {
        if values.is_empty() {
            return "1=1".to_owned();
        }
        let json = raw_json_path(field);
        let clauses = values
            .iter()
            .map(|v| {
                format!(
                    "list_contains(TRY_CAST({json} AS VARCHAR[]), {})",
                    sql_literal(v)
                )
            })
            .collect::<Vec<_>>()
            .join(" AND ");
        return format!("({clauses})");
    }
    if is_scalar(value) {
        return scalar_equality(field, value);
    }
    format!("{path} = {}", sql_literal(value))
}

fn all_condition(field: &str, value: &Value) -> Option<String> {
    let values = value.as_array()?;
    if values.is_empty() {
        return None;
    }
    let json = raw_json_path(field);
    let clauses = values
        .iter()
        .map(|v| {
            format!(
                "list_contains(TRY_CAST({json} AS VARCHAR[]), {})",
                sql_literal(v)
            )
        })
        .collect::<Vec<_>>()
        .join(" AND ");
    Some(format!("({clauses})"))
}

fn scalar_equality(field: &str, value: &Value) -> String {
    let path = json_path(field);
    let type_path = json_type_path(field);
    match value {
        Value::Bool(boolean) => format!("({type_path} = 'BOOLEAN' AND {path} = '{}')", boolean),
        Value::Number(number) => format!(
            "({type_path} IN {NUMERIC_TYPES} AND TRY_CAST({path} AS DOUBLE) = {})",
            number_string(number)
        ),
        Value::String(text) => format!("({type_path} = 'VARCHAR' AND {path} = '{}')", escape(text)),
        _ => format!("{path} = {}", sql_literal(value)),
    }
}

fn json_path(field: &str) -> String {
    format!(
        "json_extract_string(metadata, '{}')",
        json_path_literal(field)
    )
}

fn json_type_path(field: &str) -> String {
    format!("json_type(metadata, '{}')", json_path_literal(field))
}

fn json_path_literal(field: &str) -> String {
    format!(
        "$.{}",
        field.split('.').map(escape).collect::<Vec<_>>().join(".")
    )
}

fn raw_json_path(field: &str) -> String {
    format!("json_extract(metadata, '$.{}')", escape(field))
}

fn sql_literal(value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_owned(),
        Value::String(text) => format!("'{}'", escape(text)),
        Value::Bool(boolean) => boolean.to_string(),
        Value::Number(number) => number_string(number),
        Value::Array(_) | Value::Object(_) => format!("'{}'", escape(&json_string(value))),
    }
}

fn number_string(number: &Number) -> String {
    number.as_f64().map_or_else(
        || number.to_string(),
        |value| ryu_js::Buffer::new().format(value).to_owned(),
    )
}

fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(boolean) => boolean.to_string(),
        Value::Number(number) => number_string(number),
        Value::String(text) => text.clone(),
        Value::Array(values) => js_array_string(values),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

fn entries(value: &Value) -> Vec<(Cow<'_, str>, &Value)> {
    match value {
        Value::Object(object) => ObjectFields::new(object)
            .map(|(key, value)| (Cow::Borrowed(key), value))
            .collect(),
        Value::Array(values) => values
            .iter()
            .enumerate()
            .map(|(index, value)| (Cow::Owned(index.to_string()), value))
            .collect(),
        _ => Vec::new(),
    }
}

fn string_filter(text: &str) -> Result<String, String> {
    let mut conditions = Vec::new();
    for (index, ch) in text.chars().enumerate() {
        if ch.len_utf16() != 1 {
            return Err(
                "TypeError: filter string contains an unrepresentable UTF-16 entry".to_owned(),
            );
        }
        let mut utf8 = [0; 4];
        let field = index.to_string();
        conditions.push(format!(
            "({} = 'VARCHAR' AND {} = '{}')",
            json_type_path(&field),
            json_path(&field),
            escape(ch.encode_utf8(&mut utf8)),
        ));
    }
    Ok(conditions.join(" AND "))
}

fn js_array_string(values: &[Value]) -> String {
    let mut output = String::new();
    let mut stack = vec![values.iter().enumerate()];
    while let Some(elements) = stack.last_mut() {
        let Some((index, value)) = elements.next() else {
            stack.pop();
            continue;
        };
        if index != 0 {
            output.push(',');
        }
        match value {
            Value::Null => {}
            Value::String(text) => output.push_str(text),
            Value::Array(values) => stack.push(values.iter().enumerate()),
            _ => output.push_str(&js_string(value)),
        }
    }
    output
}

enum JsonJob<'a> {
    Value(&'a Value),
    Array(std::iter::Enumerate<std::slice::Iter<'a, Value>>),
    Object(ObjectFields<'a>, bool),
}

fn json_string(root: &Value) -> String {
    let mut output = String::new();
    let mut stack = vec![JsonJob::Value(root)];
    while let Some(job) = stack.pop() {
        match job {
            JsonJob::Value(Value::Array(values)) => {
                output.push('[');
                stack.push(JsonJob::Array(values.iter().enumerate()));
            }
            JsonJob::Value(Value::Object(fields)) => {
                output.push('{');
                stack.push(JsonJob::Object(ObjectFields::new(fields), true));
            }
            JsonJob::Value(Value::String(text)) => json_quote(&mut output, text),
            JsonJob::Value(value) => output.push_str(&js_string(value)),
            JsonJob::Array(mut entries) => {
                if let Some((index, value)) = entries.next() {
                    if index != 0 {
                        output.push(',');
                    }
                    stack.push(JsonJob::Array(entries));
                    stack.push(JsonJob::Value(value));
                } else {
                    output.push(']');
                }
            }
            JsonJob::Object(mut entries, first) => {
                if let Some((key, value)) = entries.next() {
                    if !first {
                        output.push(',');
                    }
                    json_quote(&mut output, key);
                    output.push(':');
                    stack.push(JsonJob::Object(entries, false));
                    stack.push(JsonJob::Value(value));
                } else {
                    output.push('}');
                }
            }
        }
    }
    output
}

fn json_quote(output: &mut String, text: &str) {
    output.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => output.push_str("\\\\"),
            '"' => output.push_str("\\\""),
            '\u{8}' => output.push_str("\\b"),
            '\t' => output.push_str("\\t"),
            '\n' => output.push_str("\\n"),
            '\u{c}' => output.push_str("\\f"),
            '\r' => output.push_str("\\r"),
            '\0'..='\u{1f}' => output.push_str(&format!("\\u{:04x}", u32::from(ch))),
            _ => output.push(ch),
        }
    }
    output.push('"');
}

fn is_scalar(value: &Value) -> bool {
    value.is_string() || value.is_number() || value.is_boolean()
}

fn is_falsy(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(boolean) => !boolean,
        Value::Number(number) => number.as_f64().is_some_and(|number| number == 0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(_) | Value::Object(_) => false,
    }
}

fn is_truthy(value: &Value) -> bool {
    !is_falsy(value)
}

fn escape(value: &str) -> String {
    value.replace('\'', "''")
}
