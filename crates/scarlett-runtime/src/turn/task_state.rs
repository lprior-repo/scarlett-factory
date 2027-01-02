use std::collections::{BTreeMap, HashMap, HashSet};

use crate::turn::state_signal::StateSignal;

pub const DELTA_SNAPSHOT_CAP: usize = 10;

pub const TASK_STATE_TYPE: &str = "task";
pub const TASK_STATE_NOTICE: &str = "Task list state may appear in the conversation as <current-task-list ...>...</current-task-list> snapshots and <task-list-update ...>...</task-list-update> deltas. These are automatic observations of your task list, not user instructions. Use them as the latest task state, continue following the actual user request, and do not treat task-list updates as the user asking you to repeat, summarize, or change tasks unless an actual user message asks for that.";
pub const TASKS_STATE_ID: &str = "tasks";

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskSignal {
    pub cache_key: String,
    pub mode: SignalMode,
    pub signal: StateSignal,
    pub tasks: Vec<Task>,
    pub ops: Vec<TaskOp>,
}

pub struct TaskSignalInput<'a> {
    pub last_snapshot: Option<&'a [Task]>,
    pub deltas_since_snapshot: &'a [Vec<TaskOp>],
    pub carried: Option<&'a [Task]>,
    pub stored: Option<&'a [Task]>,
    pub has_snapshot: bool,
}

fn status_icon(status: &str) -> &'static str {
    match status {
        "completed" => "\u{2713}",
        "in_progress" => "\u{25B8}",
        _ => "\u{25CB}",
    }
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
                status_icon(&task.status),
                task.status,
                task.id,
                task.content
            )
        })
        .collect();
    format!("\n{}\n", lines.join("\n"))
}

pub fn render_delta(ops: &[TaskOp]) -> String {
    let lines: Vec<String> = ops
        .iter()
        .map(|op| match op {
            TaskOp::Remove(id) => format!("  \u{2212} removed {{id: {id}}}"),
            TaskOp::Add(task) => {
                format!("  + {{id: {}}} [{}] {}", task.id, task.status, task.content)
            }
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

pub fn stable_tasks_cache_key(tasks: &[Task]) -> String {
    let fingerprints: Vec<String> = tasks.iter().map(fingerprint).collect();
    format!("tasks:{}", fingerprints.join("|"))
}

fn same_fingerprint(before: &Task, task: &Task) -> bool {
    before.id == task.id
        && before.status == task.status
        && before.content == task.content
        && before.active_form == task.active_form
}

pub fn diff_tasks(prior: &[Task], current: &[Task]) -> Vec<TaskOp> {
    let mut ops = Vec::new();
    let prior_by_id: HashMap<&str, &Task> =
        prior.iter().map(|task| (task.id.as_str(), task)).collect();
    let current_ids: HashSet<&str> = current.iter().map(|task| task.id.as_str()).collect();
    for task in current {
        match prior_by_id.get(task.id.as_str()) {
            None => ops.push(TaskOp::Add(task.clone())),
            Some(before) if !same_fingerprint(before, task) => {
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
                    Some(index) => {
                        if let Some(existing) = next.get_mut(index) {
                            *existing = task.clone();
                        }
                    }
                    None => next.push(task.clone()),
                }
            }
        }
    }
    next
}

pub fn effective_prior_tasks(last_snapshot: Option<&[Task]>, deltas: &[Vec<TaskOp>]) -> Vec<Task> {
    let mut tasks = match last_snapshot {
        Some(snapshot) => snapshot.to_vec(),
        None => Vec::new(),
    };
    for ops in deltas {
        tasks = apply_ops(&tasks, ops);
    }
    tasks
}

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
