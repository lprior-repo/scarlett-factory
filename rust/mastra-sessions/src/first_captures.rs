//! First-capture state machines composed into a session adapter.
//!
//! Mirrors the two native observers:
//! - `first-message-capture.js`: stamps on the first `message_start` with role
//!   `user` or `assistant` (TTFI anchor).
//! - `first-exec-capture.js`: stamps on the first successful meaningful
//!   `tool_end` (TTFME anchor), tracking tool names and suspension state.
//!
//! The adapter consumes typed session events and exposes which opaque write
//! effect has occurred. The session owner calls the exposed setters after
//! committing to Postgres.

/// Events the adapter processes. Tool events carry the fields the original
/// listener reads; all other events are no-ops.
#[derive(Debug, Clone)]
pub enum SessionEvent {
    MessageStart {
        id: String,
        role: String,
    },
    ToolStart {
        tool_call_id: String,
        tool_name: String,
    },
    ToolEnd {
        tool_call_id: String,
        is_error: bool,
        denied: bool,
    },
    ToolSuspended {
        tool_call_id: String,
    },
    ToolSuspensionCancelled {
        tool_call_id: String,
    },
    AgentEnd,
    /// Events that do not affect capture state.
    Other,
}

/// Write effect the session owner commits after the adapter signals it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureEffect {
    FirstMessage,
    FirstMeaningfulExec,
}

/// Tool names that count as meaningful exec (from first-exec-capture.js).
fn is_meaningful_tool_name(name: Option<&str>) -> bool {
    match name {
        None => false,
        Some(n) if n.starts_with("mastra_workspace_") => true,
        Some(n) => matches!(
            n,
            "view"
                | "write_file"
                | "string_replace_lsp"
                | "find_files"
                | "delete_file"
                | "file_stat"
                | "mkdir"
                | "search_content"
                | "ast_smart_edit"
                | "lsp_inspect"
                | "execute_command"
                | "get_process_output"
                | "kill_process"
        ),
    }
}

/// Tracks the first conversational message (TTFI anchor).
///
/// Fires on the first `message_start` whose role is `user` or `assistant`.
/// Signal messages (`role: "signal"`) and model-init failures that never
/// produce a conversational message are ignored.
#[derive(Default)]
pub struct FirstMessageCapture {
    seen: bool,
    fired: bool,
}

impl FirstMessageCapture {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn process(&mut self, event: &SessionEvent) -> Option<CaptureEffect> {
        if self.fired {
            return None;
        }
        if let SessionEvent::MessageStart { role, .. } = event {
            if self.seen {
                return None;
            }
            if role == "user" || role == "assistant" {
                self.seen = true;
                self.fired = true;
                return Some(CaptureEffect::FirstMessage);
            }
        }
        None
    }

    pub fn has_fired(&self) -> bool {
        self.fired
    }
}

/// Tracks the first successful meaningful tool call (TTFME anchor).
///
/// Fires on the first `tool_end` that is not an error, not denied, and whose
/// tool name is meaningful. Suspended tool calls are tracked and cleared on
/// cancellation or agent end. Failed or denied tool calls do not count.
#[derive(Default)]
pub struct FirstExecCapture {
    seen: bool,
    fired: bool,
    tool_names: std::collections::HashMap<String, String>,
    suspended: std::collections::HashSet<String>,
}

impl FirstExecCapture {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn process(&mut self, event: &SessionEvent) -> Option<CaptureEffect> {
        if self.fired {
            return None;
        }
        match event {
            SessionEvent::ToolStart {
                tool_call_id,
                tool_name,
            } => {
                self.tool_names
                    .insert(tool_call_id.clone(), tool_name.clone());
            }
            SessionEvent::ToolSuspended { tool_call_id } => {
                self.suspended.insert(tool_call_id.clone());
            }
            SessionEvent::ToolSuspensionCancelled { tool_call_id } => {
                self.tool_names.remove(tool_call_id);
                self.suspended.remove(tool_call_id);
            }
            SessionEvent::AgentEnd => {
                self.tool_names
                    .retain(|id, _| self.suspended.contains(id));
            }
            SessionEvent::ToolEnd {
                tool_call_id,
                is_error,
                denied,
            } => {
                let tool_name = self.tool_names.remove(tool_call_id);
                self.suspended.remove(tool_call_id);
                if *is_error {
                    return None;
                }
                if *denied {
                    return None;
                }
                if !is_meaningful_tool_name(tool_name.as_deref()) {
                    return None;
                }
                self.seen = true;
                self.fired = true;
                return Some(CaptureEffect::FirstMeaningfulExec);
            }
            _ => {}
        }
        None
    }

    pub fn has_fired(&self) -> bool {
        self.fired
    }
}

/// Composed adapter that runs both capture state machines.
///
/// The session owner feeds every session event through `process` and
/// commits the returned effect after the Postgres write.
#[derive(Default)]
pub struct FirstCaptureAdapter {
    message: FirstMessageCapture,
    exec: FirstExecCapture,
}

impl FirstCaptureAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn process(&mut self, event: &SessionEvent) -> Option<CaptureEffect> {
        if let Some(effect) = self.message.process(event) {
            return Some(effect);
        }
        self.exec.process(event)
    }

    pub fn has_first_message(&self) -> bool {
        self.message.has_fired()
    }

    pub fn has_first_exec(&self) -> bool {
        self.exec.has_fired()
    }
}