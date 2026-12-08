//! Task-state signal: the `<current-task-list>` snapshot and `<task-list-update>` delta.
//!
//! Port of `TaskStateProcessor.computeStateSignal` and its helpers in
//! `@mastra/core/dist/state-processor-B9kxpM53.js`. Storage reads stay with the caller:
//! the caller passes the carried, stored and prior task lists already resolved.

use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// State-signal lane id for the task list.
pub const TASKS_STATE_ID: &str = "tasks";
/// `threadState` storage `type` namespace for the task list.
pub const TASK_STATE_TYPE: &str = "task";
/// Deltas since the last snapshot before a fresh snapshot is sent.
const DELTA_SNAPSHOT_CAP: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
}

impl TaskStatus {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        }
    }

    fn icon(self) -> char {
        match self {
            Self::Completed => '\u{2713}',
            Self::InProgress => '\u{25B8}',
            Self::Pending => '\u{25CB}',
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub content: String,
    pub status: TaskStatus,
    pub active_form: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeltaOp {
    Add(Task),
    Update(Task),
    Remove(String),
}

/// A state signal the processor emits. `Snapshot` replaces the list; `Delta` patches it.
#[derive(Debug, PartialEq, Eq)]
pub enum TaskSignal {
    Snapshot {
        cache_key: String,
        contents: String,
        tasks: Vec<Task>,
    },
    Delta {
        cache_key: String,
        contents: String,
        ops: Vec<DeltaOp>,
        tasks: Vec<Task>,
    },
}

impl TaskSignal {
    /// Signal attribute the processor attaches: `count` for snapshots, `changes` for deltas.
    pub fn attributes(&self) -> (&'static str, usize) {
        match self {
            Self::Snapshot { tasks, .. } => ("count", tasks.len()),
            Self::Delta { ops, .. } => ("changes", ops.len()),
        }
    }
}

/// Inputs the caller resolves from the request, the store and the snapshot history.
pub struct TaskSignalInput<'a> {
    /// Tasks from the last snapshot with every delta since it applied.
    pub prior_tasks: &'a [Task],
    /// Tasks a task tool carried on the request context this turn.
    pub carried: Option<&'a [Task]>,
    /// Tasks read from the thread-state store; `None` when there is no store or thread.
    pub stored: Option<&'a [Task]>,
    /// True when a prior snapshot exists and the context window holds it.
    pub has_base: bool,
    pub deltas_since_snapshot: usize,
}

/// `effectivePriorTasks`: snapshot tasks with each delta's ops applied in order.
pub fn effective_prior_tasks(snapshot_tasks: &[Task], deltas: &[Vec<DeltaOp>]) -> Vec<Task> {
    deltas
        .iter()
        .fold(snapshot_tasks.to_vec(), |tasks, ops| apply_ops(&tasks, ops))
}

pub fn apply_ops(tasks: &[Task], ops: &[DeltaOp]) -> Vec<Task> {
    let mut next = tasks.to_vec();
    for op in ops {
        match op {
            DeltaOp::Remove(id) => {
                if let Some(index) = next.iter().position(|task| &task.id == id) {
                    next.remove(index);
                }
            }
            DeltaOp::Add(task) | DeltaOp::Update(task) => {
                match next.iter().position(|existing| existing.id == task.id) {
                    Some(index) => next[index] = task.clone(),
                    None => next.push(task.clone()),
                }
            }
        }
    }
    next
}

/// Ops that turn `prior` into `current`: adds and updates in current order, then removes.
pub fn diff_tasks(prior: &[Task], current: &[Task]) -> Vec<DeltaOp> {
    let prior_by_id: HashMap<&str, &Task> =
        prior.iter().map(|task| (task.id.as_str(), task)).collect();
    let current_ids: HashSet<&str> = current.iter().map(|task| task.id.as_str()).collect();
    let mut ops = Vec::new();
    for task in current {
        match prior_by_id.get(task.id.as_str()) {
            None => ops.push(DeltaOp::Add(task.clone())),
            Some(before) if fingerprint(before) != fingerprint(task) => {
                ops.push(DeltaOp::Update(task.clone()));
            }
            Some(_) => {}
        }
    }
    for task in prior {
        if !current_ids.contains(task.id.as_str()) {
            ops.push(DeltaOp::Remove(task.id.clone()));
        }
    }
    ops
}

/// Length-prefixed field; the length counts UTF-16 code units, as JS `String.length` does.
fn push_field(out: &mut String, value: &str) {
    out.push_str(&value.encode_utf16().count().to_string());
    out.push(':');
    out.push_str(value);
}

fn fingerprint(task: &Task) -> String {
    let mut out = String::new();
    push_field(&mut out, &task.id);
    push_field(&mut out, task.status.as_str());
    push_field(&mut out, &task.content);
    push_field(&mut out, &task.active_form);
    out
}

pub fn cache_key(tasks: &[Task]) -> String {
    let joined = tasks.iter().map(fingerprint).collect::<Vec<_>>().join("|");
    format!("tasks:{joined}")
}

pub fn render_task_list(tasks: &[Task]) -> String {
    if tasks.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = tasks
        .iter()
        .map(|task| {
            format!(
                "  {} [{}] {{id: {}}} {}",
                task.status.icon(),
                task.status.as_str(),
                task.id,
                task.content
            )
        })
        .collect();
    format!("\n{}\n", lines.join("\n"))
}

pub fn render_delta(ops: &[DeltaOp]) -> String {
    let lines: Vec<String> = ops
        .iter()
        .map(|op| match op {
            DeltaOp::Remove(id) => format!("  \u{2212} removed {{id: {id}}}"),
            DeltaOp::Add(task) => format!(
                "  + {{id: {}}} [{}] {}",
                task.id,
                task.status.as_str(),
                task.content
            ),
            DeltaOp::Update(task) => format!(
                "  {} {{id: {}}} [{}] {}",
                task.status.icon(),
                task.id,
                task.status.as_str(),
                task.content
            ),
        })
        .collect();
    format!("\n{}\n", lines.join("\n"))
}

/// `computeStateSignal`. Priority: carried > stored > prior. `None` when there is nothing
/// to show, or when nothing changed since a base snapshot.
pub fn compute_signal(input: &TaskSignalInput<'_>) -> Option<TaskSignal> {
    let current = input.carried.or(input.stored).unwrap_or(input.prior_tasks);
    if current.is_empty() && input.prior_tasks.is_empty() {
        return None;
    }
    let ops = diff_tasks(input.prior_tasks, current);
    if ops.is_empty() && input.has_base {
        return None;
    }
    let cache_key = cache_key(current);
    if !input.has_base || input.deltas_since_snapshot >= DELTA_SNAPSHOT_CAP {
        return Some(TaskSignal::Snapshot {
            cache_key,
            contents: render_task_list(current),
            tasks: current.to_vec(),
        });
    }
    Some(TaskSignal::Delta {
        cache_key,
        contents: render_delta(&ops),
        ops,
        tasks: current.to_vec(),
    })
}

/// Snapshot tasks from a stored `metadata.value.tasks` array; anything else is empty.
pub fn tasks_from_value(value: &Value) -> Vec<Task> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items.iter().filter_map(task_from_value).collect()
}

fn task_from_value(value: &Value) -> Option<Task> {
    let field = |name: &str| value.get(name)?.as_str().map(str::to_owned);
    Some(Task {
        id: field("id")?,
        content: field("content")?,
        status: TaskStatus::parse(&field("status")?)?,
        active_form: field("activeForm")?,
    })
}
