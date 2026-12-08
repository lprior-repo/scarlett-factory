//! The active run's signal queue: state signals pushed by other work while a turn
//! runs, drained into the transcript before each model call. Bounded, so a flood
//! of signals is refused with `Enqueue::Full` rather than grown without limit.
//! Once the run closes, pushes are refused with `Enqueue::Closed`, and the items
//! still pending are returned to the closer so none is reported delivered.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use crate::FactoryError;
use crate::state_signal::{StateSignal, StateSignals};
use crate::turn_messages::{Message, Part, Role};

/// A signal waiting for the run's next model call.
#[derive(Clone, Debug, PartialEq)]
pub struct QueuedSignal {
    pub state_id: String,
    pub signal: StateSignal,
    /// What the signal's processor reads back from the transcript on later steps.
    pub record: Value,
}

/// The outcome of offering a signal to a queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enqueue {
    Accepted,
    Full,
    Closed,
}

#[derive(Debug)]
struct State {
    pending: VecDeque<QueuedSignal>,
    closed: bool,
}

/// A bounded queue of state signals for one run.
#[derive(Debug)]
pub struct SignalQueue {
    capacity: usize,
    state: Mutex<State>,
}

impl SignalQueue {
    /// An open queue that holds at most `capacity` pending signals.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            state: Mutex::new(State {
                pending: VecDeque::with_capacity(capacity),
                closed: false,
            }),
        }
    }

    /// Offers `signal`. Refused when the queue is closed or already holds `capacity` signals.
    pub fn push(&self, signal: QueuedSignal) -> Enqueue {
        let mut state = self.lock();
        if state.closed {
            return Enqueue::Closed;
        }
        if state.pending.len() >= self.capacity {
            return Enqueue::Full;
        }
        state.pending.push_back(signal);
        Enqueue::Accepted
    }

    /// Takes every pending signal, oldest first.
    pub fn drain(&self) -> Vec<QueuedSignal> {
        self.lock().pending.drain(..).collect()
    }

    /// Closes the queue and returns the signals still pending, which were never delivered.
    pub fn close(&self) -> Vec<QueuedSignal> {
        let mut state = self.lock();
        state.closed = true;
        state.pending.drain(..).collect()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The queue's `StateSignals` hook: before each model call, the pending signals become
/// one user message of signal parts, appended to the transcript. `None` adds nothing.
#[derive(Clone, Copy, Debug)]
pub struct QueuedSignals<'a> {
    pub queue: Option<&'a SignalQueue>,
}

impl StateSignals<Vec<Message>> for QueuedSignals<'_> {
    fn before_call(&self, transcript: &mut Vec<Message>) -> Result<(), FactoryError> {
        let Some(queue) = self.queue else {
            return Ok(());
        };
        let drained = queue.drain();
        if drained.is_empty() {
            return Ok(());
        }
        let parts = drained
            .into_iter()
            .map(|item| Part::Signal {
                state_id: item.state_id,
                signal: item.signal,
                record: item.record,
            })
            .collect();
        transcript.push(Message {
            role: Role::User,
            parts,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn signal(contents: &str) -> QueuedSignal {
        QueuedSignal {
            state_id: "notification".to_owned(),
            signal: StateSignal {
                tag_name: "notification".to_owned(),
                attributes: BTreeMap::new(),
                contents: contents.to_owned(),
            },
            record: Value::Null,
        }
    }

    #[test]
    fn refuses_past_capacity_without_dropping_queued_items() {
        let queue = SignalQueue::new(2);
        assert_eq!(queue.push(signal("a")), Enqueue::Accepted);
        assert_eq!(queue.push(signal("b")), Enqueue::Accepted);
        assert_eq!(queue.push(signal("c")), Enqueue::Full);
        let drained = queue.drain();
        assert_eq!(
            drained
                .iter()
                .map(|item| item.signal.contents.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    #[test]
    fn closed_queue_refuses_and_returns_undelivered_items() {
        let queue = SignalQueue::new(4);
        assert_eq!(queue.push(signal("pending")), Enqueue::Accepted);
        let leftover = queue.close();
        assert_eq!(leftover.len(), 1);
        assert_eq!(leftover[0].signal.contents, "pending");
        assert_eq!(queue.push(signal("late")), Enqueue::Closed);
    }

    #[test]
    fn drain_appends_one_user_message_of_signal_parts() {
        let queue = SignalQueue::new(4);
        queue.push(signal("x"));
        queue.push(signal("y"));
        let mut transcript = Vec::new();
        QueuedSignals {
            queue: Some(&queue),
        }
        .before_call(&mut transcript)
        .expect("drain never fails");
        assert_eq!(transcript.len(), 1);
        assert_eq!(transcript[0].role, Role::User);
        assert_eq!(transcript[0].parts.len(), 2);
        assert!(queue.drain().is_empty());
    }

    #[test]
    fn empty_queue_leaves_transcript_untouched() {
        let queue = SignalQueue::new(4);
        let mut transcript: Vec<Message> = Vec::new();
        QueuedSignals {
            queue: Some(&queue),
        }
        .before_call(&mut transcript)
        .expect("drain never fails");
        assert!(transcript.is_empty());
    }
}
