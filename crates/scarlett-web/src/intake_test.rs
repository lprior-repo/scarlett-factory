use std::rc::Rc;

use dioxus::prelude::*;
use serde::Serialize;

use crate::{
    api::{self, ApiError},
    intake::STATUS_EVENTS,
    intake_test_result::{TestResponse, TestResult},
    shell::ErrorNotice,
    ui::form_text,
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TestBody<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    item_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    event: Option<&'a Trial>,
    #[serde(skip_serializing_if = "Option::is_none")]
    boards: Option<&'a [DraftBoard<'a>]>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DraftBoard<'a> {
    pub(super) board_key: &'a str,
    pub(super) routes: Vec<DraftRule<'a>>,
}

#[derive(Serialize)]
pub(super) struct DraftRule<'a> {
    pub(super) id: &'a str,
    pub(super) name: &'a str,
    pub(super) enabled: bool,
    pub(super) when: Option<&'a serde_json::Value>,
    pub(super) target: DraftTarget<'a>,
    pub(super) on: DraftEvents<'a>,
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum DraftEvents<'a> {
    Saved(&'a [String]),
    Edited(&'a [String]),
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DraftTarget<'a> {
    pub(super) phase_key: Option<&'a str>,
    pub(super) move_to_board_key: Option<&'a str>,
    pub(super) join_closed_issue: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Trial {
    #[serde(rename = "type")]
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Change::is_empty")]
    labels: Change,
    #[serde(skip_serializing_if = "Change::is_empty")]
    assignees: Change,
    #[serde(skip_serializing_if = "Option::is_none")]
    pull_request_trusted: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
struct Change {
    added: Vec<String>,
    removed: Vec<String>,
}

impl Change {
    fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }

    fn from_fields(event: &FormEvent, added: &str, removed: &str) -> Self {
        fn names(value: Option<String>) -> Vec<String> {
            value
                .iter()
                .flat_map(|value| value.lines())
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect()
        }
        Self {
            added: names(form_text(event, added)),
            removed: names(form_text(event, removed)),
        }
    }
}

pub(super) async fn compare_rules(
    project: &str,
    subject: &str,
    boards: Option<&[DraftBoard<'_>]>,
) -> Result<Rc<TestResponse>, ApiError> {
    run(project, subject, None, boards).await
}

async fn run(
    project: &str,
    subject: &str,
    event: Option<&Trial>,
    boards: Option<&[DraftBoard<'_>]>,
) -> Result<Rc<TestResponse>, ApiError> {
    let subject = subject.trim();
    let is_url = subject.contains("://");
    let body = TestBody {
        item_id: (!is_url).then_some(subject),
        url: is_url.then_some(subject),
        event,
        boards,
    };
    api::post(
        &format!("{}/intake/test", api::project_path(project)),
        &body,
    )
    .await
    .map(Rc::new)
}

#[component]
pub(super) fn Tester(
    project_id: String,
    subject: Option<String>,
    can_edit: bool,
    on_test: EventHandler<String>,
    on_edit: EventHandler<(String, String)>,
    on_close: EventHandler<()>,
) -> Element {
    let active = subject.is_some();
    let entered = subject.as_deref().unwrap_or_default();
    rsx! {
        details { class: "intake-tester", open: active,
            summary { "Test an item" }
            p { class: "muted", "See where an item would go without filing a card or changing any rules." }
            form { class: "intake-test-subject", role: "search",
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    if let Some(value) = form_text(&event, "subject") {
                        let value = value.trim();
                        if !value.is_empty() {
                            on_test.call(value.to_owned());
                        }
                    }
                },
                label { r#for: "intake-test-subject", "Item URL or ID" }
                input { id: "intake-test-subject", name: "subject", value: "{entered}",
                    placeholder: "Paste an issue or pull request URL", required: true }
                button { r#type: "submit", "Test item" }
                if active {
                    button { r#type: "button", onclick: move |_| on_close.call(()), "Close test" }
                }
            }
            if let Some(subject) = &subject {
                for key in [subject.clone()] {
                    TestRun { key: "{key}", project_id: project_id.clone(), subject: subject.clone(), can_edit, on_edit }
                }
            }
        }
    }
}

#[component]
fn TestRun(
    project_id: String,
    subject: String,
    can_edit: bool,
    on_edit: EventHandler<(String, String)>,
) -> Element {
    let mut trial = use_signal(|| None::<Trial>);
    let lookup_project = project_id.clone();
    let trial_event = trial();
    let mut result = use_resource(use_reactive!(|(lookup_project, subject, trial_event)| {
        async move { run(&lookup_project, &subject, trial_event.as_ref(), None).await }
    }));
    let loading = matches!(*result.state().read(), UseResourceState::Pending);
    rsx! {
        section { aria_label: "Where would this go?", aria_busy: loading,
            if loading { p { role: "status", "Checking where it would go…" } }
            match &*result.read() {
                None => rsx! {},
                Some(Err(error)) => rsx! {
                    ErrorNotice { message: error.to_string() }
                    p { class: "muted", "Test links from GitHub and GitLab repositories linked to this project, paste a link to an item Factory already has, or use Why? on a Not routed item." }
                    crate::ui::Button { test_id: "intake-test-retry",
                        onclick: move |_| result.restart(), "Retry" }
                },
                Some(Ok(response)) => rsx! {
                    TestResult { project_id: project_id.clone(), result: response.clone(), can_edit, on_edit }
                    if response.current.is_some() {
                        TrialForm { busy: loading, on_try: move |next| trial.set(Some(next)) }
                    }
                },
            }
        }
    }
}

#[component]
fn TrialForm(busy: bool, on_try: EventHandler<Trial>) -> Element {
    let mut selected = use_signal(|| "work_item.updated".to_owned());
    let kind = selected();
    rsx! {
        details { class: "intake-test-trial",
            summary { "Try an event" }
            form { class: "intake-editor",
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    if busy { return; }
                    let kind = selected();
                    let reason = form_text(&event, "reason").filter(|value| !value.is_empty());
                    let pull_request_trusted = form_text(&event, "trust").and_then(|value| value.parse().ok());
                    on_try.call(Trial {
                        kind,
                        reason,
                        labels: Change::from_fields(&event, "labels-added", "labels-removed"),
                        assignees: Change::from_fields(&event, "assignees-added", "assignees-removed"),
                        pull_request_trusted,
                    });
                },
                label { r#for: "intake-trial-event", "Status event" }
                select { id: "intake-trial-event", value: "{kind}", onchange: move |event| selected.set(event.value()),
                    for option in STATUS_EVENTS {
                        option { value: option, selected: option == kind, "{option}" }
                    }
                }
                if kind == "work_item.closed" {
                    label { r#for: "intake-trial-reason", "Close reason" }
                    select { id: "intake-trial-reason", name: "reason",
                        option { value: "", "Not specified" }
                        option { value: "completed", "Completed" }
                        option { value: "canceled", "Canceled" }
                    }
                }
                if matches!(kind.as_str(), "work_item.updated" | "pull_request.updated") {
                    fieldset { class: "intake-test-changes",
                        legend { "Changes (one per line)" }
                        label { "Labels added" textarea { name: "labels-added", rows: 2 } }
                        label { "Labels removed" textarea { name: "labels-removed", rows: 2 } }
                        label { "Assignees added" textarea { name: "assignees-added", rows: 2 } }
                        label { "Assignees removed" textarea { name: "assignees-removed", rows: 2 } }
                    }
                }
                if kind.starts_with("pull_request.") {
                    label { r#for: "intake-trial-trust", "Pull request author trust" }
                    select { id: "intake-trial-trust", name: "trust",
                        option { value: "", "Not specified" }
                        option { value: "true", "Trusted" }
                        option { value: "false", "Untrusted" }
                    }
                }
                button { r#type: "submit", disabled: busy, "Simulate event" }
            }
        }
    }
}
