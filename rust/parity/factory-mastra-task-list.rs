#![allow(dead_code)]
//! Task-list state and tool answers: `@mastra/core/dist/state-processor-B9kxpM53.js:145`
//! (message), `:236-292` (formatters), `:293-404` (in-progress rules, mutation queue inputs),
//! `:410-590` (tool bodies). Storage lives in `factory-mastra-task-store.rs`.

use super::factory_mastra_task_ids::assign_task_ids;
use serde_json::{Value, json};

/// `threadState` `type` under which the task list is stored (`TASK_STATE_TYPE`, `:144`).
pub(super) const TASK_STATE_TYPE: &str = "task";

const ONLY_ONE_IN_PROGRESS: &str = "Only one task can be in_progress at a time.";
const NO_TASKS: &str =
    "No tasks found. Consider using task_write to create a task list for complex work.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Pending,
    InProgress,
    Completed,
}

impl Status {
    pub(super) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            _ => None,
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        }
    }
}

/// A stored task, `{id, content, status, activeForm}` as the original writes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Task {
    pub(super) id: String,
    pub(super) content: String,
    pub(super) status: Status,
    pub(super) active_form: String,
}

impl Task {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "content": self.content,
            "status": self.status.as_str(),
            "activeForm": self.active_form,
        })
    }

    /// Reads one stored task; `None` for a shape the original never writes.
    pub(super) fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.to_owned(),
            content: value.get("content")?.as_str()?.to_owned(),
            status: Status::parse(value.get("status")?.as_str()?)?,
            active_form: value.get("activeForm")?.as_str()?.to_owned(),
        })
    }
}

/// One item of a `task_write` call; `id` is optional.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TaskInput {
    pub(super) id: Option<String>,
    pub(super) content: String,
    pub(super) status: Status,
    pub(super) active_form: String,
}

/// A change to the stored list, one per mutating tool.
pub(super) enum Mutation {
    Write(Vec<TaskInput>),
    Update {
        id: String,
        content: Option<String>,
        status: Option<Status>,
        active_form: Option<String>,
    },
    Complete(String),
}

/// The tool's `{content, tasks, isError}` answer. An error answer keeps the list it was given
/// and is never persisted.
pub(super) struct Answer {
    pub(super) content: String,
    pub(super) tasks: Vec<Task>,
    pub(super) is_error: bool,
}

impl Answer {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "content": self.content,
            "tasks": self.tasks.iter().map(Task::to_json).collect::<Vec<_>>(),
            "isError": self.is_error,
        })
    }
}

/// Applies `mutation` to the stored `current` list (`applyTaskMutation`'s inner callback).
pub(super) fn apply(current: Vec<Task>, mutation: Mutation) -> Answer {
    match mutation {
        Mutation::Write(inputs) => {
            let normalized = assign_task_ids(&inputs, &current);
            if has_multiple_in_progress(&normalized) {
                return error(ONLY_ONE_IN_PROGRESS.to_owned(), current);
            }
            ok(format_list_result(&normalized), normalized)
        }
        Mutation::Update {
            id,
            content,
            status,
            active_form,
        } => {
            let Some(index) = position_of(&current, &id) else {
                return not_found(&id, current);
            };
            let mut updated: Vec<Task> = current
                .into_iter()
                .enumerate()
                .map(|(i, mut task)| {
                    if i == index {
                        if let Some(content) = &content {
                            task.content.clone_from(content);
                        }
                        if let Some(status) = status {
                            task.status = status;
                        }
                        if let Some(active_form) = &active_form {
                            task.active_form.clone_from(active_form);
                        }
                    }
                    task
                })
                .collect();
            demote_extra_in_progress(&mut updated, Some(index));
            ok(format_list_result(&updated), updated)
        }
        Mutation::Complete(id) => {
            let Some(index) = position_of(&current, &id) else {
                return not_found(&id, current);
            };
            let mut updated = current;
            updated[index].status = Status::Completed;
            ok(format_list_result(&updated), updated)
        }
    }
}

/// `task_check`'s answer over the stored list (`summarizeTaskCheck`, `formatTaskCheckResult`).
pub(super) fn check(tasks: &[Task]) -> Value {
    let in_progress: Vec<&Task> = tasks
        .iter()
        .filter(|t| t.status == Status::InProgress)
        .collect();
    let pending: Vec<&Task> = tasks
        .iter()
        .filter(|t| t.status == Status::Pending)
        .collect();
    let completed = tasks
        .iter()
        .filter(|t| t.status == Status::Completed)
        .count();
    let incomplete: Vec<&Task> = in_progress.iter().chain(pending.iter()).copied().collect();
    let has_tasks = !tasks.is_empty();
    let all_completed = has_tasks && incomplete.is_empty();
    json!({
        "content": format_check_result(
            has_tasks, tasks.len(), completed, &in_progress, &pending, all_completed,
        ),
        "tasks": tasks.iter().map(Task::to_json).collect::<Vec<_>>(),
        "summary": {
            "total": tasks.len(),
            "completed": completed,
            "inProgress": in_progress.len(),
            "pending": pending.len(),
            "incomplete": incomplete.len(),
            "hasTasks": has_tasks,
            "allCompleted": all_completed,
        },
        "incompleteTasks": incomplete.iter().map(|t| t.to_json()).collect::<Vec<_>>(),
        "isError": false,
    })
}

fn ok(content: String, tasks: Vec<Task>) -> Answer {
    Answer {
        content,
        tasks,
        is_error: false,
    }
}

fn error(content: String, tasks: Vec<Task>) -> Answer {
    Answer {
        content,
        tasks,
        is_error: true,
    }
}

fn not_found(id: &str, tasks: Vec<Task>) -> Answer {
    let content = format!("Task not found: {id}\n\n{}", format_available_ids(&tasks));
    error(content, tasks)
}

fn position_of(tasks: &[Task], id: &str) -> Option<usize> {
    tasks.iter().position(|t| t.id == id)
}

fn has_multiple_in_progress(tasks: &[Task]) -> bool {
    tasks
        .iter()
        .filter(|t| t.status == Status::InProgress)
        .count()
        > 1
}

/// Keeps one `in_progress` task, the `preferred` index when it is one of them, else the last;
/// every other `in_progress` task becomes `pending`.
fn demote_extra_in_progress(tasks: &mut [Task], preferred: Option<usize>) {
    let indices: Vec<usize> = tasks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.status == Status::InProgress)
        .map(|(i, _)| i)
        .collect();
    if indices.len() <= 1 {
        return;
    }
    let Some(&last) = indices.last() else {
        return;
    };
    let keep = match preferred {
        Some(p) if indices.contains(&p) => p,
        _ => last,
    };
    for index in indices {
        if index != keep {
            tasks[index].status = Status::Pending;
        }
    }
}

fn format_list_result(tasks: &[Task]) -> String {
    let completed = tasks
        .iter()
        .filter(|t| t.status == Status::Completed)
        .count();
    let mut summary = format!("Tasks updated: [{completed}/{} completed]", tasks.len());
    if let Some(current) = tasks.iter().find(|t| t.status == Status::InProgress) {
        summary.push_str(&format!(
            "\nCurrently: {} ({})",
            current.active_form, current.id
        ));
    }
    if !tasks.is_empty() {
        let lines: Vec<String> = tasks.iter().map(task_line).collect();
        summary.push_str(&format!("\nTask IDs:\n{}", lines.join("\n")));
    }
    summary
}

fn task_line(task: &Task) -> String {
    format!("- {}: {} ({})", task.id, task.content, task.status.as_str())
}

fn format_available_ids(tasks: &[Task]) -> String {
    if tasks.is_empty() {
        return "No tasks are currently tracked.".to_owned();
    }
    let lines: Vec<String> = tasks.iter().map(task_line).collect();
    format!("Available task IDs:\n{}", lines.join("\n"))
}

fn format_check_result(
    has_tasks: bool,
    total: usize,
    completed: usize,
    in_progress: &[&Task],
    pending: &[&Task],
    all_completed: bool,
) -> String {
    if !has_tasks {
        return NO_TASKS.to_owned();
    }
    let mut response = format!(
        "Task Status: [{completed}/{total} completed]\n- Completed: {completed}\n- In Progress: {}\n- Pending: {}\n\nAll tasks completed: {}",
        in_progress.len(),
        pending.len(),
        if all_completed { "YES" } else { "NO" },
    );
    if !all_completed {
        response.push_str("\n\nIncomplete tasks:");
        if !in_progress.is_empty() {
            response.push_str("\n\nIn Progress:");
            for task in in_progress {
                response.push_str(&format!("\n- {}: {}", task.id, task.content));
            }
        }
        if !pending.is_empty() {
            response.push_str("\n\nPending:");
            for task in pending {
                response.push_str(&format!("\n- {}: {}", task.id, task.content));
            }
        }
        response.push_str("\n\nContinue working on these tasks before ending.");
    }
    response
}

#[cfg(test)]
mod tests {
    use super::{Mutation, Status, Task, TaskInput, apply, check};
    use serde_json::json;

    fn task(id: &str, status: Status) -> Task {
        Task {
            id: id.to_owned(),
            content: format!("Do {id}"),
            status,
            active_form: format!("Doing {id}"),
        }
    }

    #[test]
    fn update_keeps_only_the_updated_task_in_progress() {
        let current = vec![task("a", Status::InProgress), task("b", Status::Pending)];
        let answer = apply(
            current,
            Mutation::Update {
                id: "b".to_owned(),
                content: None,
                status: Some(Status::InProgress),
                active_form: None,
            },
        );
        assert!(!answer.is_error);
        assert_eq!(answer.tasks[0].status, Status::Pending);
        assert_eq!(answer.tasks[1].status, Status::InProgress);
    }

    #[test]
    fn write_with_two_in_progress_is_rejected_and_keeps_the_list() {
        let current = vec![task("a", Status::Pending)];
        let inputs = vec![
            TaskInput {
                id: None,
                content: "x".to_owned(),
                status: Status::InProgress,
                active_form: "X".to_owned(),
            },
            TaskInput {
                id: None,
                content: "y".to_owned(),
                status: Status::InProgress,
                active_form: "Y".to_owned(),
            },
        ];
        let answer = apply(current.clone(), Mutation::Write(inputs));
        assert!(answer.is_error);
        assert_eq!(answer.tasks, current);
    }

    #[test]
    fn complete_of_an_unknown_id_lists_the_available_ids() {
        let answer = apply(
            vec![task("a", Status::Pending)],
            Mutation::Complete("zzz".to_owned()),
        );
        assert!(answer.is_error);
        assert_eq!(
            answer.content,
            "Task not found: zzz\n\nAvailable task IDs:\n- a: Do a (pending)"
        );
    }

    #[test]
    fn check_reports_incomplete_work_in_order() {
        let value = check(&[task("a", Status::Pending), task("b", Status::InProgress)]);
        assert_eq!(value["summary"]["incomplete"], json!(2));
        assert_eq!(value["summary"]["allCompleted"], json!(false));
        assert_eq!(value["incompleteTasks"][0]["id"], json!("b"));
    }

    #[test]
    fn check_on_an_empty_list_says_no_tasks_found() {
        let value = check(&[]);
        assert_eq!(value["summary"]["hasTasks"], json!(false));
        assert_eq!(value["summary"]["allCompleted"], json!(false));
    }
}
