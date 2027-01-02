use dioxus::prelude::*;
use serde::Deserialize;

use crate::{api, shell::ErrorNotice};

#[derive(Deserialize)]
struct Outcomes { data: Vec<CardOutcome> }

#[derive(Deserialize)]
struct CardOutcome {
    card_id: String,
    run: Option<RunOutcome>,
    #[serde(default)]
    checks: Vec<Measurement>,
    broken_link: Option<String>,
}

#[derive(Deserialize)]
struct RunOutcome {
    id: String,
    status: String,
    usage: Usage,
    outcome: Option<String>,
    request_url: Option<String>,
}

#[derive(Deserialize)]
struct Measurement {
    check_kind: String,
    spec_kind: Option<String>,
    settled_at: Option<String>,
    status: String,
    work_item_id: Option<String>,
    parent: Option<String>,
    outcome_change: Option<f64>,
    expected_delta: Option<f64>,
    objective_id: Option<String>,
    key_result_id: Option<String>,
    before_value: Option<f64>,
    after_value: Option<f64>,
    verdict: Option<String>,
    link_status: Option<String>,
    failure_reason: Option<String>,
    merge_commit_sha: String,
}

#[derive(Deserialize)]
struct Usage { tokens: Option<u64>, cost_usd: Option<f64> }

async fn load(project: &str, card: &str) -> Result<CardOutcome, api::ApiError> {
    let path = format!("/api/v1/board_items/outcomes?ids={}", api::encode(card));
    let response: Outcomes = api::get_project(&path, project).await?;
    let mut rows = response.data.into_iter();
    match (rows.next(),rows.next()) {
        (Some(row),None) if row.card_id == card => Ok(row),
        _ => Err(api::ApiError::Http { status: 502, message: Some("Unexpected work item in the run summary.".into()) }),
    }
}

#[component]
pub(super) fn BoardOutcome(project: String, card: String, refresh: u64) -> Element {
    let mut result = use_resource(use_reactive!(|(project, card, refresh)| async move {
        let _ = refresh;
        load(&project, &card).await
    }));
    use_effect(move || {
        if result.state()() != UseResourceState::Ready { return; }
        let active = result.read().as_ref().is_some_and(|value| {
            matches!(value, Ok(row) if row.run.as_ref().is_some_and(|run| run.status == "running")
                || row.checks.iter().any(|check| matches!(check.status.as_str(), "pending" | "running")))
        });
        if active {
            spawn(async move {
                gloo_timers::future::TimeoutFuture::new(3000).await;
                if result.finished() { result.restart(); }
            });
        }
    });
    let loaded = result.read();
    rsx! {
        section { "data-testid": "board-run-outcome", aria_label: "Run result",
            match loaded.as_ref() {
                Some(Ok(row)) => rsx! {
                    if let Some(run) = &row.run {
                        h3 { "Run result" }
                    dl { "data-binding-id": "{run.id}",
                        dt { "Status" } dd { "{run.status}" }
                        dt { "Tokens" } dd { {run.usage.tokens.map_or_else(|| "Not recorded".to_owned(), |tokens| tokens.to_string())} }
                        dt { "Cost" } dd { {run.usage.cost_usd.map_or_else(|| "Not recorded".to_owned(), |amount| format!("${amount:.6}"))} }
                        if let Some(outcome) = &run.outcome { dt { "Outcome" } dd { "{outcome}" } }
                        if let Some(url) = &run.request_url {
                            dt { "Change request" } dd { a { href: "{url}", "Open change request" } }
                        }
                    }
                    } else if row.checks.is_empty() && row.broken_link.is_none() {
                        p { "No run recorded yet." }
                    }
                    if let Some(reason) = &row.broken_link { p { role: "alert", "Broken link: {reason}" } }
                    for check in &row.checks {
                        article { "data-testid": "merged-outcome",
                            h4 { "{check.check_kind}: {check.status}" }
                            dl {
                                if let Some(kind) = &check.spec_kind {
                                    dt { "Executable spec" } dd { {kind.replace('_', " ")} }
                                }
                                if let Some(at) = &check.settled_at { dt { "Recorded" } dd { "{at}" } }
                                dt { "Merged commit" } dd { code { "{check.merge_commit_sha}" } }
                                if let Some(parent) = &check.parent { dt { "Parent" } dd { code { "{parent}" } } }
                                if let Some(item) = &check.work_item_id { dt { "Work item" } dd { "{item}" } }
                                if let Some(goal) = &check.objective_id { dt { "Objective" } dd { "{goal}" } }
                                if let Some(key) = &check.key_result_id { dt { "Key result" } dd { "{key}" } }
                                dt { "Before" } dd { {reading(check.before_value)} }
                                dt { "After" } dd { {reading(check.after_value)} }
                                if let Some(delta) = check.outcome_change { dt { "Change" } dd { "{delta}" } }
                                if let Some(target) = check.expected_delta { dt { "Expected change" } dd { "{target}" } }
                                if let Some(verdict) = &check.verdict { dt { "Verdict" } dd { "{verdict}" } }
                            }
                            if let Some(link) = check.link_status.as_deref().filter(|s| *s != "linked") {
                                p { role: "alert", "Broken link: " {link.replace('_', " ")} }
                            }
                            if let Some(reason) = &check.failure_reason { p { {reason.replace('_', " ")} } }
                        }
                    }
                },
                Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
                None => rsx! { p { role: "status", "Loading run result…" } },
            }
            button { r#type: "button", disabled: result.pending(), onclick: move |_| result.restart(), "Refresh run result" }
        }
    }
}

fn reading(value: Option<f64>) -> String {
    value.map_or_else(|| "Not recorded".to_owned(), |number| number.to_string())
}
