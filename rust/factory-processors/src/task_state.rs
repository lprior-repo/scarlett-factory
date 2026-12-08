//! Task-state signal: the `<current-task-list>` snapshot and `<task-list-update>` delta.
//!
//! Port of `TaskStateProcessor.computeStateSignal` in
//! `@mastra/core/dist/state-processor-B9kxpM53.js`. The caller passes the raw values it read
//! (last snapshot, deltas, request-context carry, thread-store record). Stored items are kept
//! raw, exactly as the dist keeps them, so malformed rows reach the same reads and errors.

use crate::js::{TypeError, truthy};
use crate::task_diff::diff_tasks;
use crate::task_ops::{DeltaOp, cache_key, effective_prior_tasks, parse_delta_ops, snapshot_tasks};
use crate::task_render::{render_delta, render_task_list};
use serde_json::{Value, json};

/// State-signal lane id for the task list.
pub const TASKS_STATE_ID: &str = "tasks";
/// `threadState` storage `type` namespace for the task list.
pub const TASK_STATE_TYPE: &str = "task";
/// Deltas since the last snapshot before a fresh snapshot is sent.
pub const DELTA_SNAPSHOT_CAP: usize = 10;

/// The signal the processor emits.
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
    /// The dist's signal `metadata`, which the host persists and replays as the next snapshot
    /// and deltas.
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

/// Inputs the dist reads from the agent, the request context and the thread store.
pub struct TaskSignalInput<'a> {
    /// `args.lastSnapshot`: the last snapshot's signal record, if any.
    pub last_snapshot: Option<&'a Value>,
    /// `args.deltasSinceSnapshot`: each delta record since that snapshot, in order.
    pub deltas_since_snapshot: &'a [Value],
    /// The raw request-context value under `mastra:tasks`, if a task tool ran this turn.
    pub carried: Option<&'a Value>,
    /// The thread store's `task` record, or `None` when there is no store or no record.
    pub stored: Option<&'a Value>,
    /// `contextWindow.hasSnapshot`.
    pub context_has_snapshot: bool,
}

/// `isTaskItemArray`: an array whose every item is an object with string `id`, `content`,
/// `status` and `activeForm`. Returns the items only when valid.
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

/// Compute the task-state signal for this step, or `None` when nothing changed.
pub fn compute_signal(input: &TaskSignalInput<'_>) -> Result<Option<TaskSignal>, TypeError> {
    let deltas = input
        .deltas_since_snapshot
        .iter()
        .map(parse_delta_ops)
        .collect::<Result<Vec<_>, _>>()?;
    let prior = effective_prior_tasks(&snapshot_tasks(input.last_snapshot), &deltas)?;
    // Without a carried or stored list the dist sets current to the very same array as prior,
    // so object ids there are shared nodes; any other source holds fresh nodes.
    let (current, shared) = match (carried_items(input.carried), input.stored) {
        (Some(items), _) => (items.to_vec(), false),
        (None, Some(Value::Array(items))) => (items.clone(), false),
        (None, _) => (prior.clone(), true),
    };
    if current.is_empty() && prior.is_empty() {
        return Ok(None);
    }
    let has_base = truthy(input.last_snapshot) && input.context_has_snapshot;
    let ops = diff_tasks(&prior, &current, shared)?;
    if ops.is_empty() && has_base {
        return Ok(None);
    }
    let cache_key = cache_key(&current)?;
    if !has_base || deltas.len() >= DELTA_SNAPSHOT_CAP {
        let contents = render_task_list(&current)?;
        return Ok(Some(TaskSignal::Snapshot {
            cache_key,
            contents,
            tasks: current,
        }));
    }
    let contents = render_delta(&ops)?;
    Ok(Some(TaskSignal::Delta {
        cache_key,
        contents,
        ops,
        tasks: current,
    }))
}
