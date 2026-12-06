//! Portable JSON projection of newly completed foreach progress into a prior step copy.

use std::borrow::Cow;

use serde::Serialize;
use serde_json::Value;

use crate::workflow_checkpoint::json_length;
use crate::workflow_state::{OwnedPatchOp, OwnedSegment};

/// The result of projecting a running foreach's newly finished items.
#[derive(Clone, Debug, PartialEq)]
pub enum ForeachProgressPatch<'a> {
    NotApplicable,
    Unchanged,
    Patch {
        ops: Vec<OwnedPatchOp>,
        entries: Vec<ForeachProgressEntry<'a>>,
        written: &'a Value,
        bytes: u64,
    },
}

/// One newly completed entry, in the order visited by the foreach indices.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ForeachProgressEntry<'a> {
    pub key: String,
    pub value: Cow<'a, Value>,
}

/// Derive the ordered patch that adds completed foreach items to a stored step copy.
///
/// Repeated indices are preserved, and only keys already owned by the stored progress or absent
/// from live progress are skipped. String indices follow JavaScript UTF-16 units. A selected lone
/// surrogate is not representable as a Rust JSON string and makes the result not applicable.
#[must_use]
pub fn foreach_progress_patch<'a>(
    prior_json: &'a Value,
    prior_bytes: u64,
    result_json: &'a Value,
    indices: &[usize],
) -> ForeachProgressPatch<'a> {
    let Some(written) =
        nested(prior_json, &["metadata", "foreachProgress"]).filter(|value| is_object(value))
    else {
        return ForeachProgressPatch::NotApplicable;
    };
    let Some(live) =
        nested(result_json, &["metadata", "foreachProgress"]).filter(|value| is_truthy(value))
    else {
        return ForeachProgressPatch::NotApplicable;
    };

    let patch = indices.iter().try_fold(
        (Vec::new(), Vec::new(), prior_bytes),
        |(mut ops, mut entries, bytes), index| {
            let mut key = None;
            if has_own(written, *index, &mut key) {
                return Some((ops, entries, bytes));
            }
            let value = match own_value(live, *index, &mut key) {
                LiveValue::Missing => return Some((ops, entries, bytes)),
                LiveValue::Unrepresentable => return None,
                LiveValue::Borrowed(value) => Cow::Borrowed(value),
                LiveValue::Owned(value) => Cow::Owned(value),
            };
            let key = key.unwrap_or_else(|| index.to_string());
            let key_units = u64::try_from(key.len()).unwrap_or(u64::MAX);
            let increment = key_units
                .saturating_add(json_length(&value))
                .saturating_add(4);
            ops.push(OwnedPatchOp::Set {
                path: vec![
                    OwnedSegment::Key("metadata".to_owned()),
                    OwnedSegment::Key("foreachProgress".to_owned()),
                    OwnedSegment::Key(key.clone()),
                ],
                value: value.as_ref().clone(),
            });
            entries.push(ForeachProgressEntry { key, value });
            Some((ops, entries, bytes.saturating_add(increment)))
        },
    );
    let Some((ops, entries, bytes)) = patch else {
        return ForeachProgressPatch::NotApplicable;
    };
    if ops.is_empty() {
        ForeachProgressPatch::Unchanged
    } else {
        ForeachProgressPatch::Patch {
            ops,
            entries,
            written,
            bytes,
        }
    }
}

fn nested<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(value, |current, key| match current {
        Value::Object(fields) => fields.get(*key),
        _ => None,
    })
}

fn is_object(value: &Value) -> bool {
    matches!(value, Value::Object(_) | Value::Array(_))
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn has_own(value: &Value, index: usize, key: &mut Option<String>) -> bool {
    match value {
        Value::Object(fields) => fields.contains_key(key.get_or_insert_with(|| index.to_string())),
        Value::Array(values) => values.get(index).is_some(),
        _ => false,
    }
}

enum LiveValue<'a> {
    Missing,
    Borrowed(&'a Value),
    Owned(Value),
    Unrepresentable,
}

fn own_value<'a>(value: &'a Value, index: usize, key: &mut Option<String>) -> LiveValue<'a> {
    match value {
        Value::Object(fields) => fields
            .get(key.get_or_insert_with(|| index.to_string()).as_str())
            .map_or(LiveValue::Missing, LiveValue::Borrowed),
        Value::Array(values) => values
            .get(index)
            .map_or(LiveValue::Missing, LiveValue::Borrowed),
        Value::String(value) => {
            value
                .encode_utf16()
                .nth(index)
                .map_or(LiveValue::Missing, |unit| {
                    match char::from_u32(u32::from(unit)) {
                        Some(character) => LiveValue::Owned(Value::String(character.to_string())),
                        None => LiveValue::Unrepresentable,
                    }
                })
        }
        _ => LiveValue::Missing,
    }
}
