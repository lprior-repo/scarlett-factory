use ryu_js::Buffer as JsNumberBuffer;
use serde_json::Value;

use super::base::{ObjectFields, array_index};

const UNSUPPORTED_NULL: &str =
    "Filtering for null/undefined values is not supported by Upstash Vector";
const EMPTY_FALSE: &str = "(HAS FIELD empty AND HAS NOT FIELD empty)";
const EMPTY_TRUE: &str = "(HAS FIELD empty OR HAS NOT FIELD empty)";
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
    "$in",
    "$nin",
    "$all",
    "$exists",
    "$regex",
    "$contains",
];

/// Translates the Upstash vector filter into its string query representation.
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else {
        return Ok(None);
    };
    if is_empty(filter) {
        return Ok(None);
    }
    super::base::validate(filter, SUPPORTED)?;
    run(Expr::Node(filter, String::new())).map(|text| Some(Value::String(text)))
}

enum Expr<'a> {
    Node(&'a Value, String),
    Not(&'a Value, String),
    NegateField(&'a Value, String),
    Operator(String, &'a Value, String),
    NegateOperator(String, &'a Value, String),
    Compare(String, &'a Value),
}

enum Frame<'a> {
    Eval(Expr<'a>),
    Join {
        count: usize,
        operator: &'static str,
        always_wrap: bool,
        empty: &'static str,
    },
}

fn run(root: Expr<'_>) -> Result<String, String> {
    let mut frames = vec![Frame::Eval(root)];
    let mut results = Vec::new();
    while let Some(frame) = frames.pop() {
        match frame {
            Frame::Join {
                count,
                operator,
                always_wrap,
                empty,
            } => {
                if count == 0 {
                    results.push(empty.to_owned());
                    continue;
                }
                let start = results
                    .len()
                    .checked_sub(count)
                    .ok_or_else(|| error("Invalid filter translation state"))?;
                let parts = results.split_off(start);
                results.push(join_parts(&parts, operator, always_wrap));
            }
            Frame::Eval(expr) => expand(expr, &mut frames, &mut results)?,
        }
    }
    match results.pop() {
        Some(result) if results.is_empty() => Ok(result),
        _ => Err(error("Invalid filter translation state")),
    }
}

fn expand<'a>(
    expr: Expr<'a>,
    frames: &mut Vec<Frame<'a>>,
    results: &mut Vec<String>,
) -> Result<(), String> {
    match expr {
        Expr::Node(node, path) => expand_node(node, &path, frames, results),
        Expr::Not(value, path) => expand_not(value, &path, frames, results),
        Expr::NegateField(value, path) => expand_negate_field(value, &path, frames, results),
        Expr::Operator(operator, value, path) => {
            expand_operator(&operator, value, &path, frames, results)
        }
        Expr::NegateOperator(operator, value, path) => {
            expand_negate_operator(&operator, value, &path, frames, results)
        }
        Expr::Compare(path, value) => {
            results.push(format_comparison(&path, "=", value)?);
            Ok(())
        }
    }
}

fn expand_node<'a>(
    node: &'a Value,
    path: &str,
    frames: &mut Vec<Frame<'a>>,
    results: &mut Vec<String>,
) -> Result<(), String> {
    if node.is_null() {
        return Err(error(UNSUPPORTED_NULL));
    }
    if is_primitive(node) {
        frames.push(Frame::Eval(Expr::Compare(path.to_owned(), node)));
        return Ok(());
    }
    if let Some(values) = node.as_array() {
        results.push(if values.is_empty() {
            EMPTY_FALSE.to_owned()
        } else {
            format!("{} IN ({})", path_expression(path)?, format_array(values)?)
        });
        return Ok(());
    }
    let entries = object_entries(node);
    let mut children = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        if key.starts_with('$') {
            children.push(Expr::Operator(key, value, path.to_owned()));
        } else if value.is_object() || value.is_array() {
            children.push(Expr::Node(value, join_path(path, &key)?));
        } else {
            children.push(Expr::Compare(join_path(path, &key)?, value));
        }
    }
    schedule(children, "AND", false, "", frames);
    Ok(())
}

fn expand_not<'a>(
    value: &'a Value,
    path: &str,
    frames: &mut Vec<Frame<'a>>,
    results: &mut Vec<String>,
) -> Result<(), String> {
    if !value.is_object() && !value.is_array() {
        results.push(format!(
            "{} != {}",
            path_expression(path)?,
            format_value(value)?
        ));
        return Ok(());
    }
    let entries = object_entries(value);
    let mut children = Vec::with_capacity(entries.len());
    for (key, child) in entries {
        if key.starts_with('$') {
            children.push(Expr::NegateOperator(key, child, path.to_owned()));
        } else {
            children.push(Expr::NegateField(child, join_path(path, &key)?));
        }
    }
    schedule(children, "OR", false, "", frames);
    Ok(())
}

fn expand_negate_field<'a>(
    value: &'a Value,
    field: &str,
    frames: &mut Vec<Frame<'a>>,
    results: &mut Vec<String>,
) -> Result<(), String> {
    if let Some(items) = value.as_array() {
        results.push(if items.is_empty() {
            EMPTY_TRUE.to_owned()
        } else {
            format!(
                "{} NOT IN ({})",
                path_expression(field)?,
                format_array(items)?
            )
        });
        return Ok(());
    }
    if value.is_object() && !value.as_object().is_some_and(serde_json::Map::is_empty) {
        let entries = object_entries(value);
        let mut children = Vec::with_capacity(entries.len());
        for (key, child) in entries {
            if key.starts_with('$') {
                children.push(Expr::NegateOperator(key, child, field.to_owned()));
            } else {
                children.push(Expr::NegateField(child, join_path(field, &key)?));
            }
        }
        schedule(children, "OR", false, "", frames);
        return Ok(());
    }
    results.push(format!(
        "{} != {}",
        path_expression(field)?,
        format_value(value)?
    ));
    Ok(())
}

fn expand_operator<'a>(
    operator: &str,
    value: &'a Value,
    path: &str,
    frames: &mut Vec<Frame<'a>>,
    results: &mut Vec<String>,
) -> Result<(), String> {
    let comparison = match operator {
        "$eq" => Some("="),
        "$ne" => Some("!="),
        "$gt" => Some(">"),
        "$gte" => Some(">="),
        "$lt" => Some("<"),
        "$lte" => Some("<="),
        _ => None,
    };
    if let Some(op) = comparison {
        results.push(format_comparison(path, op, value)?);
        return Ok(());
    }
    match operator {
        "$in" => results.push(match value.as_array() {
            Some(values) if !values.is_empty() => {
                format!("{} IN ({})", path_expression(path)?, format_array(values)?)
            }
            _ => EMPTY_FALSE.to_owned(),
        }),
        "$nin" => results.push(format!(
            "{} NOT IN ({})",
            path_expression(path)?,
            format_array(as_array(value)?)?
        )),
        "$contains" => results.push(format!(
            "{} CONTAINS {}",
            path_expression(path)?,
            format_value(value)?
        )),
        "$regex" => results.push(format!(
            "{} GLOB {}",
            path_expression(path)?,
            format_value(value)?
        )),
        "$exists" => results.push(if js_truthy(value) {
            format!("HAS FIELD {}", path_expression(path)?)
        } else {
            format!("HAS NOT FIELD {}", path_expression(path)?)
        }),
        "$and" | "$or" => {
            let empty = if operator == "$and" {
                EMPTY_TRUE
            } else {
                EMPTY_FALSE
            };
            let Some(conditions) = value.as_array() else {
                results.push(empty.to_owned());
                return Ok(());
            };
            let children = conditions
                .iter()
                .map(|condition| Expr::Node(condition, String::new()))
                .collect();
            schedule(
                children,
                if operator == "$and" { "AND" } else { "OR" },
                true,
                empty,
                frames,
            );
        }
        "$not" => frames.push(Frame::Eval(Expr::Not(value, path.to_owned()))),
        "$nor" => {
            let conditions =
                as_array(value).map_err(|_| type_error("val.map is not a function"))?;
            let children = conditions
                .iter()
                .map(|condition| Expr::Not(condition, String::new()))
                .collect();
            schedule(children, "AND", true, EMPTY_TRUE, frames);
        }
        "$all" => {
            let values = as_array(value).map_err(|_| type_error("value.map is not a function"))?;
            let children = values
                .iter()
                .map(|item| Expr::Operator("$contains".to_owned(), item, path.to_owned()))
                .collect();
            schedule(children, "AND", true, EMPTY_TRUE, frames);
        }
        _ => return Err(error(&format!("Unsupported operator: {operator}"))),
    }
    Ok(())
}

fn expand_negate_operator<'a>(
    operator: &str,
    value: &'a Value,
    path: &str,
    frames: &mut Vec<Frame<'a>>,
    results: &mut Vec<String>,
) -> Result<(), String> {
    let comparison = match operator {
        "$lt" => Some(">="),
        "$lte" => Some(">"),
        "$gt" => Some("<="),
        "$gte" => Some("<"),
        "$ne" => Some("="),
        "$eq" => Some("!="),
        _ => None,
    };
    if let Some(op) = comparison {
        results.push(format_comparison(path, op, value)?);
        return Ok(());
    }
    match operator {
        "$contains" => results.push(format!(
            "{} NOT CONTAINS {}",
            path_expression(path)?,
            format_value(value)?
        )),
        "$regex" => results.push(format!(
            "{} NOT GLOB {}",
            path_expression(path)?,
            format_value(value)?
        )),
        "$in" => results.push(format!(
            "{} NOT IN ({})",
            path_expression(path)?,
            format_array(as_array(value)?)?
        )),
        "$nin" => results.push(format!(
            "{} IN ({})",
            path_expression(path)?,
            format_array(as_array(value)?)?
        )),
        "$exists" => results.push(if js_truthy(value) {
            format!("HAS NOT FIELD {}", path_expression(path)?)
        } else {
            format!("HAS FIELD {}", path_expression(path)?)
        }),
        "$all" => {
            let values = as_array(value).map_err(|_| type_error("val.map is not a function"))?;
            if values.is_empty() {
                results.push(EMPTY_FALSE.to_owned());
            } else {
                let field = path_expression(path)?;
                let parts = values
                    .iter()
                    .map(|item| {
                        format_value(item).map(|literal| format!("{field} NOT CONTAINS {literal}"))
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                results.push(join_parts(&parts, "OR", false));
            }
        }
        "$and" | "$or" => {
            let conditions =
                as_array(value).map_err(|_| type_error("val.map is not a function"))?;
            let join = if operator == "$and" { "OR" } else { "AND" };
            let empty = if join == "OR" {
                EMPTY_FALSE
            } else {
                EMPTY_TRUE
            };
            let children = conditions
                .iter()
                .map(|condition| Expr::Not(condition, path.to_owned()))
                .collect();
            schedule(children, join, true, empty, frames);
        }
        "$nor" => {
            let conditions =
                as_array(value).map_err(|_| type_error("val.map is not a function"))?;
            let children = conditions
                .iter()
                .map(|condition| Expr::Node(condition, path.to_owned()))
                .collect();
            schedule(children, "OR", true, EMPTY_FALSE, frames);
        }
        _ => return Err(error(&format!("Unsupported operator in NOT: {operator}"))),
    }
    Ok(())
}

fn schedule<'a>(
    children: Vec<Expr<'a>>,
    operator: &'static str,
    always_wrap: bool,
    empty: &'static str,
    frames: &mut Vec<Frame<'a>>,
) {
    let count = children.len();
    frames.push(Frame::Join {
        count,
        operator,
        always_wrap,
        empty,
    });
    for child in children.into_iter().rev() {
        frames.push(Frame::Eval(child));
    }
}

fn join_parts(parts: &[String], operator: &str, always_wrap: bool) -> String {
    if parts.is_empty() {
        return String::new();
    }
    if parts.len() == 1 && !always_wrap {
        return parts[0].clone();
    }
    format!("({})", parts.join(&format!(" {operator} ")))
}

fn format_comparison(path: &str, operator: &str, value: &Value) -> Result<String, String> {
    Ok(format!(
        "{} {operator} {}",
        path_expression(path)?,
        format_value(value)?
    ))
}

fn path_expression(path: &str) -> Result<&str, String> {
    if path.is_empty() {
        return Ok(path);
    }
    if path.split('.').all(is_safe_identifier) {
        Ok(path)
    } else {
        Err(error("Invalid Upstash field path"))
    }
}

fn is_safe_identifier(segment: &str) -> bool {
    if array_index(segment).is_some() {
        return true;
    }
    let mut chars = segment.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first == '_' || first.is_ascii_alphabetic())
        && chars.all(|character| character == '_' || character.is_ascii_alphanumeric())
}

fn format_array(values: &[Value]) -> Result<String, String> {
    values
        .iter()
        .map(format_value)
        .collect::<Result<Vec<_>, _>>()
        .map(|formatted| formatted.join(", "))
}

fn format_value(value: &Value) -> Result<String, String> {
    match value {
        Value::Null => Err(error(UNSUPPORTED_NULL)),
        Value::String(text) => format_string(text),
        Value::Number(number) => Ok(number_string(number)),
        Value::Bool(boolean) => Ok(boolean.to_string()),
        Value::Object(_) => format_string("[object Object]"),
        Value::Array(items) => format_string(&array_string(items)),
    }
}

fn format_string(text: &str) -> Result<String, String> {
    if text.chars().any(char::is_control) {
        return Err(error(
            "Control characters are not supported in Upstash filter literals",
        ));
    }
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut literal = String::with_capacity(text.len() + 2);
    literal.push(quote);
    for character in text.chars() {
        if character == '\\' || character == quote {
            literal.push('\\');
        }
        literal.push(character);
    }
    literal.push(quote);
    Ok(literal)
}

fn number_string(number: &serde_json::Number) -> String {
    let Some(value) = number.as_f64() else {
        return number.to_string();
    };
    if value == 0.0 {
        return "0".to_owned();
    }
    let magnitude = value.abs();
    let mut buffer = JsNumberBuffer::new();
    // Number.toFixed switches to exponential notation here; do not trim the exponent's digits.
    if !(1e-6..=1e6).contains(&magnitude) && magnitude < 1e21 {
        return buffer
            .format_to_fixed(value, 20)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned();
    }
    buffer.format(value).to_owned()
}

struct ArrayFrame<'a> {
    items: &'a [Value],
    next: usize,
}

fn array_string(items: &[Value]) -> String {
    let mut frames = vec![ArrayFrame { items, next: 0 }];
    let mut output = String::new();
    while let Some(frame) = frames.last_mut() {
        if frame.next == frame.items.len() {
            frames.pop();
            continue;
        }
        if frame.next > 0 {
            output.push(',');
        }
        let item = frame.items.get(frame.next);
        frame.next += 1;
        if let Some(item) = item {
            match item {
                Value::Null => {}
                Value::Bool(boolean) => output.push_str(&boolean.to_string()),
                Value::Number(number) => {
                    if let Some(number) = number.as_f64() {
                        output.push_str(JsNumberBuffer::new().format(number));
                    } else {
                        output.push_str(&number.to_string());
                    }
                }
                Value::String(text) => output.push_str(text),
                Value::Object(_) => output.push_str("[object Object]"),
                Value::Array(nested) => frames.push(ArrayFrame {
                    items: nested,
                    next: 0,
                }),
            }
        }
    }
    output
}

fn object_entries(value: &Value) -> Vec<(String, &Value)> {
    match value {
        Value::Object(object) => ObjectFields::new(object)
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
        Value::Array(array) => array
            .iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value))
            .collect(),
        _ => Vec::new(),
    }
}

fn is_empty(value: &Value) -> bool {
    value.is_null()
        || value.as_object().is_some_and(serde_json::Map::is_empty)
        || value.as_array().is_some_and(Vec::is_empty)
}

fn is_primitive(value: &Value) -> bool {
    value.is_string() || value.is_number() || value.is_boolean() || value.is_null()
}

fn as_array(value: &Value) -> Result<&[Value], String> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| type_error("value.map is not a function"))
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

fn join_path(path: &str, key: &str) -> Result<String, String> {
    if key.is_empty() {
        return Err(error("Invalid Upstash field path"));
    }
    let key = path_expression(key)?;
    Ok(if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    })
}
fn error(message: &str) -> String {
    format!("Error: {message}")
}
fn type_error(message: &str) -> String {
    format!("TypeError: {message}")
}
