use serde_json::Value;

use super::base::ObjectFields;

/// Translate Lance vector-filter JSON into the SQL expression produced upstream.
/// JSON `null` and an absent argument both return the source's empty-filter result.
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let empty = match input {
        None | Some(Value::Null | Value::Bool(false)) => true,
        Some(Value::String(text)) => text.is_empty(),
        Some(Value::Number(number)) => number.as_f64() == Some(0.0),
        Some(Value::Array(array)) => array.is_empty(),
        Some(Value::Object(object)) => object.is_empty(),
        Some(_) => false,
    };
    let rendered = match input {
        None => String::new(),
        Some(_) if empty => String::new(),
        Some(value) => render_filter(value)?,
    };
    Ok(Some(Value::String(rendered)))
}

struct PathNode {
    parent: Option<usize>,
    segment: String,
}

enum Work<'a> {
    Filter(&'a Value),
    Logical(String, &'a Value),
    LogicalCondition(String, &'a Value),
    Nested(usize, &'a Value),
    Field(usize, &'a Value),
    Operators(usize, &'a Value),
    Literal(String),
    Join(usize, &'static str),
    Wrap,
}

fn render_filter(value: &Value) -> Result<String, String> {
    let mut work = vec![Work::Filter(value)];
    let mut results = Vec::new();
    let mut paths = Vec::new();
    while let Some(item) = work.pop() {
        match item {
            Work::Filter(filter) => schedule_filter(filter, &mut work, &mut paths)?,
            Work::Logical(operator, conditions) => {
                schedule_logical(&operator, conditions, &mut work)?;
            }
            Work::LogicalCondition(operator, condition) => {
                schedule_logical_condition(&operator, condition, &mut work)?;
            }
            Work::Nested(path, nested) => {
                schedule_nested(path, nested, &mut work, &mut paths)?;
            }
            Work::Field(path, field_value) => {
                schedule_field(path, field_value, &mut work, &paths, &mut results)?;
            }
            Work::Operators(path, operators) => {
                results.push(render_operators(path, operators, &paths)?);
            }
            Work::Literal(value) => results.push(value),
            Work::Join(count, separator) => join_results(&mut results, count, separator)?,
            Work::Wrap => {
                let result = results.pop().ok_or_else(invalid_result_stack)?;
                results.push(format!("({result})"));
            }
        }
    }
    if results.len() != 1 {
        return Err(invalid_result_stack());
    }
    results.pop().ok_or_else(invalid_result_stack)
}

fn schedule_filter<'a>(
    filter: &'a Value,
    work: &mut Vec<Work<'a>>,
    paths: &mut Vec<PathNode>,
) -> Result<(), String> {
    let items = entries(filter);
    if let [(operator, value)] = items.as_slice()
        && is_operator(operator)
    {
        if matches!(operator.as_str(), "$and" | "$or") {
            work.push(Work::Logical(operator.clone(), value));
            return Ok(());
        }
        if is_logical(operator) {
            return Err(error(format!("Unsupported operator: {operator}")));
        }
        return Err(error(format!("Invalid top-level operator: {operator}")));
    }
    for (key, _) in &items {
        if key.contains('.') && !normal_nested_field(key) {
            return Err(error(format!(
                "Field names containing periods (.) are not supported: {key}"
            )));
        }
    }
    let children = items
        .into_iter()
        .map(|(key, child)| {
            let path = add_path(paths, None, key);
            if is_nested_object(child) {
                Work::Nested(path, child)
            } else {
                Work::Field(path, child)
            }
        })
        .collect();
    schedule_join(work, children, " AND ");
    Ok(())
}

fn schedule_logical<'a>(
    operator: &str,
    conditions: &'a Value,
    work: &mut Vec<Work<'a>>,
) -> Result<(), String> {
    let conditions = conditions.as_array().ok_or_else(|| {
        error(format!(
            "Logical operator {operator} must have an array value"
        ))
    })?;
    if conditions.is_empty() {
        work.push(Work::Literal(
            if operator == "$and" { "true" } else { "false" }.to_owned(),
        ));
        return Ok(());
    }
    let children = conditions
        .iter()
        .map(|condition| Work::LogicalCondition(operator.to_owned(), condition))
        .collect();
    let separator = if operator == "$and" { " AND " } else { " OR " };
    schedule_join(work, children, separator);
    Ok(())
}

fn schedule_logical_condition<'a>(
    operator: &str,
    condition: &'a Value,
    work: &mut Vec<Work<'a>>,
) -> Result<(), String> {
    if !condition.is_object() && !condition.is_array() {
        return Err(error(format!(
            "Logical operators must contain field conditions, not direct operators: {operator}"
        )));
    }
    let items = entries(condition);
    if items.len() == 1 && items.first().is_some_and(|(key, _)| is_operator(key)) {
        let (key, value) = items.first().ok_or_else(invalid_result_stack)?;
        if is_logical(key) {
            work.push(Work::Wrap);
            work.push(Work::Logical(key.clone(), value));
            return Ok(());
        }
        return Err(error(format!("Unsupported operator: {key}")));
    }
    if items.len() > 1 {
        work.push(Work::Wrap);
    }
    work.push(Work::Filter(condition));
    Ok(())
}

fn schedule_nested<'a>(
    path: usize,
    nested: &'a Value,
    work: &mut Vec<Work<'a>>,
    paths: &mut Vec<PathNode>,
) -> Result<(), String> {
    let items = entries(nested);
    if items.is_empty() {
        let field = path_text(paths, path)?;
        work.push(Work::Literal(format!("{} = {{}}", escape_field(&field)?)));
        return Ok(());
    }
    if items.iter().all(|(key, _)| is_operator(key)) {
        work.push(Work::Operators(path, nested));
        return Ok(());
    }
    let children = items
        .into_iter()
        .map(|(key, child)| {
            let nested_path = add_path(paths, Some(path), key);
            if is_nested_object(child) {
                Work::Nested(nested_path, child)
            } else {
                Work::Field(nested_path, child)
            }
        })
        .collect();
    schedule_join(work, children, " AND ");
    Ok(())
}

fn schedule_field<'a>(
    path: usize,
    value: &'a Value,
    work: &mut Vec<Work<'a>>,
    paths: &[PathNode],
    results: &mut Vec<String>,
) -> Result<(), String> {
    let field = path_text(paths, path)?;
    if field.contains('.') && !normal_nested_field(&field) {
        return Err(error(format!(
            "Field names containing periods (.) are not supported: {field}"
        )));
    }
    let escaped = escape_field(&field)?;
    match value {
        Value::Null => results.push(format!("{escaped} IS NULL")),
        Value::Array(values) => {
            if values.is_empty() {
                results.push("false".to_owned());
            } else {
                results.push(format!("{escaped} IN ({})", format_values(values)?));
            }
        }
        Value::Object(object)
            if !object.is_empty() && object.keys().any(|key| is_operator(key)) =>
        {
            work.push(Work::Operators(path, value));
        }
        _ => results.push(format!("{escaped} = {}", format_value(value)?)),
    }
    Ok(())
}

fn render_operators(path: usize, operators: &Value, paths: &[PathNode]) -> Result<String, String> {
    let field = path_text(paths, path)?;
    let items = entries(operators);
    if let Some((operator, _)) = items.iter().find(|(operator, _)| is_logical(operator)) {
        return Err(error(format!(
            "Unsupported operator: {operator} cannot be used at field level"
        )));
    }
    let escaped = escape_field(&field)?;
    items
        .iter()
        .map(|(operator, value)| render_operator(&field, &escaped, operator, value))
        .collect::<Result<Vec<_>, _>>()
        .map(|parts| parts.join(" AND "))
}

fn render_operator(
    field: &str,
    escaped: &str,
    operator: &str,
    value: &Value,
) -> Result<String, String> {
    if !is_field_operator(operator) && !is_custom_operator(operator) {
        return Err(error(format!("Unsupported operator: {operator}")));
    }
    let rendered = match operator {
        "$eq" if value.is_null() => format!("{escaped} IS NULL"),
        "$eq" => format!("{escaped} = {}", format_value(value)?),
        "$ne" if value.is_null() => format!("{escaped} IS NOT NULL"),
        "$ne" => format!("{escaped} != {}", format_value(value)?),
        "$gt" => format!("{escaped} > {}", format_value(value)?),
        "$gte" => format!("{escaped} >= {}", format_value(value)?),
        "$lt" => format!("{escaped} < {}", format_value(value)?),
        "$lte" => format!("{escaped} <= {}", format_value(value)?),
        "$in" => {
            let values = value.as_array().ok_or_else(|| {
                error(format!(
                    "$in operator requires array value for field: {field}"
                ))
            })?;
            if values.is_empty() {
                "false".to_owned()
            } else {
                format!("{escaped} IN ({})", format_values(values)?)
            }
        }
        "$like" | "$notLike" | "$regex" if !value.is_string() => {
            return Err(error(format!(
                "{operator} operator requires a string value for field: {field}"
            )));
        }
        "$like" => format!("{escaped} LIKE {}", format_value(value)?),
        "$notLike" => format!("{escaped} NOT LIKE {}", format_value(value)?),
        "$regex" => format!("regexp_match({escaped}, {})", format_value(value)?),
        _ => return Err(error(format!("Unsupported operator: {operator}"))),
    };
    Ok(rendered)
}

fn schedule_join<'a>(work: &mut Vec<Work<'a>>, children: Vec<Work<'a>>, separator: &'static str) {
    work.push(Work::Join(children.len(), separator));
    work.extend(children.into_iter().rev());
}

fn join_results(
    results: &mut Vec<String>,
    count: usize,
    separator: &'static str,
) -> Result<(), String> {
    if count == 0 {
        results.push(String::new());
        return Ok(());
    }
    let start = results
        .len()
        .checked_sub(count)
        .ok_or_else(invalid_result_stack)?;
    let parts = results.drain(start..).collect::<Vec<_>>();
    results.push(parts.join(separator));
    Ok(())
}

fn add_path(paths: &mut Vec<PathNode>, parent: Option<usize>, segment: String) -> usize {
    let index = paths.len();
    paths.push(PathNode { parent, segment });
    index
}

fn path_text(paths: &[PathNode], path: usize) -> Result<String, String> {
    let mut segments = Vec::new();
    let mut cursor = Some(path);
    while let Some(index) = cursor {
        let node = paths.get(index).ok_or_else(invalid_result_stack)?;
        segments.push(node.segment.as_str());
        cursor = node.parent;
    }
    let mut rendered = String::new();
    for (index, segment) in segments.into_iter().rev().enumerate() {
        if index > 0 {
            rendered.push('.');
        }
        rendered.push_str(segment);
    }
    Ok(rendered)
}

fn format_values(values: &[Value]) -> Result<String, String> {
    values
        .iter()
        .map(format_value)
        .collect::<Result<Vec<_>, _>>()
        .map(|values| values.join(", "))
}

fn format_value(value: &Value) -> Result<String, String> {
    match value {
        Value::Null => Ok("NULL".to_owned()),
        Value::String(text) => Ok(format!("'{}'", text.replace('\'', "''"))),
        Value::Number(number) => Ok(number.as_f64().map_or_else(
            || number.to_string(),
            |number| ryu_js::Buffer::new().format(number).to_owned(),
        )),
        Value::Bool(boolean) => Ok(boolean.to_string()),
        Value::Array(_) | Value::Object(_) => Err(error(
            "Complex JSON values are not supported as inline SQL operands".to_owned(),
        )),
    }
}

fn entries(value: &Value) -> Vec<(String, &Value)> {
    match value {
        Value::Object(object) => ObjectFields::new(object)
            .map(|(key, item)| (key.to_owned(), item))
            .collect(),
        Value::Array(array) => array
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item))
            .collect(),
        _ => Vec::new(),
    }
}

fn is_operator(key: &str) -> bool {
    key.starts_with('$')
}

fn is_logical(key: &str) -> bool {
    matches!(key, "$and" | "$or" | "$not" | "$nor")
}

fn is_field_operator(key: &str) -> bool {
    is_operator(key) && !is_logical(key)
}

fn is_custom_operator(key: &str) -> bool {
    matches!(key, "$like" | "$notLike" | "$regex")
}

fn is_nested_object(value: &Value) -> bool {
    value.is_object()
}

fn normal_nested_field(field: &str) -> bool {
    !field.starts_with('.')
        && !field.ends_with('.')
        && field.split('.').all(|part| !part.trim().is_empty())
}

fn escape_field(field: &str) -> Result<String, String> {
    let mut escaped = String::with_capacity(field.len());
    for part in field.split('.') {
        if !safe_identifier_part(part) {
            return Err(error(format!(
                "Field name cannot be represented safely: {field}"
            )));
        }
        if !escaped.is_empty() {
            escaped.push('.');
        }
        let quote = needs_quotes(part);
        if quote {
            escaped.push('`');
        }
        escaped.push_str(part);
        if quote {
            escaped.push('`');
        }
    }
    Ok(escaped)
}

fn safe_identifier_part(part: &str) -> bool {
    !part.trim().is_empty()
        && part
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | ' ' | '-'))
}

fn needs_quotes(field: &str) -> bool {
    field.chars().next().is_some_and(|ch| ch.is_ascii_digit())
        || field.contains(' ')
        || field.contains('-')
        || (!field.is_empty() && field.chars().all(|ch| ch.is_ascii_uppercase()))
        || is_sql_keyword(field)
}

fn is_sql_keyword(field: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "SELECT", "FROM", "WHERE", "AND", "OR", "NOT", "INSERT", "UPDATE", "DELETE", "CREATE",
        "ALTER", "DROP", "TABLE", "VIEW", "INDEX", "JOIN", "INNER", "OUTER", "LEFT", "RIGHT",
        "FULL", "UNION", "ALL", "DISTINCT", "AS", "ON", "BETWEEN", "LIKE", "IN", "IS", "NULL",
        "TRUE", "FALSE", "ASC", "DESC", "GROUP", "ORDER", "BY", "HAVING", "LIMIT", "OFFSET",
        "CASE", "WHEN", "THEN", "ELSE", "END", "CAST", "CUBE",
    ];
    KEYWORDS
        .iter()
        .any(|keyword| field.eq_ignore_ascii_case(keyword))
}

fn error(message: String) -> String {
    format!("Error: {message}")
}

fn invalid_result_stack() -> String {
    error("Invalid iterative filter result stack".to_owned())
}
