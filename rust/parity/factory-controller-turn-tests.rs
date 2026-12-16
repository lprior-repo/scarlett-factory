use std::cell::Cell;

use factory_turn::FactoryError;
use factory_turn::controller_turn::RowSink;
use serde_json::{Value, json};

use super::{
    SavedError, TurnReadinessError, TurnRowSink, TurnStartError, TurnTerminal,
    attach_persisted_error, readiness_error,
};

struct FakeSink {
    fail: bool,
}

impl RowSink for FakeSink {
    fn save(&mut self, _rows: &[Value]) -> Result<(), FactoryError> {
        if self.fail {
            Err(FactoryError::new("disk full"))
        } else {
            Ok(())
        }
    }
}

fn error_row(id: &str) -> Value {
    json!({"id": id, "role": "assistant", "content": {"parts": [{"type": "error"}]}})
}

fn text_row(id: &str) -> Value {
    json!({"id": id, "role": "assistant", "content": {"parts": [{"type": "text"}]}})
}

#[test]
fn timeout_drops_late_frames_and_never_publishes_a_second_terminal() {
    let terminal = TurnTerminal::default();
    let mut frames = Vec::new();
    terminal.publish(false, || frames.push("user message"));
    terminal.publish(true, || frames.push("timeout"));
    terminal.publish(false, || frames.push("late assistant delta"));
    terminal.publish(true, || frames.push("late completion"));
    assert_eq!(frames, ["user message", "timeout"]);
}

#[test]
fn unavailable_scoped_model_is_denied_without_becoming_a_storage_failure() {
    assert_eq!(
        readiness_error(TurnStartError::ModelUnavailable),
        TurnReadinessError::ModelUnavailable
    );
}

#[test]
fn storage_failure_remains_an_internal_readiness_error() {
    assert_eq!(
        readiness_error(TurnStartError::Storage(sqlx::Error::PoolClosed)),
        TurnReadinessError::Internal
    );
}

#[test]
fn missing_scoped_credential_is_deferred_without_becoming_storage_failure() {
    assert_eq!(
        readiness_error(TurnStartError::CredentialUnavailable(
            "missing synthetic key".into()
        )),
        TurnReadinessError::CredentialUnavailable
    );
}

#[test]
fn reserved_thread_is_a_distinct_readiness_refusal_not_a_model_failure() {
    assert_eq!(
        readiness_error(TurnStartError::ThreadReserved),
        TurnReadinessError::ThreadReserved
    );
    assert_ne!(
        readiness_error(TurnStartError::ThreadReserved),
        TurnReadinessError::ModelUnavailable
    );
}

#[test]
fn commit_after_timeout_still_notifies_the_feed_without_publishing_late_frames() {
    let terminal = TurnTerminal::default();
    let mut frames = Vec::new();
    terminal.publish(true, || frames.push("timeout"));
    let notifies = Cell::new(0);
    let saved_error = std::sync::Arc::new(SavedError::default());
    let mut sink = TurnRowSink {
        inner: FakeSink { fail: false },
        notify: || terminal.publish_after_terminal(|| notifies.set(notifies.get() + 1)),
        saved_error,
    };
    sink.save(&[text_row("a1")]).expect("commit succeeds");
    assert_eq!(notifies.get(), 1);
    assert_eq!(frames, ["timeout"]);
}

#[test]
fn rejected_commit_neither_notifies_nor_records_an_error_id() {
    let notifies = Cell::new(0);
    let saved_error = std::sync::Arc::new(SavedError::default());
    let mut sink = TurnRowSink {
        inner: FakeSink { fail: true },
        notify: || notifies.set(notifies.get() + 1),
        saved_error: std::sync::Arc::clone(&saved_error),
    };
    assert!(sink.save(&[error_row("e1")]).is_err());
    assert_eq!(notifies.get(), 0);
    assert_eq!(saved_error.take(), None);
}

#[test]
fn persisted_error_id_attaches_only_to_error_agent_end_and_only_once() {
    let saved_error = std::sync::Arc::new(SavedError::default());
    let mut sink = TurnRowSink {
        inner: FakeSink { fail: false },
        notify: || {},
        saved_error: std::sync::Arc::clone(&saved_error),
    };
    sink.save(&[text_row("a1"), error_row("e1")])
        .expect("commit succeeds");

    let mut suspend = json!({"type": "agent_end", "reason": "suspend"});
    attach_persisted_error(&mut suspend, &saved_error);
    assert!(suspend.get("persistedErrorMessageId").is_none());

    let mut failed = json!({"type": "agent_end", "reason": "error"});
    attach_persisted_error(&mut failed, &saved_error);
    assert_eq!(failed["persistedErrorMessageId"], "e1");

    let mut second = json!({"type": "agent_end", "reason": "error"});
    attach_persisted_error(&mut second, &saved_error);
    assert!(second.get("persistedErrorMessageId").is_none());
}

#[test]
fn user_row_with_error_part_is_not_recorded_as_a_persisted_error() {
    let saved_error = std::sync::Arc::new(SavedError::default());
    let mut sink = TurnRowSink {
        inner: FakeSink { fail: false },
        notify: || {},
        saved_error: std::sync::Arc::clone(&saved_error),
    };
    let user = json!({"id": "u1", "role": "user", "content": {"parts": [{"type": "error"}]}});
    sink.save(&[user]).expect("commit succeeds");
    assert_eq!(saved_error.take(), None);
}
