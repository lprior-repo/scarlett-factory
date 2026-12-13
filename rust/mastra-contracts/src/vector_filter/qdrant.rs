use serde_json::{Map, Value};

const SUPPORTED: &[&str] = &[
    "$and",
    "$or",
    "$not",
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
    "$count",
    "$geo",
    "$nested",
    "$datetime",
    "$null",
    "$empty",
    "$hasId",
    "$hasVector",
];

pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else { return Ok(None) };
    if is_empty(filter) {
        return Ok(Some(filter.clone()));
    }
    super::base::validate_with_logical(filter, SUPPORTED, &["$hasId", "$hasVector"])?;
    translate_node(filter, false, None).map(Some)
}

fn is_empty(value: &Value) -> bool {
    value.is_null()
        || value.as_object().is_some_and(Map::is_empty)
        || value.as_array().is_some_and(Vec::is_empty)
}

fn condition(kind: &str, value: Value, field: Option<&str>) -> Value {
    let mut out = Map::new();
    if let Some(key) = field {
        out.insert("key".into(), Value::String(key.into()));
    }
    out.insert(kind.into(), value);
    Value::Object(out)
}

#[derive(Clone, Copy)]
enum Node<'a> {
    Value(&'a Value),
    Entry(&'a str, &'a Value),
}

#[derive(Clone, Copy)]
enum ChildKind {
    Direct,
    Not,
    Nested,
}

enum Piece {
    Ready(Value),
    Child(ChildKind),
    Failure(String),
}

enum Finish {
    Logical {
        key: &'static str,
    },
    Mixed,
    RootFields,
    Conditions {
        pieces: Vec<Piece>,
        nested: bool,
        field: Option<String>,
    },
}

enum Frame<'a> {
    Visit {
        node: Node<'a>,
        nested: bool,
        field: Option<String>,
    },
    Finish(Finish, usize),
}

fn translate_node(node: &Value, nested: bool, field: Option<&str>) -> Result<Value, String> {
    let mut frames = vec![Frame::Visit {
        node: Node::Value(node),
        nested,
        field: field.map(str::to_owned),
    }];
    let mut results = Vec::new();
    while let Some(frame) = frames.pop() {
        match frame {
            Frame::Visit {
                node,
                nested,
                field,
            } => {
                if let Node::Entry("must", value) = node {
                    results.push(json_object([("must", (*value).clone())]));
                    continue;
                }
                if let Node::Value(value) = node {
                    if value
                        .as_object()
                        .is_some_and(|obj| obj.contains_key("must"))
                        && !is_empty(value)
                    {
                        results.push(value.clone());
                        continue;
                    }
                    if value.is_null() {
                        results.push(condition("is_null", key_object(field.as_deref()), None));
                        continue;
                    }
                    if value.is_string() || value.is_number() || value.is_boolean() {
                        results.push(condition(
                            "match",
                            json_object([("value", value.clone())]),
                            field.as_deref(),
                        ));
                        continue;
                    }
                    if let Some(array) = value.as_array() {
                        if array.is_empty() {
                            results.push(condition("is_empty", key_object(field.as_deref()), None));
                        } else {
                            results.push(condition(
                                "match",
                                json_object([("any", Value::Array(array.clone()))]),
                                field.as_deref(),
                            ));
                        }
                        continue;
                    }
                }

                let entries = match node {
                    Node::Value(value) => value.as_object().map_or_else(Vec::new, |object| {
                        object
                            .iter()
                            .map(|(key, val)| (key.as_str(), val))
                            .collect()
                    }),
                    Node::Entry(key, value) => vec![(key, value)],
                };
                let first = entries.first().map(|(key, _)| *key);
                let field_negation =
                    first == Some("$not") && field.as_deref().is_some_and(|key| !key.is_empty());
                if !field_negation && entries.len() > 1 {
                    let has_logical = entries.iter().any(|(key, _)| {
                        is_logical(key) && !is_custom(key) && !(*key == "$not" && field.is_some())
                    });
                    let has_field = entries.iter().any(|(key, _)| !is_logical(key));
                    if has_logical && has_field {
                        schedule_children(
                            &mut frames,
                            entries.iter().rev().map(|(key, value)| Frame::Visit {
                                node: Node::Entry(key, value),
                                nested: true,
                                field: None,
                            }),
                            Finish::Mixed,
                        );
                        continue;
                    }
                }
                if let Some(key) =
                    first.filter(|key| !field_negation && is_logical(key) && !is_custom(key))
                {
                    let Some((_, value)) = entries.first() else {
                        return Err("Error: Unsupported logical operator".to_string());
                    };
                    let output_key = match key {
                        "$and" => "must",
                        "$or" => "should",
                        "$not" => "must_not",
                        _ => return Err(format!("Error: Unsupported logical operator: {key}")),
                    };
                    let values: Vec<&Value> = value
                        .as_array()
                        .map_or_else(|| vec![*value], |array| array.iter().collect());
                    schedule_children(
                        &mut frames,
                        values.into_iter().rev().map(|value| Frame::Visit {
                            node: Node::Value(value),
                            nested: true,
                            field: None,
                        }),
                        Finish::Logical { key: output_key },
                    );
                    continue;
                }
                if entries.len() > 1
                    && !nested
                    && entries
                        .iter()
                        .all(|(key, _)| !is_operator(key) && !is_custom(key))
                {
                    schedule_children(
                        &mut frames,
                        entries.iter().rev().map(|(key, value)| Frame::Visit {
                            node: Node::Value(value),
                            nested: true,
                            field: Some((*key).to_owned()),
                        }),
                        Finish::RootFields,
                    );
                    continue;
                }

                let field_ref = field.as_deref();
                let mut pieces = Vec::new();
                let mut range = Map::new();
                let mut match_condition = None;
                let mut children = Vec::new();
                for (key, value) in entries {
                    if is_custom(key) {
                        if key == "$nested" {
                            pieces.push(Piece::Child(ChildKind::Nested));
                            children.push(Frame::Visit {
                                node: Node::Value(value),
                                nested: false,
                                field: None,
                            });
                        } else {
                            match custom(key, value, field_ref) {
                                Ok(condition) => pieces.push(Piece::Ready(condition)),
                                Err(error) => {
                                    pieces.push(Piece::Failure(error));
                                    break;
                                }
                            }
                        }
                    } else if is_operator(key) {
                        match key {
                            "$eq" if value.is_null() => pieces.push(Piece::Ready(condition(
                                "is_null",
                                key_object(field_ref),
                                None,
                            ))),
                            "$ne" if value.is_null() => pieces.push(Piece::Ready(json_object([(
                                "must_not",
                                Value::Array(vec![condition(
                                    "is_null",
                                    key_object(field_ref),
                                    None,
                                )]),
                            )]))),
                            "$ne" => pieces.push(Piece::Ready(json_object([(
                                "must_not",
                                Value::Array(vec![condition(
                                    "match",
                                    json_object([("value", (*value).clone())]),
                                    field_ref,
                                )]),
                            )]))),
                            "$nin" => pieces.push(Piece::Ready(json_object([(
                                "must_not",
                                Value::Array(vec![condition(
                                    "match",
                                    json_object([("any", Value::Array(value_array(value)))]),
                                    field_ref,
                                )]),
                            )]))),
                            "$all" => pieces.extend(value_array(value).into_iter().map(|value| {
                                Piece::Ready(condition(
                                    "match",
                                    json_object([("value", value)]),
                                    field_ref,
                                ))
                            })),
                            "$exists" if value.as_bool() == Some(true) => {
                                pieces.push(Piece::Ready(json_object([(
                                    "must_not",
                                    Value::Array(vec![
                                        condition("is_null", key_object(field_ref), None),
                                        condition("is_empty", key_object(field_ref), None),
                                    ]),
                                )])));
                            }
                            "$exists" => pieces.push(Piece::Ready(json_object([(
                                "should",
                                Value::Array(vec![
                                    condition("is_null", key_object(field_ref), None),
                                    condition("is_empty", key_object(field_ref), None),
                                ]),
                            )]))),
                            "$not" => {
                                pieces.push(Piece::Child(ChildKind::Not));
                                children.push(Frame::Visit {
                                    node: Node::Value(value),
                                    nested: true,
                                    field: field.clone(),
                                });
                            }
                            "$gt" | "$gte" | "$lt" | "$lte" => {
                                range.insert(key.trim_start_matches('$').into(), (*value).clone());
                            }
                            "$in" => {
                                match_condition =
                                    Some(json_object([("any", Value::Array(value_array(value)))]));
                            }
                            "$regex" => {
                                match_condition = Some(json_object([("text", (*value).clone())]));
                            }
                            "$eq" => {
                                match_condition = Some(json_object([("value", (*value).clone())]));
                            }
                            _ => {
                                pieces.push(Piece::Failure(format!(
                                    "Error: Unsupported operator: {key}"
                                )));
                                break;
                            }
                        }
                    } else {
                        let nested_key = field
                            .as_ref()
                            .map_or_else(|| (*key).to_owned(), |parent| format!("{parent}.{key}"));
                        pieces.push(Piece::Child(ChildKind::Direct));
                        children.push(Frame::Visit {
                            node: Node::Value(value),
                            nested: true,
                            field: Some(nested_key),
                        });
                    }
                }
                if !range.is_empty() {
                    pieces.push(Piece::Ready(condition(
                        "range",
                        Value::Object(range),
                        field_ref,
                    )));
                }
                if let Some(value) = match_condition {
                    pieces.push(Piece::Ready(condition("match", value, field_ref)));
                }
                let finish = Finish::Conditions {
                    pieces,
                    nested,
                    field,
                };
                schedule_children(&mut frames, children.into_iter().rev(), finish);
            }
            Frame::Finish(finish, count) => {
                let mut child_results = Vec::with_capacity(count);
                for _ in 0..count {
                    let Some(result) = results.pop() else {
                        return Err("Error: Invalid Qdrant traversal state".to_string());
                    };
                    child_results.push(result);
                }
                child_results.reverse();
                results.push(finish_value(finish, child_results)?);
            }
        }
    }
    results
        .pop()
        .ok_or_else(|| "Error: Invalid Qdrant traversal state".to_string())
}

fn schedule_children<'a>(
    frames: &mut Vec<Frame<'a>>,
    children: impl Iterator<Item = Frame<'a>>,
    finish: Finish,
) {
    let children: Vec<Frame<'a>> = children.collect();
    let count = children.len();
    frames.push(Frame::Finish(finish, count));
    frames.extend(children);
}

fn finish_value(finish: Finish, mut children: Vec<Value>) -> Result<Value, String> {
    match finish {
        Finish::Logical { key } => Ok(json_object([(key, Value::Array(children))])),
        Finish::Mixed | Finish::RootFields => Ok(json_object([("must", Value::Array(children))])),
        Finish::Conditions {
            pieces,
            nested,
            field,
        } => {
            let mut conditions = Vec::new();
            let mut child_index = 0;
            for piece in pieces {
                match piece {
                    Piece::Ready(value) => conditions.push(value),
                    Piece::Failure(error) => return Err(error),
                    Piece::Child(kind) => {
                        let Some(value) = children.get_mut(child_index) else {
                            return Err("Error: Invalid Qdrant traversal state".to_string());
                        };
                        child_index += 1;
                        match kind {
                            ChildKind::Not => conditions.push(json_object([(
                                "must_not",
                                Value::Array(vec![std::mem::replace(value, Value::Null)]),
                            )])),
                            ChildKind::Nested => conditions.push(json_object([(
                                "nested",
                                json_object([
                                    (
                                        "key",
                                        field
                                            .as_ref()
                                            .map_or(Value::Null, |key| Value::String(key.clone())),
                                    ),
                                    ("filter", std::mem::replace(value, Value::Null)),
                                ]),
                            )])),
                            ChildKind::Direct => {
                                if let Some(inner) = value.get("must").and_then(Value::as_array) {
                                    conditions.extend(inner.iter().cloned());
                                } else if !is_empty(value) {
                                    conditions.push(std::mem::replace(value, Value::Null));
                                }
                            }
                        }
                    }
                }
            }
            Ok(final_conditions(conditions, nested))
        }
    }
}

fn final_conditions(conditions: Vec<Value>, nested: bool) -> Value {
    match conditions.len() {
        0 => Value::Object(Map::new()),
        1 if nested => conditions
            .into_iter()
            .next()
            .map_or(Value::Null, |condition| condition),
        _ => json_object([("must", Value::Array(conditions))]),
    }
}

fn custom(op: &str, value: &Value, field: Option<&str>) -> Result<Value, String> {
    let key = key_object(field);
    Ok(match op {
        "$count" => {
            let mut count = Map::new();
            if let Some(obj) = value.as_object() {
                obj.iter().for_each(|(key, value)| {
                    count.insert(key.trim_start_matches('$').into(), value.clone());
                });
            }
            condition("values_count", Value::Object(count), field)
        }
        "$geo" => {
            let geo_type = value
                .get("type")
                .and_then(Value::as_str)
                .map_or("undefined", |kind| kind);
            let (kind, contents) = match geo_type {
                "box" => (
                    "geo_bounding_box",
                    pick(value, &["top_left", "bottom_right"]),
                ),
                "radius" => ("geo_radius", pick(value, &["center", "radius"])),
                "polygon" => ("geo_polygon", pick(value, &["exterior", "interiors"])),
                _ => return Err(format!("Error: Unsupported geo filter type: {geo_type}")),
            };
            condition(kind, contents, field)
        }
        "$hasId" => json_object([("has_id", value_array_or_single(value))]),
        "$hasVector" => json_object([("has_vector", value.clone())]),
        "$datetime" => condition(
            "range",
            value
                .get("range")
                .cloned()
                .map_or(Value::Null, |range| range),
            field,
        ),
        "$null" => condition("is_null", key, None),
        "$empty" => condition("is_empty", key, None),
        _ => return Err(format!("Error: Unsupported custom operator: {op}")),
    })
}

fn value_array_or_single(value: &Value) -> Value {
    Value::Array(match value.as_array() {
        Some(array) => array.clone(),
        None => vec![value.clone()],
    })
}

fn pick(value: &Value, fields: &[&str]) -> Value {
    let mut out = Map::new();
    fields
        .iter()
        .filter_map(|key| {
            value
                .get(*key)
                .map(|value| ((*key).to_owned(), value.clone()))
        })
        .for_each(|(key, value)| {
            out.insert(key, value);
        });
    Value::Object(out)
}

fn value_array(value: &Value) -> Vec<Value> {
    value
        .as_array()
        .map_or_else(Vec::new, |array| array.clone())
}

fn is_operator(key: &str) -> bool {
    key.starts_with('$')
}

fn is_custom(key: &str) -> bool {
    matches!(
        key,
        "$count" | "$geo" | "$nested" | "$datetime" | "$null" | "$empty" | "$hasId" | "$hasVector"
    )
}

fn is_logical(key: &str) -> bool {
    matches!(key, "$and" | "$or" | "$not" | "$hasId" | "$hasVector")
}

fn key_object(field: Option<&str>) -> Value {
    let mut out = Map::new();
    if let Some(key) = field {
        out.insert("key".into(), Value::String(key.into()));
    }
    Value::Object(out)
}

fn json_object<const N: usize>(items: [(&str, Value); N]) -> Value {
    Value::Object(
        items
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}
