use serde_json::{Map, Value};
use std::borrow::Cow;

/// Translates the JSON shape used by the Weaviate filter builder adapter.
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else { return Ok(None) };
    if filter.is_null() || filter.as_object().is_some_and(Map::is_empty) {
        return Ok(None);
    }
    super::base::validate(
        filter,
        &[
            "$and", "$or", "$not", "$eq", "$ne", "$gt", "$gte", "$lt", "$lte", "$in", "$nin",
            "$all", "$exists",
        ],
    )?;
    evaluate(Eval::Node(filter, false))
}

#[derive(Clone, Copy)]
enum Field<'a> {
    Name(&'a str),
    Index(usize),
}

impl<'a> Field<'a> {
    fn name(self) -> Cow<'a, str> {
        match self {
            Self::Name(name) => Cow::Borrowed(name),
            Self::Index(index) => Cow::Owned(index.to_string()),
        }
    }
}

#[derive(Clone, Copy)]
enum Eval<'a> {
    Node(&'a Value, bool),
    Logical(&'a Value, Junction, bool),
    Field(Field<'a>, &'a Value, bool),
    Operator(Field<'a>, &'a str, &'a Value, bool),
    NotEqualItem(Field<'a>, &'a Value),
}

#[derive(Clone, Copy)]
enum Junction {
    And,
    Or,
}

struct Group<'a> {
    kind: Junction,
    children: Vec<Eval<'a>>,
    next: usize,
    results: Vec<Option<Value>>,
}

enum Frame<'a> {
    Evaluate(Eval<'a>),
    Group(Group<'a>),
}
enum Expanded<'a> {
    Leaf(Option<Value>),
    Expression(Eval<'a>),
    Group(Junction, Vec<Eval<'a>>),
}

fn evaluate<'a>(initial: Eval<'a>) -> Result<Option<Value>, String> {
    let mut stack = vec![Frame::Evaluate(initial)];
    let mut completed = None;
    while let Some(frame) = stack.pop() {
        match frame {
            Frame::Evaluate(expr) => match expand(expr)? {
                Expanded::Leaf(value) => deliver(value, &mut stack, &mut completed),
                Expanded::Expression(expr) => stack.push(Frame::Evaluate(expr)),
                Expanded::Group(kind, children) => stack.push(Frame::Group(Group {
                    kind,
                    children,
                    next: 0,
                    results: Vec::new(),
                })),
            },
            Frame::Group(mut group) if group.next < group.children.len() => {
                let child = group.children[group.next];
                group.next += 1;
                stack.push(Frame::Group(group));
                stack.push(Frame::Evaluate(child));
            }
            Frame::Group(group) => deliver(
                combine(group.kind, group.results),
                &mut stack,
                &mut completed,
            ),
        }
    }
    Ok(completed)
}

fn deliver(value: Option<Value>, stack: &mut [Frame<'_>], completed: &mut Option<Value>) {
    if let Some(Frame::Group(group)) = stack.last_mut() {
        group.results.push(value);
    } else {
        *completed = value;
    }
}

fn expand(expr: Eval<'_>) -> Result<Expanded<'_>, String> {
    match expr {
        Eval::Node(value, negated) => {
            if let Value::String(text) = value {
                return string_node(text, negated);
            }
            let kind = if negated { Junction::Or } else { Junction::And };
            let children = match value {
                Value::Object(entries) => entries
                    .iter()
                    .map(|(key, value)| match key.as_str() {
                        "$and" => Eval::Logical(
                            value,
                            if negated { Junction::Or } else { Junction::And },
                            negated,
                        ),
                        "$or" => Eval::Logical(
                            value,
                            if negated { Junction::And } else { Junction::Or },
                            negated,
                        ),
                        "$not" => Eval::Node(value, !negated),
                        _ => Eval::Field(Field::Name(key), value, negated),
                    })
                    .collect(),
                Value::Array(entries) => entries
                    .iter()
                    .enumerate()
                    .map(|(index, value)| Eval::Field(Field::Index(index), value, negated))
                    .collect(),
                _ => Vec::new(),
            };
            Ok(Expanded::Group(kind, children))
        }
        Eval::Logical(value, kind, negated) => {
            let Some(values) = value.as_array() else {
                return Ok(Expanded::Leaf(None));
            };
            let children = values
                .iter()
                .map(|child| Eval::Node(child, negated))
                .collect();
            Ok(Expanded::Group(kind, children))
        }
        Eval::Field(field, value, negated) => {
            if value.is_null() {
                return Ok(Expanded::Leaf(Some(field_op(
                    &field.name(),
                    "isNull",
                    Value::Bool(!negated),
                ))));
            }
            if is_primitive(value) {
                return Ok(Expanded::Leaf(Some(field_op(
                    &field.name(),
                    if negated { "notEqual" } else { "equal" },
                    normalized(value.clone()),
                ))));
            }
            if let Some(values) = value.as_array() {
                if !negated {
                    return contains_any(
                        &field.name(),
                        values.iter().cloned().map(normalized).collect(),
                    );
                }
                let children = values
                    .iter()
                    .map(|v| Eval::NotEqualItem(field, v))
                    .collect();
                return Ok(Expanded::Group(Junction::And, children));
            }
            let Some(ops) = value.as_object() else {
                return Ok(Expanded::Leaf(None));
            };
            let kind = if negated { Junction::Or } else { Junction::And };
            let children = ops
                .iter()
                .map(|(op, value)| Eval::Operator(field, op, value, negated))
                .collect();
            Ok(Expanded::Group(kind, children))
        }
        Eval::NotEqualItem(field, value) => Ok(Expanded::Leaf(Some(field_op(
            &field.name(),
            "notEqual",
            normalized(value.clone()),
        )))),
        Eval::Operator(field, op, value, negated) => expand_operator(field, op, value, negated),
    }
}

fn string_node(text: &str, negated: bool) -> Result<Expanded<'_>, String> {
    let mut values = Vec::new();
    for (index, character) in text.chars().enumerate() {
        if character.len_utf16() != 1 {
            return Err(
                "TypeError: JavaScript UTF-16 string entry cannot be represented on the JSON wire"
                    .to_owned(),
            );
        }
        values.push(Some(field_op(
            &index.to_string(),
            if negated { "notEqual" } else { "equal" },
            Value::String(character.to_string()),
        )));
    }
    Ok(Expanded::Leaf(combine(
        if negated { Junction::Or } else { Junction::And },
        values,
    )))
}

fn expand_operator<'a>(
    field: Field<'a>,
    op: &str,
    value: &'a Value,
    negated: bool,
) -> Result<Expanded<'a>, String> {
    if op == "$not" {
        return Ok(Expanded::Expression(Eval::Field(field, value, !negated)));
    }
    let name = field.name();
    let field = name.as_ref();
    if (op == "$eq" || op == "$ne") && value.is_null() {
        return Ok(Expanded::Leaf(Some(field_op(
            field,
            "isNull",
            Value::Bool((op == "$eq") ^ negated),
        ))));
    }
    let output = match (op, negated) {
        ("$eq", false) => field_op(field, "equal", normalized(value.clone())),
        ("$eq", true) => field_op(field, "notEqual", normalized(value.clone())),
        ("$ne", false) => field_op(field, "notEqual", normalized(value.clone())),
        ("$ne", true) => field_op(field, "equal", normalized(value.clone())),
        ("$gt", false) => field_op(field, "greaterThan", normalized(value.clone())),
        ("$gt", true) => field_op(field, "lessOrEqual", normalized(value.clone())),
        ("$gte", false) => field_op(field, "greaterOrEqual", normalized(value.clone())),
        ("$gte", true) => field_op(field, "lessThan", normalized(value.clone())),
        ("$lt", false) => field_op(field, "lessThan", normalized(value.clone())),
        ("$lt", true) => field_op(field, "greaterOrEqual", normalized(value.clone())),
        ("$lte", false) => field_op(field, "lessOrEqual", normalized(value.clone())),
        ("$lte", true) => field_op(field, "greaterThan", normalized(value.clone())),
        ("$exists", false) => field_op(field, "isNull", Value::Bool(!truthy(value))),
        ("$exists", true) => field_op(field, "isNull", Value::Bool(truthy(value))),
        ("$in", false) | ("$nin", true) => {
            return contains_any(
                field,
                array_values(value)?.into_iter().map(normalized).collect(),
            );
        }
        ("$nin", false) | ("$in", true) => {
            let values = array_values(value)?;
            let parts = values
                .into_iter()
                .map(|value| Some(field_op(field, "notEqual", normalized(value))))
                .collect();
            return Ok(Expanded::Leaf(combine(Junction::And, parts)));
        }
        ("$all", false) => field_op(
            field,
            "containsAll",
            Value::Array(array_values(value)?.into_iter().map(normalized).collect()),
        ),
        _ => return Err(unsupported(op, field)),
    };
    Ok(Expanded::Leaf(Some(output)))
}

fn is_primitive(value: &Value) -> bool {
    value.is_string() || value.is_number() || value.is_boolean()
}

fn combine(kind: Junction, values: Vec<Option<Value>>) -> Option<Value> {
    let mut values = values.into_iter().flatten();
    let first = values.next()?;
    let rest: Vec<Value> = values.collect();
    if rest.is_empty() {
        return Some(first);
    }
    let mut result = Map::new();
    result.insert(
        "operator".into(),
        Value::String(
            match kind {
                Junction::And => "And",
                Junction::Or => "Or",
            }
            .into(),
        ),
    );
    result.insert(
        "filters".into(),
        Value::Array(std::iter::once(first).chain(rest).collect()),
    );
    result.insert("value".into(), Value::Null);
    Some(Value::Object(result))
}

fn field_op(field: &str, op: &str, value: Value) -> Value {
    let mut result = Map::new();
    result.insert("op".into(), Value::String(op.into()));
    result.insert("name".into(), Value::String(encode_key(field)));
    result.insert("args".into(), Value::Array(vec![value]));
    Value::Object(result)
}

fn contains_any(field: &str, values: Vec<Value>) -> Result<Expanded<'static>, String> {
    let result = if values.is_empty() {
        combine(
            Junction::And,
            vec![
                Some(field_op(field, "isNull", Value::Bool(true))),
                Some(field_op(field, "isNull", Value::Bool(false))),
            ],
        )
    } else {
        Some(field_op(field, "containsAny", Value::Array(values)))
    };
    Ok(Expanded::Leaf(result))
}

fn array_values(value: &Value) -> Result<Vec<Value>, String> {
    value
        .as_array()
        .cloned()
        .ok_or_else(|| "TypeError: values.map is not a function".to_owned())
}

fn normalized(value: Value) -> Value {
    if value.as_f64() == Some(-0.0) {
        Value::from(0)
    } else {
        value
    }
}
fn truthy(value: &Value) -> bool {
    !value.is_null() && value != &Value::Bool(false) && value != &Value::from(0) && value != ""
}
fn encode_key(field: &str) -> String {
    if ["id", "vector", "_additional", "mastraId"].contains(&field)
        || field.starts_with("mastraMeta_")
    {
        format!("mastraMeta_{field}")
    } else {
        field.to_owned()
    }
}
fn unsupported(op: &str, field: &str) -> String {
    format!(r#"MastraError: Unsupported filter operator "{op}" on field "{field}""#)
}
