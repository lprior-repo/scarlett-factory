use dioxus::prelude::*;
use serde::Deserialize;

use super::{RunTarget, valid_uuid};
use crate::{api, shell::ErrorNotice};

#[derive(Deserialize)]
struct RunPage {
    runs: Vec<RunRow>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct RunRow {
    run_id: String,
    status: String,
    execution: i32,
    next_seq: i64,
    created_at: String,
}

#[component]
pub(super) fn ProjectPicker(project: Signal<String>, onproject: EventHandler<String>) -> Element {
    let projects = use_resource(api::projects);
    rsx! {
        label { r#for: "native-project-picker", "Browse Factory project" }
        select { id: "native-project-picker", value: "{project}",
            onchange: move |event| onproject.call(event.value()),
            option { value: "", "Choose a project" }
            if let Some(Ok(entries)) = &*projects.read() {
                for entry in entries {
                    option { key: "{entry.id}", value: "{entry.id}", "{entry.name}" }
                }
            }
        }
        match &*projects.read() {
            None => rsx! { p { role: "status", "Loading projects…" } },
            Some(Err(_)) => rsx! { ErrorNotice { message: "Could not load Factory projects. You can still enter a project UUID below.".to_owned() } },
            Some(Ok(entries)) if entries.is_empty() => rsx! { p { "No Factory projects are available." } },
            _ => rsx! {},
        }
    }
}

#[component]
pub(super) fn RunPicker(project: String, onselect: EventHandler<RunTarget>) -> Element {
    let mut status = use_signal(String::new);
    let mut before = use_signal(|| None::<String>);
    let mut revision = use_signal(|| 0_u64);
    let request_project = project.clone();
    let page = use_resource(move || {
        let key = (status(), before(), revision());
        let path = page_path(&request_project, &key.0, key.1.as_deref());
        async move { (key, api::get::<RunPage>(&path).await) }
    });
    rsx! {
        label { r#for: "native-run-status", "Native run status" }
        select { id: "native-run-status", value: "{status}", onchange: move |event| {
            status.set(event.value()); before.set(None);
        },
            option { value: "", "All statuses" }
            for value in ["running", "success", "failed", "halted", "cancelled"] {
                option { key: "{value}", value, "{value}" }
            }
        }
        button { r#type: "button", onclick: move |_| {
            if let Some(next) = revision().checked_add(1) { revision.set(next); }
        }, "Refresh native run list" }
        button { id: "native-runs-first", r#type: "button", disabled: before().is_none(),
            onclick: move |_| before.set(None), "First page" }
        match &*page.read() {
            Some((key, result)) if page.finished() && key == &(status(), before(), revision()) => match result {
                Ok(page) => rsx! {
                    {run_table(&project, &page.runs, onselect)}
                    if let Some(cursor) = page.next_cursor.as_ref().filter(|cursor| valid_uuid(cursor)) {
                        button { id: "native-runs-next", r#type: "button", onclick: {
                            let cursor = cursor.to_owned();
                            move |_| before.set(Some(cursor.clone()))
                        }, "Next page" }
                    }
                },
                Err(_) => rsx! { ErrorNotice { message: "Could not load native runs for this project.".to_owned() } },
            },
            _ => rsx! { p { role: "status", "Loading native runs…" } },
        }
    }
}

fn page_path(project: &str, status: &str, before: Option<&str>) -> String {
    let mut path = format!("/api/flow/{}/runs", api::encode(project));
    let mut separator = '?';
    if !status.is_empty() {
        path.push_str(&format!("{separator}status={}", api::encode(status)));
        separator = '&';
    }
    if let Some(before) = before {
        path.push_str(&format!("{separator}before={}", api::encode(before)));
    }
    path
}

fn run_table(project: &str, runs: &[RunRow], onselect: EventHandler<RunTarget>) -> Element {
    rsx! {
        if runs.is_empty() { p { "No native runs match this filter." } }
        table { id: "native-run-table", tabindex: "0", aria_label: "Native workflow runs, scroll horizontally for all columns",
            caption { "Native workflow runs" }
            thead { tr {
                th { scope: "col", "Run" } th { scope: "col", "Status" }
                th { scope: "col", "Execution" } th { scope: "col", "Next sequence" }
                th { scope: "col", "Created" }
            } }
            tbody { for row in runs {
                tr { key: "{row.run_id}",
                    td {
                        match RunTarget::parse(project, &row.run_id) {
                            Ok(target) => rsx! { button { r#type: "button", "data-native-run": "{row.run_id}",
                                onclick: move |_| onselect.call(target.clone()), "{row.run_id}"
                            } },
                            Err(message) => rsx! { span { role: "alert", "Invalid run entry: {message}" } },
                        }
                    }
                    td { "{row.status}" } td { "{row.execution}" }
                    td { "{row.next_seq}" } td { "{row.created_at}" }
                }
            } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_run_page_path_preserves_filter_and_cursor() {
        let project = "01234567-89ab-cdef-0123-456789abcdef";
        let base = format!("/api/flow/{project}/runs");
        assert_eq!(page_path(project, "", None), base);
        assert_eq!(
            page_path(project, "running", None),
            format!("{base}?status=running")
        );
        assert_eq!(
            page_path(project, "", Some(project)),
            format!("{base}?before={project}")
        );
        assert_eq!(
            page_path(project, "cancelled", Some(project)),
            format!("{base}?status=cancelled&before={project}")
        );
    }
}
