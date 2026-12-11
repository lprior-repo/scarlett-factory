//! Task-list operations over raw stored items, mirroring the dist's `getTasksFromSnapshot`,
//! `getOpsFromDelta`, `applyOps`, `effectivePriorTasks` and `taskFingerprint`.
//!
//! Items stay raw JSON: a stored row that is not a well-formed task flows through the same
//! property reads and coercions the dist performs, so a malformed item behaves identically.

use crate::js::{TypeError, length_prefixed, opt_prop, prop, strict_eq};
use serde_json::{Value, json};

/// One change to the task list, in the dist's `{op, task}` / `{op, id}` shape.
#[derive(Clone, Debug, PartialEq)]
pub enum DeltaOp {
    Add {
        task: Value,
    },
    Update {
        task: Value,
    },
    /// `id` is `None` when the removed item had no `id` property (JS `undefined`).
    Remove {
        id: Option<Value>,
    },
}

impl DeltaOp {
    /// The persisted `{op, task}` / `{op, id}` JSON the dist stores in delta metadata.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Add { task } => json!({"op": "add", "task": task}),
            Self::Update { task } => json!({"op": "update", "task": task}),
            Self::Remove { id: Some(id) } => json!({"op": "remove", "id": id}),
            Self::Remove { id: None } => json!({"op": "remove"}),
        }
    }
}

/// `value?.k1?.k2…`: optional-chaining read through nested keys.
pub fn nested<'a>(value: Option<&'a Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().fold(value, |node, key| opt_prop(node, key))
}

/// `getTasksFromSnapshot`: `snapshot.metadata.value.tasks` when it is an array, else empty.
pub fn snapshot_tasks(snapshot: Option<&Value>) -> Vec<Value> {
    match nested(snapshot, &["metadata", "value", "tasks"]) {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

/// `getOpsFromDelta`: `delta.metadata.delta.ops` parsed as ops, empty unless it is an array.
pub fn parse_delta_ops(delta: &Value) -> Result<Vec<DeltaOp>, TypeError> {
    match nested(Some(delta), &["metadata", "delta", "ops"]) {
        Some(Value::Array(ops)) => ops.iter().map(parse_op).collect(),
        _ => Ok(Vec::new()),
    }
}

/// One stored op. `op.op === "remove"` removes; anything else upserts `op.task`, so a missing
/// `task` (JS `undefined`) is read as `null`: both always end in a TypeError in the dist.
fn parse_op(op: &Value) -> Result<DeltaOp, TypeError> {
    let task = || Ok(prop(Some(op), "task")?.cloned().unwrap_or(Value::Null));
    match prop(Some(op), "op")? {
        Some(Value::String(kind)) if kind == "remove" => Ok(DeltaOp::Remove {
            id: prop(Some(op), "id")?.cloned(),
        }),
        Some(Value::String(kind)) if kind == "add" => Ok(DeltaOp::Add { task: task()? }),
        _ => Ok(DeltaOp::Update { task: task()? }),
    }
}

/// First index whose `id` is strictly equal to `id`.
fn position(list: &[Value], id: Option<&Value>) -> Result<Option<usize>, TypeError> {
    for (index, item) in list.iter().enumerate() {
        if strict_eq(prop(Some(item), "id")?, id) {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

/// Apply ops in order (`applyOps`): removes splice, upserts replace in place or append.
pub fn apply_ops(tasks: &[Value], ops: &[DeltaOp]) -> Result<Vec<Value>, TypeError> {
    let mut next = tasks.to_vec();
    for op in ops {
        match op {
            DeltaOp::Remove { id } => {
                if let Some(index) = position(&next, id.as_ref())? {
                    next.remove(index);
                }
            }
            DeltaOp::Add { task } | DeltaOp::Update { task } => {
                match position(&next, prop(Some(task), "id")?)? {
                    Some(index) => next[index] = task.clone(),
                    None => next.push(task.clone()),
                }
            }
        }
    }
    Ok(next)
}

/// Replay the deltas since the snapshot onto its tasks (`effectivePriorTasks`).
pub fn effective_prior_tasks(
    snapshot: &[Value],
    deltas: &[Vec<DeltaOp>],
) -> Result<Vec<Value>, TypeError> {
    deltas
        .iter()
        .try_fold(snapshot.to_vec(), |tasks, ops| apply_ops(&tasks, ops))
}

/// Length-prefixed `id`, `status`, `content`, `activeForm` (`taskFingerprint`).
pub fn fingerprint(task: &Value) -> Result<String, TypeError> {
    Ok(format!(
        "{}{}{}{}",
        length_prefixed(prop(Some(task), "id")?)?,
        length_prefixed(prop(Some(task), "status")?)?,
        length_prefixed(prop(Some(task), "content")?)?,
        length_prefixed(prop(Some(task), "activeForm")?)?,
    ))
}

/// The stable cache key over the current list (`stableTasksCacheKey`).
pub fn cache_key(tasks: &[Value]) -> Result<String, TypeError> {
    let parts = tasks
        .iter()
        .map(fingerprint)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(format!("tasks:{}", parts.join("|")))
}
