//! The task-list `StateSignals` provider: reads the task signal records already
//! in the transcript, decides the signal for the next model call with
//! `task_state::compute_task_signal`, and appends it as a user message. Port of
//! the original `TaskStateProcessor.computeStateSignal`.
//!
//! The hook is synchronous, so the `threadState` store's list and the list the
//! task tools carried this turn are read by the caller and passed in as values.

use serde_json::{Value, json};

use crate::FactoryError;
use crate::state_signal::StateSignals;
use crate::task_state::{
    SignalMode, TASKS_STATE_ID, Task, TaskOp, TaskSignal, TaskSignalInput, compute_task_signal,
};
use crate::turn_messages::{Message, Part, Role};

/// The task provider's inputs for one turn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskSignals {
    /// The `threadState` store's list for the thread, if it has one.
    pub stored: Option<Vec<Task>>,
    /// The list the task tools carried this turn, if a tool ran.
    pub carried: Option<Vec<Task>>,
}

impl StateSignals<Vec<Message>> for TaskSignals {
    fn before_call(&self, transcript: &mut Vec<Message>) -> Result<(), FactoryError> {
        let window = task_records(transcript)?;
        let last_snapshot_at = window
            .iter()
            .rposition(|record| matches!(record, TaskRecord::Snapshot(_)));
        let (last_snapshot, deltas) = match last_snapshot_at {
            Some(index) => {
                let TaskRecord::Snapshot(tasks) = &window[index] else {
                    return Err(FactoryError::new("task snapshot index out of step"));
                };
                let deltas: Vec<Vec<TaskOp>> = window[index + 1..]
                    .iter()
                    .filter_map(|record| match record {
                        TaskRecord::Delta(ops) => Some(ops.clone()),
                        TaskRecord::Snapshot(_) => None,
                    })
                    .collect();
                (Some(tasks.as_slice()), deltas)
            }
            None => (None, Vec::new()),
        };
        let input = TaskSignalInput {
            last_snapshot,
            deltas_since_snapshot: &deltas,
            carried: self.carried.as_deref(),
            stored: self.stored.as_deref(),
            has_snapshot: last_snapshot.is_some(),
        };
        if let Some(signal) = compute_task_signal(&input) {
            transcript.push(Message {
                role: Role::User,
                parts: vec![Part::Signal {
                    state_id: TASKS_STATE_ID.to_owned(),
                    record: record_of(&signal),
                    signal: signal.signal,
                }],
            });
        }
        Ok(())
    }
}

/// A task signal already in the transcript, decoded from its record.
enum TaskRecord {
    Snapshot(Vec<Task>),
    Delta(Vec<TaskOp>),
}

fn task_records(transcript: &[Message]) -> Result<Vec<TaskRecord>, FactoryError> {
    let mut records = Vec::new();
    for message in transcript {
        for part in &message.parts {
            if let Part::Signal {
                state_id, record, ..
            } = part
            {
                if state_id == TASKS_STATE_ID {
                    records.push(decode_record(record)?);
                }
            }
        }
    }
    Ok(records)
}

/// The record a signal part carries: the mode, the list, and the delta ops.
fn record_of(signal: &TaskSignal) -> Value {
    match signal.mode {
        SignalMode::Snapshot => json!({
            "mode": "snapshot",
            "tasks": signal.tasks.iter().map(task_json).collect::<Vec<_>>(),
        }),
        SignalMode::Delta => json!({
            "mode": "delta",
            "ops": signal.ops.iter().map(op_json).collect::<Vec<_>>(),
        }),
    }
}

fn decode_record(record: &Value) -> Result<TaskRecord, FactoryError> {
    match record.get("mode").and_then(Value::as_str) {
        Some("snapshot") => Ok(TaskRecord::Snapshot(decode_tasks(record.get("tasks"))?)),
        Some("delta") => {
            let ops = record
                .get("ops")
                .and_then(Value::as_array)
                .ok_or_else(|| FactoryError::new("task delta record has no ops"))?;
            Ok(TaskRecord::Delta(
                ops.iter().map(decode_op).collect::<Result<_, _>>()?,
            ))
        }
        _ => Err(FactoryError::new("task signal record has an unknown mode")),
    }
}

fn task_json(task: &Task) -> Value {
    json!({
        "id": task.id,
        "content": task.content,
        "status": task.status,
        "activeForm": task.active_form,
    })
}

fn op_json(op: &TaskOp) -> Value {
    match op {
        TaskOp::Add(task) => json!({"op": "add", "task": task_json(task)}),
        TaskOp::Update(task) => json!({"op": "update", "task": task_json(task)}),
        TaskOp::Remove(id) => json!({"op": "remove", "id": id}),
    }
}

fn decode_op(value: &Value) -> Result<TaskOp, FactoryError> {
    match value.get("op").and_then(Value::as_str) {
        Some("add") => Ok(TaskOp::Add(decode_task(value.get("task"))?)),
        Some("update") => Ok(TaskOp::Update(decode_task(value.get("task"))?)),
        Some("remove") => Ok(TaskOp::Remove(string_field(value, "id")?)),
        _ => Err(FactoryError::new("task delta op has an unknown kind")),
    }
}

fn decode_tasks(value: Option<&Value>) -> Result<Vec<Task>, FactoryError> {
    value
        .and_then(Value::as_array)
        .ok_or_else(|| FactoryError::new("task snapshot record has no tasks"))?
        .iter()
        .map(|task| decode_task(Some(task)))
        .collect()
}

fn decode_task(value: Option<&Value>) -> Result<Task, FactoryError> {
    let value = value.ok_or_else(|| FactoryError::new("task record has no task"))?;
    Ok(Task {
        id: string_field(value, "id")?,
        content: string_field(value, "content")?,
        status: string_field(value, "status")?,
        active_form: string_field(value, "activeForm")?,
    })
}

fn string_field(value: &Value, key: &str) -> Result<String, FactoryError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| FactoryError::new(format!("task record field {key} is not a string")))
}
