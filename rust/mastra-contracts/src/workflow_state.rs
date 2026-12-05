//! Absolute journal operations between two JSON workflow states.

use serde::Serialize;
use serde_json::{Map, Value};
use std::{iter::Enumerate, slice};

use crate::vector_filter::ObjectFields;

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
