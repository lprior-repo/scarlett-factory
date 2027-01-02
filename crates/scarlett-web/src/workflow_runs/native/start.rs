use dioxus::prelude::*;
use serde::Deserialize;

use super::RunTarget;
use crate::api;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Ready,
    Confirming,
    ConfirmRetry,
    Sending,
    Started,
    Unknown,
    Rejected,
    RandomFailure,
}

#[derive(Deserialize)]
struct StartResponse {
    run_id: String,
}

#[derive(Clone)]
struct Approval {
    source: String,
    request_id: String,
}

#[derive(Clone, Copy, PartialEq)]
struct StartState {
    project: Signal<String>,
    source: Signal<String>,
    phase: Signal<Phase>,
    approval: Signal<Option<Approval>>,
    started_run: Signal<String>,
    rejection: Signal<Option<String>>,
    onselect: EventHandler<RunTarget>,
}

#[component]
pub(super) fn StartRun(
    project: Signal<String>,
    source: Signal<String>,
    ready: bool,
    onselect: EventHandler<RunTarget>,
) -> Element {
    let phase = use_signal(|| Phase::Ready);
    let approval = use_signal(|| None::<Approval>);
    let started_run = use_signal(String::new);
    let rejection = use_signal(|| None::<String>);
    let mut state = StartState {
        project,
        source,
        phase,
        approval,
        started_run,
        rejection,
        onselect,
    };
    use_effect(move || {
        let current = source();
        let changed = state
            .approval
            .peek()
            .as_ref()
            .is_some_and(|approved| approved.source != current);
        if changed {
            let current_phase = *state.phase.peek();
            match current_phase {
                Phase::Sending | Phase::ConfirmRetry => state.phase.set(Phase::Unknown),
                Phase::Started | Phase::Unknown => {}
                _ => {
                    state.approval.set(None);
                    state.phase.set(Phase::Ready);
                }
            }
        }
    });
    rsx! {
        if ready { StartButtons { state } }
        StartConfirmation { state, visible: ready && matches!(phase(), Phase::Confirming | Phase::ConfirmRetry) }
        if phase() == Phase::Rejected {
            if ready {
                p { id: "native-start-error", role: "alert",
                    if let Some(message) = rejection() { "Start was rejected: {message}" }
                    else { "{status_message(Phase::Rejected)}" }
                }
            }
        } else {
            p { id: "native-start-status", role: "status",
                if phase() == Phase::Started { "Run {started_run}. " }
                "{status_message(phase())}"
            }
        }
    }
}

#[component]
fn StartButtons(mut state: StartState) -> Element {
    let phase = (state.phase)();
    let exact_source = state
        .approval
        .read()
        .as_ref()
        .is_some_and(|approved| approved.source == *state.source.read());
    rsx! {
        p { "Start supports pure calculations only and has no charge. Execution requires a configured owner. Previewing or editing does not start a run; there is no automatic lifecycle." }
        button { id: "native-start", r#type: "button",
            disabled: !matches!(phase, Phase::Ready | Phase::Rejected | Phase::RandomFailure),
            onclick: move |_| prepare_start(state), "Start pure calculation"
        }
        if phase == Phase::Started {
            button { id: "native-new-calculation", r#type: "button", onclick: move |_| {
                if *state.phase.peek() != Phase::Started { return; }
                state.approval.set(None);
                state.started_run.set(String::new());
                state.phase.set(Phase::Ready);
            }, "Prepare a new calculation" }
        }
        if phase == Phase::Unknown {
            button { id: "native-start-retry", r#type: "button", disabled: !exact_source,
                onclick: move |_| {
                    if *state.phase.peek() == Phase::Unknown && exact_source {
                        state.phase.set(Phase::ConfirmRetry);
                    }
                }, "Retry the same approved request" }
        }
    }
}

fn prepare_start(mut state: StartState) {
    if !matches!(
        *state.phase.peek(),
        Phase::Ready | Phase::Rejected | Phase::RandomFailure
    ) {
        return;
    }
    // Drop any stale 422 message before a fresh manual approval.
    state.rejection.set(None);
    let needs_id = state.approval.read().is_none();
    if needs_id {
        match api::automation_request_id() {
            Ok(request_id) => state.approval.set(Some(Approval {
                source: (state.source)(),
                request_id,
            })),
            Err(_) => {
                state.phase.set(Phase::RandomFailure);
                return;
            }
        }
    }
    state.phase.set(Phase::Confirming);
}

#[component]
fn StartConfirmation(mut state: StartState, visible: bool) -> Element {
    rsx! {
        if visible {
        div { role: "group", aria_label: "Confirm pure calculation start",
            p { "Approve submitting this previewed YAML? A retry reuses the original request ID and exact source; it does not authorize a new calculation." }
            button { id: "native-start-confirm", r#type: "button", onclick: move |_| {
                if !visible || !matches!(*state.phase.peek(), Phase::Confirming | Phase::ConfirmRetry) { return; }
                let Some(approved) = (state.approval)() else { return; };
                if approved.source != (state.source)() { return; }
                state.rejection.set(None);
                state.phase.set(Phase::Sending);
                spawn(start_run(state, (state.project)(), approved));
            }, "Confirm start" }
            button { id: "native-start-dismiss", r#type: "button", onclick: move |_| {
                let next = if *state.phase.peek() == Phase::ConfirmRetry { Phase::Unknown } else { Phase::Ready };
                state.phase.set(next);
            }, "Do not start" }
        }
        }
    }
}

fn status_message(phase: Phase) -> &'static str {
    match phase {
        Phase::Ready | Phase::Confirming | Phase::ConfirmRetry => "",
        Phase::Sending => "Submitting approved calculation…",
        Phase::Started => {
            "Run accepted. Inspect or refresh the selected run for progress; execution is not yet confirmed."
        }
        Phase::Unknown => {
            "Could not confirm whether the run was accepted. Refresh the run list to reconcile its status, or explicitly retry the same request with the exact approved source. A new request is disabled."
        }
        Phase::Rejected => {
            "Start was rejected. Check the workflow and configured owner before explicitly retrying."
        }
        Phase::RandomFailure => {
            "The browser could not securely create a request ID. No start was submitted."
        }
    }
}

async fn start_run(mut state: StartState, project: String, approved: Approval) {
    let path = format!("/api/flow/{}/runs", api::encode(&project));
    let response = api::post_project::<StartResponse>(
        &path,
        &project,
        &serde_json::json!({
            "source": approved.source, "request_id": approved.request_id, "approved": true
        }),
    )
    .await;
    if *state.project.peek() != project || *state.source.peek() != approved.source {
        return;
    }
    match response {
        Ok(response) => match RunTarget::parse(&project, &response.run_id) {
            Ok(target) => {
                state.started_run.set(target.run.clone());
                state.phase.set(Phase::Started);
                state.onselect.call(target);
            }
            Err(_) => state.phase.set(Phase::Unknown),
        },
        Err(api::ApiError::Http {
            status: 422,
            message,
        }) => {
            // Definitive rejection: show the sanitised API message as
            // text and stay in Rejected. Never fall back to Unknown
            // (which would offer an unapproved retry) for a 422.
            state.rejection.set(rejection_message(message.as_deref()));
            state.phase.set(Phase::Rejected);
        }
        Err(api::ApiError::Http {
            status: 400 | 401 | 403 | 404,
            ..
        }) => {
            state.rejection.set(None);
            state.phase.set(Phase::Rejected);
        }
        Err(_) => state.phase.set(Phase::Unknown),
    }
}

/// Sanitise a server-supplied 422 `{error: string}` for plain-text
/// display in the `role="alert"` node. Returns `None` for blank bodies
/// so the caller falls back to the generic Rejected status message.
/// Rendered as a text node only, never as raw HTML.
fn rejection_message(message: Option<&str>) -> Option<String> {
    let text: String = message?
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out: String = trimmed.chars().take(509).collect();
    if trimmed.chars().count() > 509 {
        out.push('…');
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejection_422_shows_sanitized_message() {
        assert_eq!(
            rejection_message(Some("bad \n<script>alert(1)</script>")),
            Some("bad  <script>alert(1)</script>".to_owned())
        );
    }

    #[test]
    fn rejection_blank_or_missing_message_is_none() {
        assert_eq!(rejection_message(None), None);
        assert_eq!(rejection_message(Some("  \n ")), None);
    }

    #[test]
    fn rejection_message_is_capped() {
        let long = "a".repeat(600);
        let rendered = rejection_message(Some(&long)).unwrap();
        assert!(rendered.len() <= 512);
        assert!(rendered.ends_with('…'));
    }
}
