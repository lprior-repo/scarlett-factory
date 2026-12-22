use std::collections::BTreeMap;

use crate::stream::event::ControllerEvent;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedMessage {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    pub reason: String,
    pub error: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct RunTranscript {
    pub messages: Vec<PersistedMessage>,
    open: Option<PersistedMessage>,
    pub usage: BTreeMap<String, f64>,
    pub steps: u64,
    pub error: Option<String>,
    pub terminal: Option<Terminal>,
}

impl RunTranscript {
    pub fn new() -> Self {
        Self::default()
    }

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

    pub fn open_message(&self) -> Option<&PersistedMessage> {
        self.open.as_ref()
    }
}
