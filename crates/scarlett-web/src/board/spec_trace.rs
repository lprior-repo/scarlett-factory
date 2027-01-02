use dioxus::prelude::*;
use serde_json::{Value, json};

use crate::{api::{self, PROJECTS, encode}, shell::ErrorNotice, ui::form_text};

fn text(value: &Value) -> String {
    match value {
        Value::Null => "not assessed".into(),
        Value::String(text) => text.clone(),
        Value::Bool(true) => "yes".into(),
        Value::Bool(false) => "no".into(),
        other => other.to_string(),
    }
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn url(project: &str) -> String {
    format!("{PROJECTS}/{}/spec-trace", encode(project))
}

#[component]
pub(super) fn SpecTrace(project: String) -> Element {
    let mut cursors = use_signal(Vec::<String>::new);
    let shown = project.clone();
    let mut page = use_resource(use_reactive!(|project| async move {
        let cursor = cursors.read().last().cloned();
        let url = match cursor {
            Some(cursor) => format!("{}?cursor={}", url(&project), encode(&cursor)),
            None => url(&project),
        };
        api::get_project::<Value>(&url, &project).await
    }));
    let data = page.read();
    rsx! {
        details { class: "spec-trace",
            summary { "Specification evidence" }
            match &*data {
                None => rsx! { p { role: "status", "Loading clauses…" } },
                Some(Err(error)) => rsx! {
                    ErrorNotice { message: format!("Clause evidence unavailable: {error}") }
                    button { r#type: "button", onclick: move |_| page.restart(), "Retry" }
                },
                Some(Ok(body)) if body["contract"].is_null() => rsx! { p { "No approved contract yet." } },
                Some(Ok(body)) => {
                    let next = body["next"].as_str().map(str::to_owned);
                    rsx! {
                        Contract { key: "{body[\"contract\"][\"workItem\"]}", project: shown, contract: body["contract"].clone(), refresh: move |_| page.restart() }
                        button { r#type: "button", disabled: cursors.read().is_empty(), onclick: move |_| { cursors.write().pop(); }, "Previous contract" }
                        button { r#type: "button", disabled: next.is_none(),
                            onclick: move |_| if let Some(next) = next.clone() { cursors.write().push(next); },
                            "Next contract"
                        }
                    }
                },
            }
        }
    }
}

#[component]
fn Contract(project: String, contract: Value, refresh: EventHandler<()>) -> Element {
    let economy = &contract["economy"];
    rsx! {
        h3 { "Contract " {text(&contract["workItem"])} " · version " {text(&contract["version"])} }
        if let Some(problem) = contract["problem"].as_str() { p { role: "alert", "{problem}" } }
        if let Some(commit) = contract["commit"].as_str() {
            p { "Commit " code { "{commit}" } " · toolchain " {text(&contract["toolchain"])} }
        }
        if let Some(digest) = contract["digest"].as_str() { p { "Locked test digest " code { "{digest}" } } }
        ol {
            for clause in rows(&contract["clauses"]) {
                li { key: "{clause[\"number\"]}", value: clause["number"].as_i64(),
                    p { {text(&clause["requirement"])} }
                    p { strong { {text(&clause["status"])} } " · evidence level: " {text(&clause["level"])} }
                    if !clause["limit"].is_null() { p { "Limit: " {text(&clause["limit"])} } }
                    if rows(&clause["tests"]).is_empty() { p { "No test is linked to this clause." } }
                    ul {
                        for test in rows(&clause["tests"]) {
                            li { code { {text(&test["test"])} } " (" {text(&test["kind"])} ") checks "
                                for function in rows(&test["functions"]) { code { {text(function)} } " " }
                            }
                        }
                    }
                    if let Some(record) = clause["assessment"].get("record") {
                        p { "Assessment: " {text(&record["status"]).replace('_', " ")} " by " {text(&clause["assessment"]["by"])} }
                        p { "Scope: " {text(&record["scope"])} " Evidence: " {text(&record["evidence"])} " Limitations: " {text(&record["limitations"])} }
                    }
                    if contract["commit"].is_string() {
                        Assess { project: project.clone(), contract: contract.clone(), clause: clause["number"].clone(), refresh }
                    }
                }
            }
        }
        h4 { "Code economy" }
        p { "Verdict: " {text(&economy["verdict"])} " · proven clauses per 1,000 non-test lines: " {text(&economy["perThousand"])}
            " · proven clauses: " {text(&economy["proven"])} " · lines removed with checks green: " {text(&economy["greenDeletedLines"])} }
        p { "Mutation score held: " {text(&economy["mutationHeld"])} " · readable: " {text(&economy["readable"])}
            " · performance held: " {text(&economy["performanceHeld"])} " · line budget held: " {text(&economy["lineBudgetHeld"])} }
    }
}

#[component]
fn Assess(project: String, contract: Value, clause: Value, refresh: EventHandler<()>) -> Element {
    let mut busy = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    rsx! {
        details {
            summary { "Record an assessment" }
            form {
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    if busy() { return; }
                    let body = json!({"workItem":contract["workItem"],"version":contract["version"],"clause":clause,
                        "run":contract["run"],"commit":contract["commit"],"status":form_text(&event, "status"),
                        "scope":form_text(&event, "scope"),"evidence":form_text(&event, "evidence"),
                        "limitations":form_text(&event, "limitations")});
                    let project = project.clone();
                    busy.set(true);
                    failure.set(None);
                    spawn(async move {
                        match api::post_project::<Value>(&url(&project), &project, &body).await {
                            Ok(_) => refresh.call(()),
                            Err(error) => failure.set(Some(error.to_string())),
                        }
                        busy.set(false);
                    });
                },
                if let Some(message) = failure() { ErrorNotice { message } }
                label { "Status"
                    select { name: "status",
                        option { value: "not_assessed", "Not assessed" }
                        option { value: "blocked", "Blocked" }
                        option { value: "failed", "Failed" }
                        option { value: "verified_within_scope", "Verified within the stated scope" }
                    }
                }
                label { "Scope" textarea { name: "scope", maxlength: "4096", required: true } }
                label { "Evidence" textarea { name: "evidence", maxlength: "4096", required: true } }
                label { "Limitations" textarea { name: "limitations", maxlength: "4096", required: true } }
                button { r#type: "submit", disabled: busy(), "Save assessment" }
            }
        }
    }
}
