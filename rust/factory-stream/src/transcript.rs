//! Folds one session's events into what the run leaves behind: the assistant
//! messages persisted so far (including the partial text of an interrupted
//! message), the run's usage totals, and its terminal reason.

use std::collections::BTreeMap;

use crate::event::ControllerEvent;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedMessage {
    pub id: String,
    pub text: String,
}

/// How a run ended. `reason` is the `agent_end` reason verbatim; `error` is
/// the last `error` event's message, when one arrived before the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    pub reason: String,
    pub error: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct RunTranscript {
    /// Assistant messages in the order they ended. Empty or partial text is
    /// kept: a cancelled message is persisted with what it had streamed.
    pub messages: Vec<PersistedMessage>,
    /// The open assistant message, cleared on its `message_end`.
    open: Option<PersistedMessage>,
    /// Per-field sums over every `usage_update` (`runUsage` totals).
    pub usage: BTreeMap<String, f64>,
    /// Number of `usage_update` events, one per model step.
    pub steps: u64,
    pub error: Option<String>,
    pub terminal: Option<Terminal>,
}

impl RunTranscript {
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies one event. A `suspended` `agent_end` leaves the run open
    /// (`live-sessions.js` and `run-audit.js` ignore it).
    pub fn apply(&mut self, event: &ControllerEvent) {
        match event {
            ControllerEvent::MessageStart { id, role } if role == "assistant" => {
                self.open = Some(PersistedMessage {
                    id: id.clone(),
                    text: String::new(),
                });
            }
            ControllerEvent::TextDelta { id, delta } => {
                if let Some(open) = self.open.as_mut().filter(|open| &open.id == id) {
                    open.text.push_str(delta);
                }
            }
            ControllerEvent::MessageEnd { id } => {
                if self.open.as_ref().is_some_and(|open| &open.id == id)
                    && let Some(open) = self.open.take()
                {
                    self.messages.push(open);
                }
            }
            ControllerEvent::UsageUpdate { usage } => {
                self.steps += 1;
                for (field, value) in usage {
                    *self.usage.entry(field.clone()).or_insert(0.0) += value;
                }
            }
            ControllerEvent::Error { message } => self.error = Some(message.clone()),
            ControllerEvent::AgentEnd {
                reason: Some(reason),
            } if !reason.is_empty() && reason != "suspended" => {
                self.terminal = Some(Terminal {
                    reason: reason.clone(),
                    error: self.error.take(),
                });
            }
            _ => {}
        }
    }

    /// The message still streaming, if the run has not closed it yet.
    pub fn open_message(&self) -> Option<&PersistedMessage> {
        self.open.as_ref()
    }
}
