use serde_json::Value;

const SUPPORTED: &[&str] = &[
    "$and", "$or", "$eq", "$ne", "$gt", "$gte", "$lt", "$lte", "$in", "$nin", "$all", "$exists",
];

type ResultValue = Result<Value, String>;

enum Work<'a> {
    Node(&'a Value),
    NodeEntry(&'a str, &'a Value),
    LogicalCondition(&'a str, &'a Value),
    Field(String, &'a Value),
    Operator(String, &'a str, &'a Value),
    FinishAnd(usize),
    FinishLogical(&'a str, usize),
}

/// Translate Mastra vector filters into Turbopuffer's nested tuple wire format.
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else {
        return Ok(None);
    };
    if is_empty(filter) {
        return Ok(None);
    }
    super::base::validate(filter, SUPPORTED)?;
    let result = translate_iterative(filter)?;
    let is_group = result.as_array().is_some_and(|items| {
        items.len() == 2 && matches!(items.first().and_then(Value::as_str), Some("And" | "Or"))
    });
    Ok(Some(if is_group { result } else { and(vec![result]) }))
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(map) => map.is_empty(),
        Value::Array(values) => values.is_empty(),
        _ => false,
    }
}

fn translate_iterative(root: &Value) -> ResultValue {
    let mut work = vec![Work::Node(root)];
    let mut results = Vec::new();
    while let Some(task) = work.pop() {
        match task {
            Work::Node(node) => schedule_node(node, &mut work, &mut results)?,
            Work::NodeEntry(key, value) => {
                if is_logical(key) {
                    schedule_logical(key, value, &mut work)?;
                } else {
                    work.push(Work::Field(key.to_owned(), value));
                }
            }
            Work::LogicalCondition(operator, condition) => {
                if !condition.is_object() && !condition.is_array() {
                    return Err(format!("Invalid condition for logical operator {operator}"));
                }
                work.push(Work::Node(condition));
            }
            Work::Field(field, value) => schedule_field(field, value, &mut work, &mut results)?,
            Work::Operator(field, operator, value) => {
                results.push(translate_operator(&field, operator, value)?);
            }
            Work::FinishAnd(count) => {
                let children = take_results(&mut results, count)?;
                results.push(and(children));
            }
            Work::FinishLogical(operator, count) => {
                let connective = if operator == "$and" { "And" } else { "Or" };
                let children = take_results(&mut results, count)?;
                results.push(group(connective, children));
            }
        }
    }
    if results.len() != 1 {
        return Err("Invalid Turbopuffer translation state".into());
    }
    results
        .pop()
        .ok_or_else(|| "Invalid Turbopuffer translation state".into())
}

fn schedule_node<'a>(
    node: &'a Value,
    work: &mut Vec<Work<'a>>,
    results: &mut Vec<Value>,
) -> Result<(), String> {
    if is_node_empty(node) {
        results.push(and(Vec::new()));
        return Ok(());
    }
    if is_primitive(node) {
        return Err("Direct primitive values not valid in this context for Turbopuffer".into());
    }
    if node.is_array() {
        return Err("Direct array values not valid in this context for Turbopuffer".into());
    }
    let entries = ordered_entries(node);
    let Some((key, value)) = entries.first().copied() else {
        results.push(and(Vec::new()));
        return Ok(());
    };
    if entries.len() > 1 && entries.iter().any(|(entry_key, _)| is_logical(entry_key)) {
        work.push(Work::FinishAnd(entries.len()));
        entries
            .into_iter()
            .rev()
            .for_each(|(entry_key, entry_value)| {
                work.push(Work::NodeEntry(entry_key, entry_value))
            });
        return Ok(());
    }
    if is_logical(key) {
        schedule_logical(key, value, work)
    } else if entries.len() > 1 {
        work.push(Work::FinishAnd(entries.len()));
        entries
            .into_iter()
            .rev()
            .for_each(|(field, field_value)| work.push(Work::Field(field.to_owned(), field_value)));
        Ok(())
    } else {
        work.push(Work::Field(key.to_owned(), value));
        Ok(())
    }
}

fn schedule_logical<'a>(
    operator: &'a str,
    conditions: &'a Value,
    work: &mut Vec<Work<'a>>,
) -> Result<(), String> {
    let Value::Array(conditions) = conditions else {
        return Err(format!(
            "Logical operator {operator} requires an array of conditions"
        ));
    };
    work.push(Work::FinishLogical(operator, conditions.len()));
    conditions
        .iter()
        .rev()
        .for_each(|condition| work.push(Work::LogicalCondition(operator, condition)));
    Ok(())
}

fn schedule_field<'a>(
    field: String,
    value: &'a Value,
    work: &mut Vec<Work<'a>>,
    results: &mut Vec<Value>,
) -> Result<(), String> {
    if is_primitive(value) {
        results.push(condition(&field, "Eq", value.clone()));
        return Ok(());
    }
    if let Value::Array(values) = value {
        results.push(condition(&field, "In", Value::Array(values.clone())));
        return Ok(());
    }
    let entries = ordered_entries(value);
    if entries.len() > 1 {
        if entries.iter().all(|(operator, _)| is_operator(operator)) {
            work.push(Work::FinishAnd(entries.len()));
            entries.into_iter().rev().for_each(|(operator, operand)| {
                work.push(Work::Operator(field.clone(), operator, operand));
            });
        } else {
            work.push(Work::FinishAnd(entries.len()));
            entries.into_iter().rev().for_each(|(nested, child)| {
                work.push(Work::Field(nested_name(&field, nested), child));
            });
        }
        return Ok(());
    }
    let Some((operator, operand)) = entries.first().copied() else {
        return Err(format!("Unsupported filter format for field: {field}"));
    };
    if is_operator(operator) {
        work.push(Work::Operator(field, operator, operand));
    } else {
        work.push(Work::Field(nested_name(&field, operator), operand));
    }
    Ok(())
}

fn take_results(results: &mut Vec<Value>, count: usize) -> Result<Vec<Value>, String> {
    let start = results
        .len()
        .checked_sub(count)
        .ok_or_else(|| "Invalid Turbopuffer translation state".to_owned())?;
    Ok(results.split_off(start))
}

fn is_node_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(map) => map.is_empty(),
        Value::Array(values) => values.is_empty(),
        Value::String(text) => text.is_empty(),
        Value::Number(_) | Value::Bool(_) => true,
    }
}

fn is_primitive(value: &Value) -> bool {
    matches!(
        value,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)
    )
}

fn is_logical(key: &str) -> bool {
    matches!(key, "$and" | "$or")
}

fn is_operator(key: &str) -> bool {
    key.starts_with('$')
}

fn ordered_entries(value: &Value) -> Vec<(&str, &Value)> {
    let Value::Object(map) = value else {
        return Vec::new();
    };
    let mut integer_entries = Vec::new();
    let mut string_entries = Vec::new();
    for (key, value) in map {
        if let Some(index) = array_index(key) {
            integer_entries.push((index, key.as_str(), value));
        } else {
            string_entries.push((key.as_str(), value));
        }
    }
    integer_entries.sort_by_key(|(index, _, _)| *index);
    integer_entries
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(string_entries)
        .collect()
}

fn array_index(key: &str) -> Option<u32> {
    let index = key.parse::<u32>().ok()?;
    (index != u32::MAX && index.to_string() == key).then_some(index)
}

fn translate_operator(field: &str, operator: &str, value: &Value) -> ResultValue {
    let translated = match operator {
        "$eq" => condition(field, "Eq", value.clone()),
        "$ne" => condition(field, "NotEq", value.clone()),
        "$gt" => condition(field, "Gt", value.clone()),
        "$gte" => condition(field, "Gte", value.clone()),
        "$lt" => condition(field, "Lt", value.clone()),
        "$lte" => condition(field, "Lte", value.clone()),
        "$in" => condition(field, "In", value.clone()),
        "$nin" => condition(field, "NotIn", value.clone()),
        "$exists" => condition(
            field,
            if truthy(value) { "NotEq" } else { "Eq" },
            Value::Null,
        ),
        "$all" => {
            let Value::Array(values) = value else {
                return Err("$all operator requires a non-empty array".into());
            };
            if values.is_empty() {
                return Err("$all operator requires a non-empty array".into());
            }
            let conditions = values
                .iter()
                .map(|item| condition(field, "In", Value::Array(vec![item.clone()])))
                .collect();
            and(conditions)
        }
        _ => return Err(format!("Unsupported operator: {operator}")),
    };
    Ok(translated)
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(boolean) => *boolean,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn condition(field: &str, operator: &str, value: Value) -> Value {
    Value::Array(vec![
        Value::String(field.to_owned()),
        Value::String(operator.to_owned()),
        value,
    ])
}

fn and(conditions: Vec<Value>) -> Value {
    group("And", conditions)
}

fn group(connective: &str, conditions: Vec<Value>) -> Value {
    Value::Array(vec![
        Value::String(connective.to_owned()),
        Value::Array(conditions),
    ])
}

fn nested_name(field: &str, nested: &str) -> String {
    format!("{field}.{nested}")
}
