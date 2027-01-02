use dioxus::prelude::*;
use scarlett_core::goals::roadmap::{RoadmapGoal, RoadmapItem, RoadmapReport};
use serde_json::{Value, json};

use crate::{api::{self, PROJECTS, encode}, routes::Route, shell::ErrorNotice, ui::form_text};

fn url(project: &str) -> String {
    format!("{PROJECTS}/{}/goals/roadmap", encode(project))
}

fn swapped(items: &[RoadmapItem], index: usize, earlier: bool) -> Option<Vec<String>> {
    let other = if earlier { index.checked_sub(1)? } else { index + 1 };
    if items.get(index)?.started || items.get(other)?.started { return None; }
    let mut ids: Vec<_> = items.iter().map(|item| item.id.clone()).collect();
    ids.swap(index, other);
    Some(ids)
}

fn proposal(event: &FormEvent, dependencies: Vec<String>) -> Result<Value, &'static str> {
    let text = |name| form_text(event, name).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
    let result = text("result").ok_or("Choose a key result")?;
    let (objective, key) = serde_json::from_str::<(String, String)>(&result).map_err(|_| "Choose a key result")?;
    let delta = text("delta").and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value != 0.0).ok_or("Expected movement must be a number other than zero")?;
    Ok(json!({"action":"propose","title":text("title").ok_or("Enter a title")?,
        "objectiveId":objective,"keyResultId":key,"hypothesis":text("hypothesis").ok_or("State the hypothesis")?,
        "expectedDelta":delta,"flowItem":text("flow").ok_or("Choose the kind of work")?,
        "dependencies":dependencies,"risk":text("risk")}))
}

#[component]
pub(super) fn RoadmapPanel(project_id: String, refresh_goals: EventHandler<()>) -> Element {
    let shown = project_id.clone();
    let mut roadmap = use_resource(use_reactive!(|project_id| async move {
        api::get_project::<RoadmapReport>(&url(&project_id), &project_id).await
    }));
    let mut busy = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let send = use_callback(move |body: Value| {
        if busy() { return; }
        busy.set(true);
        failure.set(None);
        let project = project_id.clone();
        spawn(async move {
            match api::post_project::<RoadmapReport>(&url(&project), &project, &body).await {
                Ok(_) => refresh_goals.call(()),
                Err(error) => failure.set(Some(error.to_string())),
            }
            busy.set(false);
            roadmap.restart();
        });
    });
    let data = roadmap.read();
    rsx! {
        section { class: "operations-roadmap", aria_labelledby: "roadmap-title",
            h3 { id: "roadmap-title", "Roadmap" }
            if let Some(message) = failure() { ErrorNotice { message } }
            match &*data {
                None => rsx! { p { role: "status", "Loading roadmap…" } },
                Some(Err(error)) => rsx! {
                    ErrorNotice { message: format!("Roadmap unavailable: {error}") }
                    button { r#type: "button", onclick: move |_| roadmap.restart(), "Retry roadmap" }
                },
                Some(Ok(report)) => rsx! {
                    for goal in &report.goals { Mix { key: "{goal.id}", goal: goal.clone() } }
                    if report.items.is_empty() { p { "Nothing is proposed or approved yet." } }
                    ol {
                        for (index, item) in report.items.iter().enumerate() {
                            li { key: "{item.id}",
                                Item { project_id: shown.clone(), item: item.clone(), report: report.clone(), index, send, busy: busy() }
                            }
                        }
                    }
                    Propose { report: report.clone(), send, busy: busy() }
                    if !report.activity.is_empty() {
                        details { summary { "Roadmap history" }
                            ul { for (index, message) in report.activity.iter().enumerate() { li { key: "{index}", "{message}" } } }
                        }
                    }
                },
            }
        }
    }
}

#[component]
fn Mix(goal: RoadmapGoal) -> Element {
    let counted = |counts: &std::collections::BTreeMap<String, i64>| {
        if counts.is_empty() { return "none yet".to_owned(); }
        counts.iter().map(|(name, count)| format!("{count} {name}")).collect::<Vec<_>>().join(", ")
    };
    rsx! {
        div {
            h4 { "{goal.title}" }
            p { "{goal.approved} approved of {goal.capacity} measured capacity · {goal.previous_merges} merged last cycle" }
            p { "Merged this cycle: " {counted(&goal.merged_counts)} " · Work created: " {counted(&goal.plan_counts)} }
        }
    }
}

#[component]
fn Item(project_id: String, item: RoadmapItem, report: RoadmapReport, index: usize, send: Callback<Value>, busy: bool) -> Element {
    let revision = report.revision.clone();
    let locked = busy || !report.can_approve || item.started;
    let full = report.goals.iter().find(|goal| goal.id == item.objective_id)
        .is_some_and(|goal| goal.approved + i64::from(item.state == "proposed") > goal.capacity);
    let earlier = swapped(&report.items, index, true);
    let later = swapped(&report.items, index, false);
    let title = |id: &String| report.items.iter().find(|other| other.id == *id).map_or_else(|| id.clone(), |other| other.title.clone());
    let waiting = item.waiting_on.iter().map(title).collect::<Vec<_>>().join(", ");
    let approve = json!({"action":"approve","itemId":item.id,"revision":revision,"addCapacity":full,
        "dependencies":item.dependencies,"risk":item.risk});
    let cancel = json!({"action":"cancel","itemId":item.id,"revision":revision});
    let order = move |ids: Option<Vec<String>>| {
        if let Some(ids) = ids { send.call(json!({"action":"reorder","ids":ids,"revision":revision})); }
    };
    let down = order.clone();
    rsx! {
        Link { to: Route::Card { project_id: project_id.clone(), work_item_id: item.card_id.clone() }, "{item.title}" }
        p { "{item.hypothesis} Expected movement in {item.key_result_id}: {item.expected_delta}" }
        p { "{item.flow_item} · {item.size} · " if item.started { "running" } else { "{item.state}" } " · proposed by {item.proposed_by}" }
        if let Some(risk) = &item.risk { p { "Risk: {risk}" } }
        if !waiting.is_empty() { p { "Waiting on: {waiting}" } }
        if item.needs_review && item.state == "approved" { p { "The goal or budget changed since approval. Review it again." } }
        if item.needs_review {
            button { r#type: "button", disabled: locked, onclick: move |_| send.call(approve.clone()),
                if full { "Approve and add capacity" } else { "Approve" }
            }
        }
        button { r#type: "button", disabled: locked || earlier.is_none(), aria_label: "Move {item.title} earlier",
            onclick: move |_| order(earlier.clone()), "Move earlier" }
        button { r#type: "button", disabled: locked || later.is_none(), aria_label: "Move {item.title} later",
            onclick: move |_| down(later.clone()), "Move later" }
        button { r#type: "button", disabled: locked, onclick: move |_| send.call(cancel.clone()), "Cancel work" }
    }
}

#[component]
fn Propose(report: RoadmapReport, send: Callback<Value>, busy: bool) -> Element {
    let mut needs = use_signal(Vec::<String>::new);
    let mut problem = use_signal(|| None::<&'static str>);
    rsx! {
        details {
            summary { "Propose work" }
            form {
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    match proposal(&event, needs()) {
                        Ok(body) => { problem.set(None); needs.set(Vec::new()); send.call(body); }
                        Err(message) => problem.set(Some(message)),
                    }
                },
                if let Some(message) = problem() { p { role: "alert", "{message}" } }
                label { "Title" input { name: "title", maxlength: "256", required: true } }
                label { "Key result"
                    select { name: "result", required: true,
                        for goal in &report.goals {
                            for key in &goal.keys {
                                option { key: "{goal.id}:{key}", value: json!([goal.id, key]).to_string(), "{goal.title}: {key}" }
                            }
                        }
                    }
                }
                label { "Hypothesis" textarea { name: "hypothesis", maxlength: "1024", required: true } }
                label { "Expected movement" input { name: "delta", r#type: "number", step: "any", required: true } }
                label { "Kind of work"
                    select { name: "flow",
                        option { value: "feature", "Feature" }
                        option { value: "defect", "Defect" }
                        option { value: "risk", "Risk" }
                        option { value: "debt", "Debt" }
                    }
                }
                label { "Risk" textarea { name: "risk", maxlength: "2048" } }
                if !report.items.is_empty() {
                    fieldset { legend { "Must finish first" }
                        for item in &report.items {
                            { let id = item.id.clone(); rsx! {
                                label { key: "{item.id}",
                                    input { r#type: "checkbox", checked: needs.read().contains(&item.id),
                                        onchange: move |event| {
                                            let mut needs = needs.write();
                                            if event.checked() { needs.push(id.clone()); } else { needs.retain(|other| *other != id); }
                                        },
                                    }
                                    "{item.title}"
                                }
                            } }
                        }
                    }
                }
                button { r#type: "submit", disabled: busy, "Propose" }
            }
        }
    }
}
