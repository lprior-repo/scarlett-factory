//! Ordered PostgreSQL workflow journal write inputs and Core step-result merging.
//!
//! Oracle provenance: shipped `@mastra/pg/dist/index.js` journalEntries at 27623–27659
//! and pinned Core `packages/core/src/storage/workflow-snapshot.ts` at f342fd8
//! (`mergeStepResult`, lines 7–42 and 60–136).

use std::borrow::Cow;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::workflow_projection::array_index;

/// One journal row to be written by the PostgreSQL storage adapter.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct JournalWriteEntry<'a> {
    pub kind: &'static str,
    pub step_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<Cow<'a, Value>>,
}

/// Optional whole-state write fields; `Some(Value::Null)` is an explicit JSON null.
#[derive(Clone, Copy, Debug, Default)]
pub struct WorkflowWriteState<'a> {
    pub state: Option<&'a Value>,
    pub state_base: Option<&'a Value>,
    pub state_patch: Option<&'a Value>,
}

/// Construct `journalEntries` in JavaScript `Object.entries` order.
///
/// Explicit null payloads remain present. An absent `state` differs from `Some(null)`.
pub fn journal_entries<'a>(
    steps: &'a Map<String, Value>,
    state: WorkflowWriteState<'a>,
    checkpoint: bool,
    step_patches: &'a Map<String, Value>,
) -> Vec<JournalWriteEntry<'a>> {
    let mut entries = Vec::with_capacity(
        steps.len()
            + step_patches.len()
            + usize::from(state.state.is_some() || state.state_base.is_some() || checkpoint)
            + usize::from(state.state.is_none() && state.state_patch.is_some()),
    );
    append_step_entries(&mut entries, steps, "step");
    append_step_entries(&mut entries, step_patches, "step-patch");
    if let Some(payload) = state.state {
        entries.push(JournalWriteEntry {
            kind: "state",
            step_id: None,
            payload: Some(Cow::Borrowed(payload)),
        });
    } else if let Some(payload) = state.state_base {
        entries.push(JournalWriteEntry {
            kind: "state-base",
            step_id: None,
            payload: Some(Cow::Borrowed(payload)),
        });
    } else if checkpoint {
        entries.push(JournalWriteEntry {
            kind: "state",
            step_id: None,
            payload: Some(Cow::Owned(Value::Object(Map::new()))),
        });
    }
    if state.state.is_none()
        && let Some(payload) = state.state_patch
    {
        entries.push(JournalWriteEntry {
            kind: "state-patch",
            step_id: None,
            payload: Some(Cow::Borrowed(payload)),
        });
    }
    entries
}

fn append_step_entries<'a>(
    entries: &mut Vec<JournalWriteEntry<'a>>,
    fields: &'a Map<String, Value>,
    kind: &'static str,
) {
    let start = entries.len();
    entries.extend(fields.iter().map(|(step_id, payload)| JournalWriteEntry {
        kind,
        step_id: Some(step_id),
        payload: Some(Cow::Borrowed(payload)),
    }));
    let added = &mut entries[start..];
    let order =
        |entry: &JournalWriteEntry<'_>| entry.step_id.and_then(array_index).unwrap_or(u32::MAX);
    if !added.iter().map(order).is_sorted() {
        added.sort_by_key(order);
    }
}

/// Merge a newly written Core StepResult with its previously stored result.
///
/// Foreach output arrays merge element-wise, pending markers reset only resettable slots,
/// first failure status/error metadata remains durable, and nested child run IDs accumulate.
pub fn merge_step_result(existing: Option<&Value>, result: &Value) -> Value {
    let existing_object = existing.and_then(Value::as_object);
    let result_object = result.as_object();
    let merged_output = existing
        .zip(result_object)
        .and_then(|(previous, next)| merge_output(previous, next));
    let merged_arrays = merged_output.is_some();
    let mut merged = match (existing_object, result_object, merged_output) {
        (Some(previous), Some(next), Some((output, has_pending))) => {
            let mut fields = Map::with_capacity(previous.len());
            let mut output = Value::Array(output);
            for (key, previous_value) in previous {
                let value = if key == "output" {
                    std::mem::take(&mut output)
                } else if has_pending {
                    previous_value.clone()
                } else {
                    next.get(key).unwrap_or(previous_value).clone()
                };
                fields.insert(key.clone(), value);
            }
            if !has_pending {
                fields.extend(
                    next.iter()
                        .filter(|(key, _)| !previous.contains_key(*key))
                        .map(|(key, value)| (key.clone(), value.clone())),
                );
            }
            Value::Object(fields)
        }
        _ => result.clone(),
    };
    if merged_arrays {
        preserve_failed_result(&mut merged, existing);
    }
    preserve_nested_run_ids(&mut merged, existing, result);
    merged
}

fn merge_output(existing: &Value, result: &Map<String, Value>) -> Option<(Vec<Value>, bool)> {
    let old = existing.get("output")?.as_array()?;
    let new = result.get("output")?.as_array()?;
    let has_pending = new.iter().any(is_pending_marker);
    let output = (0..old.len().max(new.len()))
        .filter_map(|index| {
            let old_value = old.get(index);
            let new_value = new.get(index);
            match new_value {
                Some(value) if is_pending_marker(value) => match old_value {
                    None => Some(Value::Null),
                    Some(previous) if can_reset_with_pending_marker(previous) => Some(Value::Null),
                    Some(previous) => Some(previous.clone()),
                },
                Some(value) if !value.is_null() && !has_pending => Some(value.clone()),
                Some(_) if old_value.is_none() => Some(Value::Null),
                Some(_) | None => old_value.cloned(),
            }
        })
        .collect();
    Some((output, has_pending))
}

fn is_pending_marker(value: &Value) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == 1 && object.get("__mastra_pending__") == Some(&Value::Bool(true))
    })
}

fn can_reset_with_pending_marker(value: &Value) -> bool {
    if value.is_null() || is_pending_marker(value) {
        return true;
    }
    value.as_object().is_some_and(|object| {
        let suspended_step = object.get("status").and_then(Value::as_str) == Some("suspended")
            && (object.contains_key("suspendPayload") || object.contains_key("suspendedAt"));
        let queued = object.get("__mastra_foreach_queued__") == Some(&Value::Bool(true));
        suspended_step || queued
    })
}

fn preserve_failed_result(merged: &mut Value, existing: Option<&Value>) {
    let Some(previous) =
        existing.filter(|value| value.get("status").and_then(Value::as_str) == Some("failed"))
    else {
        return;
    };
    let Some(fields) = merged.as_object_mut() else {
        return;
    };
    fields.insert("status".to_owned(), Value::String("failed".to_owned()));
    copy_if_present(previous, fields, "error");
    copy_if_present(previous, fields, "endedAt");
    if let Some(failed_index) = previous.pointer("/metadata/foreachFailedIndex") {
        update_object_field(fields, "metadata", |metadata| {
            metadata.insert("foreachFailedIndex".to_owned(), failed_index.clone());
        });
    }
}

fn copy_if_present(source: &Value, target: &mut Map<String, Value>, key: &str) {
    match source.get(key) {
        Some(value) => {
            target.insert(key.to_owned(), value.clone());
        }
        None => {
            drop(target.remove(key));
        }
    }
}

fn preserve_nested_run_ids(merged: &mut Value, existing: Option<&Value>, result: &Value) {
    let old_ids = existing.and_then(|value| value.pointer("/metadata/foreachNestedRunIds"));
    let new_ids = result.pointer("/metadata/foreachNestedRunIds");
    if !is_truthy(old_ids) && !is_truthy(new_ids) {
        return;
    }
    let Some(fields) = merged.as_object_mut() else {
        return;
    };
    update_object_field(fields, "metadata", |metadata| {
        update_object_field(metadata, "foreachNestedRunIds", |ids| {
            if let Some(old) = old_ids.and_then(Value::as_object) {
                let mut existing = old.clone();
                existing.append(ids);
                *ids = existing;
            }
        });
    });
}

fn update_object_field(
    fields: &mut Map<String, Value>,
    key: &str,
    update: impl FnOnce(&mut Map<String, Value>),
) {
    if let Some(Value::Object(object)) = fields.get_mut(key) {
        update(object);
    } else {
        let mut object = Map::new();
        update(&mut object);
        fields.insert(key.to_owned(), Value::Object(object));
    }
}

fn is_truthy(value: Option<&Value>) -> bool {
    value.is_some_and(|value| {
        !value.is_null()
            && value != &Value::Bool(false)
            && !value.as_f64().is_some_and(|number| number == 0.0)
            && value.as_str() != Some("")
    })
}
