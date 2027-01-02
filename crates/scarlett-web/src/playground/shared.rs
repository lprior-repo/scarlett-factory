use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::ProjectPage;
use crate::{api, routes::Route, screens::agent_editor::prompts::SharedPromptList, workflow_runs::workflow_project};

#[component]
pub(crate) fn SharedResources(project: Option<String>) -> Element {
    rsx! { ProjectPage { project, title: "Shared resources", active: "agents", SharedDirectory {} } }
}

#[component]
fn SharedDirectory() -> Element {
    let project = Some(workflow_project().0);
    rsx! { main { class: "workflow-history",
        h1 { "Shared resources" }
        ul {
            li { Link { to: Route::SharedInstructions { project: project.clone() }, "Instruction blocks" } }
            li { Link { to: Route::SharedMemory { project }, "Memory" } }
        }
    } }
}

#[component]
pub(crate) fn SharedInstructions(project: Option<String>) -> Element {
    rsx! { ProjectPage { project, title: "Instruction blocks", active: "agents", Instructions {} } }
}

#[component]
fn Instructions() -> Element {
    let project_id = workflow_project().0;
    rsx! { main { h1 { "Instruction blocks" } Link { to: Route::SharedResources { project: Some(project_id.clone()) }, "Shared resources" } SharedPromptList { project_id } } }
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct MemoryEntry {
    agent_id: String,
    options: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MemoryPage { configurations: Vec<MemoryEntry>, next_cursor: Option<String> }

#[component]
pub(crate) fn SharedMemory(project: Option<String>) -> Element {
    rsx! { ProjectPage { project, title: "Memory", active: "agents", MemoryCatalogue {} } }
}

#[component]
fn MemoryCatalogue() -> Element {
    let project = workflow_project().0;
    let mut cursor = use_signal(|| None::<String>);
    let mut data = use_resource(move || {
        let project = project.clone();
        let after = cursor();
        async move {
            let url = match after { Some(value) => format!("/api/memory/configurations?after={}", api::encode(&value)), None => "/api/memory/configurations".to_owned() };
            api::get_project::<MemoryPage>(&url, &project).await
        }
    });
    rsx! { main { class: "workflow-history",
        h1 { "Memory" }
        Link { to: Route::SharedResources { project: Some(workflow_project().0) }, "Shared resources" }
        match &*data.read() {
            None => rsx! { p { role: "status", "Loading memory configurations…" } },
            Some(Err(error)) => rsx! { p { role: "alert", "{error}" } button { onclick: move |_| data.restart(), "Try again" } },
            Some(Ok(page)) => rsx! {
                if page.configurations.is_empty() { p { "No published memory configurations on this page." } }
                else { MemoryEntries { entries: page.configurations.clone(), project: workflow_project().0 } }
                if cursor().is_some() { button { onclick: move |_| cursor.set(None), "First page" } }
                if let Some(next) = page.next_cursor.clone() { button { onclick: move |_| cursor.set(Some(next.clone())), "Next page" } }
            },
        }
    } }
}

#[component]
fn MemoryEntries(entries: Vec<MemoryEntry>, project: String) -> Element {
    rsx! { ul { for entry in entries { li { key: "{entry.agent_id}",
        Link { to: Route::AgentIndex { agent_id: entry.agent_id.clone(), project: Some(project.clone()) }, "{entry.agent_id}" }
        pre { "{entry.options}" }
    } } } }
}

#[cfg(test)]
#[path = "shared_tests.rs"]
mod tests;
