use sqlx::PgPool;

use crate::pg::source_control_session_audit::mark_first_message;
use crate::sessions::first_exec_capture::{FirstExecEffect, FirstExecObserver, SessionEvent};
use crate::sessions::first_message_capture::{
    FirstMessageCapture, FirstMessageCaptureEffect, execute_first_message_capture,
};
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
    /// Observe a controller event and persist a first-message audit effect.
    /// Any meaningful-exec effect is returned for its existing consumer.
    pub async fn on_event_persisting_first_message(
        &mut self,
        event: &ControllerEvent,
        pool: &PgPool,
        session_id: Option<&str>,
    ) -> Option<SessionAuditEffect> {
        match self.on_event(event) {
            Some(SessionAuditEffect::FirstMessage(effect)) => {
                execute_first_message_capture(
                    effect,
                    || (),
                    || session_id,
                    |session_id| async move {
                        mark_first_message(pool, session_id).await.map(|_| ())
                    },
                    |message, error| tracing::warn!("{message}: {error}"),
                )
                .await;
                None
            }
            other => other,
        }
    }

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
