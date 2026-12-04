use serde_json::{Map, Value};

const SUPPORTED: &[&str] = &[
    "$and", "$or", "$eq", "$ne", "$gt", "$gte", "$lt", "$lte", "$in", "$nin", "$all", "$exists",
];

/// Translate a Pinecone metadata filter without recursive descent.
/// `None` represents JavaScript `undefined`; `Some(Value::Null)` represents `null`.
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(filter) = input else {
        return Ok(None);
    };
    if is_empty(filter) {
        return Ok(Some(filter.clone()));
    }
    super::base::validate(filter, SUPPORTED)?;
    evaluate(filter).map(Some)
}

enum Work<'a> {
    Node(&'a Value, String),
    NormalizeOperators(&'a Map<String, Value>, String),
    Logical(&'a str, &'a [Value]),
}

enum FrameState<'a> {
    StartNode(Work<'a>),
    Entries(Entries<'a>),
    Normalize(Normalize<'a>),
    LogicalArray(LogicalArray<'a>),
    Ready(Outcome),
}

struct Frame<'a> {
    state: FrameState<'a>,
    pending: Option<Pending>,
}

struct Entries<'a> {
    entries: Vec<(&'a str, &'a Value)>,
    index: usize,
    path: String,
    result: Map<String, Value>,
    all_conditions: Vec<Value>,
}

struct Normalize<'a> {
    entries: Vec<(&'a str, &'a Value)>,
    index: usize,
    path: String,
    result: Map<String, Value>,
    all_conditions: Vec<Value>,
}

struct LogicalArray<'a> {
    operator: &'a str,
    values: &'a [Value],
    index: usize,
    translated: Vec<Value>,
    wrap: bool,
}

enum Pending {
    WrapLogical(String),
    LogicalItem,
    InsertEntry(String),
    InsertNormalizedOperator(String),
    MergeNested,
    InsertNormalized(String),
}

enum Outcome {
    Node(Value),
    Normalized {
        fields: Map<String, Value>,
        all_conditions: Vec<Value>,
    },
}

enum Advance<'a> {
    Push(Work<'a>),
    Replace(FrameState<'a>),
    Continue,
    Done(Outcome),
}

impl<'a> Frame<'a> {
    fn new(work: Work<'a>) -> Self {
        Self {
            state: FrameState::StartNode(work),
            pending: None,
        }
    }

    fn accept(&mut self, outcome: Outcome) -> Result<(), String> {
        let pending = self
            .pending
            .take()
            .ok_or_else(|| "Missing Pinecone translation continuation".to_owned())?;
        match pending {
            Pending::WrapLogical(operator) => {
                let Outcome::Node(value) = outcome else {
                    return Err("Invalid Pinecone logical translation result".to_owned());
                };
                self.state = FrameState::Ready(Outcome::Node(singleton(&operator, value)));
            }
            Pending::LogicalItem => {
                let Outcome::Node(value) = outcome else {
                    return Err("Invalid Pinecone logical array result".to_owned());
                };
                let FrameState::LogicalArray(state) = &mut self.state else {
                    return Err("Invalid Pinecone logical array continuation".to_owned());
                };
                state.translated.push(value);
            }
            Pending::InsertEntry(key) => {
                let Outcome::Node(value) = outcome else {
                    return Err("Invalid Pinecone field translation result".to_owned());
                };
                let FrameState::Entries(state) = &mut self.state else {
                    return Err("Invalid Pinecone field continuation".to_owned());
                };
                state.result.insert(key, value);
            }
            Pending::MergeNested => {
                let Outcome::Node(value) = outcome else {
                    return Err("Invalid Pinecone nested translation result".to_owned());
                };
                let FrameState::Entries(state) = &mut self.state else {
                    return Err("Invalid Pinecone nested continuation".to_owned());
                };
                merge_flattened(value, &mut state.result, &mut state.all_conditions);
            }
            Pending::InsertNormalizedOperator(operator) => {
                let Outcome::Node(value) = outcome else {
                    return Err("Invalid Pinecone logical operator result".to_owned());
                };
                let FrameState::Normalize(state) = &mut self.state else {
                    return Err("Invalid Pinecone logical operator continuation".to_owned());
                };
                state.result.insert(operator, value);
            }
            Pending::InsertNormalized(path) => {
                let Outcome::Normalized {
                    fields,
                    all_conditions,
                } = outcome
                else {
                    return Err("Invalid Pinecone operator normalization result".to_owned());
                };
                let FrameState::Entries(state) = &mut self.state else {
                    return Err("Invalid Pinecone operator continuation".to_owned());
                };
                if !fields.is_empty() {
                    state.result.insert(path, Value::Object(fields));
                }
                state.all_conditions.extend(all_conditions);
            }
        }
        Ok(())
    }

    fn advance(&mut self) -> Result<Advance<'a>, String> {
        match &mut self.state {
            FrameState::StartNode(Work::Node(node, path)) => {
                let node = *node;
                let path = path.as_str();
                if node.is_null() || node.is_string() || node.is_number() || node.is_boolean() {
                    return Ok(Advance::Done(Outcome::Node(normalize_comparison(node))));
                }
                if let Some(values) = node.as_array() {
                    return Ok(Advance::Done(Outcome::Node(operator_value(
                        "$in",
                        normalize_array(values),
                    ))));
                }
                let Some(entries) = node.as_object() else {
                    return Ok(Advance::Done(Outcome::Node(node.clone())));
                };
                if let Some((operator, value)) = single_operator(entries) {
                    if is_logical(operator) {
                        if let Some(values) = value.as_array() {
                            return Ok(Advance::Replace(FrameState::LogicalArray(LogicalArray {
                                operator,
                                values,
                                index: 0,
                                translated: Vec::new(),
                                wrap: true,
                            })));
                        }
                        self.pending = Some(Pending::WrapLogical(operator.to_owned()));
                        return Ok(Advance::Push(Work::Node(value, String::new())));
                    }
                    return Ok(Advance::Done(Outcome::Node(translate_operator(
                        operator, value, path,
                    )?)));
                }
                let entries = ordered_entries(entries);
                Ok(Advance::Replace(FrameState::Entries(Entries {
                    entries,
                    index: 0,
                    path: path.to_owned(),
                    result: Map::new(),
                    all_conditions: Vec::new(),
                })))
            }
            FrameState::StartNode(_) => Err("Invalid Pinecone work frame".to_owned()),
            FrameState::Entries(state) => advance_entries(state, &mut self.pending),
            FrameState::Normalize(state) => advance_normalize(state, &mut self.pending),
            FrameState::LogicalArray(state) => {
                if let Some(value) = state.values.get(state.index) {
                    state.index = state
                        .index
                        .checked_add(1)
                        .ok_or_else(|| "Pinecone logical array index overflow".to_owned())?;
                    self.pending = Some(Pending::LogicalItem);
                    return Ok(Advance::Push(Work::Node(value, String::new())));
                }
                let value = Value::Array(std::mem::take(&mut state.translated));
                let value = if state.wrap {
                    singleton(state.operator, value)
                } else {
                    value
                };
                Ok(Advance::Done(Outcome::Node(value)))
            }
            FrameState::Ready(outcome) => {
                let replacement = Outcome::Node(Value::Null);
                Ok(Advance::Done(std::mem::replace(outcome, replacement)))
            }
        }
    }
}

fn evaluate(root: &Value) -> Result<Value, String> {
    let mut frames = vec![Frame::new(Work::Node(root, String::new()))];
    let mut returned = None;
    loop {
        if let Some(outcome) = returned.take() {
            let Some(parent) = frames.last_mut() else {
                return match outcome {
                    Outcome::Node(value) => Ok(value),
                    Outcome::Normalized { .. } => {
                        Err("Invalid Pinecone root translation result".to_owned())
                    }
                };
            };
            parent.accept(outcome)?;
        }
        let Some(frame) = frames.last_mut() else {
            return Err("Missing Pinecone translation frame".to_owned());
        };
        match frame.advance()? {
            Advance::Push(work) => frames.push(Frame::for_work(work)),
            Advance::Replace(state) => {
                let Some(frame) = frames.last_mut() else {
                    return Err("Missing Pinecone translation frame".to_owned());
                };
                frame.state = state;
            }
            Advance::Continue => {}
            Advance::Done(outcome) => {
                frames.pop();
                returned = Some(outcome);
            }
        }
    }
}

impl<'a> Frame<'a> {
    fn for_work(work: Work<'a>) -> Self {
        match work {
            Work::Node(node, path) => Self::new(Work::Node(node, path)),
            Work::NormalizeOperators(entries, path) => Self {
                state: FrameState::Normalize(Normalize {
                    entries: ordered_entries(entries),
                    index: 0,
                    path,
                    result: Map::new(),
                    all_conditions: Vec::new(),
                }),
                pending: None,
            },
            Work::Logical(operator, values) => Self {
                state: FrameState::LogicalArray(LogicalArray {
                    operator,
                    values,
                    index: 0,
                    translated: Vec::new(),
                    wrap: false,
                }),
                pending: None,
            },
        }
    }
}

fn advance_entries<'a>(
    state: &mut Entries<'a>,
    pending: &mut Option<Pending>,
) -> Result<Advance<'a>, String> {
    let Some((key, value)) = state.entries.get(state.index).copied() else {
        return Ok(Advance::Done(Outcome::Node(finish_conditions(
            std::mem::take(&mut state.result),
            std::mem::take(&mut state.all_conditions),
        ))));
    };
    state.index = state
        .index
        .checked_add(1)
        .ok_or_else(|| "Pinecone field index overflow".to_owned())?;
    let path = joined_path(&state.path, key);
    if is_operator(key) {
        if is_logical(key) {
            return schedule_operator(value, key, pending, Pending::InsertEntry(key.to_owned()));
        }
        state
            .result
            .insert(key.to_owned(), translate_operator(key, value, &state.path)?);
        return Ok(Advance::Continue);
    }
    if let Some(nested) = value.as_object() {
        if nested.len() == 1 && nested.contains_key("$all") {
            let all = nested
                .get("$all")
                .ok_or_else(|| "Missing Pinecone $all operand".to_owned())?;
            let translated = translate_operator("$all", all, &path)?;
            lift_conditions(translated, &mut state.all_conditions);
            return Ok(Advance::Continue);
        }
        if nested.is_empty() {
            state.result.insert(path, Value::Object(Map::new()));
            return Ok(Advance::Continue);
        }
        if nested.keys().any(|nested_key| is_operator(nested_key)) {
            *pending = Some(Pending::InsertNormalized(path.clone()));
            return Ok(Advance::Push(Work::NormalizeOperators(nested, path)));
        }
        *pending = Some(Pending::MergeNested);
        return Ok(Advance::Push(Work::Node(value, path)));
    }
    state.result.insert(path, translate_leaf(value));
    Ok(Advance::Continue)
}

fn advance_normalize<'a>(
    state: &mut Normalize<'a>,
    pending: &mut Option<Pending>,
) -> Result<Advance<'a>, String> {
    let Some((operator, value)) = state.entries.get(state.index).copied() else {
        return Ok(Advance::Done(Outcome::Normalized {
            fields: std::mem::take(&mut state.result),
            all_conditions: std::mem::take(&mut state.all_conditions),
        }));
    };
    state.index = state
        .index
        .checked_add(1)
        .ok_or_else(|| "Pinecone operator index overflow".to_owned())?;
    if operator == "$all" {
        let translated = translate_operator(operator, value, &state.path)?;
        lift_conditions(translated, &mut state.all_conditions);
        return Ok(Advance::Continue);
    }
    if is_operator(operator) {
        if is_logical(operator) {
            return schedule_operator(
                value,
                operator,
                pending,
                Pending::InsertNormalizedOperator(operator.to_owned()),
            );
        }
        state.result.insert(
            operator.to_owned(),
            translate_operator(operator, value, "")?,
        );
    } else {
        state.result.insert(operator.to_owned(), value.clone());
    }
    Ok(Advance::Continue)
}

fn schedule_operator<'a>(
    value: &'a Value,
    operator: &'a str,
    pending: &mut Option<Pending>,
    continuation: Pending,
) -> Result<Advance<'a>, String> {
    *pending = Some(continuation);
    if let Some(values) = value.as_array() {
        Ok(Advance::Push(Work::Logical(operator, values)))
    } else {
        Ok(Advance::Push(Work::Node(value, String::new())))
    }
}

fn translate_leaf(value: &Value) -> Value {
    if let Some(values) = value.as_array() {
        return operator_value("$in", normalize_array(values));
    }
    normalize_comparison(value)
}

fn translate_operator(operator: &str, value: &Value, path: &str) -> Result<Value, String> {
    if operator == "$all" {
        let Some(values) = value.as_array() else {
            return Err("A non-empty array is required for the $all operator".to_owned());
        };
        if values.is_empty() {
            return Err("A non-empty array is required for the $all operator".to_owned());
        }
        let conditions = values
            .iter()
            .map(|item| {
                let membership =
                    operator_value("$in", Value::Array(vec![normalize_comparison(item)]));
                singleton(path, membership)
            })
            .collect();
        return Ok(singleton("$and", Value::Array(conditions)));
    }
    if is_logical(operator) {
        return Err("Logical operators require iterative translation".to_owned());
    }
    Ok(normalize_comparison(value))
}

fn normalize_array(values: &[Value]) -> Value {
    Value::Array(values.iter().map(normalize_comparison).collect())
}

fn normalize_comparison(value: &Value) -> Value {
    let Some(number) = value.as_number() else {
        return value.clone();
    };
    match number.as_f64() {
        Some(value) if value == 0.0 && value.is_sign_negative() => Value::from(0),
        _ => value.clone(),
    }
}

fn operator_value(operator: &str, value: Value) -> Value {
    singleton(operator, value)
}

fn singleton(key: &str, value: Value) -> Value {
    let mut object = Map::new();
    object.insert(key.to_owned(), value);
    Value::Object(object)
}

fn finish_conditions(result: Map<String, Value>, all_conditions: Vec<Value>) -> Value {
    if all_conditions.is_empty() {
        return Value::Object(result);
    }
    let conditions = if result.is_empty() {
        all_conditions
    } else {
        let mut combined = Vec::with_capacity(all_conditions.len().saturating_add(1));
        combined.push(Value::Object(result));
        combined.extend(all_conditions);
        combined
    };
    singleton("$and", Value::Array(conditions))
}

fn merge_flattened(value: Value, result: &mut Map<String, Value>, all: &mut Vec<Value>) {
    if let Some(conditions) = value.get("$and").and_then(Value::as_array) {
        all.extend(conditions.iter().cloned());
    } else if let Some(fields) = value.as_object() {
        result.extend(
            fields
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
    }
}

fn lift_conditions(value: Value, all: &mut Vec<Value>) {
    if let Some(conditions) = value.get("$and").and_then(Value::as_array) {
        all.extend(conditions.iter().cloned());
    }
}

fn single_operator(entries: &Map<String, Value>) -> Option<(&str, &Value)> {
    if entries.len() != 1 {
        return None;
    }
    entries
        .iter()
        .next()
        .filter(|(operator, _)| is_operator(operator))
        .map(|(operator, value)| (operator.as_str(), value))
}

fn joined_path(current_path: &str, key: &str) -> String {
    if current_path.is_empty() {
        key.to_owned()
    } else {
        format!("{current_path}.{key}")
    }
}

fn is_operator(key: &str) -> bool {
    key.starts_with('$')
}

fn is_logical(key: &str) -> bool {
    matches!(key, "$and" | "$or" | "$not" | "$nor")
}

fn is_empty(value: &Value) -> bool {
    value.is_null()
        || value.as_object().is_some_and(Map::is_empty)
        || value.as_array().is_some_and(Vec::is_empty)
}

fn ordered_entries(object: &Map<String, Value>) -> Vec<(&str, &Value)> {
    let mut entries = object
        .iter()
        .map(|(key, value)| (key.as_str(), value))
        .collect::<Vec<_>>();
    entries.sort_by(
        |(left, _), (right, _)| match (array_index(left), array_index(right)) {
            (Some(left), Some(right)) => left.cmp(&right),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        },
    );
    entries
}

fn array_index(key: &str) -> Option<u32> {
    let index = key.parse::<u32>().ok()?;
    (index < u32::MAX && index.to_string() == key).then_some(index)
}
