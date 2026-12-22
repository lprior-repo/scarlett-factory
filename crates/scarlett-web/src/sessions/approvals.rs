use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{api, feed};

const INTERRUPTED: &str = "A previous tool approval is no longer available. If the turn did not finish, send your message again.";

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Request {
    thread_id: String,
    tool_call_id: String,
    tool_name: String,
    args: Value,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Frame {
    ToolApprovalRequired(Request),
    ThreadChanged,
    ThreadCreated,
    ThreadDeleted,
    ToolEnd {
        #[serde(rename = "toolCallId")]
        id: String,
    },
    AgentStart {
        #[serde(rename = "threadId")]
        thread_id: Option<String>,
    },
    TranscriptCommitted {
        #[serde(rename = "threadId")]
        thread_id: String,
        #[serde(rename = "persistedErrorMessageId")]
        persisted_error_message_id: Option<String>,
    },
    AgentEnd {
        #[serde(rename = "threadId")]
        thread_id: Option<String>,
        reason: Option<String>,
        #[serde(rename = "persistedErrorMessageId")]
        persisted_error_message_id: Option<String>,
    },
    Error {
        #[serde(rename = "threadId")]
        thread_id: Option<String>,
    },
    #[serde(other)]
    Other,
}

#[derive(Clone, PartialEq)]
pub(super) enum TurnFailure {
    Unsaved,
    Saved(String),
}

#[derive(Deserialize)]
struct Answer {
    ok: bool,
    reason: Option<String>,
}

#[component]
pub(super) fn ToolApprovals(
    session_id: String,
    thread_id: String,
    on_end: EventHandler<()>,
    on_binding: EventHandler<()>,
    on_failure: EventHandler<Option<TurnFailure>>,
) -> Element {
    let url = super::session_url(&session_id);
    let approval_key = format!("{url}/{thread_id}/pending-approval");
    let mut pending = use_signal(|| None::<Request>);
    let mut submitting = use_signal(|| false);
    let mut submitted = use_signal(|| None::<(String, bool)>);
    let mut failure = use_signal(|| None::<String>);

    feed::use_events(&format!("{url}/stream"), |events| {
        let mut opened = false;
        let key_on_open = approval_key.clone();
        let key_on_message = approval_key.clone();
        events.listen("open", move |_| {
            pending.set(None);
            if remembered_approval(&key_on_open).is_some() {
                failure.set(Some(INTERRUPTED.into()));
            }
            if opened {
                on_binding.call(());
            }
            opened = true;
            on_end.call(());
        })?;
        events.listen("message", move |event| match feed::decode(event) {
            Some(Frame::ThreadChanged | Frame::ThreadCreated | Frame::ThreadDeleted) => {
                on_binding.call(());
            }
            Some(Frame::ToolApprovalRequired(request)) if request.thread_id == thread_id => {
                remember_approval(&key_on_message, Some(&request.tool_call_id));
                submitted.set(None);
                pending.set(Some(request));
                failure.set(None);
            }
            Some(Frame::ToolEnd { id }) => {
                if remembered_approval(&key_on_message).as_deref() == Some(&id) {
                    remember_approval(&key_on_message, None);
                    failure.set(None);
                }
                clear_matching(pending, &id);
            }
            Some(Frame::AgentStart {
                thread_id: event_thread,
            }) if event_thread.as_deref().is_none_or(|id| id == thread_id) => {
                remember_approval(&key_on_message, None);
                failure.set(None);
                on_failure.call(None);
            }
            Some(Frame::TranscriptCommitted {
                thread_id: event_thread,
                persisted_error_message_id,
            }) if event_thread == thread_id => {
                if let Some(id) = persisted_error_message_id {
                    on_failure.call(Some(TurnFailure::Saved(id)));
                }
                on_end.call(());
            }
            Some(Frame::AgentEnd {
                thread_id: event_thread,
                reason,
                persisted_error_message_id,
            }) if event_thread.as_deref().is_none_or(|id| id == thread_id) => {
                remember_approval(&key_on_message, None);
                pending.set(None);
                on_failure.call((reason.as_deref() == Some("error")).then(|| {
                    persisted_error_message_id.map_or(TurnFailure::Unsaved, TurnFailure::Saved)
                }));
                on_end.call(());
            }
            Some(Frame::Error {
                thread_id: event_thread,
            }) if event_thread.as_deref().is_none_or(|id| id == thread_id) => {
                remember_approval(&key_on_message, None);
                pending.set(None);
                on_end.call(());
            }
            _ => {}
        })
    });

    let answer = use_callback(move |(id, approved): (String, bool)| {
        if *submitting.peek() || !matches_id(pending, &id) {
            return;
        }
        submitting.set(true);
        failure.set(None);
        submitted.set(None);
        let path = format!("{url}/tool-approval");
        let approval_key = approval_key.clone();
        spawn(async move {
            let input = json!({"toolCallId": id, "approved": approved});
            match api::post::<Answer>(&path, &input).await {
                Ok(response) if response.ok => {
                    let newer_pending = pending
                        .peek()
                        .as_ref()
                        .is_some_and(|call| call.tool_call_id != id);
                    if !newer_pending {
                        remember_approval(&approval_key, None);
                        clear_matching(pending, &id);
                        submitted.set(Some((id, approved)));
                    }
                }
                Ok(response) if matches_id(pending, &id) => {
                    remember_approval(&approval_key, None);
                    clear_matching(pending, &id);
                    failure.set(Some(match response.reason.as_deref() {
                        Some("not_pending") => INTERRUPTED.into(),
                        _ => "The decision was not accepted. Refresh the session to check its status.".into(),
                    }));
                }
                Err(error) if matches_id(pending, &id) => failure.set(Some(error.to_string())),
                _ => {}
            }
            submitting.set(false);
        });
    });

    rsx! {
        if let Some((id, approved)) = submitted() {
            p { role: "status", class: "muted", "data-tool-submitted": "{id}",
                if approved { "Approval sent." } else { "Request denied." }
            }
        }
        if let Some(message) = failure() {
            p { class: "error", role: "alert", "{message}" }
        }
        if let Some(call) = pending() {
            section {
                class: "tool-approval",
                key: "{call.tool_call_id}",
                "data-tool-approval": "pending",
                "data-tool-name": "{call.tool_name}",
                "data-tool-call-id": "{call.tool_call_id}",
                "aria-labelledby": "approval-title",
                h2 { id: "approval-title", "Review tool request" }
                strong { "{call.tool_name}" }
                if call.tool_name == "factory_publish" {
                    p { "Approving will push the verified commit to the remote branch shown below." }
                }
                pre { "data-tool-args": "true", "{call.args:#}" }
                div { class: "session-page-nav",
                    for (approved, label) in [(false, "Deny"), (true, "Approve once")] {
                        button {
                            r#type: "button",
                            disabled: submitting(),
                            onclick: {
                                let id = call.tool_call_id.clone();
                                move |_| answer.call((id.clone(), approved))
                            },
                            "{label}"
                        }
                    }
                }
            }
        }
    }
}

fn approval_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.session_storage().ok().flatten()
}

fn remembered_approval(key: &str) -> Option<String> {
    approval_storage()?.get_item(key).ok().flatten()
}

fn remember_approval(key: &str, id: Option<&str>) {
    let Some(storage) = approval_storage() else { return };
    let _ = match id {
        Some(id) => storage.set_item(key, id),
        None => storage.remove_item(key),
    };
}

fn matches_id(pending: Signal<Option<Request>>, id: &str) -> bool {
    pending
        .peek()
        .as_ref()
        .is_some_and(|call| call.tool_call_id == id)
}

fn clear_matching(mut pending: Signal<Option<Request>>, id: &str) {
    if matches_id(pending, id) {
        pending.set(None);
    }
}
