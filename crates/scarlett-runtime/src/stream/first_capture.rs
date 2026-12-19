use crate::sessions::first_exec_capture::{FirstExecEffect, FirstExecObserver, SessionEvent};
use crate::sessions::first_message_capture::{FirstMessageCapture, FirstMessageCaptureEffect};

use crate::stream::event::ControllerEvent;

#[derive(Debug, Default)]
pub struct FirstCapture {
    message: FirstMessageCapture,
    exec: FirstExecObserver,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SessionAuditEffect {
    FirstMessage(FirstMessageCaptureEffect),
    FirstMeaningfulExec(FirstExecEffect),
}

impl FirstCapture {
    pub fn on_event(&mut self, event: &ControllerEvent) -> Option<SessionAuditEffect> {
        let exec = match event {
            ControllerEvent::MessageStart { role, .. } => {
                return self
                    .message
                    .message_started(Some(role))
                    .map(SessionAuditEffect::FirstMessage);
            }
            ControllerEvent::ToolStart {
                tool_call_id,
                tool_name,
                ..
            } => SessionEvent::ToolStart {
                tool_call_id,
                tool_name: Some(tool_name),
            },
            ControllerEvent::ToolEnd {
                tool_call_id,
                is_error,
                denied,
                ..
            } => SessionEvent::ToolEnd {
                tool_call_id,
                is_error: *is_error,
                denied: *denied,
            },
            ControllerEvent::ToolSuspended { tool_call_id } => {
                SessionEvent::ToolSuspended { tool_call_id }
            }
            ControllerEvent::ToolSuspensionCancelled { tool_call_id } => {
                SessionEvent::ToolSuspensionCancelled { tool_call_id }
            }
            ControllerEvent::AgentEnd { .. } => SessionEvent::AgentEnd,
            _ => return None,
        };
        self.exec
            .on_event(exec)
            .map(SessionAuditEffect::FirstMeaningfulExec)
    }
}
