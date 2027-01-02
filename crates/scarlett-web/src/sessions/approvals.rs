use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{api, feed};

pub(crate) fn decision_controls(
    disabled: bool,
    decline: &'static str,
    choose: impl Fn(bool) + Clone + 'static,
) -> Element {
    rsx! {
        div { class: "session-page-nav",
            for (approved, label) in [(false, decline), (true, "Approve once")] {
                button {
                    r#type: "button",
                    disabled,
                    onclick: {
                        let choose = choose.clone();
                        move |_| choose(approved)
                    },
                    "{label}"
                }
            }
        }
    }
}

const INTERRUPTED: &str = "The previous tool request was interrupted by a server restart and cannot be resumed. Send your message again.";

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Request {
    thread_id: String,
    tool_call_id: String,
    tool_name: String,
    args: Value,
    #[serde(default)]
    run_id: Option<String>,
    #[serde(default)]
    suspend_payload: Option<Value>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Frame {
    ToolApprovalRequired(Request),
    ToolSuspended(Request),
    ThreadChanged,
    ThreadCreated,
    ThreadDeleted {
        #[serde(rename = "threadId")]
        thread_id: String,
    },
    ToolEnd {
        #[serde(rename = "toolCallId")]
        id: String,
    },
    MessageStart {
        message: Value,
    },
    MessageUpdate {
        #[serde(rename = "threadId")]
        thread_id: String,
        id: String,
        event: Value,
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

#[derive(Clone, Debug, PartialEq)]
pub(super) struct LiveMessage {
    pub id: String,
    pub text: String,
    pub settled: bool,
    pub user: bool,
}

impl LiveMessage {
    fn from_start(message: &Value, thread_id: &str, own_turn: bool) -> Option<Self> {
        let signal = &message["content"]["metadata"]["signal"];
        if own_turn && message["role"] == "signal" && signal["type"] == "user" {
            return Some(Self {
                id: message["id"].as_str()?.to_owned(),
                text: signal["contents"].as_str()?.to_owned(),
                settled: false,
                user: true,
            });
        }
        if message["role"].as_str() != Some("assistant")
            || message["threadId"].as_str() != Some(thread_id)
        {
            return None;
        }
        let id = message["id"].as_str()?.to_owned();
        let mut text = String::new();
        if let Some(parts) = message["content"]["parts"].as_array() {
            for part in parts {
                if part["type"].as_str() == Some("text")
                    && let Some(delta) = part["text"].as_str()
                {
                    text.push_str(delta);
                }
            }
        }
        Some(Self {
            id,
            text,
            settled: false,
            user: false,
        })
    }

    fn update(&mut self, id: &str, event: &Value) {
        if self.id == id
            && event["type"].as_str() == Some("text-delta")
            && let Some(delta) = event["delta"].as_str()
        {
            self.text.push_str(delta);
        }
    }
}

fn settle_live(mut live: Signal<Vec<LiveMessage>>) {
    if !live.peek().is_empty() {
        for message in &mut *live.write() {
            message.settled = true;
        }
    }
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

type Decision = (String, Option<String>, bool, Option<Value>);
#[derive(Clone, Copy)]
struct ApprovalState {
    pending: Signal<Option<Request>>,
    submitting: Signal<bool>,
    submitted: Signal<Option<(String, bool)>>,
    failure: Signal<Option<String>>,
    approval_instance: Signal<Option<String>>,
    reply: Signal<String>,
    choices: Signal<Vec<String>>,
    answers: Signal<std::collections::BTreeMap<String, String>>,
    live: Signal<Vec<LiveMessage>>,
    running: Signal<bool>,
    on_end: EventHandler<()>,
    on_binding: EventHandler<()>,
    on_failure: EventHandler<Option<TurnFailure>>,
}
impl ApprovalState {
    fn use_stream(self, url: &str, project: String, thread_id: String, approval_key: &str) -> Signal<Option<String>> {
        let Self {
            mut pending,
            mut failure,
            mut approval_instance,
            live,
            mut running,
            on_end,
            on_binding,
            ..
        } = self;
        let mut opened = false;
        let approval_key = approval_key.to_owned();
        let mut own_turn = false;
        feed::use_project_events(format!("{url}/stream?approvalInstance=true"), project, move |event| match event {
            feed::StreamEvent::Open => {
                own_turn = false;
                if opened {
                    settle_live(live);
                    running.set(false);
                    on_binding.call(());
                }
                opened = true;
                on_end.call(());
            }
            feed::StreamEvent::Frame("approval-instance", data) => {
                let Ok(instance) = serde_json::from_str::<String>(data) else {
                    return;
                };
                if let Some(call) = pending.peek().as_ref() {
                    remember_approval(&approval_key, Some((&instance, &call.tool_call_id)));
                } else if let Some(previous) = remembered_approval(&approval_key) {
                    if previous
                        .split_once(':')
                        .is_some_and(|(seen, _)| seen != instance)
                    {
                        failure.set(Some(INTERRUPTED.into()));
                    } else {
                        remember_approval(&approval_key, None);
                    }
                }
                approval_instance.set(Some(instance));
            }
            feed::StreamEvent::Frame("message", data) => {
                let frame = serde_json::from_str(data).ok();
                match frame {
                    Some(
                        Frame::AgentStart { .. }
                        | Frame::TranscriptCommitted { .. }
                        | Frame::AgentEnd { .. }
                        | Frame::Error { .. },
                    ) => self.turn(frame, &thread_id, &approval_key, &mut own_turn),
                    _ => self.message(frame, &thread_id, &approval_key, own_turn),
                }
            }
            feed::StreamEvent::Frame(_, _) => {}
        })
    }
    fn message(self, frame: Option<Frame>, thread_id: &str, approval_key: &str, own_turn: bool) {
        let Self {
            mut pending,
            mut submitted,
            mut failure,
            approval_instance,
            mut reply,
            mut choices,
            mut answers,
            mut live,
            mut running,
            on_end,
            on_binding,
            ..
        } = self;
        match frame {
            Some(Frame::ThreadChanged | Frame::ThreadCreated) => {
                on_binding.call(());
            }
            Some(Frame::ThreadDeleted { thread_id: deleted }) => {
                if deleted == thread_id {
                    live.write().clear();
                    running.set(false);
                }
                on_binding.call(());
            }
            Some(Frame::MessageStart { message }) => {
                self.start_message(&message, thread_id, own_turn);
            }
            Some(Frame::MessageUpdate {
                thread_id: source,
                id,
                event,
            }) if source == thread_id => {
                if let Some(message) = live.write().iter_mut().rfind(|message| message.id == id) {
                    message.update(&id, &event);
                }
            }
            Some(Frame::ToolApprovalRequired(request) | Frame::ToolSuspended(request))
                if request.thread_id == thread_id =>
            {
                if let Some(instance) = approval_instance.peek().as_deref() {
                    remember_approval(approval_key, Some((instance, &request.tool_call_id)));
                }
                submitted.set(None);
                if !matches_id(pending, &request.tool_call_id) {
                    reply.set(String::new());
                    choices.write().clear();
                    answers.write().clear();
                }
                pending.set(Some(request));
                failure.set(None);
                on_end.call(());
            }
            Some(Frame::ToolEnd { id }) => {
                if remembered_approval(approval_key)
                    .is_some_and(|value| value.split_once(':').is_some_and(|(_, call)| call == id))
                {
                    remember_approval(approval_key, None);
                    failure.set(None);
                }
                clear_matching(pending, &id);
            }
            _ => {}
        }
    }
    fn start_message(self, message: &Value, thread_id: &str, own_turn: bool) {
        let Self {
            mut live,
            mut running,
            ..
        } = self;
        if let Some(message) = LiveMessage::from_start(message, thread_id, own_turn) {
            let mut current = live.write();
            if let Some(previous) = current
                .iter_mut()
                .find(|previous| previous.id == message.id)
            {
                *previous = message;
            } else {
                current.push(message);
            }
            running.set(true);
        }
    }
    fn turn(
        self,
        frame: Option<Frame>,
        thread_id: &str,
        approval_key: &str,
        own_turn: &mut bool,
    ) {
        let Self {
            mut pending,
            mut failure,
            live,
            mut running,
            on_end,
            on_failure,
            ..
        } = self;
        match frame {
            Some(Frame::AgentStart {
                thread_id: event_thread,
            }) => {
                *own_turn = event_thread.as_deref() == Some(thread_id);
                if *own_turn {
                    remember_approval(approval_key, None);
                    failure.set(None);
                    settle_live(live);
                    running.set(true);
                    on_failure.call(None);
                }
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
            }) if event_thread.as_deref() == Some(thread_id) => {
                remember_approval(approval_key, None);
                pending.set(None);
                settle_live(live);
                running.set(false);
                on_failure.call((reason.as_deref() == Some("error")).then(|| {
                    persisted_error_message_id.map_or(TurnFailure::Unsaved, TurnFailure::Saved)
                }));
                on_end.call(());
            }
            Some(Frame::Error {
                thread_id: event_thread,
            }) if event_thread.as_deref() == Some(thread_id) => {
                remember_approval(approval_key, None);
                pending.set(None);
                settle_live(live);
                running.set(false);
                on_end.call(());
            }
            _ => {}
        }
    }
    fn use_answer(
        self,
        url: String,
        project: String,
        answer_thread: String,
        approval_key: String,
    ) -> Callback<Decision> {
        let Self {
            pending,
            mut submitting,
            mut submitted,
            mut failure,
            ..
        } = self;
        use_callback(
            move |(id, run, approved, resume): (String, Option<String>, bool, Option<Value>)| {
                if *submitting.peek()
                    || !matches_id(pending, &id)
                    || (resume.is_some()
                        && (run.is_none()
                            || pending
                                .peek()
                                .as_ref()
                                .and_then(|call| call.run_id.as_ref())
                                != run.as_ref()))
                {
                    return;
                }
                submitting.set(true);
                failure.set(None);
                submitted.set(None);
                let (route, input) = match resume {
                    Some(data) => (
                        "tool-suspension",
                        json!({"toolCallId":id,"runId":run,"resumeData":data}),
                    ),
                    None => (
                        "tool-approval",
                        json!({"toolCallId":id,"approved":approved}),
                    ),
                };
                let path = format!("{url}/{route}");
                let approval_key = approval_key.clone();
                let answer_thread = answer_thread.clone();
                let project = project.clone();
                spawn(async move {
                    self.send_decision(path, project, answer_thread, input, approval_key, id, approved)
                        .await;
                });
            },
        )
    }
    async fn send_decision(
        self,
        path: String,
        project: String,
        answer_thread: String,
        input: Value,
        approval_key: String,
        id: String,
        approved: bool,
    ) {
        let Self {
            pending,
            mut submitted,
            mut failure,
            mut submitting,
            ..
        } = self;
        match api::thread_request::<Answer>(
            gloo_net::http::Request::post(&path),
            &project,
            &answer_thread,
            Some(&input),
        )
        .await
        {
            Ok(response) if response.ok => {
                if !pending.peek().as_ref().is_some_and(|call| call.tool_call_id != id) {
                    remember_approval(&approval_key, None);
                    clear_matching(pending, &id);
                    submitted.set(Some((id, approved)));
                } else {
                    failure.set(Some("A newer tool request replaced this one. Refresh the session to check its status.".into()));
                }
            }
            Ok(response) if matches_id(pending, &id) => {
                remember_approval(&approval_key, None);
                clear_matching(pending, &id);
                failure.set(Some(match response.reason.as_deref() {
                        Some("not_pending" | "no_pending_suspension") => "This tool request is no longer pending and cannot be resumed. If the turn did not finish, send your message again.".into(),
                        _ => "The decision was not accepted. Refresh the session to check its status.".into(),
                    }));
            }
            Ok(_) => failure.set(Some("The decision was not accepted. Refresh the session to check its status.".into())),
            Err(error) => failure.set(Some(error.to_string())),
        }
        submitting.set(false);
    }
    fn question(self, call: &Request, payload: &Value, answer: Callback<Decision>) -> Element {
        let Self {
            submitting,
            mut reply,
            mut choices,
            ..
        } = self;
        rsx! {
                p { {payload["question"].as_str().unwrap_or_default()} }
                for option in payload["options"].as_array().into_iter().flatten() {
                    if let Some(label) = option["label"].as_str() {
                        label { key: "{label}",
                            input {
                                r#type: if payload["selectionMode"] == "multi_select" { "checkbox" } else { "radio" },
                                name: "agent-question-option",
                                checked: choices.read().iter().any(|selected| selected == label),
                                onclick: {
                                    let label = label.to_owned();
                                    let multiple = payload["selectionMode"] == "multi_select";
                                    move |_| {
                                        let mut current = choices.write();
                                        if multiple {
                                            if let Some(index) = current.iter().position(|value| value == &label) {
                                                current.remove(index);
                                            } else {
                                                current.push(label.clone());
                                            }
                                        } else if current.first() != Some(&label) {
                                            current.clear();
                                            current.push(label.clone());
                                        }
                                    }
                                },
                            }
                            "{label}"
                            if let Some(description) = option["description"].as_str() {
                                small { "{description}" }
                            }
                        }
                    }
                }
                label { "Your answer"
                    textarea { value: "{reply}", oninput: move |event| reply.set(event.value()) }
                }
                button {
                    r#type: "button",
                    disabled: submitting() || (choices.read().is_empty() && reply.read().trim().is_empty()),
                    onclick: {
                        let id = call.tool_call_id.clone();
                        let run = call.run_id.clone();
                        move |_| {
                            let typed = reply.read();
                            let selected = choices.read();
                            let data = if selected.is_empty() { json!(typed.trim()) } else if typed.trim().is_empty() {
                                json!(&*selected)
                            } else {
                                json!(selected.iter().map(String::as_str).chain(std::iter::once(typed.trim())).collect::<Vec<_>>())
                            };
                            answer.call((id.clone(), run.clone(), true, Some(data)));
                        }
                    },
                    "Answer"
                }
        }
    }
    fn plan(self, call: &Request, payload: &Value, answer: Callback<Decision>) -> Element {
        let Self {
            submitting,
            mut reply,
            mut answers,
            ..
        } = self;
        rsx! {
                {super::prose::body(payload["plan"].as_str().unwrap_or_default())}
                for decision in payload["openDecisions"].as_array().into_iter().flatten() {
                    if let (Some(id), Some(question), Some(default)) = (
                        decision["id"].as_str(),
                        decision["question"].as_str(),
                        decision["default"].as_str(),
                    ) {
                        label { key: "{id}", "data-open-decision": "{id}",
                            if decision["impact"] == "consequential" { "Your decision: {question}" } else { "Default taken: {question}" }
                            small { "Leave empty to accept: {default}" }
                            textarea {
                                rows: 2,
                                maxlength: 1000,
                                value: answers.read().get(id).cloned().unwrap_or_default(),
                                oninput: {
                                    let id = id.to_owned();
                                    move |event: FormEvent| { answers.write().insert(id.clone(), event.value()); }
                                },
                            }
                        }
                    }
                }
                label { "Revision feedback"
                    textarea { value: "{reply}", oninput: move |event| reply.set(event.value()) }
                }
                for (approved, label) in [(true, "Approve plan"), (false, "Request changes")] {
                    button {
                        r#type: "button",
                        disabled: submitting(),
                        onclick: {
                            let id = call.tool_call_id.clone();
                            let run = call.run_id.clone();
                            move |_| answer.call((id.clone(), run.clone(), approved, Some(json!({
                                "action":if approved {"approved"} else {"rejected"},
                                "feedback":reply.read().trim(),
                                "answers":&*answers.read(),
                            }))))
                        },
                        "{label}"
                    }
                }
        }
    }
    fn view(self, answer: Callback<Decision>) -> Element {
        let Self {
            pending,
            submitting,
            submitted,
            failure,
            ..
        } = self;
        rsx! {
                if submitting() {
                    p { role: "status", class: "muted", "data-tool-submitting": "true", "Sending decision…" }
                }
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
                        if let Some(payload) = call.suspend_payload.as_ref() {
                            h2 { id: "approval-title",
                                match call.tool_name.as_str() {
                                    "ask_user" => "Question from the agent",
                                    _ => "Review submitted plan",
                                }
                            }
                            match call.tool_name.as_str() {
        "ask_user" => self.question(&call,payload,answer),
        _ => self.plan(&call,payload,answer),
                            }
                        } else {
                            h2 { id: "approval-title", "Review tool request" }
                            strong { "{call.tool_name}" }
                            if call.tool_name == "factory_publish" {
                                p { "Approving will push the verified commit to the remote branch shown below." }
                            }
                            pre { "data-tool-args": "true", "{call.args:#}" }
                            {decision_controls(submitting(), "Deny", {
                                let id = call.tool_call_id.clone();
                                move |approved| answer.call((id.clone(), None, approved, None))
                            })}
                        }
                    }
                }
            }
    }
}
#[component]
pub(super) fn ToolApprovals(
    project_id: String,
    session_id: String,
    thread_id: String,
    on_end: EventHandler<()>,
    on_binding: EventHandler<()>,
    on_failure: EventHandler<Option<TurnFailure>>,
    live: Signal<Vec<LiveMessage>>,
    running: Signal<bool>,
) -> Element {
    let url = super::session_url(&session_id);
    let approval_key = format!("{url}/{thread_id}/pending-approval");
    let pending = use_signal(|| None::<Request>);
    let submitting = use_signal(|| false);
    let submitted = use_signal(|| None::<(String, bool)>);
    let failure = use_signal(|| None::<String>);
    let approval_instance = use_signal(|| None::<String>);
    let reply = use_signal(String::new);
    let choices = use_signal(Vec::<String>::new);
    let answers = use_signal(std::collections::BTreeMap::<String, String>::new);
    let state = ApprovalState {
        pending,
        submitting,
        submitted,
        failure,
        approval_instance,
        reply,
        choices,
        answers,
        live,
        running,
        on_end,
        on_binding,
        on_failure,
    };
    let stream_error = state.use_stream(&url, project_id.clone(), thread_id.clone(), &approval_key);
    let answer = state.use_answer(url, project_id, thread_id, approval_key);
    rsx! {
        if let Some(message) = stream_error() {
            crate::shell::ErrorNotice { message }
        }
        {state.view(answer)}
    }
}

fn approval_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.session_storage().ok().flatten()
}

fn remembered_approval(key: &str) -> Option<String> {
    approval_storage()?.get_item(key).ok().flatten()
}

fn remember_approval(key: &str, approval: Option<(&str, &str)>) {
    let Some(storage) = approval_storage() else {
        return;
    };
    let _ = match approval {
        Some((instance, id)) => storage.set_item(key, &format!("{instance}:{id}")),
        None => storage.remove_item(key),
    };
}

fn open_is_reconnect(opened: bool) -> bool {
    opened
}

fn decision_outcome(ok: bool, pending_matches: bool, newer_pending: bool) -> DecisionOutcome {
    if ok && !newer_pending {
        DecisionOutcome::Accepted
    } else if ok {
        DecisionOutcome::Superseded
    } else if pending_matches {
        DecisionOutcome::Rejected
    } else {
        DecisionOutcome::Stale
    }
}

#[derive(Debug, PartialEq)]
enum DecisionOutcome {
    Accepted,
    Superseded,
    Rejected,
    Stale,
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn open_first_connect_is_not_reconnect_but_second_is() {
        assert!(!open_is_reconnect(false));
        assert!(open_is_reconnect(true));
    }

    #[test]
    fn decision_outcome_distinguishes_accepted_superseded_and_stale() {
        assert_eq!(decision_outcome(true, true, false), DecisionOutcome::Accepted);
        assert_eq!(decision_outcome(true, false, true), DecisionOutcome::Superseded);
        assert_eq!(decision_outcome(false, true, false), DecisionOutcome::Rejected);
        assert_eq!(decision_outcome(false, false, false), DecisionOutcome::Stale);
    }

    #[test]
    fn live_message_shows_the_users_own_text_only_during_this_threads_turn() {
        let start = |kind: &str| {
            json!({
                "id": "user-1",
                "role": "signal",
                "content": {"metadata": {"signal": {"type": kind, "contents": "Fix the build"}}}
            })
        };
        let message =
            LiveMessage::from_start(&start("user"), "thread-1", true).expect("own message");
        assert_eq!(
            (message.id.as_str(), message.text.as_str(), message.user),
            ("user-1", "Fix the build", true)
        );
        assert!(LiveMessage::from_start(&start("user"), "thread-1", false).is_none());
        assert!(LiveMessage::from_start(&start("factory-phase"), "thread-1", true).is_none());
    }

    #[test]
    fn live_message_accepts_only_matching_assistant_and_appends_its_text_deltas() {
        let start = json!({
            "id": "assistant-1",
            "threadId": "thread-1",
            "role": "assistant",
            "content": {"parts": [
                {"type": "text", "text": "first "},
                {"type": "tool-invocation", "toolInvocation": {"args": {}}},
                {"type": "text", "text": "second"}
            ]}
        });
        let mut message =
            LiveMessage::from_start(&start, "thread-1", true).expect("assistant starts");
        assert_eq!(message.text, "first second");
        assert!(LiveMessage::from_start(&start, "other-thread", true).is_none());
        let mut user_message = start.clone();
        user_message["role"] = json!("user");
        assert!(LiveMessage::from_start(&user_message, "thread-1", true).is_none());

        message.update(
            "stale-message",
            &json!({"type":"text-delta","delta":" ignored"}),
        );
        message.update(
            "assistant-1",
            &json!({"type":"part","part":{"type":"text","text":"ignored"}}),
        );
        message.update("assistant-1", &json!({"type":"text-delta","delta":" live"}));
        assert_eq!(message.text, "first second live");
    }
}
