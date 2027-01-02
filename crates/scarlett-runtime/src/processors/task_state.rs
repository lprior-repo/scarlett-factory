use crate::processors::js::TypeError;
use crate::processors::task_diff::diff_tasks;
use crate::processors::task_ops::{
    DeltaOp, cache_key, effective_prior_tasks, nested, parse_delta_ops,
};
use crate::processors::task_render::{render_delta, render_task_list};
use serde_json::{Value, json};

pub const TASKS_STATE_ID: &str = "tasks";
pub const TASK_STATE_TYPE: &str = "task";
pub const DELTA_SNAPSHOT_CAP: usize = 10;

#[derive(Clone, Debug, PartialEq)]
pub enum TaskSignal {
    Snapshot {
        cache_key: String,
        contents: String,
        tasks: Vec<Value>,
    },
    Delta {
        cache_key: String,
        contents: String,
        ops: Vec<DeltaOp>,
        tasks: Vec<Value>,
    },
}

impl TaskSignal {
    pub fn metadata(&self) -> Value {
        match self {
            Self::Snapshot { tasks, .. } => json!({"value": {"tasks": tasks}}),
            Self::Delta { ops, tasks, .. } => json!({
                "value": {"tasks": tasks},
                "delta": {"ops": ops.iter().map(DeltaOp::to_json).collect::<Vec<_>>()},
            }),
        }
    }
}

pub struct TaskSignalInput<'a> {
    pub last_snapshot: Option<&'a Value>,
    pub deltas_since_snapshot: &'a [Value],
    pub carried: Option<&'a Value>,
    pub stored: Option<&'a Value>,
    pub context_has_snapshot: bool,
}

fn carried_items(value: Option<&Value>) -> Option<&[Value]> {
    let Some(Value::Array(items)) = value else {
        return None;
    };
    let well_formed = items.iter().all(|item| {
        matches!(item, Value::Object(map)
            if ["id", "content", "status", "activeForm"]
                .iter()
                .all(|key| matches!(map.get(*key), Some(Value::String(_)))))
    });
    well_formed.then_some(items.as_slice())
}

fn snapshot_items(snapshot: Option<&Value>) -> &[Value] {
    match nested(snapshot, &["metadata", "value", "tasks"]) {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

pub fn compute_signal(input: &TaskSignalInput<'_>) -> Result<Option<TaskSignal>, TypeError> {
    let deltas = input
        .deltas_since_snapshot
        .iter()
        .map(parse_delta_ops)
        .collect::<Result<Vec<_>, _>>()?;
    let snapshot = snapshot_items(input.last_snapshot);
    let prior_owned = if deltas.is_empty() {
        None
    } else {
        Some(effective_prior_tasks(snapshot, &deltas)?)
    };
    let prior = match prior_owned.as_deref() {
        Some(prior) => prior,
        None => snapshot,
    };
    let current_owned = match (carried_items(input.carried), input.stored) {
        (Some(items), _) => Some(items.to_vec()),
        (None, Some(Value::Array(items))) => Some(items.clone()),
        (None, _) => None,
    };
    let shared = current_owned.is_none();
    let current = match current_owned.as_deref() {
        Some(current) => current,
        None => prior,
    };
    if current.is_empty() && prior.is_empty() {
        return Ok(None);
    }
    let has_base = input
        .last_snapshot
        .is_some_and(|snapshot| !snapshot.is_null())
        && input.context_has_snapshot;
    let ops = diff_tasks(prior, current, shared)?;
    if ops.is_empty() && has_base {
        return Ok(None);
    }
    let cache_key = cache_key(current)?;
    let snapshot_signal = !has_base || deltas.len() >= DELTA_SNAPSHOT_CAP;
    let contents = if snapshot_signal {
        render_task_list(current)?
    } else {
        render_delta(&ops)?
    };
    let tasks = match current_owned {
        Some(current) => current,
        None => match prior_owned {
            Some(prior) => prior,
            None => snapshot.to_vec(),
        },
    };
    if snapshot_signal {
        return Ok(Some(TaskSignal::Snapshot {
            cache_key,
            contents,
            tasks,
        }));
    }
    Ok(Some(TaskSignal::Delta {
        cache_key,
        contents,
        ops,
        tasks,
    }))
}
