//! The task provider writes its signal into the transcript and reads the
//! records back on the next call, so a second call diffs against the first.

use factory_turn::FactoryError;
use factory_turn::state_signal::StateSignals;
use factory_turn::task_signals::{TaskSignals, TaskStateSource};
use factory_turn::task_state::Task;
use factory_turn::turn_messages::{Message, Part, Role};
use std::cell::RefCell;

/// A source whose lists change between calls, as the store and the task tools do.
#[derive(Default)]
struct Source {
    stored: RefCell<Option<Vec<Task>>>,
    carried: RefCell<Option<Vec<Task>>>,
}

impl TaskStateSource for Source {
    fn stored(&self) -> Result<Option<Vec<Task>>, FactoryError> {
        Ok(self.stored.borrow().clone())
    }
    fn carried(&self) -> Result<Option<Vec<Task>>, FactoryError> {
        Ok(self.carried.borrow().clone())
    }
}

fn task(id: &str, status: &str) -> Task {
    Task {
        id: id.to_owned(),
        content: format!("content {id}"),
        status: status.to_owned(),
        active_form: format!("doing {id}"),
    }
}

fn signal_tags(transcript: &[Message]) -> Vec<String> {
    transcript
        .iter()
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            Part::Signal { signal, .. } => Some(signal.tag_name.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn first_call_publishes_snapshot_and_next_call_publishes_delta() {
    let mut transcript = Vec::new();
    let source = Source::default();
    *source.stored.borrow_mut() = Some(vec![task("a", "pending")]);
    let provider = TaskSignals { source };
    assert!(provider.before_call(&mut transcript).is_ok(), "first call");
    assert_eq!(signal_tags(&transcript), ["current-task-list"]);
    assert_eq!(transcript.last().map(|m| m.role), Some(Role::User));

    *provider.source.stored.borrow_mut() = Some(vec![task("a", "completed")]);
    assert!(provider.before_call(&mut transcript).is_ok(), "second call");
    assert_eq!(
        signal_tags(&transcript),
        ["current-task-list", "task-list-update"]
    );
}

#[test]
fn unchanged_list_publishes_nothing_after_snapshot() {
    let mut transcript = Vec::new();
    let source = Source::default();
    *source.stored.borrow_mut() = Some(vec![task("a", "pending")]);
    let provider = TaskSignals { source };
    assert!(provider.before_call(&mut transcript).is_ok(), "first call");
    assert!(provider.before_call(&mut transcript).is_ok(), "second call");
    assert_eq!(signal_tags(&transcript), ["current-task-list"]);
}

#[test]
fn task_tool_mutation_mid_turn_is_seen_by_the_next_call() {
    let mut transcript = Vec::new();
    let source = Source::default();
    *source.stored.borrow_mut() = Some(vec![task("a", "pending")]);
    let provider = TaskSignals { source };
    assert!(provider.before_call(&mut transcript).is_ok(), "first call");

    // A task tool runs between the two model calls and carries a new list.
    *provider.source.carried.borrow_mut() = Some(vec![task("a", "completed")]);
    assert!(provider.before_call(&mut transcript).is_ok(), "second call");
    assert_eq!(
        signal_tags(&transcript),
        ["current-task-list", "task-list-update"]
    );

    // The carried list is still the current one, so a third call publishes nothing new.
    assert!(provider.before_call(&mut transcript).is_ok(), "third call");
    assert_eq!(
        signal_tags(&transcript),
        ["current-task-list", "task-list-update"]
    );
}

#[test]
fn malformed_record_is_an_error_not_a_silent_reset() {
    use factory_turn::state_signal::StateSignal;
    use std::collections::BTreeMap;
    let mut transcript = vec![Message {
        role: Role::User,
        parts: vec![Part::Signal {
            state_id: "tasks".to_owned(),
            signal: StateSignal {
                tag_name: "current-task-list".to_owned(),
                attributes: BTreeMap::new(),
                contents: String::new(),
            },
            record: serde_json::json!({"mode": "snapshot"}),
        }],
    }];
    let provider = TaskSignals {
        source: Source::default(),
    };
    assert!(provider.before_call(&mut transcript).is_err());
}
