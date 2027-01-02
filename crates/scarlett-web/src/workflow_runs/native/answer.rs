use dioxus::prelude::*;
use gloo_net::http::Request;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::RunTarget;

const MAX_ANSWER_BYTES: usize = 4096;

#[derive(Clone, Deserialize, PartialEq)]
struct Question {
    node: String,
    question: String,
    firing: u32,
    attempt: u32,
}

#[derive(Serialize)]
struct Answer {
    execution: i32,
    firing: u32,
    attempt: u32,
    value: String,
}

fn valid_answer(value: &str) -> bool {
    value.len() <= MAX_ANSWER_BYTES && !value.trim().is_empty()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Submission {
    Editing,
    Reviewing,
    Sending,
    Queued,
    Stale,
    Invalid,
    Rejected,
    Unknown,
}

pub(super) fn questions(
    report: &Value,
    target: &RunTarget,
    execution: i32,
    revision: u64,
) -> Element {
    let Some(entries) = report.get("questions") else {
        return rsx! {};
    };
    let Ok(pending) = Vec::<Question>::deserialize(entries) else {
        return rsx! { p { role: "alert", "Invalid pending questions. Refresh the run." } };
    };
    rsx! {
        section { id: "native-questions",
            h3 { "Pending questions" }
            if pending.is_empty() {
                p { "No pending questions." }
            }
            for question in pending {
                AnswerQuestion {
                    key: "{revision}-{execution}-{question.firing}-{question.attempt}",
                    target: target.clone(), execution, question,
                }
            }
        }
    }
}

#[component]
fn AnswerQuestion(target: RunTarget, execution: i32, question: Question) -> Element {
    let mut state = use_signal(|| Submission::Editing);
    let mut draft = use_signal(String::new);
    let bytes = draft.read().len();
    let valid = valid_answer(&draft.read());
    let id = format!(
        "native-answer-{execution}-{}-{}",
        question.firing, question.attempt
    );
    let retry = state() == Submission::Unknown;
    rsx! {
        div { role: "group", aria_label: "Question from {question.node}",
            p { "Node {question.node} · Execution {execution} · Firing {question.firing} · Attempt {question.attempt}" }
            label { r#for: "{id}", "{question.question}" }
            textarea {
                id, class: "native-answer-value", value: "{draft}", maxlength: "{MAX_ANSWER_BYTES}",
                readonly: !state().editable(),
                oninput: move |event| {
                    if state().editable() {
                        draft.set(event.value());
                        state.set(Submission::Editing);
                    }
                },
            }
            if bytes > MAX_ANSWER_BYTES {
                p { role: "alert", "Answer is {bytes} bytes. The limit is {MAX_ANSWER_BYTES} bytes." }
            }
            if state().editable() {
                button { class: "native-answer-review", r#type: "button", disabled: !valid,
                    onclick: move |_| {
                        if valid_answer(&draft.read()) && state().editable() { state.set(Submission::Reviewing); }
                    }, "Review answer" }
            }
            if state() == Submission::Reviewing || retry {
                p { "Send the answer above to this execution? The workflow may continue immediately." }
                button {
                    class: if retry { "native-answer-retry" } else { "native-answer-confirm" },
                    r#type: "button", onclick: move |_| {
                        if !matches!(state(), Submission::Reviewing | Submission::Unknown) { return; }
                        let value = draft();
                        if !valid_answer(&value) { return; }
                        let answer = Answer { execution, firing: question.firing, attempt: question.attempt, value };
                        let target = target.clone();
                        state.set(Submission::Sending);
                        spawn(async move { state.set(submit(&target, &answer).await); });
                    },
                    if retry { "Retry identical answer" } else { "Confirm answer" }
                }
                if !retry {
                    button { r#type: "button", onclick: move |_| {
                        if state() == Submission::Reviewing { state.set(Submission::Editing); }
                    }, "Edit answer" }
                }
            }
            p { class: "native-answer-status", role: "status", "{state().message()}" }
        }
    }
}

impl Submission {
    fn editable(self) -> bool {
        matches!(self, Self::Editing | Self::Invalid)
    }

    fn message(self) -> &'static str {
        match self {
            Self::Editing | Self::Reviewing => "",
            Self::Sending => "Submitting answer…",
            Self::Queued => {
                "Answer queued, not yet committed. Refresh the run to check its status."
            }
            Self::Stale => {
                "Question is stale or already answered. Refresh the run before trying again."
            }
            Self::Invalid => "Answer rejected. Edit the answer and review it again.",
            Self::Rejected => "Answer rejected. Check run access and refresh the run.",
            Self::Unknown => {
                "Could not confirm whether the answer was queued. Refresh the run or retry the identical answer."
            }
        }
    }
}

async fn submit(target: &RunTarget, answer: &Answer) -> Submission {
    let Ok(request) = Request::post(&format!("{}/answer", target.path()))
        .header("x-scarlett-project", &target.project)
        .header("accept", "application/json")
        .json(answer)
    else {
        return Submission::Unknown;
    };
    let Ok(response) = request.send().await else {
        return Submission::Unknown;
    };
    let status = response.status();
    let body = if status == 202 {
        match response.json::<Value>().await {
            Ok(body) => Some(body),
            Err(_) => return Submission::Unknown,
        }
    } else {
        None
    };
    classify(status, body.as_ref())
}

fn classify(status: u16, body: Option<&Value>) -> Submission {
    match status {
        202 if body.and_then(|value| value.get("queued")) == Some(&Value::Bool(true)) => {
            Submission::Queued
        }
        400 => Submission::Invalid,
        401 | 403 | 404 => Submission::Rejected,
        409 => Submission::Stale,
        _ => Submission::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn answers_require_non_whitespace_within_utf8_byte_limit() {
        assert!(!valid_answer(""));
        assert!(!valid_answer(" \n\t\u{2003}"));
        assert!(valid_answer(" x "));
        let boundary = "é".repeat(2048);
        assert!(valid_answer(&boundary));
        assert!(!valid_answer(&format!("{boundary} ")));
    }

    #[test]
    fn only_explicit_acceptance_confirms_queueing() {
        let queued = json!({"queued": true});
        assert_eq!(classify(202, Some(&queued)), Submission::Queued);
        assert_eq!(classify(202, None), Submission::Unknown);
        assert_eq!(
            classify(202, Some(&json!({"queued": false}))),
            Submission::Unknown
        );
        for status in [200, 500, 503, 504] {
            assert_eq!(classify(status, Some(&queued)), Submission::Unknown);
        }
        assert_eq!(classify(409, None), Submission::Stale);
        assert_eq!(classify(400, None), Submission::Invalid);
        assert!(classify(400, None).editable());
        for status in [401, 403, 404] {
            assert_eq!(classify(status, None), Submission::Rejected);
            assert!(!classify(status, None).editable());
        }
    }
}
