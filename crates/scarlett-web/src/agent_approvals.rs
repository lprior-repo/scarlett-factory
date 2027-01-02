use std::io::{self, Write};

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{api, pages::live_chats::stream, sessions::approvals::decision_controls};

const ARGUMENT_BYTES: usize = 2_048;
const REASON_LIMIT: usize = 1_000;

fn deserialize_arguments<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Value::deserialize(deserializer).map(|value| arguments_preview(&value))
}
pub(crate) const MAX_PENDING: usize = 500;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Call {
    tool_call_id: String,
    tool_name: String,
    #[serde(deserialize_with = "deserialize_arguments")]
    args: String,
    requires_approval: bool,
    approval_binding: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pending {
    run_id: String,
    call: Call,
}

impl Pending {
    pub(crate) fn from_event(event: &Value) -> Result<Self, String> {
        let invalid = || "The agent returned an invalid tool approval request.".to_owned();
        let run_id = event.get("runId").and_then(Value::as_str).ok_or_else(invalid)?;
        let call = if event["type"] == "finish" {
            &event["payload"]["suspendPayload"]["requireToolApproval"]
        } else {
            &event["payload"]
        };
        let call: Call = Call::deserialize(call).map_err(|_| invalid())?;
        if !call.requires_approval || !call.approval_binding.is_object() {
            return Err(invalid());
        }
        Ok(Self { run_id: run_id.to_owned(), call })
    }

    fn same_binding(&self, other: &Self) -> bool {
        self.run_id == other.run_id && self.call.tool_call_id == other.call.tool_call_id
            && self.call.approval_binding == other.call.approval_binding
    }

    fn decision(&self, reason: Option<&str>) -> Value {
        let mut body = json!({"runId":self.run_id,"toolCallId":self.call.tool_call_id,"approvalBinding":self.call.approval_binding});
        if let Some(reason) = reason {
            body["reason"] = json!(reason);
        }
        body
    }
}

#[derive(Deserialize)]
struct PendingRuns {
    runs: Vec<PendingRun>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingRun {
    run_id: String,
    thread_id: Option<String>,
    tool_calls: Vec<Value>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct ApprovalScope {
    pub(crate) project: Option<String>,
    pub(crate) agent: String,
    pub(crate) thread: Option<(String, String)>,
}

impl ApprovalScope {
    fn path(&self, action: &str) -> String {
        format!("/api/agents/{}/{action}", api::encode(&self.agent))
    }

    async fn pending(&self) -> Result<Vec<Pending>, api::ApiError> {
        let mut url = self.path("suspended-runs");
        if let Some((thread, resource)) = &self.thread {
            url.push_str(&format!("?threadId={}&resourceId={}", api::encode(thread), api::encode(resource)));
        }
        let response: PendingRuns = api::get_for_project(&url, self.project.as_deref()).await?;
        Ok(response.runs.into_iter()
            .filter(|run| run.thread_id.as_deref() == self.thread.as_ref().map(|(thread, _)| thread.as_str()))
            .flat_map(|run| run.tool_calls.into_iter().filter_map(move |value| {
                let call: Call = serde_json::from_value(value).ok()?;
                (call.requires_approval && call.approval_binding.is_object())
                    .then(|| Pending { run_id: run.run_id.clone(), call })
            }))
            .take(MAX_PENDING)
            .collect())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Notice {
    Approved, Declined, Decided, Expired, Changed, Forbidden, Unconfirmed, LoadFailed, Invalid,
}

impl Notice {
    fn text(self) -> &'static str {
        match self {
            Self::Approved => "Approval sent.",
            Self::Declined => "Request denied.",
            Self::Decided => "This tool request is no longer pending. It may have been decided elsewhere or expired.",
            Self::Expired => "This tool request expired.",
            Self::Changed => "The tool request changed. Review the current arguments before deciding.",
            Self::Forbidden => "You do not have permission to review this tool request.",
            Self::Unconfirmed => "The decision could not be confirmed. Check the pending requests before trying again.",
            Self::LoadFailed => "Could not load tool requests. Try refreshing.",
            Self::Invalid => "The server rejected the decision. Refresh tool requests before trying again.",
        }
    }

    fn success(self) -> bool {
        matches!(self, Self::Approved | Self::Declined)
    }

    fn refreshable(self) -> bool {
        matches!(self, Self::Unconfirmed | Self::LoadFailed | Self::Invalid)
    }
}

fn status(error: &api::ApiError) -> Option<u16> {
    match error { api::ApiError::Http { status, .. } => Some(*status), _ => None }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct ApprovalQueue {
    calls: Signal<Vec<Pending>>,
    busy: Signal<bool>,
    notice: Signal<Option<Notice>>,
    refresh: Signal<()>,
}

pub(crate) fn use_approval_queue() -> ApprovalQueue {
    ApprovalQueue { calls: use_signal(Vec::new), busy: use_signal(|| true),
        notice: use_signal(|| None), refresh: use_signal(|| ()) }
}

impl ApprovalQueue {
    pub(crate) fn is_blocked(self) -> bool {
        !self.calls.read().is_empty() || *self.busy.read() || self.notice.read().is_some_and(Notice::refreshable)
    }

    pub(crate) fn is_busy(self) -> bool { *self.busy.read() }

    pub(crate) fn refresh(mut self) {
        self.busy.set(true);
        self.refresh.set(());
    }

    pub(crate) fn paused(mut self, calls: Vec<Pending>) {
        self.calls.set(calls);
        self.notice.set(None);
        self.busy.set(false);
    }

    pub(crate) fn reset(mut self) {
        self.calls.set(Vec::new());
        self.notice.set(None);
        self.busy.set(true);
    }

    async fn load(mut self, scope: &ApprovalScope) {
        self.notice.set(None);
        match scope.pending().await {
            Ok(calls) => self.calls.set(calls),
            Err(error) => self.notice.set(Some(match status(&error) {
                Some(401 | 403 | 404) => { self.calls.set(Vec::new()); Notice::Forbidden }
                _ => Notice::LoadFailed,
            })),
        }
        self.busy.set(false);
    }

    async fn decide(mut self, scope: ApprovalScope, pending: Pending, approved: bool, reason: String, on_reply: EventHandler<(String, bool)>) {
        let action = if approved { "approve-tool-call" } else { "decline-tool-call" };
        let reason = reason.trim();
        let body = pending.decision((!approved && !reason.is_empty()).then_some(reason));
        let result = stream::post(&scope.path(action), scope.project.as_deref(), &body, |_| {}).await;
        let notice = match result {
            Ok(mut turn) => {
                let finished = turn.pending.is_empty();
                self.calls.write().retain(|item| item.run_id != pending.run_id);
                self.calls.write().append(&mut turn.pending);
                if finished || !turn.text.is_empty() {
                    on_reply.call((turn.text, finished));
                }
                if approved { Notice::Approved } else { Notice::Declined }
            }
            Err(error) => self.recover(&scope, &pending, status(&error)).await,
        };
        self.notice.set(Some(notice));
        self.busy.set(false);
    }

    async fn recover(mut self, scope: &ApprovalScope, old: &Pending, status_code: Option<u16>) -> Notice {
        match status_code {
            Some(401 | 403) => { self.calls.set(Vec::new()); return Notice::Forbidden; }
            Some(400) => { self.calls.set(Vec::new()); return Notice::Invalid; }
            _ => {}
        }
        self.calls.set(Vec::new());
        match scope.pending().await {
            Ok(mut calls) => {
                let changed = calls.iter().any(|item| item.run_id == old.run_id
                    && item.call.tool_call_id == old.call.tool_call_id && !item.same_binding(old));
                let same = calls.iter().any(|item| item.same_binding(old));
                if matches!(status_code, Some(404 | 409 | 410)) {
                    calls.retain(|item| !item.same_binding(old));
                }
                self.calls.set(calls);
                match status_code {
                    Some(410) => Notice::Expired,
                    Some(409) if changed && !same => Notice::Changed,
                    Some(404 | 409) if !same => Notice::Decided,
                    _ => Notice::Unconfirmed,
                }
            }
            Err(error) if matches!(status(&error), Some(401 | 403)) => Notice::Forbidden,
            Err(_) => Notice::Unconfirmed,
        }
    }
}

#[component]
pub(crate) fn AgentApprovals(scope: ApprovalScope, agent_name: String, queue: ApprovalQueue, run_busy: bool, on_reply: EventHandler<(String, bool)>) -> Element {
    let reload_scope = scope.clone();
    use_effect(move || {
        let _request = queue.refresh.read();
        let scope = reload_scope.clone();
        spawn(async move { queue.load(&scope).await; });
    });
    let decide = use_callback(move |(pending, approved, reason): (Pending, bool, String)| {
        if run_busy || *queue.busy.peek() || !queue.calls.peek().iter().any(|item| item.same_binding(&pending)) {
            return;
        }
        let mut queue = queue;
        queue.busy.set(true);
        spawn(queue.decide(scope.clone(), pending, approved, reason, on_reply));
    });
    let notice = *queue.notice.read();
    let busy = run_busy || *queue.busy.read();
    rsx! {
        if let Some(notice) = notice {
            p { role: if notice.success() { "status" } else { "alert" }, "{notice.text()}" }
            if notice.refreshable() {
                button { r#type: "button", disabled: busy, onclick: move |_| { if !*queue.busy.peek() { queue.refresh(); } }, "Refresh tool requests" }
            }
        }
        if *queue.busy.read() && !queue.calls.read().is_empty() {
            p { role: "status", "Sending decision…" }
        }
        for pending in queue.calls.read().iter().take(MAX_PENDING) {
            ApprovalCard {
                key: "{pending.run_id}/{pending.call.tool_call_id}/{pending.call.approval_binding}",
                pending: pending.clone(), agent_name: agent_name.clone(),
                disabled: busy, decide,
            }
        }
    }
}

#[component]
fn ApprovalCard(pending: Pending, agent_name: String, disabled: bool, decide: EventHandler<(Pending, bool, String)>) -> Element {
    let mut reason = use_signal(String::new);
    let arguments = pending.call.args.clone();
    let tool = pending.call.tool_name.clone();
    rsx! {
        section { class: "tool-approval", aria_label: "Review tool request", "data-tool-approval": "pending",
            h2 { "Review tool request" }
            p { "Agent: {agent_name}" }
            p { "Tool: ", strong { "{tool}" } }
            pre { "data-tool-args": "true", style: "white-space: pre-wrap; overflow-wrap: anywhere", "{arguments}" }
            label { "Decline reason (optional)"
                textarea { disabled, rows: 2, maxlength: REASON_LIMIT, value: "{reason}",
                    oninput: move |event| reason.set(event.value().chars().take(REASON_LIMIT).collect()),
                }
            }
            {decision_controls(disabled, "Decline", move |approved| {
                decide.call((pending.clone(), approved, reason.peek().clone()));
            })}
        }
    }
}

struct Preview(Vec<u8>);

impl Write for Preview {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let length = bytes.len().min(ARGUMENT_BYTES - self.0.len());
        if length == 0 && !bytes.is_empty() { return Err(io::ErrorKind::WriteZero.into()); }
        self.0.extend_from_slice(&bytes[..length]);
        Ok(length)
    }

    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

fn arguments_preview(args: &Value) -> String {
    let mut out = Preview(Vec::new());
    let truncated = serde_json::to_writer_pretty(&mut out, args).is_err();
    if let Err(error) = std::str::from_utf8(&out.0) {
        out.0.truncate(error.valid_up_to());
    }
    let mut text = match String::from_utf8(out.0) { Ok(text) => text, Err(_) => return String::new() };
    if truncated { text.push_str("
… Arguments shortened."); }
    text
}

#[cfg(test)]
mod tests;
