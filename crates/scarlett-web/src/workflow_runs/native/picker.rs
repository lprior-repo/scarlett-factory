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
pub(crate) fn ProjectPicker(project: Signal<String>, onproject: EventHandler<String>) -> Element {
    let projects = use_resource(api::projects);
    rsx! {
        label { r#for: "native-project-picker", "Browse Factory project" }
        select { id: "native-project-picker", value: "{project}",
            onchange: move |event| onproject.call(event.value()),
            option { value: "", selected: project().is_empty(), "Choose a project" }
            if let Some(Ok(entries)) = &*projects.read() {
                for entry in entries {
                    option { key: "{entry.id}", value: "{entry.id}", selected: project() == entry.id, "{entry.name}" }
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
        let project = request_project.clone();
        async move { (key, api::get_project::<RunPage>(&path, &project).await) }
    });
    rsx! {
        label { r#for: "native-run-status", "Native run status" }
        select { id: "native-run-status", value: "{status}", onchange: move |event| {
            status.set(event.value()); before.set(None);
        },
            option { value: "", selected: status().is_empty(), "All statuses" }
            for value in ["running", "success", "failed", "halted", "cancelled"] {
                option { key: "{value}", value, selected: status() == value, "{value}" }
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
    if runs.is_empty() {
        return rsx! { p { "No native runs match this filter." } };
    }
    rsx! {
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
                            Err(error) => rsx! { span { role: "alert", "Invalid run entry: " {error.message()} } },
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

    use dioxus::core::{DynamicNode, NoOpMutations, TemplateNode};

    fn observe(component: fn() -> Element) -> (usize, String) {
        let mut dom = VirtualDom::new(component);
        dom.rebuild(&mut NoOpMutations);
        let root = dom.base_scope().root_node();
        let mut nodes = root
            .template
            .roots
            .iter()
            .rev()
            .map(|node| (root, node))
            .collect::<Vec<_>>();
        let mut table_count = 0;
        let mut text = String::new();
        while let Some((vnode, template)) = nodes.pop() {
            match template {
                TemplateNode::Text { text: value } => text.push_str(value),
                TemplateNode::Element { tag, children, .. } => {
                    if *tag == "table" {
                        table_count += 1;
                    }
                    nodes.extend(children.iter().rev().map(|child| (vnode, child)));
                }
                TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                    DynamicNode::Text(value) => text.push_str(&value.value),
                    DynamicNode::Placeholder(_) => {}
                    DynamicNode::Fragment(fragment) => {
                        nodes.extend(fragment.iter().rev().flat_map(|child| {
                            child
                                .template
                                .roots
                                .iter()
                                .rev()
                                .map(move |node| (child, node))
                        }));
                    }
                    DynamicNode::Component(component) => {
                        if let Some(child) = component.mounted_scope(*id, vnode, &dom) {
                            let child = child.root_node();
                            nodes.extend(
                                child.template.roots.iter().rev().map(|node| (child, node)),
                            );
                        }
                    }
                },
            }
        }
        (table_count, text)
    }

    const PROJECT: &str = "01234567-89ab-cdef-0123-456789abcdef";

    fn empty_run_table() -> Element {
        run_table(PROJECT, &[], EventHandler::new(|_| {}))
    }

    fn populated_run_table() -> Element {
        let runs = [RunRow {
            run_id: PROJECT.to_owned(),
            status: "complete".to_owned(),
            execution: 1,
            next_seq: 0,
            created_at: "2026-01-01".to_owned(),
        }];
        run_table(PROJECT, &runs, EventHandler::new(|_| {}))
    }

    #[test]
    fn empty_runs_render_message_without_focusable_table() {
        let (tables, text) = observe(empty_run_table);
        assert_eq!(tables, 0);
        assert!(text.contains("No native runs match this filter."));
    }

    #[test]
    fn populated_runs_keep_table_and_visible_row() {
        let (tables, text) = observe(populated_run_table);
        assert_eq!(tables, 1);
        assert!(text.contains("Native workflow runs"));
        assert!(text.contains("complete"));
        assert!(!text.contains("No native runs match this filter."));
    }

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
