//! Projection of journal entries into the public workflow run shape.

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::workflow_journal::{WorkflowJournalError, WorkflowRunEntry, materialize_state};
use crate::workflow_steps::{WorkflowStepsError, latest_step_results};

/// Step result fields kept by storage summary queries and the portable projection.
pub const STEP_RESULT_SUMMARY_FIELDS: [&str; 6] = [
    "status",
    "startedAt",
    "endedAt",
    "suspendedAt",
    "resumedAt",
    "metadata",
];

/// Errors raised while projecting a run from its journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkflowProjectionError {
    Journal(WorkflowJournalError),
    Steps(WorkflowStepsError),
}

impl std::fmt::Display for WorkflowProjectionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Journal(error) => write!(formatter, "{error}"),
            Self::Steps(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for WorkflowProjectionError {}

impl From<WorkflowJournalError> for WorkflowProjectionError {
    fn from(error: WorkflowJournalError) -> Self {
        Self::Journal(error)
    }
}

impl From<WorkflowStepsError> for WorkflowProjectionError {
    fn from(error: WorkflowStepsError) -> Self {
        Self::Steps(error)
    }
}

/// Keep only defined summary fields, retaining `null` values and their source values.
pub fn summarize_step_result(result: &Value) -> Value {
    let Some(source) = result.as_object() else {
        return Value::Object(Map::new());
    };
    let summary: Map<String, Value> = STEP_RESULT_SUMMARY_FIELDS
        .iter()
        .filter_map(|field| {
            source
                .get(*field)
                .map(|value| ((*field).to_owned(), value.clone()))
        })
        .collect();
    Value::Object(summary)
}

/// Select top-level state keys. With no key list, the state is borrowed unchanged.
///
/// Selecting keys follows assignment to a normal JavaScript object, including the inherited
/// `__proto__` setter. Integer-index keys come before ordinary keys.
pub fn pick_state_keys<'a>(state: &'a Value, keys: Option<&[String]>) -> Cow<'a, Value> {
    let Some(keys) = keys else {
        return Cow::Borrowed(state);
    };
    let Some(source) = state.as_object() else {
        return Cow::Owned(Value::Object(Map::new()));
    };
    Cow::Owned(select_state_fields(Cow::Borrowed(source), keys))
}

pub(crate) fn take_state_keys(state: Value, keys: Option<&[String]>) -> Value {
    let Some(keys) = keys else {
        return state;
    };
    let Value::Object(source) = state else {
        return Value::Object(Map::new());
    };
    select_state_fields(Cow::Owned(source), keys)
}

fn select_state_fields(mut source: Cow<'_, Map<String, Value>>, keys: &[String]) -> Value {
    let mut picked = Map::new();
    let mut has_proto_setter = true;
    for key in keys {
        if has_proto_setter && key == "__proto__" {
            if let Some(value) = source.get(key) {
                has_proto_setter = !(value.is_null()
                    || value
                        .as_object()
                        .is_some_and(|prototype| prototype.contains_key("__proto__")));
            }
        } else if !picked.contains_key(key) {
            let property = match &mut source {
                Cow::Borrowed(source) => source
                    .get_key_value(key)
                    .map(|(key, value)| (key.clone(), value.clone())),
                Cow::Owned(source) => source.swap_remove_entry(key),
            };
            if let Some((key, value)) = property {
                picked.insert(key, value);
            }
        }
    }
    Value::Object(js_property_order(picked))
}

/// Rebuild a workflow run by replacing header context and value with journal projections.
pub fn materialize_workflow_run(
    header: Map<String, Value>,
    entries: &[WorkflowRunEntry],
    base: Option<&Value>,
) -> Result<Value, WorkflowProjectionError> {
    let latest = latest_step_results(entries, None)?;
    let context = latest
        .into_iter()
        .fold(Map::new(), |mut context, (step_id, result)| {
            context.insert(step_id.to_owned(), result.into_owned());
            context
        });
    let value = materialize_state(entries, None, base)?;
    let mut run = js_property_order(header);
    run.insert(
        "context".to_owned(),
        Value::Object(js_property_order(context)),
    );
    run.insert("value".to_owned(), value);
    Ok(Value::Object(run))
}

pub(crate) fn js_property_order(properties: Map<String, Value>) -> Map<String, Value> {
    let already_ordered = properties
        .keys()
        .map(|key| array_index(key).map_or(u32::MAX, |index| index))
        .is_sorted();
    if already_ordered {
        return properties;
    }
    let (indices, ordinary) = properties.into_iter().fold(
        (BTreeMap::new(), Vec::new()),
        |(mut indices, mut ordinary), (key, value)| {
            match array_index(&key) {
                Some(index) => {
                    indices.insert(index, (key, value));
                }
                None => ordinary.push((key, value)),
            }
            (indices, ordinary)
        },
    );
    indices.into_values().chain(ordinary).collect()
}

pub(crate) fn array_index(key: &str) -> Option<u32> {
    match key.as_bytes() {
        [b'0'] => Some(0),
        [b'1'..=b'9', rest @ ..] if rest.iter().all(u8::is_ascii_digit) => {
            key.parse().ok().filter(|index| *index != u32::MAX)
        }
        _ => None,
    }
}
