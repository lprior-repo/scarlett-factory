use std::collections::BTreeSet;

use dioxus::prelude::*;
use serde_json::Value;

use super::client::{RequestError, encode};
use super::common::{ReadFailure, TabItem, Tabs, go, use_polling, use_shortcut};
use super::mastra_model::{
    RunDetail, SchedulePage, Sort, SortDirection, SortKey, SuspendedStep, SystemPackages, TreeRow,
    WorkflowCatalog, WorkflowInfo,
    cancel_run, create_run, delete_run, entries, filter_entries, flatten_tree, get_run,
    get_workflow, list_runs, list_workflows, resume_run, run_counts, schedules, sort_entries,
    start_run, system_packages, workflow_traces,
};

#[component]
pub fn MastraWorkflows() -> Element {
    let mut catalog = use_resource(move || async move { list_workflows().await });
    let mut counts = use_resource(move || async move { run_counts().await });
    // Poll the driving resources together: the catalog is live on the server too,
    // so refreshing only the counts leaves new workflows invisible.
    use_polling(move || {
        catalog.restart();
        counts.restart();
    });
    let mut search = use_signal(String::new);
    let mut sort = use_signal(|| None::<Sort>);
    let mut expanded = use_signal(BTreeSet::new);
    rsx! {
        main { class: "s7-mastra-workflows",
            h1 { class: "s7-sr-only", "Workflows" }
            div { class: "s7-list-actions",
                label { r#for: "s7-workflow-search", "Search workflows" }
                input {
                    id: "s7-workflow-search",
                    r#type: "search",
                    placeholder: "Search by name or description",
                    value: "{search}",
                    oninput: move |event| search.set(event.value())
                }
                a { href: "/mastra/schedules", "Schedules" }
            }
            match &*catalog.read() {
                None => rsx! { div { role: "status", aria_label: "Loading workflows", "Loading workflows" } },
                Some(Err(error)) => rsx! { WorkflowLoadError { error: error.clone(), on_retry: move |_| { catalog.restart(); counts.restart(); } } },
                Some(Ok(workflows)) if workflows.is_empty() => rsx! { EmptyMastra {} },
                Some(Ok(workflows)) => {
                    let counts = match &*counts.read() {
                        Some(Ok(counts)) => Some(counts.clone()),
                        _ => None,
                    };
                    rsx! { WorkflowTable { workflows: workflows.clone(), counts, search: search.read().clone(), sort: *sort.read(), expanded: expanded.read().clone(), on_sort: move |next| sort.set(Some(next)), on_toggle: move |path: String| toggle(&mut expanded, &path) } }
                },
            }
        }
    }
}

fn toggle(expanded: &mut Signal<BTreeSet<String>>, path: &str) {
    if !expanded.write().remove(path) {
        expanded.write().insert(path.to_owned());
    }
}

#[component]
fn WorkflowLoadError(error: super::client::RequestError, on_retry: EventHandler<()>) -> Element {
    rsx! { ReadFailure { error, on_retry } }
}

#[component]
fn EmptyMastra() -> Element {
    rsx! {
        section { class: "s7-empty",
            h2 { "No Workflows yet" }
            p { "Mastra workflows are not configured yet." }
            p { "More information in the documentation." }
            a { href: "https://mastra.ai/docs/workflows/overview", target: "_blank", rel: "noopener noreferrer", "Workflows documentation" }
        }
    }
}

#[component]
fn WorkflowTable(
    workflows: WorkflowCatalog,
    counts: Option<super::mastra_model::RunCountCatalog>,
    search: String,
    sort: Option<Sort>,
    expanded: BTreeSet<String>,
    on_sort: EventHandler<Sort>,
    on_toggle: EventHandler<String>,
) -> Element {
    let all = entries(&workflows);
    let mut matching = filter_entries(&all, &search);
    sort_entries(
        &mut matching,
        sort,
        counts.as_ref().unwrap_or(&Default::default()),
    );
    let rows = flatten_tree(&matching, &workflows, &expanded);
    let counts = counts.unwrap_or_default();
    let expanded_paths = expanded.clone();
    rsx! {
        div { class: "s7-table-scroll",
            if rows.is_empty() && !search.trim().is_empty() {
                p { role: "status", "No Workflows match your search" }
            }
            table { class: "s7-workflow-table",
                thead { tr {
                    th { span { class: "s7-sr-only", "Expand" } }
                    th { SortButton { label: "Name", column: SortKey::Name, current: sort, on_sort } }
                    th { "Description" }
                    th { SortButton { label: "Running", column: SortKey::Running, current: sort, on_sort } }
                    th { SortButton { label: "Pending input", column: SortKey::Suspended, current: sort, on_sort } }
                    th { SortButton { label: "Number of steps", column: SortKey::Steps, current: sort, on_sort } }
                } }
                tbody {
                    for row in rows {
                        WorkflowRow { key: "{row.path()}", row, counts: counts.clone(), expanded: expanded_paths.clone(), on_toggle }
                    }
                }
            }
        }
    }
}

#[component]
fn SortButton(
    label: &'static str,
    column: SortKey,
    current: Option<Sort>,
    on_sort: EventHandler<Sort>,
) -> Element {
    rsx! {
        button {
            r#type: "button",
            aria_label: "Sort by {label}",
            onclick: move |_| {
                let direction = if current.is_some_and(|sort| sort.key == column && sort.direction == SortDirection::Ascending) {
                    SortDirection::Descending
                } else {
                    SortDirection::Ascending
                };
                on_sort.call(Sort { key: column, direction });
            },
            "{label}"
        }
    }
}

#[component]
fn WorkflowRow(
    row: TreeRow,
    counts: super::mastra_model::RunCountCatalog,
    expanded: BTreeSet<String>,
    on_toggle: EventHandler<String>,
) -> Element {
    match row {
        TreeRow::Unregistered {
            step_id,
            description,
            depth,
            ..
        } => {
            let description = description.unwrap_or_default();
            rsx! {
                tr { class: "s7-depth-{depth}",
                    td { "" }
                    th { scope: "row", "{step_id}" }
                    td { "{description}" }
                    td { "not registered" }
                    td { "" }
                    td { "" }
                }
            }
        }
        TreeRow::Workflow {
            entry,
            path,
            depth,
            nested,
        } => {
            let count = counts.get(&entry.id).cloned().unwrap_or_default();
            let is_expanded = expanded.contains(&path);
            let action = if is_expanded { "Collapse" } else { "Expand" };
            let toggle_label = format!("{action} nested workflows of {}", entry.name());
            rsx! {
                tr { class: "s7-depth-{depth}",
                    td {
                        if !nested.is_empty() {
                            button {
                                r#type: "button",
                                aria_label: "{toggle_label}",
                                aria_expanded: is_expanded.to_string(),
                                onclick: move |_| on_toggle.call(path.clone()),
                                "{action}"
                            }
                        }
                    }
                    th { scope: "row",
                        a { href: format!("/workflows/{}/graph", encode(&entry.id)), "{entry.name()}" }
                        if entry.info.origin.as_deref() == Some("dynamic") {
                            span { title: "Registered via the dynamic-workflows API", "Dynamic" }
                        }
                    }
                    td { "{entry.info.description.clone().unwrap_or_default()}" }
                    td { Count { count: count.running, state: "in progress" } }
                    td { Count { count: count.suspended, state: "awaiting input" } }
                    td { "{entry.steps()}" }
                }
            }
        }
    }
}

#[component]
fn Count(count: u64, state: &'static str) -> Element {
    let label = format!("{count} run{} {state}", if count == 1 { "" } else { "s" });
    rsx! {
        if count > 0 {
            span { aria_label: "{label}", "{count}" }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkflowTab {
    Graph,
    Traces,
    Schedules,
}

#[component]
pub fn MastraWorkflow(
    workflow_id: String,
    run_id: Option<String>,
    active_tab: Option<String>,
) -> Element {
    let tab = match active_tab.as_deref() {
        Some("traces") => WorkflowTab::Traces,
        Some("schedules") => WorkflowTab::Schedules,
        _ => WorkflowTab::Graph,
    };
    let resource_id = workflow_id.clone();
    let mut workflow = use_resource(move || {
        let id = resource_id.clone();
        async move { get_workflow(&id).await }
    });
    let id = workflow_id.clone();
    use_shortcut(
        "g$+t",
        EventHandler::new(move |_| go(&format!("/workflows/{}/traces", encode(&id)))),
    );
    let mut packages = use_resource(move || async move { system_packages().await });
    let schedule_resource_id = workflow_id.clone();
    let mut schedule_page = use_resource(move || {
        let id = schedule_resource_id.clone();
        async move { schedules(&id).await }
    });
    // A run that starts, resumes, or is cancelled changes the workflow detail, the
    // installed packages, and the schedules; refresh all three instead of leaving
    // the tabs stale until a full reload.
    let on_changed = EventHandler::new(move |_| {
        workflow.restart();
        packages.restart();
        schedule_page.restart();
    });
    rsx! {
        main { class: "s7-mastra-workflow",
            h1 { class: "s7-sr-only", "{workflow_id}" }
            nav { aria_label: "Breadcrumb", a { href: "/mastra/workflows", "Workflows" } }
            a { href: "/swagger-ui", "API endpoints" }
            match &*workflow.read() {
                None => rsx! { p { role: "status", "Loading workflow" } },
                Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| workflow.restart() } },
                Some(Ok(info)) => rsx! {
                    WorkflowTabs {
                        workflow_id: workflow_id.clone(),
                        active: tab,
                        packages: packages.read().clone(),
                        schedule_page: schedule_page.read().clone(),
                        on_packages_retry: move |_| packages.restart(),
                        on_schedules_retry: move |_| schedule_page.restart(),
                    }
                    if tab == WorkflowTab::Traces {
                        MastraWorkflowTraces { workflow_id: workflow_id.clone() }
                    } else if tab == WorkflowTab::Schedules {
                        p { "Configure a schedule on this workflow to enable Schedules." }
                    } else if let Some(run_id) = run_id.clone() {
                        MastraRun { workflow_id: workflow_id.clone(), run_id, workflow: info.clone(), on_changed }
                    } else {
                        MastraGraph { workflow_id: workflow_id.clone(), workflow: info.clone(), on_changed }
                    }
                },
            }
        }
    }
}

#[component]
fn WorkflowTabs(
    workflow_id: String,
    active: WorkflowTab,
    packages: Option<Result<SystemPackages, RequestError>>,
    schedule_page: Option<Result<SchedulePage, RequestError>>,
    on_packages_retry: EventHandler<()>,
    on_schedules_retry: EventHandler<()>,
) -> Element {
    let id = encode(&workflow_id);
    let mut items = vec![TabItem::link(
        "graph",
        "Graph".to_owned(),
        format!("/workflows/{id}/graph"),
        active == WorkflowTab::Graph,
    )];
    let packages_failure = match packages {
        None => {
            items.push(TabItem::loading("traces", "Traces".to_owned()));
            None
        }
        Some(Ok(packages)) => {
            if packages.observability() {
                items.push(TabItem::link(
                    "traces",
                    "Traces".to_owned(),
                    format!("/workflows/{id}/traces"),
                    active == WorkflowTab::Traces,
                ));
            } else {
                items.push(TabItem::disabled(
                    "traces",
                    "Traces".to_owned(),
                    "Add @mastra/observability to enable Traces.",
                ));
            }
            None
        }
        Some(Err(error)) => Some(error),
    };
    let schedules_failure = match schedule_page {
        None => {
            items.push(TabItem::loading("schedules", "Schedules".to_owned()));
            None
        }
        Some(Ok(page)) if !page.schedules.is_empty() => {
            items.push(TabItem::link(
                "schedules",
                format!("Schedules ({})", page.schedules.len()),
                format!("/workflows/{id}/schedules"),
                active == WorkflowTab::Schedules,
            ));
            None
        }
        Some(Ok(_)) => {
            items.push(TabItem::disabled(
                "schedules",
                "Schedules".to_owned(),
                "Configure a schedule on this workflow to enable Schedules.",
            ));
            None
        }
        Some(Err(error)) => Some(error),
    };
    rsx! {
        Tabs { items }
        if let Some(error) = packages_failure {
            section { class: "s7-request-failure", aria_label: "Traces error",
                ReadFailure { error, on_retry: on_packages_retry }
            }
        }
        if let Some(error) = schedules_failure {
            section { class: "s7-request-failure", aria_label: "Schedules error",
                ReadFailure { error, on_retry: on_schedules_retry }
            }
        }
    }
}

#[component]
fn MastraGraph(workflow_id: String, workflow: WorkflowInfo, on_changed: EventHandler<()>) -> Element {
    let resource_id = workflow_id.clone();
    let mut runs = use_resource(move || {
        let id = resource_id.clone();
        async move { list_runs(&id).await }
    });
    let mut input = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let id = workflow_id.clone();
    let graph_text = workflow
        .step_graph
        .clone()
        .map(|graph| format!("{graph:#}"))
        .unwrap_or_default();
    let name = workflow.name.clone().unwrap_or_else(|| workflow_id.clone());
    let description = workflow.description.clone().unwrap_or_default();
    rsx! {
        div { class: "s7-workflow-layout",
            aside { class: "s7-side-panel",
                h2 { "Workflow" }
                p { "{name}" }
                p { "{description}" }
                form {
                    onsubmit: move |event| {
                        event.prevent_default();
                        if *busy.peek() { return; }
                        busy.set(true);
                        error.set(None);
                        let id = id.clone();
                        let input = input.peek().clone();
                        spawn(async move {
                            let result = match serde_json::from_str::<Value>(&input) {
                                Ok(input) => match create_run(&id, None).await {
                                    Ok(run_id) => start_run(&id, &run_id, input).await.map(|_| run_id),
                                    Err(error) => Err(error),
                                },
                                Err(cause) => {
                                    error.set(Some(format!("Invalid JSON input: {cause}")));
                                    busy.set(false);
                                    return;
                                }
                            };
                            match result {
                                Ok(run_id) => {
                                    on_changed.call(());
                                    go(&format!("/workflows/{}/graph/{}", encode(&id), encode(&run_id)));
                                }
                                Err(cause) => error.set(Some(cause.to_string())),
                            }
                            busy.set(false);
                        });
                    },
                    label { r#for: "s7-run-input", "JSON input" }
                    textarea { id: "s7-run-input", value: "{input}", oninput: move |event| input.set(event.value()) }
                    button { r#type: "submit", disabled: *busy.read(), "Run" }
                }
                if let Some(message) = &*error.read() {
                    p { role: "alert", "{message}" }
                }
            }
            section { class: "s7-graph", aria_label: "Workflow graph",
                h2 { "Graph" }
                pre { "{graph_text}" }
            }
            section {
                h2 { "Recent runs" }
                button { r#type: "button", onclick: move |_| runs.restart(), "Refresh runs" }
                match &*runs.read() {
                    None => rsx! { p { role: "status", "Loading workflow runs" } },
                    Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| runs.restart() } },
                    Some(Ok(page)) if page.runs.is_empty() => rsx! { p { "Your run history will appear here once you run the workflow" } },
                    Some(Ok(page)) => {
                        let rows = page.runs.iter().map(|run| {
                            let run_id = run.run_id.clone();
                            let href = format!("/workflows/{}/graph/{}", encode(&workflow_id), encode(&run_id));
                            let status = run.status().unwrap_or("unknown").to_owned();
                            (run_id, href, status)
                        }).collect::<Vec<_>>();
                        rsx! { ul {
                            for (run_id, href, status) in rows {
                                li { key: "{run_id}", a { href, "{run_id}" } " " "{status}" }
                            }
                        } }
                    },
                }
            }
        }
    }
}

#[component]
pub fn MastraRun(workflow_id: String, run_id: String, workflow: WorkflowInfo, on_changed: EventHandler<()>) -> Element {
    let resource_workflow_id = workflow_id.clone();
    let resource_run_id = run_id.clone();
    let mut run = use_resource(move || {
        let workflow_id = resource_workflow_id.clone();
        let run_id = resource_run_id.clone();
        async move { get_run(&workflow_id, &run_id).await }
    });
    let mut confirm_delete = use_signal(|| false);
    let mut action_error = use_signal(|| None::<String>);
    let mut inspector = use_signal(|| false);
    let heading = format!("Run {run_id}");
    let workflow_id_action = workflow_id.clone();
    let run_id_action = run_id.clone();
    let workflow_id_delete = workflow_id.clone();
    let run_id_delete = run_id.clone();
    let graph_href = format!("/workflows/{}/graph", encode(&workflow_id));
    let mut run_resource = run;
    let on_run_changed = EventHandler::new(move |_| {
        run_resource.restart();
        on_changed.call(());
    });
    rsx! {
        section { class: "s7-run-detail",
            h2 { "{heading}" }
            match &*run.read() {
                None => rsx! { p { role: "status", "Loading workflow run" } },
                Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| run.restart() } },
                Some(Ok(detail)) => rsx! {
                    p { "Status: {detail.status.clone().unwrap_or_else(|| \"unknown\".to_owned())}" }
                    button { r#type: "button", onclick: move |_| inspector.toggle(), aria_expanded: inspector.read().to_string(), "Data inspector" }
                    if *inspector.read() {
                        div { role: "dialog", aria_label: "Data inspector", tabindex: "-1", onkeydown: move |event| if event.key() == Key::Escape { inspector.set(false); },
                            button { r#type: "button", onclick: move |_| inspector.set(false), "Close" }
                            pre { "{detail:#?}" }
                        }
                    }
                    RunActions { workflow_id: workflow_id_action.clone(), run_id: run_id_action.clone(), detail: detail.clone(), on_error: move |message| action_error.set(Some(message)), on_deleted: move |_| go(&graph_href), on_changed: on_run_changed }
                    button { r#type: "button", onclick: move |_| confirm_delete.set(true), "Delete run" }
                },
            }
            if let Some(message) = &*action_error.read() {
                p { role: "alert", "{message}" }
            }
            if *confirm_delete.read() {
                DeleteDialog { on_cancel: move |_| confirm_delete.set(false), on_confirm: move |_| {
                    confirm_delete.set(false);
                    let workflow_id = workflow_id_delete.clone();
                    let run_id = run_id_delete.clone();
                    spawn(async move {
                        if let Err(error) = delete_run(&workflow_id, &run_id).await {
                            action_error.set(Some(error.to_string()));
                        } else {
                            go(&format!("/workflows/{}/graph", encode(&workflow_id)));
                        }
                    });
                } }
            }
        }
    }
}

#[component]
fn RunActions(
    workflow_id: String,
    run_id: String,
    detail: RunDetail,
    on_error: EventHandler<String>,
    on_deleted: EventHandler<()>,
    on_changed: EventHandler<()>,
) -> Element {
    let active = detail
        .status
        .as_deref()
        .is_some_and(|status| matches!(status, "pending" | "running" | "waiting" | "suspended"));
    let cancel_workflow_id = workflow_id.clone();
    let cancel_run_id = run_id.clone();
    let resume_workflow_id = workflow_id.clone();
    rsx! {
        div { class: "s7-run-actions",
            if active {
                button { r#type: "button", onclick: move |_| {
                    let workflow_id = cancel_workflow_id.clone();
                    let run_id = cancel_run_id.clone();
                    spawn(async move {
                        match cancel_run(&workflow_id, &run_id).await {
                            Ok(()) => on_changed.call(()),
                            Err(error) => on_error.call(error.to_string()),
                        }
                    });
                }, "Cancel run" }
            }
            if let Some(step) = detail.suspended_steps().into_iter().next() {
                ResumeForm { workflow_id: resume_workflow_id.clone(), step, on_error, on_changed }
            }
            button { r#type: "button", onclick: move |_| on_deleted.call(()), "Delete" }
        }
    }
}

#[component]
fn ResumeForm(workflow_id: String, step: SuspendedStep, on_error: EventHandler<String>, on_changed: EventHandler<()>) -> Element {
    let initial = serde_json::to_string_pretty(&step.payload).unwrap_or_else(|_| "{}".to_owned());
    let mut input = use_signal(move || initial.clone());
    let mut busy = use_signal(|| false);
    let step_id = step.step_id.clone();
    let step_id_label = step_id.clone();
    let run_id = step.run_id.clone();
    rsx! {
        form { class: "s7-resume", onsubmit: move |event| {
            event.prevent_default();
            if *busy.peek() { return; }
            let data = match serde_json::from_str::<Value>(&input.peek()) {
                Ok(data) => data,
                Err(cause) => {
                    on_error.call(format!("Invalid resume data JSON: {cause}"));
                    return;
                }
            };
            busy.set(true);
            let workflow_id = workflow_id.clone();
            let run_id = run_id.clone();
            let step_id = step_id.clone();
            spawn(async move {
                match resume_run(&workflow_id, &run_id, &step_id, data).await {
                    Ok(next) => {
                        on_changed.call(());
                        go(&format!("/workflows/{}/graph/{}", encode(&workflow_id), encode(&next)));
                    }
                    Err(error) => on_error.call(error.to_string()),
                }
                busy.set(false);
            });
        },
            label { r#for: "s7-resume-data", "Resume data for {step_id_label}" }
            textarea { id: "s7-resume-data", value: "{input}", oninput: move |event| input.set(event.value()) }
            button { r#type: "submit", disabled: *busy.read(), "Resume" }
        }
    }
}

#[component]
fn DeleteDialog(on_cancel: EventHandler<()>, on_confirm: EventHandler<()>) -> Element {
    rsx! {
        div { class: "s7-dialog-backdrop",
            div { role: "alertdialog", aria_modal: "true", aria_labelledby: "s7-delete-title", aria_describedby: "s7-delete-description", tabindex: "-1", onkeydown: move |event| if event.key() == Key::Escape { on_cancel.call(()); },
                h2 { id: "s7-delete-title", "Are you absolutely sure?" }
                p { id: "s7-delete-description", "This action cannot be undone. This will permanently delete the workflow run and remove it from our servers." }
                button { r#type: "button", onclick: move |_| on_cancel.call(()), "Cancel" }
                button { r#type: "button", onclick: move |_| on_confirm.call(()), "Continue" }
            }
        }
    }
}

#[component]
pub fn MastraWorkflowTraces(workflow_id: String) -> Element {
    let mut traces = use_resource(move || {
        let id = workflow_id.clone();
        async move { workflow_traces(&id, 0).await }
    });
    rsx! {
        section { class: "s7-traces", aria_label: "Workflow traces",
            h2 { "Traces" }
            match &*traces.read() {
                None => rsx! { p { role: "status", "Loading traces" } },
                Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| traces.restart() } },
                Some(Ok((entity_id, page))) => {
                    let rows = page.spans.iter().map(|trace| {
                        let name = trace.name.clone().unwrap_or_default();
                        let trace_id = trace.trace_id.clone();
                        let href = format!("/observability/traces/{}", encode(&trace_id));
                        let started = trace.started_at.clone().unwrap_or_default();
                        let status = if trace.error.is_some() { "Error" } else if trace.ended_at.is_some() { "Success" } else { "Running" };
                        (name, trace_id, href, started, status)
                    }).collect::<Vec<_>>();
                    let empty = rows.is_empty();
                    rsx! {
                        p { class: "s7-sr-only", "Traces for {entity_id}" }
                        if empty {
                            p { "No traces found." }
                        } else {
                            div { class: "s7-table-scroll",
                                table {
                                    thead { tr { th { "Name" } th { "Trace" } th { "Started" } th { "Status" } } }
                                    tbody {
                                        for (name, trace_id, href, started, status) in rows {
                                            tr { key: "{trace_id}", tabindex: "0",
                                                td { "{name}" }
                                                td { a { href, "{trace_id}" } }
                                                td { "{started}" }
                                                td { "{status}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}
