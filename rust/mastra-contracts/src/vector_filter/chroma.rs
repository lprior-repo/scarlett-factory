use serde_json::{Map, Value};

const SUPPORTED: &[&str] = &[
    "$and", "$or", "$eq", "$ne", "$gt", "$gte", "$lt", "$lte", "$in", "$nin",
];

/// Translate Mongo-compatible filters into the normalized Chroma filter shape.
/// `None` represents JavaScript `undefined`; `Some(Value::Null)` remains JSON null.
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else {
        return Ok(None);
    };
    if is_empty(filter) {
        return Ok(Some(filter.clone()));
    }
    super::base::validate(filter, SUPPORTED)?;
    translate_node(filter, "").map(Some)
}

#[derive(Clone, Copy)]
enum Kind<'a> {
    Node,
    Operator(&'a str),
    Raw,
}

enum Pending {
    Field(String),
    Flatten,
    NestedOperator(String),
    DirectOperator(String),
}

struct NestedOps<'a> {
    field: String,
    entries: Vec<(&'a str, &'a Value)>,
    index: usize,
    result: Map<String, Value>,
}

struct ObjectState<'a> {
    entries: Vec<(&'a str, &'a Value)>,
    index: usize,
    result: Map<String, Value>,
    multi: Vec<Value>,
    pending: Option<Pending>,
    nested: Option<Box<NestedOps<'a>>>,
}

enum Stage<'a> {
    Start,
    Logical {
        values: Vec<&'a Value>,
        index: usize,
        results: Vec<Value>,
        array_input: bool,
    },
    Object(ObjectState<'a>),
}

struct Frame<'a> {
    node: &'a Value,
    path: String,
    kind: Kind<'a>,
    stage: Stage<'a>,
}

fn translate_node(root: &Value, root_path: &str) -> Result<Value, String> {
    let mut stack = vec![Frame {
        node: root,
        path: root_path.to_owned(),
        kind: Kind::Node,
        stage: Stage::Start,
    }];
    let mut completed: Option<Value> = None;

    while !stack.is_empty() {
        if let Some(value) = completed.take() {
            let Some(parent) = stack.last_mut() else {
                return Ok(value);
            };
            match &mut parent.stage {
                Stage::Logical { results, .. } => results.push(value),
                Stage::Object(state) => match state.pending.take() {
                    Some(Pending::Field(key)) => {
                        state.result.insert(key, value);
                    }
                    Some(Pending::Flatten) => {
                        if let Value::Object(fields) = value {
                            state.result.extend(fields);
                        }
                    }
                    Some(Pending::NestedOperator(operator)) => {
                        if let Some(nested) = state.nested.as_mut() {
                            nested.result.insert(operator, value);
                        }
                    }
                    Some(Pending::DirectOperator(operator)) => {
                        completed = Some(wrap_direct(&operator, value));
                        if stack.pop().is_none() {
                            return Err("Error: missing Chroma translation frame".to_owned());
                        }
                    }
                    None => return Err("Error: missing Chroma translation continuation".to_owned()),
                },
                Stage::Start => {
                    return Err("Error: invalid Chroma translation frame".to_owned());
                }
            }
            continue;
        }

        let Some(frame) = stack.last_mut() else {
            return Err("Error: missing Chroma translation result".to_owned());
        };
        match &mut frame.stage {
            Stage::Start => match frame.kind {
                Kind::Operator(operator) if is_logical(operator) => {
                    let (values, array_input) = match frame.node {
                        Value::Array(items) => (items.iter().collect(), true),
                        value => (vec![value], false),
                    };
                    frame.stage = Stage::Logical {
                        values,
                        index: 0,
                        results: Vec::new(),
                        array_input,
                    };
                }
                Kind::Operator(_) => {
                    completed = Some(normalize(frame.node));
                    if stack.pop().is_none() {
                        return Err("Error: missing Chroma translation frame".to_owned());
                    }
                }
                Kind::Raw => {
                    completed = Some(frame.node.clone());
                    if stack.pop().is_none() {
                        return Err("Error: missing Chroma translation frame".to_owned());
                    }
                }
                Kind::Node => match frame.node {
                    Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                        completed = Some(normalize(frame.node));
                        if stack.pop().is_none() {
                            return Err("Error: missing Chroma translation frame".to_owned());
                        }
                    }
                    Value::Array(items) => {
                        let mut result = Map::new();
                        result.insert(
                            "$in".to_owned(),
                            Value::Array(items.iter().map(normalize).collect()),
                        );
                        completed = Some(Value::Object(result));
                        if stack.pop().is_none() {
                            return Err("Error: missing Chroma translation frame".to_owned());
                        }
                    }
                    Value::Object(entries) => {
                        let pairs: Vec<_> = entries
                            .iter()
                            .map(|(key, value)| (key.as_str(), value))
                            .collect();
                        if pairs.len() == 1
                            && let Some((operator, value)) = pairs.first().copied()
                            && is_operator(operator)
                        {
                            frame.stage = Stage::Object(ObjectState {
                                entries: Vec::new(),
                                index: 0,
                                result: Map::new(),
                                multi: Vec::new(),
                                pending: Some(Pending::DirectOperator(operator.to_owned())),
                                nested: None,
                            });
                            stack.push(Frame {
                                node: value,
                                path: String::new(),
                                kind: Kind::Operator(operator),
                                stage: Stage::Start,
                            });
                            continue;
                        }
                        frame.stage = Stage::Object(ObjectState {
                            entries: pairs,
                            index: 0,
                            result: Map::new(),
                            multi: Vec::new(),
                            pending: None,
                            nested: None,
                        });
                    }
                },
            },
            Stage::Logical {
                values,
                index,
                results,
                array_input,
            } => {
                if *index < values.len() {
                    let Some(value) = values.get(*index).copied() else {
                        return Err("Error: missing Chroma logical value".to_owned());
                    };
                    *index += 1;
                    stack.push(Frame {
                        node: value,
                        path: String::new(),
                        kind: Kind::Node,
                        stage: Stage::Start,
                    });
                } else {
                    let result = if *array_input {
                        Value::Array(std::mem::take(results))
                    } else if let Some(result) = results.pop() {
                        result
                    } else {
                        return Err("Error: missing Chroma logical result".to_owned());
                    };
                    completed = Some(result);
                    if stack.pop().is_none() {
                        return Err("Error: missing Chroma translation frame".to_owned());
                    }
                }
            }
            Stage::Object(state) => {
                if let Some(nested) = state.nested.as_mut() {
                    if nested.index < nested.entries.len() {
                        let Some((operator, value)) = nested.entries.get(nested.index).copied()
                        else {
                            return Err("Error: missing Chroma nested operator".to_owned());
                        };
                        nested.index += 1;
                        state.pending = Some(Pending::NestedOperator(operator.to_owned()));
                        stack.push(Frame {
                            node: value,
                            path: String::new(),
                            kind: if is_operator(operator) {
                                Kind::Operator(operator)
                            } else {
                                Kind::Raw
                            },
                            stage: Stage::Start,
                        });
                    } else if let Some(nested) = state.nested.take() {
                        state
                            .result
                            .insert(nested.field, Value::Object(nested.result));
                    }
                    continue;
                }
                if state.index < state.entries.len() {
                    let Some((key, value)) = state.entries.get(state.index).copied() else {
                        return Err("Error: missing Chroma object field".to_owned());
                    };
                    state.index += 1;
                    let new_path = join_path(&frame.path, key);
                    if is_operator(key) {
                        state.pending = Some(Pending::Field(key.to_owned()));
                        stack.push(Frame {
                            node: value,
                            path: String::new(),
                            kind: Kind::Operator(key),
                            stage: Stage::Start,
                        });
                        continue;
                    }
                    if let Value::Object(nested) = value {
                        let nested_entries: Vec<_> = nested
                            .iter()
                            .map(|(nested_key, nested_value)| (nested_key.as_str(), nested_value))
                            .collect();
                        let all_operators = nested_entries
                            .iter()
                            .all(|(nested_key, _)| is_operator(nested_key));
                        if all_operators && nested_entries.len() > 1 {
                            for (operator, operator_value) in nested_entries {
                                let mut op_value = Map::new();
                                op_value.insert(operator.to_owned(), normalize(operator_value));
                                let mut condition = Map::new();
                                condition.insert(new_path.clone(), Value::Object(op_value));
                                state.multi.push(Value::Object(condition));
                            }
                            continue;
                        }
                        if nested_entries.is_empty() {
                            state.pending = Some(Pending::Field(new_path));
                            stack.push(Frame {
                                node: value,
                                path: String::new(),
                                kind: Kind::Node,
                                stage: Stage::Start,
                            });
                            continue;
                        }
                        if nested_entries
                            .iter()
                            .any(|(nested_key, _)| is_operator(nested_key))
                        {
                            state.nested = Some(Box::new(NestedOps {
                                field: new_path,
                                entries: nested_entries,
                                index: 0,
                                result: Map::new(),
                            }));
                            continue;
                        }
                        state.pending = Some(Pending::Flatten);
                        stack.push(Frame {
                            node: value,
                            path: new_path,
                            kind: Kind::Node,
                            stage: Stage::Start,
                        });
                        continue;
                    }
                    state.pending = Some(Pending::Field(new_path));
                    stack.push(Frame {
                        node: value,
                        path: String::new(),
                        kind: Kind::Node,
                        stage: Stage::Start,
                    });
                } else {
                    let top_level = frame.path.is_empty();
                    completed = Some(finish_object(state, top_level));
                    if stack.pop().is_none() {
                        return Err("Error: missing Chroma translation frame".to_owned());
                    }
                }
            }
        }
    }
    completed.ok_or_else(|| "Error: missing Chroma translation result".to_owned())
}

fn finish_object(state: &mut ObjectState<'_>, top_level: bool) -> Value {
    if !state.multi.is_empty() {
        for (key, value) in std::mem::take(&mut state.result) {
            let mut condition = Map::new();
            condition.insert(key, value);
            state.multi.push(Value::Object(condition));
        }
        return combine_conditions(std::mem::take(&mut state.multi));
    }
    if top_level && state.result.len() > 1 {
        let conditions = std::mem::take(&mut state.result)
            .into_iter()
            .map(|(key, value)| {
                let mut condition = Map::new();
                condition.insert(key, value);
                Value::Object(condition)
            })
            .collect();
        return logical_and(conditions);
    }
    Value::Object(std::mem::take(&mut state.result))
}

fn combine_conditions(conditions: Vec<Value>) -> Value {
    if conditions.len() == 1 {
        match conditions.into_iter().next() {
            Some(condition) => condition,
            None => logical_and(Vec::new()),
        }
    } else {
        logical_and(conditions)
    }
}

fn logical_and(conditions: Vec<Value>) -> Value {
    let mut result = Map::new();
    result.insert("$and".to_owned(), Value::Array(conditions));
    Value::Object(result)
}

fn wrap_direct(operator: &str, translated: Value) -> Value {
    if !is_logical(operator) {
        return translated;
    }
    if let Value::Array(mut items) = translated {
        if items.len() == 1
            && let Some(item) = items.pop()
        {
            return item;
        }
        let mut result = Map::new();
        result.insert(operator.to_owned(), Value::Array(items));
        return Value::Object(result);
    }
    let mut result = Map::new();
    result.insert(operator.to_owned(), translated);
    Value::Object(result)
}

fn join_path(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        let mut joined = path.to_owned();
        joined.push('.');
        joined.push_str(key);
        joined
    }
}

fn normalize(value: &Value) -> Value {
    if value.as_f64() == Some(0.0) {
        Value::from(0)
    } else {
        value.clone()
    }
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(values) => values.is_empty(),
        Value::Object(entries) => entries.is_empty(),
        _ => false,
    }
}

fn is_operator(key: &str) -> bool {
    key.starts_with('$')
}

fn is_logical(operator: &str) -> bool {
    matches!(operator, "$and" | "$or" | "$not" | "$nor")
}
