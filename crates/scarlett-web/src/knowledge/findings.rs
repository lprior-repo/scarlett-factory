use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{api::{self, encode}, shell::ErrorNotice, ui::form_text};

const DEFAULT_KEY: &str = "engineering";

#[derive(Deserialize)]
struct Instances { instances: Vec<Instance> }

#[derive(Deserialize)]
struct Instance { key: String }

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Finding {
    id: String,
    scope_id: String,
    version: i32,
    owner_id: String,
    created_at: String,
    state: String,
    summary: String,
    source: String,
    revision: String,
    evidence: String,
    assumptions: String,
    cost_micros: i64,
    invalidation: String,
    disposition: Option<String>,
    reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Work {
    finding: String,
    card_id: String,
    kind: String,
    owner_id: String,
    paused_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Notice { finding: String, card_id: String, summary: String, reason: Option<String> }

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Log {
    findings: Vec<Finding>,
    work: Vec<Work>,
    notices: Vec<Notice>,
    writable: Vec<String>,
    actor: String,
}

#[derive(Deserialize)]
struct Trace { nodes: Vec<Node> }

#[derive(Deserialize)]
struct Node { depth: u32, finding: Finding }

fn endpoint(key: &str) -> String {
    format!("/api/knowledge/{}/findings", encode(key))
}

async fn load(project: &str) -> Result<Option<(String, Log)>, api::ApiError> {
    let list = api::get_project::<Instances>("/api/knowledge", project).await?;
    let Some(key) = list.instances.iter().find(|instance| instance.key == DEFAULT_KEY).or_else(|| list.instances.first()) else {
        return Ok(None);
    };
    Ok(Some((key.key.clone(), api::get_project(&endpoint(&key.key), project).await?)))
}

#[component]
pub(super) fn Findings(project_id: String) -> Element {
    let mut log = use_resource(use_reactive!(|project_id| async move { load(&project_id).await }));
    let mut busy = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let shown = project_id.clone();
    let send = use_callback(move |(url, body): (String, Value)| {
        if busy() { return; }
        busy.set(true);
        failure.set(None);
        let project = project_id.clone();
        spawn(async move {
            match api::post_project::<Value>(&url, &project, &body).await {
                Ok(_) => log.restart(),
                Err(error) => failure.set(Some(error.to_string())),
            }
            busy.set(false);
        });
    });
    let data = log.read();
    rsx! {
        section { aria_labelledby: "findings-title",
            h2 { id: "findings-title", "Engineering findings" }
            if let Some(message) = failure() { ErrorNotice { message } }
            match &*data {
                None => rsx! { p { role: "status", "Loading findings…" } },
                Some(Err(error)) => rsx! {
                    ErrorNotice { message: format!("Findings unavailable: {error}") }
                    button { r#type: "button", onclick: move |_| log.restart(), "Retry findings" }
                },
                Some(Ok(None)) => rsx! {
                    p { "This project has no place to record findings yet." }
                    button { r#type: "button", disabled: busy(),
                        onclick: move |_| send.call((format!("{}?setup=true", endpoint(DEFAULT_KEY)), Value::Null)),
                        "Set up engineering findings"
                    }
                },
                Some(Ok(Some((key, log)))) => rsx! {
                    for notice in &log.notices {
                        p { key: "{notice.finding}:{notice.card_id}", role: "status",
                            "Work on card {notice.card_id} is paused: “{notice.summary}” no longer holds. "
                            if let Some(reason) = &notice.reason { "{reason}" }
                        }
                    }
                    if log.findings.is_empty() { p { "No findings recorded yet." } }
                    ul {
                        for finding in &log.findings {
                            li { key: "{finding.id}",
                                Entry { project: shown.clone(), url: endpoint(key), finding: finding.clone(),
                                    work: log.work.iter().filter(|work| work.finding == finding.id).cloned().collect::<Vec<_>>(),
                                    send, busy: busy() }
                            }
                        }
                    }
                    if !log.writable.is_empty() {
                        Record { url: endpoint(key), log: log.clone(), send, busy: busy() }
                    }
                },
            }
        }
    }
}

#[component]
fn Entry(project: String, url: String, finding: Finding, work: Vec<Work>, send: Callback<(String, Value)>, busy: bool) -> Element {
    let mut question = use_signal(|| None::<&'static str>);
    let trace_url = url.clone();
    let id = finding.id.clone();
    let trace = use_resource(use_reactive!(|(project, trace_url, id)| async move {
        let direction = question()?;
        let url = format!("{trace_url}?id={}&direction={direction}", encode(&id));
        Some(api::get_project::<Trace>(&url, &project).await)
    }));
    let state = finding.disposition.as_ref().map_or(&finding.state, |ended| ended);
    let assign_url = url.clone();
    let (retract_id, assign_id) = (finding.id.clone(), finding.id.clone());
    rsx! {
        strong { "{finding.summary}" }
        p { "{state} · version {finding.version} · {finding.owner_id} · {finding.created_at}" }
        if let Some(reason) = &finding.reason { p { "Ended: {reason}" } }
        details { summary { "Evidence" }
            p { "Source: {finding.source} at {finding.revision}" }
            p { "Evidence: {finding.evidence}" }
            p { "Assumptions: {finding.assumptions}" }
            p { "Stops holding when: {finding.invalidation}" }
            p { "Cost: {finding.cost_micros} micro USD" }
            p { "Identifier: " code { "{finding.id}" } }
        }
        for work in &work {
            p { key: "{work.card_id}:{work.kind}", "{work.kind} on card {work.card_id} by {work.owner_id}"
                if work.paused_at.is_some() { " · paused" }
            }
        }
        button { r#type: "button", onclick: move |_| question.set(Some("why")), "Why do we believe this?" }
        button { r#type: "button", onclick: move |_| question.set(Some("dependents")), "What depends on this?" }
        match &*trace.read() {
            Some(Some(Ok(trace))) => rsx! {
                ol { for node in &trace.nodes { li { key: "{node.finding.id}", "Step {node.depth}: {node.finding.summary}" } } }
            },
            Some(Some(Err(error))) => rsx! { ErrorNotice { message: format!("Trace unavailable: {error}") } },
            _ => rsx! {},
        }
        if finding.disposition.is_none() {
            details { summary { "Withdraw or assign" }
                form {
                    onsubmit: move |event: FormEvent| {
                        event.prevent_default();
                        send.call((url.clone(), json!({"action":"retract","id":retract_id,"reason":form_text(&event, "reason")})));
                    },
                    label { "Why it no longer holds" textarea { name: "reason", maxlength: "2048", required: true } }
                    button { r#type: "submit", disabled: busy, "Withdraw and pause dependent work" }
                }
                form {
                    onsubmit: move |event: FormEvent| {
                        event.prevent_default();
                        send.call((assign_url.clone(), json!({"action":"assign","id":assign_id,"card":form_text(&event, "card"),
                            "kind":form_text(&event, "kind"),"owner":form_text(&event, "owner"),"replaces":null})));
                    },
                    label { "Card identifier" input { name: "card", required: true } }
                    label { "Work"
                        select { name: "kind",
                            option { value: "plan", "Plan" }
                            option { value: "edit", "Edit" }
                            option { value: "check", "Check" }
                        }
                    }
                    label { "Owner" input { name: "owner", maxlength: "256", required: true } }
                    button { r#type: "submit", disabled: busy, "Assign" }
                }
            }
        }
    }
}

#[component]
fn Record(url: String, log: Log, send: Callback<(String, Value)>, busy: bool) -> Element {
    let mut inputs = use_signal(Vec::<String>::new);
    let mut problem = use_signal(|| None::<&'static str>);
    rsx! {
        details { summary { "Record a finding" }
            form {
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    let Some(cost) = form_text(&event, "cost").and_then(|value| value.parse::<u64>().ok()) else {
                        problem.set(Some("Cost must be a whole number of micro USD"));
                        return;
                    };
                    problem.set(None);
                    let field = |name| form_text(&event, name);
                    let previous = field("previous").filter(|value| !value.is_empty());
                    let links: Vec<_> = inputs.read().iter().map(|id| json!({"id":id,"relation":"depends_on"})).collect();
                    send.call((url.clone(), json!({"action":"record","scope":field("scope"),"previous":previous,
                        "owner":field("owner"),"state":field("state"),"summary":field("summary"),"source":field("source"),
                        "revision":field("revision"),"evidence":field("evidence"),"assumptions":field("assumptions"),
                        "cost_micros":cost,"invalidation":field("invalidation"),"inputs":links})));
                },
                if let Some(message) = problem() { p { role: "alert", "{message}" } }
                label { "Scope" select { name: "scope", for scope in &log.writable { option { key: "{scope}", value: "{scope}", "{scope}" } } } }
                label { "Replaces"
                    select { name: "previous",
                        option { value: "", "Nothing, this is new" }
                        for finding in log.findings.iter().filter(|finding| finding.disposition.is_none()) {
                            option { key: "{finding.id}", value: "{finding.id}", "{finding.summary} ({finding.scope_id})" }
                        }
                    }
                }
                label { "State"
                    select { name: "state",
                        option { value: "observation", "Observation" }
                        option { value: "hypothesis", "Hypothesis" }
                        option { value: "verified", "Verified" }
                        option { value: "vote", "Vote" }
                    }
                }
                label { "Owner" input { name: "owner", value: "{log.actor}", maxlength: "256", required: true } }
                label { "Finding" textarea { name: "summary", maxlength: "2048", required: true } }
                label { "Source" input { name: "source", maxlength: "1024", required: true } }
                label { "Source revision" input { name: "revision", maxlength: "512", required: true } }
                label { "Evidence" textarea { name: "evidence", maxlength: "4096", required: true } }
                label { "Assumptions" textarea { name: "assumptions", maxlength: "2048", required: true } }
                label { "Stops holding when" textarea { name: "invalidation", maxlength: "2048", required: true } }
                label { "Cost in micro USD" input { name: "cost", r#type: "number", min: "0", value: "0", required: true } }
                fieldset { legend { "Depends on" }
                    for finding in log.findings.iter().filter(|finding| finding.disposition.is_none()) {
                        { let id = finding.id.clone(); rsx! {
                            label { key: "{finding.id}",
                                input { r#type: "checkbox", checked: inputs.read().contains(&finding.id),
                                    onchange: move |event| {
                                        let mut inputs = inputs.write();
                                        if event.checked() { inputs.push(id.clone()); } else { inputs.retain(|other| *other != id); }
                                    },
                                }
                                "{finding.summary}"
                            }
                        } }
                    }
                }
                button { r#type: "submit", disabled: busy, "Record finding" }
            }
        }
    }
}
