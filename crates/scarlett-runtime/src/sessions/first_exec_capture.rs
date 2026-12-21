use std::collections::HashMap;

use crate::sessions::warn_on_persist_failure;

const WORKSPACE_TOOLS_PREFIX: &str = "scarlett_workspace_";
const MEANINGFUL_TOOL_NAMES: &[&str] = &[
    "view",
    "write_file",
    "string_replace_lsp",
    "find_files",
    "delete_file",
    "file_stat",
    "mkdir",
    "search_content",
    "ast_smart_edit",
    "lsp_inspect",
    "execute_command",
    "get_process_output",
    "kill_process",
];
const FIRST_EXEC_WARNING: &str = "[Factory first-exec capture] Unable to persist first exec time.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEvent<'a> {
    ToolStart {
        tool_call_id: &'a str,
        tool_name: Option<&'a str>,
    },
    ToolSuspended {
        tool_call_id: &'a str,
    },
    ToolSuspensionCancelled {
        tool_call_id: &'a str,
    },
    AgentEnd,
    ToolEnd {
        tool_call_id: &'a str,
        is_error: bool,
        denied: bool,
    },
}

#[derive(Debug, Default)]
pub struct FirstExecObserver {
    seen: bool,
    tools: HashMap<String, ToolObservation>,
}

#[derive(Debug, Default)]
struct ToolObservation {
    meaningful: bool,
    suspended: bool,
}

#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct FirstExecEffect {
    _private: (),
}

#[derive(Debug, PartialEq, Eq)]
pub enum FirstExecEffectError<UnsubscribeError, IdentityError, StartWriteError> {
    Unsubscribe(UnsubscribeError),
    SessionIdentity(IdentityError),
    StartWrite(StartWriteError),
}

pub fn is_meaningful_tool_name(name: Option<&str>) -> bool {
    name.is_some_and(|tool_name| {
        tool_name.starts_with(WORKSPACE_TOOLS_PREFIX) || MEANINGFUL_TOOL_NAMES.contains(&tool_name)
    })
}

pub fn observe_session_first_exec() -> FirstExecObserver {
    FirstExecObserver::default()
}

pub fn execute_first_exec_capture<F, E, U, I, S>(
    _effect: FirstExecEffect,
    unsubscribe: impl FnOnce() -> Result<(), U>,
    read_session_id: impl FnOnce() -> Result<String, I>,
    mark_first_meaningful_exec: impl FnOnce(String) -> Result<F, S>,
    warn: impl FnOnce(&'static str, E) + Send + 'static,
) -> Result<impl Future<Output = ()> + Send + 'static, FirstExecEffectError<U, I, S>>
where
    F: Future<Output = Result<(), E>> + Send + 'static,
    E: Send + 'static,
{
    unsubscribe().map_err(FirstExecEffectError::Unsubscribe)?;
    let session_id = read_session_id().map_err(FirstExecEffectError::SessionIdentity)?;
    let pending_write =
        mark_first_meaningful_exec(session_id).map_err(FirstExecEffectError::StartWrite)?;
    Ok(warn_on_persist_failure(
        pending_write,
        FIRST_EXEC_WARNING,
        warn,
    ))
}

impl FirstExecObserver {
    pub fn on_event(&mut self, event: SessionEvent<'_>) -> Option<FirstExecEffect> {
        if self.seen {
            return None;
        }

        match event {
            SessionEvent::ToolStart {
                tool_call_id,
                tool_name,
            } => {
                self.tool(tool_call_id).meaningful = is_meaningful_tool_name(tool_name);
            }
            SessionEvent::ToolSuspended { tool_call_id } => {
                self.tool(tool_call_id).suspended = true;
            }
            SessionEvent::ToolSuspensionCancelled { tool_call_id } => {
                let _ = self.tools.remove(tool_call_id);
            }
            SessionEvent::AgentEnd => {
                self.tools.retain(|_, tool| tool.suspended);
            }
            SessionEvent::ToolEnd {
                tool_call_id,
                is_error,
                denied,
            } => {
                let tool = self.tools.remove(tool_call_id);
                if is_error || denied || !tool.is_some_and(|tool| tool.meaningful) {
                    return None;
                }
                self.seen = true;
                self.tools.clear();
                return Some(FirstExecEffect { _private: () });
            }
        }

        None
    }

    fn tool(&mut self, id: &str) -> &mut ToolObservation {
        self.tools.entry(id.to_owned()).or_default()
    }
}
