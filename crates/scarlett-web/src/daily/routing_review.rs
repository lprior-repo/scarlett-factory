use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};
use crate::api::{self, PROJECTS, encode};
use super::Unit;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    can_manage: bool,
    proposals: Vec<Proposal>,
    history: Vec<Attempt>,
    before: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Proposal {
    proposal_id: String,
    revision: i64,
    task_type: String,
    area: String,
    difficulty: String,
    from: String,
    to: String,
    incumbent: String,
    proposed: String,
    decision: String,
    decided_by: Option<String>,
    comparisons: Vec<Comparison>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Comparison {
    tier: String,
    samples: u64,
    tries: u64,
    escalations: u64,
    spend_usd: f64,
    points: f64,
    outcome_cost: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attempt {
    id: i64,
    at: String,
    run_id: String,
    item: Option<String>,
    title: Option<String>,
    role: Option<String>,
    attempt: Option<i64>,
    tier: Option<String>,
    model: Option<String>,
    reason: String,
    outcome: Option<String>,
    failure: Option<String>,
    cost_usd: Option<f64>,
    escalation: Option<String>,
    clause: Option<String>,
    contract: Option<i32>,
    landing: Option<String>,
    tries: Option<i64>,
    total_usd: Option<f64>,
    complete: Option<bool>,
}

fn dollars(amount: Option<f64>) -> String {
    amount.map_or_else(|| "Unknown".into(), |value| Unit::Dollars.show(value))
}

fn history(rows: &[Attempt]) -> Element {
    rsx! {
        h4 { "Routing history" }
        if rows.is_empty() { p { "No recorded attempts." } }
        for row in rows {
            details { key: "{row.id}",
                summary {
                    "{row.title.as_deref().or(row.item.as_deref()).unwrap_or(&row.run_id)}: "
                    "{row.tier.as_deref().unwrap_or(\"Unknown tier\")} · {row.reason}"
                }
                p { "{row.at} · {row.run_id}" }
                if let Some(item) = &row.item { p { "Work item: {item}" } }
                p {
                    if let Some(role) = &row.role { "{role} " }
                    if let Some(attempt) = row.attempt { "attempt {attempt} · " }
                    if let Some(model) = &row.model { "{model} · " }
                    "{row.outcome.as_deref().unwrap_or(\"No recorded end\")} · Cost: {dollars(row.cost_usd)}"
                }
                if let Some(failure) = &row.failure { p { "Failure: {failure}" } }
                if let Some(cause) = &row.escalation { p { "Escalation: {cause}" } }
                if let Some(version) = row.contract { p { "Contract version: {version}" } }
                if let Some(clause) = &row.clause { p { "Failed clause: {clause}" } }
                if let Some(tries) = row.tries {
                    p {
                        "Landed: {row.landing.as_deref().unwrap_or(\"Unknown tier\")} · {tries} tries · {dollars(row.total_usd)}"
                        if row.complete != Some(true) { " (incomplete charges)" }
                    }
                }
            }
        }
    }
}

fn proposal(row: &Proposal, owner: bool, busy: bool, decide: EventHandler<Value>) -> Element {
    let accept = json!({"proposalId":row.proposal_id,"revision":row.revision,"decision":"accept"});
    let reject = json!({"proposalId":row.proposal_id,"revision":row.revision,"decision":"reject"});
    rsx! {
        article {
            h4 { "{row.task_type} · {row.area} · {row.difficulty}: {row.incumbent} to {row.proposed}" }
            p { "{row.from} to {row.to} · {row.decision}" if let Some(actor) = &row.decided_by { " by {actor}" } }
            for sample in &row.comparisons {
                p { key: "{sample.tier}",
                    strong { "{sample.tier}: {dollars(sample.outcome_cost)} per outcome point" }
                    " · {sample.samples} landings · {sample.tries} tries · {sample.escalations} escalations · {dollars(Some(sample.spend_usd))} for {sample.points} points"
                }
            }
            if row.decision == "pending" && owner {
                div { class: "flow-snapshot-controls",
                    button { r#type: "button", disabled: busy, onclick: move |_| decide.call(accept.clone()), "Accept change" }
                    button { r#type: "button", disabled: busy, onclick: move |_| decide.call(reject.clone()), "Reject change" }
                }
            }
        }
    }
}

#[component]
pub(super) fn RoutingReview(project_id: String) -> Element {
    let mut cursor = use_signal(|| None::<i64>);
    let mut saving = use_signal(|| false);
    let mut notice = use_signal(|| None::<String>);
    let url = format!("{PROJECTS}/{}/routing-review", encode(&project_id));
    let read_id = project_id.clone();
    let read_url = url.clone();
    let mut result = use_resource(move || {
        let id = read_id.clone();
        let page = cursor().map_or_else(|| read_url.clone(), |n| format!("{read_url}?before={n}"));
        async move { api::get_project::<Snapshot>(&page, &id).await }
    });
    let decide = use_callback(move |body: Value| {
        if saving() { return; }
        let project = project_id.clone();
        let endpoint = url.clone();
        saving.set(true);
        notice.set(None);
        spawn(async move {
            match api::post_project::<Value>(&endpoint, &project, &body).await {
                Ok(_) => result.restart(),
                Err(error) => notice.set(Some(format!("Could not save decision: {error}"))),
            }
            saving.set(false);
        });
    });
    rsx! {
        section { aria_label: "Tier routing",
            h3 { "Monthly routing review" }
            if let Some(error) = notice() { p { role: "alert", "{error}" } }
            button { r#type: "button", disabled: saving(), onclick: move |_| result.restart(), "Refresh routing" }
            match &*result.read() {
                None => rsx! { p { role: "status", "Loading routing history…" } },
                Some(Err(error)) => rsx! { p { role: "alert", "Routing unavailable: {error}" } },
                Some(Ok(snapshot)) => {
                    let next = snapshot.before;
                    rsx! {
                        if snapshot.proposals.is_empty() { p { "No proposed changes." } }
                        for row in &snapshot.proposals {
                            div { key: "{row.proposal_id}", {proposal(row, snapshot.can_manage, saving(), decide)} }
                        }
                        {history(&snapshot.history)}
                        if next.is_some() { button { r#type: "button", onclick: move |_| cursor.set(next), "Older attempts" } }
                        if cursor().is_some() { button { r#type: "button", onclick: move |_| cursor.set(None), "Latest attempts" } }
                    }
                },
            }
        }
    }
}
