use std::collections::BTreeMap;

use dioxus::prelude::*;

use super::common::{Empty, ReadFailure, TabItem, Tabs, go};
use super::fabro_model::{
    Definition, Workflow, list_runs, load_definition, start_workflow, workflows_at,
};

fn now() -> f64 {
    js_sys::Date::now()
}

#[component]
pub fn FabroWorkflows() -> Element {
    let mut runs = use_resource(move || async move { list_runs().await });
    rsx! {
        main { class: "s7-fabro-workflows",
            h1 { "Workflows" }
            p { "The workflows this server has run, read from their runs." }
            match &*runs.read() {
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
                        rsx! { Empty { title: "No workflows", description: "Run a workflow with fabro run, and it appears here." } }
                    } else {
                        rsx! {
                            ul { class: "s7-workflow-list",
                                for (workflow, repos) in workflows {
                                    li { key: "{workflow.id}", class: "s7-workflow-row",
                                        a { href: format!("#/workflows/{}", workflow.id), "{workflow.title}" }
                                        p { "{workflow.goal}" }
                                        p { "{repos}" }
                                        div { class: "s7-history", aria_label: history_label(&workflow),
                                            for item in workflow.history.iter().rev().take(12).rev() {
                                                span {
                                                    key: "{item.id}",
                                                    title: "{item.label}",
                                                    aria_label: "{item.label}",
                                                    class: if item.ok { "s7-passed" } else { "s7-failed" },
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
pub fn FabroWorkflowDetail(workflow_id: String) -> Element {
    let mut runs = use_resource(move || async move { list_runs().await });
    let mut tab = use_signal(|| DetailTab::Overview);
    let mut sort = use_signal(|| (RunSort::Recency, true));
    rsx! {
        match &*runs.read() {
            None => rsx! { main { p { role: "status", "Loading" } } },
            Some(Err(error)) => rsx! { main { ReadFailure { error: error.clone(), on_retry: move |_| runs.restart() } } },
            Some(Ok(all)) => {
                let workflows = workflows_at(all, now());
                let Some(workflow) = workflows.iter().find(|workflow| workflow.id == workflow_id) else {
                    return rsx! { main {
                        h1 { "Workflow" }
                        h2 { "Not found" }
                        p { "This server has no runs of a workflow named {workflow_id}." }
                        a { href: "#/workflows", "All workflows" }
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
                    let duration = super::fabro_model::duration(run.wall_ms());
                    (run, duration)
                }).collect::<Vec<_>>();
                rsx! {
                    main { class: "s7-fabro-detail",
                        nav { aria_label: "Breadcrumb", a { href: "#/workflows", "Workflows" } }
                        h1 { "{workflow.title}" }
                        a { class: "s7-start", href: format!("#/start/{}", workflow.id), "Start" }
                        p { "{repos}" }
                        p { "{workflow.path}" }
                        Tabs { items: vec![
                            TabItem::link("overview", "Overview".to_owned(), format!("#/workflows/{}?tab=overview", workflow.id), *tab.read() == DetailTab::Overview).selectable(EventHandler::new(move |_| tab.set(DetailTab::Overview))),
                            TabItem::link("runs", format!("Runs ({})", rows.len()), format!("#/workflows/{}?tab=runs", workflow.id), *tab.read() == DetailTab::Runs).selectable(EventHandler::new(move |_| tab.set(DetailTab::Runs))),
                        ] }
                        if *tab.read() == DetailTab::Overview {
                            FabroOverview { workflow: workflow.clone() }
                        } else if rows.is_empty() {
                            Empty { title: "No runs", description: "This workflow has no runs that are not archived." }
                        } else {
                            section { id: "s7-panel-runs", role: "tabpanel", aria_labelledby: "s7-tab-runs",
                                table {
                                    thead { tr {
                                        th { button { r#type: "button", onclick: move |_| toggle_sort(&mut sort, RunSort::Recency), "Created" } }
                                        th { button { r#type: "button", onclick: move |_| toggle_sort(&mut sort, RunSort::Status), "Status" } }
                                        th { button { r#type: "button", onclick: move |_| toggle_sort(&mut sort, RunSort::Duration), "Duration" } }
                                    } }
                                    tbody {
                                        for (run, duration) in rows {
                                            tr { key: "{run.api.id}",
                                                td { a { href: format!("#/runs/{}", run.api.id), "{run.api.id}" } }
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
fn FabroOverview(workflow: Workflow) -> Element {
    let resource_workflow = workflow.clone();
    let mut definition = use_resource(move || {
        let workflow = resource_workflow.clone();
        async move { load_definition(&workflow).await }
    });
    let runs7d = workflow.runs7d.to_string();
    let pass_rate = workflow.pass_rate.clone();
    let median_duration = workflow.median_duration.clone();
    let last_run = workflow.last_run.clone();
    rsx! {
        section { id: "s7-panel-overview", role: "tabpanel", aria_labelledby: "s7-tab-overview",
            match &*definition.read() {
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
                        div { key: "{input.name}", class: "s7-mono",
                            dt { "{input.name}" }
                            dd { "{input.value}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn FabroStart(workflow_id: Option<String>) -> Element {
    let mut runs = use_resource(move || async move { list_runs().await });
    rsx! {
        match &*runs.read() {
            None => rsx! { main { p { role: "status", "Loading" } } },
            Some(Err(error)) => rsx! { main { ReadFailure { error: error.clone(), on_retry: move |_| runs.restart() } } },
            Some(Ok(all)) => {
                let workflows = workflows_at(all, now());
                let selected = workflow_id.as_deref().and_then(|id| workflows.iter().find(|workflow| workflow.id == id)).or_else(|| workflows.first()).cloned();
                let choices = workflows.iter().map(|workflow| {
                    let id = workflow.id.clone();
                    let title = workflow.title.clone();
                    let current = selected.as_ref().is_some_and(|selected| selected.id == id);
                    (id, title, current)
                }).collect::<Vec<_>>();
                rsx! {
                    main { class: "s7-start-page",
                        nav { class: "s7-start-nav", aria_label: "Workflows",
                            h2 { "Start a workflow" }
                            ul {
                                for (id, title, current) in choices {
                                    li { key: "{id}",
                                        button {
                                            r#type: "button",
                                            aria_current: current.then_some("page"),
                                            onclick: move |_| go(&format!("#/start/{id}")),
                                            "{title}"
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(workflow) = selected {
                            FabroStartForm { key: "{workflow.id}", workflow }
                        } else {
                            Empty { title: "Nothing to start", description: "This server has no runs yet, so it knows no workflows. Run one with fabro run first." }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn FabroStartForm(workflow: Workflow) -> Element {
    let resource_workflow = workflow.clone();
    let mut definition = use_resource(move || {
        let workflow = resource_workflow.clone();
        async move { load_definition(&workflow).await }
    });
    rsx! {
        match &*definition.read() {
            None => rsx! { p { role: "status", "Loading" } },
            Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| definition.restart() } },
            Some(Ok(definition)) => rsx! { StartFields { workflow: workflow.clone(), definition: definition.clone() } },
        }
    }
}

#[component]
fn StartFields(workflow: Workflow, definition: Definition) -> Element {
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
            class: "s7-start-form",
            onsubmit: move |event| {
                event.prevent_default();
                if *busy.peek() {
                    return;
                }
                busy.set(true);
                error.set(None);
                let workflow = submit_workflow.clone();
                let inputs = values.peek().clone();
                spawn(async move {
                    match start_workflow(&workflow, &inputs).await {
                        Ok(id) => go(&format!("#/runs/{id}")),
                        Err(cause) => error.set(Some(format!("Could not start the run: {cause}"))),
                    }
                    busy.set(false);
                });
            },
            nav { aria_label: "Breadcrumb", a { href: "#/start", "Start" } }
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
                        label { r#for: "input-{name}", class: "s7-mono", "{name}" }
                        input {
                            id: "input-{name}",
                            name: "{name}",
                            r#type: "text",
                            class: "s7-mono",
                            value: "{value}",
                            oninput: move |event| { values.write().insert(name.clone(), event.value()); }
                        }
                    }
                }
            }
        }
    }
}
