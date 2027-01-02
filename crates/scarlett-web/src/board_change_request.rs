use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::{api, shell::ErrorNotice, ui::Dialog};

#[derive(Deserialize)]
struct ChangeRequest {
    binding_id: String,
    provider: String,
    number: u64,
    request_url: String,
    head_sha: Option<String>,
    eligible: bool,
    merged_sha: Option<String>,
    issue_updated: bool,
}

#[derive(Clone, PartialEq)]
struct ReviewedChange {
    binding: String,
    number: u64,
    head: String,
}

#[derive(Serialize)]
struct MergeInput<'a> {
    expected_head_sha: &'a str,
}

#[component]
pub(super) fn BoardChangeRequest(project: String, card: String, refresh: u64) -> Element {
    let scope = project.clone();
    let mut result = use_resource(use_reactive!(|(scope, card, refresh)| async move {
        let _ = refresh;
        let path = format!("/api/v1/board_items/{}/change_request", api::encode(&card));
        match api::get_project::<ChangeRequest>(&path, &scope).await {
            Ok(change) => Ok(Some(change)),
            Err(api::ApiError::Http { status: 404, .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }));
    let mut pending = use_signal(|| None::<ReviewedChange>);
    let mut busy = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let mut receipt = use_signal(|| None::<String>);
    let loaded = result.read();
    let Some(change) = loaded.as_ref() else { return rsx! {} };
    let change = match change {
        Ok(Some(change)) => change,
        Ok(None) => return rsx! {},
        Err(error) => return rsx! {
            ErrorNotice { message: error.to_string() }
            button { r#type: "button", onclick: move |_| result.restart(), "Retry change request" }
        },
    };
    let candidate = change.head_sha.as_ref().filter(|_| change.eligible).map(|head| ReviewedChange {
        binding: change.binding_id.clone(), number: change.number, head: head.clone(),
    });
    let confirmed = pending().filter(|pending| result.finished() && candidate.as_ref() == Some(pending));
    let settled = change.issue_updated || receipt.read().as_ref() == Some(&change.binding_id);
    let action = if change.merged_sha.is_some() { "Retry issue update" } else { "Merge reviewed change" };
    rsx! {
        section { "data-testid": "board-change-request", aria_label: "Review change request",
            {change_summary(change, settled)}
            if let Some(candidate) = candidate.filter(|_| result.finished() && !busy() && !settled) {
                button { r#type: "button", onclick: move |_| pending.set(Some(candidate.clone())), "{action}" }
            }
            button { r#type: "button", disabled: busy(), onclick: move |_| { pending.set(None); result.restart(); }, "Refresh change request" }
            if let Some(message) = failure() { ErrorNotice { message } }
            if busy() { p { role: "status", "Submitting reviewed change…" } }
            if let Some(target) = confirmed {
                Dialog { title: format!("{action} #{}?", target.number), on_close: move |_| pending.set(None),
                    p { "Only the reviewed commit {target.head} will be submitted." }
                    button { r#type: "button", onclick: move |_| pending.set(None), "Cancel" }
                    button { r#type: "button", onclick: move |_| {
                        if *busy.peek() || !result.finished() || pending.peek().as_ref() != Some(&target) { return; }
                        pending.set(None);
                        busy.set(true);
                        failure.set(None);
                        let (scope, target) = (project.clone(), target.clone());
                        spawn(async move {
                            match merge(&scope, &target).await {
                                Ok(()) => receipt.set(Some(target.binding)),
                                Err(message) => failure.set(Some(message)),
                            }
                            result.restart();
                            busy.set(false);
                        });
                    }, "Confirm reviewed change" }
                }
            }
        }
    }
}

fn change_summary(change: &ChangeRequest, settled: bool) -> Element {
    let label = if change.provider == "gitlab" { "Merge request" } else { "Pull request" };
    let status = if settled {
        "Change merged and origin issue closed"
    } else if change.merged_sha.is_some() {
        "Change merged; the origin issue has not been closed"
    } else if change.eligible {
        "Reviewed commit ready to merge"
    } else {
        "Current commit needs approval"
    };
    let url = change.request_url.as_str();
    let safe = url::Url::parse(url).is_ok_and(|parsed| {
        (parsed.scheme() == "https" || (parsed.scheme() == "http" && parsed.host_str() == Some("127.0.0.1") && parsed.port().is_some()))
            && parsed.has_host() && parsed.username().is_empty() && parsed.password().is_none()
    }) && !url.contains('\\') && !url.chars().any(|c| c.is_control() || c.is_whitespace());
    rsx! {
        h3 { "Review change request" }
        if safe {
            a { href: "{url}", target: "_blank", rel: "noopener noreferrer", "{label} #{change.number}" }
        } else {
            p { "{label} #{change.number}" }
        }
        if let Some(head) = &change.head_sha { p { "Head: {head}" } }
        p { role: "status", "{status}" }
    }
}

async fn merge(project: &str, target: &ReviewedChange) -> Result<(), String> {
    let path = format!("/api/v1/runs/{}/board_change_request", api::encode(&target.binding));
    let result: ChangeRequest = api::post_project(&path, project, &MergeInput { expected_head_sha: &target.head })
        .await.map_err(|error| error.to_string())?;
    if result.binding_id != target.binding || result.number != target.number
        || result.merged_sha.as_deref() != Some(target.head.as_str()) || !result.issue_updated {
        return Err("Scarlett could not confirm the merge and issue closure. Refresh the change request before retrying.".to_owned());
    }
    Ok(())
}
