use std::collections::BTreeMap;

use dioxus::prelude::*;

use super::common::{Empty, ReadFailure, TabItem, Tabs, go};
use super::run_api_model::{
    Definition, Workflow, list_runs, load_definition, start_workflow, workflows_at,
};
use crate::{
    routes::Route,
    workflow_runs::{WorkflowSegment, scoped, workflow_project},
};

fn run_api_route(id: String) -> Route {
    scoped(Route::RunApiWorkflowDefinition {
        name: WorkflowSegment(id),
    })
}

fn now() -> f64 {
    js_sys::Date::now()
}

#[component]
pub fn RunApiWorkflows() -> Element {
    let project = workflow_project().0;
    let mut runs = use_resource(move || {
        let project = project.clone();
        async move { list_runs(&project).await }
    });
    rsx! {
        main { class: "workflows-run-api-workflows",
            h1 { "Workflows" }
            p { "The workflows this server has run, read from their runs." }
            match &*runs.read() {
                _ if runs.state()() == UseResourceState::Pending => rsx! { p { role: "status", "Loading" } },
                None => rsx! { p { role: "status", "Loading" } },
                Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| runs.restart() } },
                Some(Ok(runs)) => {
                    let workflows = workflows_at(runs, now())
                        .into_iter()
                        .map(|workflow| {
                            let repos = workflow.repos.join(", ");
                            (workflow, repos)
                        })
                        .collect::<Vec<_>>();
                    if workflows.is_empty() {
                        rsx! { Empty { title: "No workflows", description: "Run a workflow with run_api run, and it appears here." } }
                    } else {
                        rsx! {
                            ul { class: "workflows-workflow-list",
                                for (workflow, repos) in workflows {
                                    li { key: "{workflow.id}", class: "workflows-workflow-row",
                                        Link { to: run_api_route(workflow.id.clone()), "{workflow.title}" }
                                        p { "{workflow.goal}" }
                                        p { "{repos}" }
                                        div { class: "workflows-history", aria_label: history_label(&workflow),
                                            for item in workflow.history.iter().rev().take(12).rev() {
                                                span {
                                                    key: "{item.id}",
                                                    title: "{item.label}",
                                                    aria_label: "{item.label}",
                                                    class: if item.ok { "workflows-passed" } else { "workflows-failed" },
                                                    ""
                                                }
                                            }
                                        }
                                        span { title: "Pass rate", "{workflow.pass_rate}" }
                                        span { title: "Last run", "{workflow.last_run}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn history_label(workflow: &Workflow) -> String {
    let passed = workflow.history.iter().filter(|item| item.ok).count();
    format!(
        "Last {} finished runs: {passed} passed, {} failed",
        workflow.history.len(),
        workflow.history.len() - passed
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DetailTab {
    Overview,
    Runs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunSort {
    Recency,
    Duration,
    Status,
}

#[component]
pub fn RunApiWorkflowDetail(workflow_id: String) -> Element {
    let project = workflow_project().0;
    let resource_project = project.clone();
    let mut runs = use_resource(move || {
        let project = resource_project.clone();
        async move { list_runs(&project).await }
    });
    let mut tab = use_signal(|| DetailTab::Overview);
    let mut sort = use_signal(|| (RunSort::Recency, true));
    rsx! {
        match &*runs.read() {
            _ if runs.state()() == UseResourceState::Pending => rsx! { main { p { role: "status", "Loading" } } },
            None => rsx! { main { p { role: "status", "Loading" } } },
            Some(Err(error)) => rsx! { main { ReadFailure { error: error.clone(), on_retry: move |_| runs.restart() } } },
            Some(Ok(all)) => {
                let workflows = workflows_at(all, now());
                let Some(workflow) = workflows.iter().find(|workflow| workflow.id == workflow_id) else {
                    return rsx! { main {
                        h1 { "Workflow" }
                        h2 { "Not found" }
                        p { "This server has no runs of a workflow named {workflow_id}." }
                        Link { to: scoped(Route::Workflows { source: Some("run_api".into()), workflow_id: None }), "All workflows" }
                    } };
                };
                let workflow = workflow.clone();
                let repos = workflow.repos.join(", ");
                let mut rows = all.iter().filter(|run| !run.archived && run.workflow_id() == workflow.id).collect::<Vec<_>>();
                let (key, ascending) = *sort.read();
                rows.sort_by(|a, b| {
                    let ordering = match key {
                        RunSort::Recency => a.created_at().cmp(b.created_at()),
                        RunSort::Duration => a.wall_ms().total_cmp(&b.wall_ms()),
                        RunSort::Status => a.lifecycle.cmp(&b.lifecycle),
                    }.then_with(|| a.api.id.cmp(&b.api.id));
                    if ascending { ordering } else { ordering.reverse() }
                });
                let rows = rows.into_iter().map(|run| {
                    let duration = super::run_api_model::duration(run.wall_ms());
                    (run, duration)
                }).collect::<Vec<_>>();
                rsx! {
                    main { class: "workflows-run-api-detail",
                        nav { aria_label: "Breadcrumb", Link { to: scoped(Route::Workflows { source: Some("run_api".into()), workflow_id: None }), "Workflows" } }
                        h1 { "{workflow.title}" }
                        Link { class: "workflows-start", to: scoped(Route::Workflows { source: Some("run_api".into()), workflow_id: Some(WorkflowSegment(workflow.id.clone())) }), "Start" }
                        p { "{repos}" }
                        p { "{workflow.path}" }
                        Tabs { items: vec![
                            TabItem::link("overview", "Overview".to_owned(), run_api_route(workflow.id.clone()).to_string(), *tab.read() == DetailTab::Overview).selectable(EventHandler::new(move |_| tab.set(DetailTab::Overview))),
                            TabItem::link("runs", format!("Runs ({})", rows.len()), run_api_route(workflow.id.clone()).to_string(), *tab.read() == DetailTab::Runs).selectable(EventHandler::new(move |_| tab.set(DetailTab::Runs))),
                        ] }
                        if *tab.read() == DetailTab::Overview {
                            for (key, workflow) in [(format!("{project}/{workflow_id}"), workflow.clone())] {
                                RunApiOverview { key: "{key}", workflow }
                            }
                        } else if rows.is_empty() {
                            Empty { title: "No runs", description: "This workflow has no runs that are not archived." }
                        } else {
                            section { id: "workflows-panel-runs", role: "tabpanel", aria_labelledby: "workflows-tab-runs",
                                table {
                                    thead { tr {
                                        th { button { r#type: "button", onclick: move |_| toggle_sort(&mut sort, RunSort::Recency), "Created" } }
                                        th { button { r#type: "button", onclick: move |_| toggle_sort(&mut sort, RunSort::Status), "Status" } }
                                        th { button { r#type: "button", onclick: move |_| toggle_sort(&mut sort, RunSort::Duration), "Duration" } }
                                    } }
                                    tbody {
                                        for (run, duration) in rows {
                                            tr { key: "{run.api.id}",
                                                td { "{run.api.id}" }
                                                td { "{run.lifecycle}" }
                                                td { "{duration}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn toggle_sort(sort: &mut Signal<(RunSort, bool)>, key: RunSort) {
    let (current, ascending) = *sort.peek();
    sort.set(if current == key {
        (key, !ascending)
    } else {
        (key, true)
    });
}

#[component]
fn RunApiOverview(workflow: Workflow) -> Element {
    let project = workflow_project().0;
    let resource_workflow = workflow.clone();
    let mut definition = use_resource(move || {
        let workflow = resource_workflow.clone();
        let project = project.clone();
        async move { load_definition(&workflow, &project).await }
    });
    let runs7d = workflow.runs7d.to_string();
    let pass_rate = workflow.pass_rate.clone();
    let median_duration = workflow.median_duration.clone();
    let last_run = workflow.last_run.clone();
    rsx! {
        section { id: "workflows-panel-overview", role: "tabpanel", aria_labelledby: "workflows-tab-overview",
            match &*definition.read() {
                _ if definition.state()() == UseResourceState::Pending => rsx! { p { role: "status", "Loading" } },
                None => rsx! { p { role: "status", "Loading" } },
                Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| definition.restart() } },
                Some(Ok(definition)) => rsx! { DefinitionFacts { definition: definition.clone() } },
            }
            section {
                h2 { "Figures" }
                dl {
                    div { dt { "Runs in the last 7 days" } dd { "{runs7d}" } }
                    div { dt { "Pass rate" } dd { "{pass_rate}" } }
                    div { dt { "Median duration" } dd { "{median_duration}" } }
                    div { dt { "Last run" } dd { "{last_run}" } }
                }
            }
        }
    }
}

#[component]
fn DefinitionFacts(definition: Definition) -> Element {
    rsx! {
        p { "{definition.description}" }
        section {
            h2 { "Inputs" }
            if definition.inputs.is_empty() {
                p { "This workflow takes no inputs." }
            } else {
                dl {
                    for input in definition.inputs {
                        div { key: "{input.name}", class: "workflows-mono",
                            dt { "{input.name}" }
                            dd { "{input.value}" }
                        }
                    }
                }
            }
        }
    }
}

fn select_workflow<'a, T>(
    workflows: &'a [T],
    workflow_id: Option<&str>,
    id: impl for<'b> Fn(&'b T) -> &'b str,
) -> Result<Option<&'a T>, ()> {
    match workflow_id {
        Some(workflow_id) => workflows
            .iter()
            .find(|workflow| id(workflow) == workflow_id)
            .map(Some)
            .ok_or(()),
        None => Ok(workflows.first()),
    }
}

#[component]
pub fn RunApiStart(workflow_id: Option<String>) -> Element {
    let project = workflow_project().0;
    let mut runs = use_resource(move || {
        let project = project.clone();
        async move { list_runs(&project).await }
    });
    rsx! {
        match &*runs.read() {
            _ if runs.state()() == UseResourceState::Pending => rsx! { main { p { role: "status", "Loading" } } },
            None => rsx! { main { p { role: "status", "Loading" } } },
            Some(Err(error)) => rsx! { main { ReadFailure { error: error.clone(), on_retry: move |_| runs.restart() } } },
            Some(Ok(all)) => {
                let workflows = workflows_at(all, now());
                let selected = match select_workflow(&workflows, workflow_id.as_deref(), |workflow| {
                    workflow.id.as_str()
                }) {
                    Ok(selected) => selected.cloned(),
                    Err(()) => {
                        let workflow_id = workflow_id.as_deref().unwrap_or_default();
                        return rsx! { main { class: "workflows-start-page",
                            h1 { "Start a workflow" }
                            h2 { "Not found" }
                            p { "This server has no runs of workflow {workflow_id}." }
                            Link { to: scoped(Route::Workflows { source: Some("run_api".into()), workflow_id: None }), "All workflows" }
                        } };
                    }
                };
                let choices = workflows.iter().map(|workflow| {
                    let id = workflow.id.clone();
                    let title = workflow.title.clone();
                    let current = selected.as_ref().is_some_and(|selected| selected.id == id);
                    (id, title, current)
                }).collect::<Vec<_>>();
                rsx! {
                    main { class: "workflows-start-page",
                        nav { class: "workflows-start-nav", aria_label: "Workflows",
                            h2 { "Start a workflow" }
                            ul {
                                for (id, title, current) in choices {
                                    li { key: "{id}",
                                        button {
                                            r#type: "button",
                                            aria_current: current.then_some("page"),
                                            onclick: move |_| go(&scoped(Route::Workflows { source: Some("run_api".into()), workflow_id: Some(WorkflowSegment(id.clone())) }).to_string()),
                                            "{title}"
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(workflow) = selected {
                            for (key, workflow) in [(workflow.id.clone(), workflow)] {
                                RunApiStartForm { key: "{key}", workflow }
                            }
                        } else {
                            Empty { title: "Nothing to start", description: "This server has no runs yet, so it knows no workflows. Run one with run_api run first." }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::select_workflow;

    #[test]
    fn start_selection_uses_first_workflow_only_when_id_is_absent() {
        let workflows = ["first", "second"];
        assert_eq!(
            select_workflow(&workflows, None, |workflow| *workflow),
            Ok(Some(&"first"))
        );
        assert_eq!(
            select_workflow(&workflows, Some("second"), |workflow| *workflow),
            Ok(Some(&"second"))
        );
    }

    #[test]
    fn start_selection_rejects_an_unknown_explicit_workflow_id() {
        let workflows = ["first", "second"];
        assert_eq!(
            select_workflow(&workflows, Some("missing"), |workflow| *workflow),
            Err(())
        );
        assert_eq!(
            select_workflow(&workflows, Some("first"), |workflow| *workflow),
            Ok(Some(&"first"))
        );
        let empty: [&str; 0] = [];
        assert_eq!(
            select_workflow(&empty, None, |workflow| *workflow),
            Ok(None)
        );
        assert_eq!(
            select_workflow(&empty, Some("missing"), |workflow| *workflow),
            Err(())
        );
    }
}

#[component]
fn RunApiStartForm(workflow: Workflow) -> Element {
    let project = workflow_project().0;
    let resource_workflow = workflow.clone();
    let resource_project = project.clone();
    let mut definition = use_resource(move || {
        let workflow = resource_workflow.clone();
        let project = resource_project.clone();
        async move { load_definition(&workflow, &project).await }
    });
    rsx! {
        match &*definition.read() {
            _ if definition.state()() == UseResourceState::Pending => rsx! { p { role: "status", "Loading" } },
            None => rsx! { p { role: "status", "Loading" } },
            Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| definition.restart() } },
            Some(Ok(definition)) => rsx! { StartFields { project: project.clone(), workflow: workflow.clone(), definition: definition.clone() } },
        }
    }
}

#[component]
fn StartFields(project: String, workflow: Workflow, definition: Definition) -> Element {
    let mut values = use_signal(|| {
        definition
            .inputs
            .iter()
            .map(|input| (input.name.clone(), input.value.clone()))
            .collect::<BTreeMap<_, _>>()
    });
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let submit_workflow = workflow.clone();
    let repos = workflow.repos.join(", ");
    let title = workflow.title.clone();
    let path = workflow.path.clone();
    let description = definition.description.clone();
    let fields = definition
        .inputs
        .iter()
        .map(|input| {
            let name = input.name.clone();
            let value = input.value.clone();
            (name, value)
        })
        .collect::<Vec<_>>();
    let no_inputs = definition.inputs.is_empty();
    rsx! {
        form {
            class: "workflows-start-form",
            onsubmit: move |event| {
                event.prevent_default();
                if *busy.peek() {
                    return;
                }
                busy.set(true);
                error.set(None);
                let workflow = submit_workflow.clone();
                let inputs = values.peek().clone();
                let project = project.clone();
                spawn(async move {
                    match start_workflow(&workflow, &inputs, &project).await {
                        Ok(_) => go(&run_api_route(workflow.id.clone()).to_string()),
                        Err(cause) => error.set(Some(format!("Could not start the run: {cause}"))),
                    }
                    busy.set(false);
                });
            },
            nav { aria_label: "Breadcrumb", Link { to: scoped(Route::Workflows { source: Some("run_api".into()), workflow_id: None }), "Start" } }
            h1 { "{title}" }
            button { r#type: "submit", disabled: *busy.read(), "Start" }
            p { "{repos}" }
            p { "{path}" }
            p { "{description}" }
            aside { "The run uses the workflow definition and repository of this workflow's newest run." }
            if let Some(message) = &*error.read() {
                p { role: "alert", "{message}" }
            }
            fieldset {
                legend { "Inputs" }
                if no_inputs {
                    p { "This workflow takes no inputs." }
                }
                for (name, value) in fields {
                    div { key: "{name}",
                        label { r#for: "input-{name}", class: "workflows-mono", "{name}" }
                        input {
                            id: "input-{name}",
                            name: "{name}",
                            r#type: "text",
                            class: "workflows-mono",
                            value: "{value}",
                            oninput: move |event| { values.write().insert(name.clone(), event.value()); }
                        }
                    }
                }
            }
        }
    }
}
