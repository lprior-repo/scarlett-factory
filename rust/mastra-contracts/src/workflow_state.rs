//! Absolute journal operations between two JSON workflow states.

use serde::Serialize;
use serde_json::{Map, Value};
use std::{iter::Enumerate, slice};

use crate::vector_filter::{ObjectFields, array_index as canonical_array_index};

/// A numeric array index or a literal object key, including keys made of digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Segment<'a> {
    Key(&'a str),
    Index(usize),
}

/// Journal values borrow the new state; keys can borrow either state.
#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum PatchOp<'a> {
    Set {
        path: Vec<Segment<'a>>,
        value: &'a Value,
    },
    Delete {
        path: Vec<Segment<'a>>,
    },
}

/// Owned form accepted by the JSON-portable patch application boundary.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum OwnedPatchOp {
    Set {
        path: Vec<OwnedSegment>,
        value: Value,
    },
    Delete {
        path: Vec<OwnedSegment>,
    },
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize, Serialize)]
#[serde(untagged)]
pub enum OwnedSegment {
    Key(String),
    Index(usize),
}

/// A patch path cannot be represented faithfully by a dense JSON value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatchApplyError {
    NonPortableArrayPath,
    SparseArrayPath,
    InvalidContainerPath,
}

impl std::fmt::Display for PatchApplyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonPortableArrayPath => formatter.write_str("array path is not a JSON index"),
            Self::SparseArrayPath => formatter.write_str("array path would create a sparse array"),
            Self::InvalidContainerPath => {
                formatter.write_str("nonempty path requires a container root")
            }
        }
    }
}

impl std::error::Error for PatchApplyError {}

impl OwnedSegment {
    fn array_index(&self) -> Option<usize> {
        match self {
            Self::Index(index) => (*index < u32::MAX as usize).then_some(*index),
            Self::Key(key) => {
                canonical_array_index(key).and_then(|index| usize::try_from(index).ok())
            }
        }
    }

    fn into_object_key(self) -> String {
        match self {
            Self::Key(key) => key,
            Self::Index(index) => index.to_string(),
        }
    }
}

fn set_child(
    container: &mut Value,
    segment: OwnedSegment,
    value: Value,
) -> Result<(), PatchApplyError> {
    match container {
        Value::Object(object) => {
            object.insert(segment.into_object_key(), value);
        }
        Value::Array(array) => {
            let index = segment
                .array_index()
                .ok_or(PatchApplyError::NonPortableArrayPath)?;
            if index > array.len() {
                return Err(PatchApplyError::SparseArrayPath);
            }
            if index == array.len() {
                array.push(value);
            } else if let Some(slot) = array.get_mut(index) {
                *slot = value;
            }
        }
        _ => return Err(PatchApplyError::InvalidContainerPath),
    }
    Ok(())
}

fn delete_child(container: &mut Value, segment: OwnedSegment) -> Result<(), PatchApplyError> {
    match container {
        Value::Object(object) => {
            object.shift_remove(&segment.into_object_key());
        }
        Value::Array(array) => {
            let index = segment
                .array_index()
                .ok_or(PatchApplyError::NonPortableArrayPath)?;
            if let Some(slot) = array.get_mut(index) {
                *slot = Value::Null;
            }
        }
        _ => return Err(PatchApplyError::InvalidContainerPath),
    }
    Ok(())
}

fn apply_one(root: &mut Value, op: OwnedPatchOp) -> Result<(), PatchApplyError> {
    let (path, replacement) = match op {
        OwnedPatchOp::Set { path, value } => (path, Some(value)),
        OwnedPatchOp::Delete { path } => (path, None),
    };
    let mut path = path.into_iter();
    let Some(leaf) = path.next_back() else {
        if let Some(value) = replacement {
            *root = value;
        }
        return Ok(());
    };
    let mut container = root;
    let mut path = path.peekable();
    while let Some(segment) = path.next() {
        let next = path.peek().unwrap_or(&leaf);
        let Some(child) = child_mut_or_create(container, segment, next, replacement.is_some())?
        else {
            return Ok(());
        };
        container = child;
    }
    match replacement {
        Some(value) => set_child(container, leaf, value),
        None => delete_child(container, leaf),
    }
}

fn child_mut_or_create<'a>(
    container: &'a mut Value,
    segment: OwnedSegment,
    next: &OwnedSegment,
    create: bool,
) -> Result<Option<&'a mut Value>, PatchApplyError> {
    match container {
        Value::Object(object) => {
            let key = segment.into_object_key();
            let child = if create {
                object.entry(key).or_insert_with(|| empty_container(next))
            } else if let Some(child) = object.get_mut(&key) {
                child
            } else {
                return Ok(None);
            };
            if !create && !child.is_object() && !child.is_array() {
                return Ok(None);
            }
            if create && !child.is_object() && !child.is_array() {
                *child = empty_container(next);
            }
            Ok(Some(child))
        }
        Value::Array(array) => {
            let index = segment
                .array_index()
                .ok_or(PatchApplyError::NonPortableArrayPath)?;
            if index > array.len() {
                return if create {
                    Err(PatchApplyError::SparseArrayPath)
                } else {
                    Ok(None)
                };
            }
            if index == array.len() {
                if !create {
                    return Ok(None);
                }
                array.push(empty_container(next));
            }
            let child = array
                .get_mut(index)
                .ok_or(PatchApplyError::SparseArrayPath)?;
            if !create && !child.is_object() && !child.is_array() {
                return Ok(None);
            }
            if create && !child.is_object() && !child.is_array() {
                *child = empty_container(next);
            }
            Ok(Some(child))
        }
        _ => Err(PatchApplyError::InvalidContainerPath),
    }
}

fn empty_container(next: &OwnedSegment) -> Value {
    match next {
        OwnedSegment::Index(_) => Value::Array(Vec::new()),
        OwnedSegment::Key(_) => Value::Object(Map::new()),
    }
}

/// Apply JSON-portable Core journal operations, consuming set values.
///
/// A nonempty path requires an object or array root. Array paths use canonical
/// indices and may replace elements or append, but cannot introduce gaps. An
/// array delete represents the resulting JavaScript hole as JSON `null`.
pub fn apply_state_patch(root: Value, ops: Vec<OwnedPatchOp>) -> Result<Value, PatchApplyError> {
    apply_owned_ops(root, ops)
}

pub(super) fn apply_owned_ops(
    root: Value,
    ops: impl IntoIterator<Item = OwnedPatchOp>,
) -> Result<Value, PatchApplyError> {
    ops.into_iter().try_fold(root, |mut state, op| {
        apply_one(&mut state, op)?;
        Ok(state)
    })
}

enum Change<'a> {
    Compare(Option<&'a Value>, &'a Value),
    Delete,
}

enum Children<'a> {
    Array {
        previous: &'a [Value],
        next: Enumerate<slice::Iter<'a, Value>>,
    },
    Object {
        previous: &'a Map<String, Value>,
        next: &'a Map<String, Value>,
        removals: ObjectFields<'a>,
        updates: ObjectFields<'a>,
    },
}

impl<'a> Iterator for Children<'a> {
    type Item = (Segment<'a>, Change<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Array { previous, next } => next.next().map(|(index, value)| {
                (
                    Segment::Index(index),
                    Change::Compare(previous.get(index), value),
                )
            }),
            Self::Object {
                previous,
                next,
                removals,
                updates,
            } => {
                // Emit this object's removals before descending into any changed key.
                if let Some((key, _)) = removals.find(|(key, _)| !next.contains_key(*key)) {
                    return Some((Segment::Key(key), Change::Delete));
                }
                updates.next().map(|(key, value)| {
                    (Segment::Key(key), Change::Compare(previous.get(key), value))
                })
            }
        }
    }
}

fn expand<'a>(
    previous: Option<&'a Value>,
    next: &'a Value,
    path: &[Segment<'a>],
    ops: &mut Vec<PatchOp<'a>>,
) -> Option<Children<'a>> {
    match (previous, next) {
        (Some(Value::Array(previous)), Value::Array(next)) if previous.len() <= next.len() => {
            return Some(Children::Array {
                previous,
                next: next.iter().enumerate(),
            });
        }
        (Some(Value::Object(previous)), Value::Object(next)) => {
            return Some(Children::Object {
                previous,
                next,
                removals: ObjectFields::new(previous),
                updates: ObjectFields::new(next),
            });
        }
        (Some(Value::Number(previous)), Value::Number(next))
            if previous.as_f64() == next.as_f64() =>
        {
            return None;
        }
        (Some(previous), next) if previous == next => return None,
        _ => {}
    }
    ops.push(PatchOp::Set {
        path: path.to_vec(),
        value: next,
    });
    None
}

/// Compute the ordered `diffState` journal. Shortened arrays are replaced in full;
/// growing arrays use absolute indices. Input numbers are compared as JS numbers.
#[must_use]
pub fn diff_state<'a>(previous: &'a Value, next: &'a Value) -> Vec<PatchOp<'a>> {
    let mut ops = Vec::new();
    let Some(root) = expand(Some(previous), next, &[], &mut ops) else {
        return ops;
    };
    let mut stack = vec![root];
    let mut path = Vec::new();
    while let Some(frame) = stack.last_mut() {
        if let Some((segment, change)) = frame.next() {
            path.push(segment);
            match change {
                Change::Compare(previous, next) => {
                    if let Some(children) = expand(previous, next, &path, &mut ops) {
                        stack.push(children);
                        continue;
                    }
                }
                Change::Delete => ops.push(PatchOp::Delete { path: path.clone() }),
            }
        } else {
            stack.pop();
        }
        path.truncate(path.len().saturating_sub(1));
    }
    ops
}
