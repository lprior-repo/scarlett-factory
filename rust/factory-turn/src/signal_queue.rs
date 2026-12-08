//! The active run's signal queue: state signals pushed by other work while a turn
//! runs, drained into the transcript before each model call. Bounded, so a flood
//! of signals is refused with `Enqueue::Full` rather than grown without limit.
//! Once the run closes, pushes are refused with `Enqueue::Closed`, and the items
//! still pending are returned to the closer so none is reported delivered.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use crate::FactoryError;
use crate::state_signal::{DrainPoint, StateSignal, StateSignals, signal_to_xml};
use crate::turn_messages::{Message, Part, Role};

/// A signal waiting for the run's next model call.
#[derive(Clone, Debug, PartialEq)]
pub struct QueuedSignal {
    pub id: String,
    /// The signal's `type`, such as `notification`.
    pub signal_type: String,
    pub state_id: String,
    pub signal: StateSignal,
    /// When the offer was accepted, in Unix milliseconds.
    pub accepted_at_ms: u64,
    /// When the signal was created, in Unix milliseconds; never before `accepted_at_ms`.
    pub created_at_ms: u64,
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

/// Receives the signals a drain delivers, in queue order, before they enter the
/// transcript. The host emits their events and stores their rows here.
pub trait SignalDelivery: Sync {
    fn deliver(&self, signals: &[QueuedSignal]) -> Result<(), FactoryError>;
}

/// The queue's `StateSignals` hook. Pending signals are delivered only at a drain
/// point: they become one user message of signal parts appended to the transcript,
/// and the rendered text is returned so a forced continuation can carry it.
#[derive(Clone, Copy)]
pub struct QueuedSignals<'a> {
    pub queue: Option<&'a SignalQueue>,
    pub delivery: &'a dyn SignalDelivery,
}

impl StateSignals<Vec<Message>> for QueuedSignals<'_> {
    /// Signals wait for a drain point, so a model call adds nothing by itself.
    fn before_call(&self, _transcript: &mut Vec<Message>) -> Result<(), FactoryError> {
        Ok(())
    }

    fn drain(
        &self,
        _point: DrainPoint,
        transcript: &mut Vec<Message>,
    ) -> Result<Option<String>, FactoryError> {
        let Some(queue) = self.queue else {
            return Ok(None);
        };
        let drained = queue.drain();
        if drained.is_empty() {
            return Ok(None);
        }
        self.delivery.deliver(&drained)?;
        let text = drained
            .iter()
            .map(|item| signal_to_xml(&item.signal))
            .collect::<Result<Vec<_>, _>>()?
            .join("\n");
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
        Ok(Some(text))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn signal(contents: &str) -> QueuedSignal {
        QueuedSignal {
            id: format!("id-{contents}"),
            signal_type: "notification".to_owned(),
            state_id: "notification".to_owned(),
            signal: StateSignal {
                tag_name: "notification".to_owned(),
                attributes: BTreeMap::new(),
                contents: contents.to_owned(),
            },
            accepted_at_ms: 1,
            created_at_ms: 2,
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

    #[derive(Default)]
    struct Delivered(std::sync::Mutex<Vec<String>>);

    impl SignalDelivery for Delivered {
        fn deliver(&self, signals: &[QueuedSignal]) -> Result<(), FactoryError> {
            self.0
                .lock()
                .expect("delivery lock")
                .extend(signals.iter().map(|item| item.signal.contents.clone()));
            Ok(())
        }
    }

    #[test]
    fn drain_delivers_then_appends_one_user_message_of_signal_parts() {
        let queue = SignalQueue::new(4);
        queue.push(signal("x"));
        queue.push(signal("y"));
        let delivered = Delivered::default();
        let mut transcript = Vec::new();
        let text = QueuedSignals {
            queue: Some(&queue),
            delivery: &delivered,
        }
        .drain(DrainPoint::AfterTools, &mut transcript)
        .expect("drain never fails");
        assert_eq!(delivered.0.lock().expect("delivery lock").as_slice(), ["x", "y"]);
        assert_eq!(transcript.len(), 1);
        assert_eq!(transcript[0].role, Role::User);
        assert_eq!(transcript[0].parts.len(), 2);
        let expected = format!(
            "{}\n{}",
            signal_to_xml(&signal("x").signal).expect("renders"),
            signal_to_xml(&signal("y").signal).expect("renders"),
        );
        assert_eq!(text, Some(expected));
        assert!(queue.drain().is_empty());
    }

    #[test]
    fn empty_queue_delivers_nothing_and_leaves_transcript_untouched() {
        let queue = SignalQueue::new(4);
        let delivered = Delivered::default();
        let mut transcript: Vec<Message> = Vec::new();
        let text = QueuedSignals {
            queue: Some(&queue),
            delivery: &delivered,
        }
        .drain(DrainPoint::BeforeStop, &mut transcript)
        .expect("drain never fails");
        assert_eq!(text, None);
        assert!(delivered.0.lock().expect("delivery lock").is_empty());
        assert!(transcript.is_empty());
    }

    #[test]
    fn model_call_leaves_pending_signals_for_a_drain_point() {
        let queue = SignalQueue::new(4);
        queue.push(signal("held"));
        let delivered = Delivered::default();
        let mut transcript: Vec<Message> = Vec::new();
        QueuedSignals {
            queue: Some(&queue),
            delivery: &delivered,
        }
        .before_call(&mut transcript)
        .expect("before_call never fails");
        assert!(transcript.is_empty());
        assert!(delivered.0.lock().expect("delivery lock").is_empty());
        assert_eq!(queue.drain().len(), 1);
    }
}
