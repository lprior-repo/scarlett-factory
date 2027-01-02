use dioxus::prelude::*;
use serde::Deserialize;

use super::client::Api;
use super::common::{Failure, Loading, Notice};
use crate::ui::Dialog;

#[derive(Deserialize)]
pub(super) struct PullRequestResponse {
    pub(super) data: PullRequest,
}

#[derive(Deserialize)]
pub(super) struct PullRequest {
    link: LinkDetails,
    details: Option<Details>,
}

#[derive(Deserialize)]
struct LinkDetails {
    number: u64,
    html_url: String,
}

#[derive(Deserialize)]
struct Details {
    title: String,
    state: String,
    draft: bool,
    merged: bool,
    mergeable: Option<bool>,
    changed_files: u64,
    additions: u64,
    deletions: u64,
    body: Option<String>,
    head_sha: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct MergeReceipt {
    number: u64,
    html_url: String,
}

impl Details {
    fn merge_head(&self) -> Option<&str> {
        if self.state != "open" || self.draft || self.merged || self.mergeable != Some(true) {
            return None;
        }
        self.head_sha.as_deref().filter(|sha| !sha.is_empty())
    }
}

#[derive(Clone, PartialEq)]
enum MergeState {
    Ready,
    Confirm(String),
    Sending,
    Merged,
    Failed(String),
}

#[component]
pub(super) fn RunPullRequest(project: String, api: Api, run_id: String) -> Element {
    let reader = api.clone();
    let scope = project.clone();
    let id = run_id.clone();
    let mut details = use_resource(use_reactive!(|(reader, scope, id)| async move {
        reader.pull_request(&scope, &id).await
    }));
    let mut state = use_signal(|| MergeState::Ready);
    let merge_state = state();
    let loaded = details.read();
    let change = match &*loaded {
        Some(Ok(Some(change))) => change,
        Some(Ok(None)) => return rsx! {},
        Some(Err(error)) => return rsx! { Failure { title: "Could not load the pull request", message: error.to_string(), on_retry: move |_| details.restart() } },
        None => return rsx! { Loading { label: "Loading pull request…" } },
    };
    let expected_number = change.link.number;
    let expected_url = change.link.html_url.clone();
    let can_merge = details.finished() && !matches!(merge_state, MergeState::Sending | MergeState::Merged);
    rsx! {
        section { "data-testid": "run-pull-request", aria_label: "Pull request review",
            {pull_request_details(change, merge_state == MergeState::Merged)}
            if let Some(head) = change.details.as_ref().and_then(Details::merge_head).filter(|_| can_merge) {
                button { r#type: "button", onclick: {
                    let head = head.to_owned();
                    move |_| state.set(MergeState::Confirm(head.clone()))
                }, "Merge pull request" }
            }
            button { r#type: "button", disabled: matches!(merge_state, MergeState::Sending), onclick: move |_| details.restart(), "Refresh pull request" }
            match merge_state.clone() {
                MergeState::Confirm(head) => rsx! {
                    Dialog { title: format!("Merge pull request #{expected_number}?"), on_close: move |_| state.set(MergeState::Ready),
                        p { "Only the reviewed commit {head} will be merged." }
                        button { r#type: "button", onclick: move |_| state.set(MergeState::Ready), "Keep open" }
                        button { r#type: "button", onclick: move |_| {
                            if !matches!(&*state.peek(), MergeState::Confirm(_)) { return; }
                            state.set(MergeState::Sending);
                            spawn(settle_merge(api.clone(), project.clone(), run_id.clone(), head.clone(), (expected_number, expected_url.clone()), state, details));
                        }, "Confirm merge" }
                    }
                },
                MergeState::Sending => rsx! { p { role: "status", "Merging pull request…" } },
                MergeState::Failed(message) => rsx! { Notice { tone: "error", message } },
                _ => rsx! {},
            }
        }
    }
}

async fn settle_merge(
    api: Api, project: String, run_id: String, head: String, target: (u64, String),
    mut state: Signal<MergeState>, mut details: Resource<Result<Option<PullRequest>, super::client::ApiError>>,
) {
    let result = api.merge_pull_request(&project, &run_id, &head).await;
    state.set(match result {
        Ok(ack) if (ack.number, ack.html_url.as_str()) == (target.0, target.1.as_str()) => MergeState::Merged,
        Ok(_) => MergeState::Failed("Scarlett could not confirm which pull request was merged.".to_owned()),
        Err(error) => MergeState::Failed(error.to_string()),
    });
    details.restart();
}

fn pull_request_details(change: &PullRequest, merged: bool) -> Element {
    let number = change.link.number;
    let url = &change.link.html_url;
    rsx! {
        h2 { "Pull request review" }
        if url.starts_with("https://github.com/") && !url.contains(['\\', '\r', '\n']) {
            a { href: "{url}", target: "_blank", rel: "noopener noreferrer", "Pull request #{number}" }
        } else {
            p { "Pull request #{number}" }
        }
        if let Some(details) = change.details.as_ref() {
            h3 { "{details.title}" }
            p { role: "status", if merged || details.merged { "Pull request merged" } else if details.draft { "Draft" } else if details.state == "open" { "Open" } else { "Closed" } }
            p { "{details.changed_files} changed files, +{details.additions} / -{details.deletions}" }
            if let Some(head) = &details.head_sha { p { "Head: {head}" } }
            if let Some(body) = &details.body { pre { "{body}" } }
        } else if merged {
            p { role: "status", "Pull request merged" }
        } else {
            p { role: "status", "The provider could not supply pull request details. Merging is disabled." }
        }
    }
}
