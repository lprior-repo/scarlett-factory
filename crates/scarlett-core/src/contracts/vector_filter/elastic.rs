use serde_json::{Map, Number, Value, json};

const SUPPORTED: &[&str] = &[
    "$and", "$or", "$not", "$nor", "$eq", "$ne", "$gt", "$gte", "$lt", "$lte", "$in", "$nin",
    "$all", "$exists", "$regex",
];
const LOGICAL: &[&str] = &["$and", "$or", "$not", "$nor"];
const BASIC: &[&str] = &["$eq", "$ne"];
const NUMERIC: &[&str] = &["$gt", "$gte", "$lt", "$lte"];
const ARRAYS: &[&str] = &["$in", "$nin", "$all"];

pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else { return Ok(None) };
    if is_empty(filter) {
        return Ok(None);
    }
    super::base::validate(filter, SUPPORTED)?;
    run_frames(filter).map(Some)
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(map) => map.is_empty(),
        Value::Array(values) => values.is_empty(),
        _ => false,
    }
}

fn is_operator(key: &str) -> bool {
    key.starts_with('$')
}
fn is_logical(key: &str) -> bool {
    LOGICAL.contains(&key)
}
fn is_numeric(key: &str) -> bool {
    NUMERIC.contains(&key)
}
fn is_string_array(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|items| items.iter().all(Value::is_string))
}

fn js_index(key: &str) -> Option<u32> {
    key.parse::<u32>()
        .ok()
        .filter(|index| *index != u32::MAX && index.to_string() == key)
}

fn ordered_entries(object: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut entries = object.iter().collect::<Vec<_>>();
    entries.sort_by(
        |(left, _), (right, _)| match (js_index(left), js_index(right)) {
            (Some(left), Some(right)) => left.cmp(&right),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        },
    );
    entries
}

fn add_keyword(field: &str, value: &Value) -> String {
    if value.is_string() || is_string_array(value) {
        format!("{field}.keyword")
    } else {
        field.to_owned()
    }
}

fn normalize(value: &Value) -> Value {
    value.as_f64().map_or_else(
        || value.clone(),
        |number| {
            if number == 0.0 && number.is_sign_negative() {
                Value::Number(Number::from(0))
            } else {
                value.clone()
            }
        },
    )
}

fn map(entries: impl IntoIterator<Item = (String, Value)>) -> Value {
    Value::Object(entries.into_iter().collect::<Map<_, _>>())
}
fn field_object(field: &str, value: Value) -> Value {
    map([(field.to_owned(), value)])
}
fn term(field: &str, value: Value) -> Value {
    field_object("term", field_object(field, value))
}
fn terms(field: &str, value: Value) -> Value {
    field_object("terms", field_object(field, value))
}
fn exists(field: &str) -> Value {
    field_object(
        "exists",
        field_object("field", Value::String(field.to_owned())),
    )
}
fn bool_query(key: &str, clauses: Vec<Value>) -> Value {
    field_object("bool", field_object(key, Value::Array(clauses)))
}
fn bool_with_min_should(clauses: Vec<Value>) -> Value {
    field_object(
        "bool",
        map([
            ("should".to_owned(), Value::Array(clauses)),
            ("minimum_should_match".to_owned(), json!(1)),
        ]),
    )
}
fn match_all() -> Value {
    json!({"match_all":{}})
}
fn no_matches() -> Value {
    bool_query("must_not", vec![match_all()])
}

enum Job<'a> {
    Node(&'a Value),
    Field(String, &'a Value),
    Nested(String, Vec<(&'a str, &'a Value)>),
    Logical(&'a str, &'a Value),
    Conditions(String, Vec<(&'a str, &'a Value)>),
    Operator(&'a str, &'a Value, Option<String>),
    Leaf(String, &'a Value),
    Finish(Finish<'a>),
}

enum Finish<'a> {
    Node(usize, usize),
    Nested(usize),
    Logical(&'a str, bool, usize),
    Conditions(usize),
    Negate,
}

fn schedule<'a>(jobs: &mut Vec<Job<'a>>, finish: Finish<'a>, children: Vec<Job<'a>>) {
    jobs.push(Job::Finish(finish));
    jobs.extend(children.into_iter().rev());
}

fn run_frames(root: &Value) -> Result<Value, String> {
    let mut jobs = vec![Job::Node(root)];
    let mut results = Vec::new();
    while let Some(job) = jobs.pop() {
        match job {
            Job::Node(node) => {
                if !node.is_object() {
                    results.push(node.clone());
                    continue;
                }
                let object = node
                    .as_object()
                    .ok_or_else(|| "expected object".to_owned())?;
                let (logical, fields): (Vec<_>, Vec<_>) = ordered_entries(object)
                    .into_iter()
                    .partition(|(key, _)| is_logical(key));
                if logical.len() == 1 && fields.is_empty() {
                    let (operator, value) = logical
                        .first()
                        .ok_or_else(|| "invalid logical operator".to_owned())?;
                    if !value.is_array() && !value.is_object() && !value.is_null() {
                        return Err(format!(
                            "Invalid logical operator structure: {operator} must have an array or object value"
                        ));
                    }
                    jobs.push(Job::Logical(operator, value));
                    continue;
                }
                let logical_count = logical.len();
                let field_count = fields.len();
                let children = fields
                    .into_iter()
                    .map(|(key, value)| Job::Field(key.clone(), value))
                    .chain(
                        logical
                            .into_iter()
                            .map(|(operator, value)| Job::Operator(operator, value, None)),
                    )
                    .collect();
                schedule(
                    &mut jobs,
                    Finish::Node(logical_count, field_count),
                    children,
                );
            }
            Job::Field(field, value) => {
                let full_field = format!("metadata.{field}");
                match value.as_object() {
                    Some(object) if object.keys().any(|key| is_operator(key)) => {
                        jobs.push(Job::Conditions(
                            full_field,
                            ordered_entries(object)
                                .into_iter()
                                .map(|(k, v)| (k.as_str(), v))
                                .collect(),
                        ));
                    }
                    Some(object) => jobs.push(Job::Nested(
                        full_field,
                        ordered_entries(object)
                            .into_iter()
                            .map(|(k, v)| (k.as_str(), v))
                            .collect(),
                    )),
                    None if value.is_array() => {
                        results.push(terms(&add_keyword(&full_field, value), value.clone()))
                    }
                    None => results.push(term(&add_keyword(&full_field, value), value.clone())),
                }
            }
            Job::Nested(field, entries) => {
                let mut children = Vec::with_capacity(entries.len());
                for (subfield, subvalue) in entries {
                    let full_field = format!("{field}.{subfield}");
                    if is_operator(subfield) {
                        children.push(Job::Operator(subfield, subvalue, Some(field.clone())));
                    } else if let Some(object) = subvalue.as_object() {
                        let nested = ordered_entries(object)
                            .into_iter()
                            .map(|(k, v)| (k.as_str(), v))
                            .collect();
                        if object.keys().any(|key| is_operator(key)) {
                            children.push(Job::Conditions(full_field, nested));
                        } else {
                            children.push(Job::Nested(full_field, nested));
                        }
                    } else {
                        children.push(Job::Leaf(full_field, subvalue));
                    }
                }
                schedule(&mut jobs, Finish::Nested(children.len()), children);
            }
            Job::Logical(operator, value) => {
                let values: Vec<_> = value
                    .as_array()
                    .map_or_else(|| vec![value], |items| items.iter().collect());
                let count = values.len();
                let empty = count == 0;
                schedule(
                    &mut jobs,
                    Finish::Logical(operator, empty, count),
                    values.into_iter().map(Job::Node).collect(),
                );
            }
            Job::Conditions(field, entries) => {
                if !entries.is_empty() && entries.iter().all(|(operator, _)| is_numeric(operator)) {
                    let range = entries.into_iter().map(|(op, value)| {
                        (op.trim_start_matches('$').to_owned(), normalize(value))
                    });
                    results.push(field_object("range", field_object(&field, map(range))));
                    continue;
                }
                let children = entries
                    .into_iter()
                    .map(|(operator, value)| {
                        if is_operator(operator) {
                            Job::Operator(operator, value, Some(field.clone()))
                        } else {
                            Job::Leaf(format!("{field}.{operator}"), value)
                        }
                    })
                    .collect::<Vec<_>>();
                let count = children.len();
                schedule(&mut jobs, Finish::Conditions(count), children);
            }
            Job::Operator(operator, value, field) => {
                if !SUPPORTED.contains(&operator) {
                    return Err(format!("Unsupported operator: {operator}"));
                }
                if operator == "$not"
                    && let Some(field) = field.as_deref()
                {
                    if value.is_null()
                        || value
                            .as_object()
                            .and_then(|o| o.get("$eq"))
                            .is_some_and(Value::is_null)
                    {
                        results.push(exists(field));
                        continue;
                    }
                    if value
                        .as_object()
                        .and_then(|o| o.get("$ne"))
                        .is_some_and(Value::is_null)
                    {
                        results.push(bool_query("must_not", vec![exists(field)]));
                        continue;
                    }
                    if let Some(object) = value.as_object()
                        && !object.is_empty()
                        && object.keys().all(|key| is_operator(key))
                    {
                        let entries = ordered_entries(object)
                            .into_iter()
                            .map(|(k, v)| (k.as_str(), v))
                            .collect();
                        schedule(
                            &mut jobs,
                            Finish::Negate,
                            vec![Job::Conditions(field.to_owned(), entries)],
                        );
                        continue;
                    }
                }
                if is_logical(operator) {
                    jobs.push(Job::Logical(operator, value));
                } else if let Some(field) = field {
                    results.push(translate_field_operator(&field, operator, value)?);
                } else {
                    results.push(value.clone());
                }
            }
            Job::Leaf(field, value) => {
                results.push(term(&add_keyword(&field, value), value.clone()))
            }
            Job::Finish(finish) => finish_frame(finish, &mut results)?,
        }
    }
    results.pop().ok_or_else(|| "missing condition".to_owned())
}

fn finish_frame(finish: Finish<'_>, results: &mut Vec<Value>) -> Result<(), String> {
    match finish {
        Finish::Node(logical_count, field_count) => {
            let mut values = take_results(results, logical_count + field_count)?;
            let fields = values.drain(..field_count).collect::<Vec<_>>();
            values.extend(fields);
            if logical_count > 0 || field_count > 1 {
                results.push(bool_query("must", values));
            } else if let Some(value) = values.into_iter().next() {
                results.push(value);
            } else {
                results.push(match_all());
            }
        }
        Finish::Nested(count) => {
            let clauses = take_results(results, count)?;
            results.push(bool_query("must", clauses));
        }
        Finish::Logical(operator, empty, count) => {
            let clauses = take_results(results, count)?;
            results.push(match operator {
                "$and" if empty => match_all(),
                "$and" => bool_query("must", clauses),
                "$or" if empty => no_matches(),
                "$or" => bool_with_min_should(clauses),
                "$not" | "$nor" => bool_query("must_not", clauses),
                _ => Value::Null,
            });
        }
        Finish::Conditions(count) => {
            let values = take_results(results, count)?;
            if values.len() == 1 {
                results.push(
                    values
                        .into_iter()
                        .next()
                        .ok_or_else(|| "missing condition".to_owned())?,
                );
            } else {
                results.push(bool_query("must", values));
            }
        }
        Finish::Negate => {
            let condition = results
                .pop()
                .ok_or_else(|| "missing condition".to_owned())?;
            results.push(bool_query("must_not", vec![condition]));
        }
    }
    Ok(())
}

fn take_results(results: &mut Vec<Value>, count: usize) -> Result<Vec<Value>, String> {
    let start = results
        .len()
        .checked_sub(count)
        .ok_or_else(|| "missing condition".to_owned())?;
    Ok(results.drain(start..).collect())
}

fn translate_field_operator(field: &str, operator: &str, value: &Value) -> Result<Value, String> {
    if BASIC.contains(&operator) {
        if value.is_null() && operator == "$eq" {
            return Ok(bool_query("must_not", vec![exists(field)]));
        }
        if value.is_null() && operator == "$ne" {
            return Ok(exists(field));
        }
        let field = add_keyword(field, value);
        let comparison = normalize(value);
        return if operator == "$ne" {
            Ok(bool_query("must_not", vec![term(&field, comparison)]))
        } else {
            Ok(term(&field, comparison))
        };
    }
    if is_numeric(operator) {
        let range_key = operator
            .strip_prefix('$')
            .ok_or_else(|| "invalid range operator".to_owned())?;
        return Ok(field_object(
            "range",
            field_object(field, field_object(range_key, normalize(value))),
        ));
    }
    if ARRAYS.contains(&operator) {
        let Some(items) = value.as_array() else {
            return Err(format!(
                "Invalid array operator value: {operator} requires an array value"
            ));
        };
        let normalized = Value::Array(items.iter().map(normalize).collect());
        let field = add_keyword(field, value);
        return match operator {
            "$in" => Ok(terms(&field, normalized)),
            "$nin" if items.is_empty() => Ok(match_all()),
            "$nin" => Ok(bool_query("must_not", vec![terms(&field, normalized)])),
            "$all" if items.is_empty() => Ok(no_matches()),
            "$all" => Ok(bool_query(
                "must",
                items
                    .iter()
                    .map(|item| term(&field, normalize(item)))
                    .collect(),
            )),
            _ => Ok(terms(&field, normalized)),
        };
    }
    if operator == "$exists" {
        return Ok(if truthy(value) {
            exists(field)
        } else {
            bool_query("must_not", vec![exists(field)])
        });
    }
    if operator == "$regex" {
        return translate_regex(field, value);
    }
    let field = add_keyword(field, value);
    Ok(term(&field, value.clone()))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number
            .as_f64()
            .is_some_and(|value| value != 0.0 && !value.is_nan()),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn js_string(value: &Value) -> Result<String, String> {
    let mut output = String::new();
    let mut stack = vec![StringFrame::Value(value)];
    while let Some(frame) = stack.pop() {
        match frame {
            StringFrame::Value(Value::Null) => {
                return Err(
                    "TypeError: Cannot read properties of null (reading 'toString')".to_owned(),
                );
            }
            StringFrame::Value(Value::String(value)) => output.push_str(value),
            StringFrame::Value(Value::Bool(value)) => output.push_str(&value.to_string()),
            StringFrame::Value(Value::Number(value)) => output.push_str(&value.to_string()),
            StringFrame::Value(Value::Object(_)) => output.push_str("[object Object]"),
            StringFrame::Value(Value::Array(values)) => stack.push(StringFrame::Array(values, 0)),
            StringFrame::Array(values, index) if index < values.len() => {
                if index > 0 {
                    output.push(',');
                }
                stack.push(StringFrame::Array(values, index + 1));
                match values.get(index) {
                    Some(Value::Null) => {}
                    Some(value) => stack.push(StringFrame::Value(value)),
                    None => return Err("invalid array frame".to_owned()),
                }
            }
            StringFrame::Array(_, _) => {}
        }
    }
    Ok(output)
}

enum StringFrame<'a> {
    Value(&'a Value),
    Array(&'a [Value], usize),
}

fn translate_regex(field: &str, value: &Value) -> Result<Value, String> {
    let pattern = js_string(value)?;
    let starts = pattern.starts_with('^');
    let ends = pattern.ends_with('$');
    if !starts && !ends {
        return Ok(field_object(
            "regexp",
            field_object(field, field_object("value", Value::String(pattern))),
        ));
    }
    let stripped = pattern
        .strip_prefix('^')
        .map_or(pattern.as_str(), |remainder| remainder);
    let stripped = if ends {
        stripped
            .strip_suffix('$')
            .map_or(stripped, |remainder| remainder)
    } else {
        stripped
    };
    let escaped = stripped
        .replace('\\', "\\\\")
        .replace('*', "\\*")
        .replace('?', "\\?");
    let wildcard = format!(
        "{}{escaped}{}",
        if starts { "" } else { "*" },
        if ends { "" } else { "*" }
    );
    Ok(field_object(
        "wildcard",
        field_object(field, field_object("value", Value::String(wildcard))),
    ))
}
