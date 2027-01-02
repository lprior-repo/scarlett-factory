use dioxus::prelude::*;
use serde::Deserialize;

use super::ProjectPage;
use crate::{api, routes::Route, screens::workflows::{ObservabilityFilters, ObservabilityTraces}, workflow_runs::workflow_project};

#[component]
pub(crate) fn Spans(project: Option<String>) -> Element {
    rsx! { ProjectPage { project, title: "Spans", active: "agents", SpanExplorer {} } }
}

#[component]
fn SpanExplorer() -> Element {
    rsx! { nav { Link { to: Route::Logs { project: Some(workflow_project().0) }, "Logs" } } ObservabilityTraces { filters: ObservabilityFilters::default() } }
}

#[component]
pub(crate) fn Logs(project: Option<String>) -> Element {
    rsx! { ProjectPage { project, title: "Logs", active: "agents", LogList {} } }
}

#[derive(Deserialize)]
struct Transports { transports: Vec<String> }
#[derive(Clone, Deserialize, PartialEq)]
struct LogEntry { time: String, msg: String, name: String }
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LogPage { logs: Vec<LogEntry>, has_more: bool }

async fn load_logs(project: &str, page: u32) -> Result<Option<LogPage>, api::ApiError> {
    let transports: Transports = api::get_project("/api/logs/transports", project).await?;
    let Some(transport) = transports.transports.first() else { return Ok(None) };
    let path = format!("/api/logs?transportId={}&perPage=50&page={page}", api::encode(transport));
    api::get_project(&path, project).await.map(Some)
}

#[component]
fn LogList() -> Element {
    let project = workflow_project().0;
    let mut page = use_signal(|| 1_u32);
    let mut logs = use_resource(move || { let project = project.clone(); let current = page(); async move { load_logs(&project, current).await } });
    rsx! { main { class: "workflow-history",
        h1 { "Logs" }
        Link { to: Route::Spans { project: Some(workflow_project().0) }, "Spans" }
        match &*logs.read() {
            None => rsx! { p { role: "status", "Loading logs…" } },
            Some(Err(error)) => rsx! { p { role: "alert", "{error}" } button { onclick: move |_| logs.restart(), "Try again" } },
            Some(Ok(None)) => rsx! { p { "No log transport is configured." } button { onclick: move |_| logs.restart(), "Refresh" } },
            Some(Ok(Some(result))) => rsx! {
                button { onclick: move |_| logs.restart(), "Refresh" }
                if result.logs.is_empty() { p { "No logs found." } }
                else { LogEntries { entries: result.logs.clone() } }
                if page() > 1 { button { onclick: move |_| page.set(page().saturating_sub(1)), "Previous page" } }
                if result.has_more { button { onclick: move |_| page.set(page().saturating_add(1)), "Next page" } }
            },
        }
    } }
}

#[component]
fn LogEntries(entries: Vec<LogEntry>) -> Element {
    rsx! { table { thead { tr { th { "Time" } th { "Source" } th { "Message" } } }
        tbody { for entry in entries { tr { td { "{entry.time}" } td { "{entry.name}" } td { "{entry.msg}" } } } }
    } }
}

#[cfg(test)]
#[path = "telemetry_tests.rs"]
mod tests;
