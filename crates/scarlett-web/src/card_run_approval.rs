use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use crate::{api, feed, routes::Route};

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingApproval {
    tool_call_id: String,
    tool_name: String,
}

#[derive(Default)]
struct ApprovalState {
    pending: Option<PendingApproval>,
    assistant_message: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Frame {
    #[serde(alias = "tool_suspended")]
    ToolApprovalRequired {
        #[serde(rename = "threadId")]
        thread_id: String,
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(rename = "toolName")]
        tool_name: String,
    },
    MessageStart {
        message: Value,
    },
    MessageUpdate {
        id: String,
        event: Value,
    },
    MessageEnd {
        id: String,
    },
    ToolApprovalResolved {
        #[serde(rename = "threadId")]
        thread_id: String,
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
    },
    ToolEnd {
        #[serde(rename = "threadId")]
        thread_id: Option<String>,
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
    },
    AgentEnd {
        #[serde(rename = "threadId")]
        thread_id: Option<String>,
    },
    #[serde(other)]
    Other,
}

impl ApprovalState {
    fn apply(&mut self, frame: Frame, thread_id: &str) {
        match frame {
            Frame::ToolApprovalRequired {
                thread_id: event_thread,
                tool_call_id,
                tool_name,
            } if event_thread == thread_id => {
                self.pending = Some(PendingApproval {
                    tool_call_id,
                    tool_name,
                });
            }
            Frame::MessageStart { message }
                if message["threadId"] == thread_id && message["role"] == "assistant" =>
            {
                self.assistant_message = message["id"].as_str().map(str::to_owned);
            }
            Frame::MessageUpdate { id, event }
                if self.assistant_message.as_deref() == Some(id.as_str())
                    && self
                        .pending
                        .as_ref()
                        .is_some_and(|pending| response_matches(&event, &pending.tool_call_id)) =>
            {
                self.pending = None;
            }
            Frame::MessageEnd { id } if self.assistant_message.as_deref() == Some(id.as_str()) => {
                self.assistant_message = None;
            }
            Frame::ToolApprovalResolved {
                thread_id: event_thread,
                tool_call_id,
            }
            | Frame::ToolEnd {
                thread_id: Some(event_thread),
                tool_call_id,
            } if event_thread == thread_id
                && self
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.tool_call_id == tool_call_id) =>
            {
                self.pending = None;
            }
            Frame::AgentEnd {
                thread_id: Some(event_thread),
            } if event_thread == thread_id => {
                self.pending = None;
                self.assistant_message = None;
            }
            _ => {}
        }
    }
}

fn response_matches(event: &Value, tool_call_id: &str) -> bool {
    if event["type"] != "part" {
        return false;
    }
    let part = &event["part"];
    let invocation = &part["toolInvocation"];
    if part["type"] != "tool-invocation" || invocation["toolCallId"] != tool_call_id {
        return false;
    }
    match invocation["state"].as_str() {
        Some("result") => true,
        Some("output-denied") => invocation["approval"]["approved"] == false,
        _ => false,
    }
}

#[component]
pub(super) fn CardRunApproval(
    project_id: String,
    session_id: String,
    thread_id: String,
) -> Element {
    let mut state = use_signal(ApprovalState::default);
    let stream_path = format!(
        "/api/agent-controller/{}/sessions/{}/stream",
        api::encode("code"),
        api::encode(&session_id)
    );
    let event_thread = thread_id.clone();
    let failure = feed::use_project_events(stream_path, project_id.clone(), move |event| match event {
        feed::StreamEvent::Open => state.set(ApprovalState::default()),
        feed::StreamEvent::Frame("message", data) => {
            if let Ok(frame) = serde_json::from_str::<Frame>(data) {
                state.write().apply(frame, &event_thread);
            }
        }
        feed::StreamEvent::Frame(_, _) => {}
    });
    if let Some(message) = failure() {
        return rsx! { crate::shell::ErrorNotice { message } };
    }

    let Some(pending) = state.read().pending.clone() else {
        return rsx! {};
    };
    let destination = if session_id == thread_id {
        Route::UserSession {
            project_id,
            thread_id,
        }
    } else {
        Route::WorkspaceSession {
            project_id,
            workspace_id: session_id,
            thread_id,
            sessionId: None,
        }
    };

    rsx! {
        section {
            class: "tool-approval",
            "data-tool-approval": "pending",
            "data-tool-call-id": "{pending.tool_call_id}",
            "data-tool-name": "{pending.tool_name}",
            h2 {
                match pending.tool_name.as_str() {
                    "ask_user" => "Waiting for your answer",
                    "submit_plan" => "Waiting for plan review",
                    _ => "Waiting for your approval",
                }
            }
            p { "Tool: " strong { "{pending.tool_name}" } }
            Link { to: destination, "Open session" }
        }
    }
}

#[component]
pub(super) fn RunViewApproval(project_id: String, work_item_id: String, role: String) -> Element {
    let feed::ProjectFeed { revision, .. } = use_context();
    let project = project_id.clone();
    let item = work_item_id.clone();
    let card = use_resource(use_reactive!(|(project, item)| {
        revision();
        async move { api::card_for_route(&project, &item).await }
    }));
    let loaded = card.read();
    let Some(Ok(card)) = loaded.as_ref() else {
        return rsx! {};
    };
    let Some(session) = card
        .sessions
        .get(&role)
        .filter(|session| !session.session_id.is_empty() && !session.thread_id.is_empty())
    else {
        return rsx! {};
    };
    let session_id = session.session_id.clone();
    let thread_id = session.thread_id.clone();
    let key = format!("{project_id}/{work_item_id}/{role}/{session_id}/{thread_id}");
    let session_id_c = session_id.clone();
    let thread_id_c = thread_id.clone();
    rsx! {
                for key in [key] {
                    CardRunApproval {
                        key: "{key}",
                        project_id: project_id.clone(),
                        session_id: session_id_c.clone(),
                        thread_id: thread_id_c.clone(),
                    }
                }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(state: &mut ApprovalState, value: Value) {
        let frame = serde_json::from_value(value).expect("valid session frame");
        state.apply(frame, "thread-a");
    }

    fn pending() -> Value {
        serde_json::json!({
            "type": "tool_approval_required",
            "threadId": "thread-a",
            "toolCallId": "call-a",
            "toolName": "write_file"
        })
    }

    fn message_start(thread: &str, id: &str) -> Value {
        serde_json::json!({
            "type": "message_start",
            "message": {"id": id, "threadId": thread, "role": "assistant"}
        })
    }

    fn answer(message_id: &str, call_id: &str, state: &str, approved: Option<bool>) -> Value {
        let mut invocation = serde_json::json!({
            "state": state,
            "toolCallId": call_id
        });
        if let Some(approved) = approved {
            invocation["approval"]["approved"] = serde_json::json!(approved);
        }
        serde_json::json!({
            "type": "message_update",
            "id": message_id,
            "event": {
                "type": "part",
                "part": {"type": "tool-invocation", "toolInvocation": invocation}
            }
        })
    }

    #[test]
    fn clears_matching_accepted_and_refused_tool_answers() {
        for (state_name, approved) in [("result", None), ("output-denied", Some(false))] {
            let mut state = ApprovalState::default();
            apply(&mut state, pending());
            apply(&mut state, message_start("thread-a", "message-a"));
            apply(
                &mut state,
                answer("message-a", "call-a", state_name, approved),
            );
            assert!(state.pending.is_none());
        }
    }

    #[test]
    fn ignores_other_threads_calls_and_non_decisions() {
        let mut state = ApprovalState::default();
        apply(&mut state, pending());
        apply(&mut state, message_start("thread-b", "message-b"));
        apply(&mut state, answer("message-b", "call-a", "result", None));
        apply(&mut state, message_start("thread-a", "message-a"));
        apply(
            &mut state,
            answer("message-a", "other-call", "result", None),
        );
        apply(
            &mut state,
            answer("message-a", "call-a", "output-denied", Some(true)),
        );
        assert_eq!(
            state
                .pending
                .as_ref()
                .map(|call| call.tool_call_id.as_str()),
            Some("call-a")
        );
    }

    #[test]
    fn clears_only_matching_tool_end_or_thread_terminal() {
        let mut state = ApprovalState::default();
        apply(&mut state, pending());
        apply(
            &mut state,
            serde_json::json!({
                "type": "tool_end",
                "threadId": "thread-b",
                "toolCallId": "call-a"
            }),
        );
        assert!(state.pending.is_some());
        apply(
            &mut state,
            serde_json::json!({
                "type": "tool_end",
                "threadId": "thread-a",
                "toolCallId": "other-call"
            }),
        );
        assert!(state.pending.is_some());
        apply(
            &mut state,
            serde_json::json!({
                "type": "agent_end",
                "threadId": "thread-b"
            }),
        );
        assert!(state.pending.is_some());
        apply(
            &mut state,
            serde_json::json!({
                "type": "agent_end",
                "threadId": "thread-a"
            }),
        );
        assert!(state.pending.is_none());

        apply(&mut state, pending());
        apply(
            &mut state,
            serde_json::json!({
                "type": "tool_end",
                "threadId": "thread-a",
                "toolCallId": "call-a"
            }),
        );
        assert!(state.pending.is_none());
    }

    #[test]
    fn question_suspension_creates_pending_run_state() {
        let mut state = ApprovalState::default();
        apply(
            &mut state,
            serde_json::json!({
                "type": "tool_suspended",
                "threadId": "thread-a",
                "toolCallId": "call-a",
                "toolName": "ask_user"
            }),
        );
        assert_eq!(state.pending.unwrap().tool_name, "ask_user");
    }
}
