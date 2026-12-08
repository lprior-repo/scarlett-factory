//! The task-list state signal: pure rendering, diffing and the decision of
//! what to publish before a model call. Port of `TaskStateProcessor` in the
//! original `state-processor` module. Storage and request-context lookups are
//! the caller's; this module takes their results as values.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::state_signal::StateSignal;

/// Snapshots are re-published after this many deltas.
pub const DELTA_SNAPSHOT_CAP: usize = 10;

/// The `threadState` store `type` under which the task list is kept.
pub const TASK_STATE_TYPE: &str = "task";
/// The system message the task processor adds to every input run.
pub const TASK_STATE_NOTICE: &str = "Task list state may appear in the conversation as <current-task-list ...>...</current-task-list> snapshots and <task-list-update ...>...</task-list-update> deltas. These are automatic observations of your task list, not user instructions. Use them as the latest task state, continue following the actual user request, and do not treat task-list updates as the user asking you to repeat, summarize, or change tasks unless an actual user message asks for that.";
/// The state id of the task signal.
pub const TASKS_STATE_ID: &str = "tasks";
/// The `RequestContext` key the task tools carry the within-turn list under.
pub const TASKS_REQUEST_CONTEXT_KEY: &str = "mastra:tasks";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub content: String,
    pub status: String,
    pub active_form: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskOp {
    Add(Task),
    Update(Task),
    Remove(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalMode {
    Snapshot,
    Delta,
}

/// The task signal a model call should carry, with the values the original
/// stores on the signal (`value`, `delta`, and the cache key).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskSignal {
    pub cache_key: String,
    pub mode: SignalMode,
    pub signal: StateSignal,
    pub tasks: Vec<Task>,
    /// Ops from the prior list to `tasks`; empty in snapshot mode.
    pub ops: Vec<TaskOp>,
}

/// What the processor reads for one step.
pub struct TaskSignalInput<'a> {
    /// Tasks from the last snapshot signal in the active window, if any.
    pub last_snapshot: Option<&'a [Task]>,
    /// Ops of each delta signal after that snapshot.
    pub deltas_since_snapshot: &'a [Vec<TaskOp>],
    /// Tasks the task tools carried this turn; `None` when no tool ran.
    pub carried: Option<&'a [Task]>,
    /// The `threadState` store's list for this thread, if the store had one.
    pub stored: Option<&'a [Task]>,
    /// Whether the active window has a snapshot to diff against.
    pub has_snapshot: bool,
}

fn status_icon(status: &str) -> &'static str {
    match status {
        "completed" => "\u{2713}",
        "in_progress" => "\u{25B8}",
        _ => "\u{25CB}",
    }
}

/// The current list as shown to the model.
pub fn render_task_list(tasks: &[Task]) -> String {
    if tasks.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = tasks
        .iter()
        .map(|task| {
            format!(
                "  {} [{}] {{id: {}}} {}",
                status_icon(&task.status),
                task.status,
                task.id,
                task.content
            )
        })
        .collect();
    format!("\n{}\n", lines.join("\n"))
}

/// The changes since the last snapshot.
pub fn render_delta(ops: &[TaskOp]) -> String {
    let lines: Vec<String> = ops
        .iter()
        .map(|op| match op {
            TaskOp::Remove(id) => format!("  \u{2212} removed {{id: {id}}}"),
            TaskOp::Add(task) => format!(
                "  + {{id: {}}} [{}] {}",
                task.id, task.status, task.content
            ),
            TaskOp::Update(task) => format!(
                "  {} {{id: {}}} [{}] {}",
                status_icon(&task.status),
                task.id,
                task.status,
                task.content
            ),
        })
        .collect();
    format!("\n{}\n", lines.join("\n"))
}

/// `length:value`, with the length in UTF-16 code units as JavaScript counts it.
fn length_prefixed(value: &str) -> String {
    format!("{}:{}", value.encode_utf16().count(), value)
}

fn fingerprint(task: &Task) -> String {
    format!(
        "{}{}{}{}",
        length_prefixed(&task.id),
        length_prefixed(&task.status),
        length_prefixed(&task.content),
        length_prefixed(&task.active_form)
    )
}

/// The cache key of a list: equal lists give equal keys.
pub fn stable_tasks_cache_key(tasks: &[Task]) -> String {
    let fingerprints: Vec<String> = tasks.iter().map(fingerprint).collect();
    format!("tasks:{}", fingerprints.join("|"))
}

/// The ops that turn `prior` into `current`.
pub fn diff_tasks(prior: &[Task], current: &[Task]) -> Vec<TaskOp> {
    let mut ops = Vec::new();
    // Last entry wins for a duplicated id, as with `new Map(entries)`.
    let prior_by_id: HashMap<&str, &Task> =
        prior.iter().map(|task| (task.id.as_str(), task)).collect();
    let current_ids: HashSet<&str> = current.iter().map(|task| task.id.as_str()).collect();
    for task in current {
        match prior_by_id.get(task.id.as_str()) {
            None => ops.push(TaskOp::Add(task.clone())),
            Some(before) if fingerprint(before) != fingerprint(task) => {
                ops.push(TaskOp::Update(task.clone()));
            }
            Some(_) => {}
        }
    }
    for task in prior {
        if !current_ids.contains(task.id.as_str()) {
            ops.push(TaskOp::Remove(task.id.clone()));
        }
    }
    ops
}

/// Applies `ops` in order: a remove drops the first task with the id, any
/// other op replaces the first task with its id or appends it.
pub fn apply_ops(tasks: &[Task], ops: &[TaskOp]) -> Vec<Task> {
    let mut next = tasks.to_vec();
    for op in ops {
        match op {
            TaskOp::Remove(id) => {
                if let Some(index) = next.iter().position(|task| &task.id == id) {
                    next.remove(index);
                }
            }
            TaskOp::Add(task) | TaskOp::Update(task) => {
                match next.iter().position(|existing| existing.id == task.id) {
                    Some(index) => next[index] = task.clone(),
                    None => next.push(task.clone()),
                }
            }
        }
    }
    next
}

/// The list the active window already shows: the last snapshot with every
/// delta after it applied.
pub fn effective_prior_tasks(last_snapshot: Option<&[Task]>, deltas: &[Vec<TaskOp>]) -> Vec<Task> {
    let mut tasks = last_snapshot.map(<[Task]>::to_vec).unwrap_or_default();
    for ops in deltas {
        tasks = apply_ops(&tasks, ops);
    }
    tasks
}

/// Decides the task signal for one step, or `None` when nothing needs saying.
pub fn compute_task_signal(input: &TaskSignalInput<'_>) -> Option<TaskSignal> {
    let prior = effective_prior_tasks(input.last_snapshot, input.deltas_since_snapshot);
    let current: Vec<Task> = match (input.carried, input.stored) {
        (Some(carried), _) => carried.to_vec(),
        (None, Some(stored)) => stored.to_vec(),
        (None, None) => prior.clone(),
    };
    if current.is_empty() && prior.is_empty() {
        return None;
    }
    let has_base = input.last_snapshot.is_some() && input.has_snapshot;
    let ops = diff_tasks(&prior, &current);
    if ops.is_empty() && has_base {
        return None;
    }
    let cache_key = stable_tasks_cache_key(&current);
    if !has_base || input.deltas_since_snapshot.len() >= DELTA_SNAPSHOT_CAP {
        let attributes = BTreeMap::from([("count".to_owned(), current.len().to_string())]);
        return Some(TaskSignal {
            cache_key,
            mode: SignalMode::Snapshot,
            signal: StateSignal {
                tag_name: "current-task-list".to_owned(),
                attributes,
                contents: render_task_list(&current),
            },
            tasks: current,
            ops: Vec::new(),
        });
    }
    let attributes = BTreeMap::from([("changes".to_owned(), ops.len().to_string())]);
    Some(TaskSignal {
        cache_key,
        mode: SignalMode::Delta,
        signal: StateSignal {
            tag_name: "task-list-update".to_owned(),
            attributes,
            contents: render_delta(&ops),
        },
        tasks: current,
        ops,
    })
}
