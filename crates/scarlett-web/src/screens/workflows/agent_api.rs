use std::collections::BTreeSet;

use dioxus::prelude::*;
use serde_json::Value;

use super::common::{ReadFailure, TabItem, Tabs, go, use_polling, use_polling_while, use_shortcut};
use super::agent_api_model::{
    RunDetail, Sort, SortDirection, SortKey, SuspendedStep, TreeRow, WorkflowCatalog, WorkflowInfo,
    cancel_run, create_run, delete_run, entries, filter_entries, flatten_tree, get_run,
    get_workflow, list_runs, list_workflows, resume_run, run_counts, schedules, sort_entries,
    start_run, system_packages, workflow_traces,
};
use crate::{
    routes::Route,
    workflow_runs::{WorkflowSegment, scoped, workflow_project},
};

use super::observability::{TracePagination, trace_route};

fn is_active_status(status: &str) -> bool {
    matches!(status, "pending" | "running" | "waiting" | "suspended")
}

fn workflow_route(id: String, tab: Option<String>, run_id: Option<String>) -> Route {
    scoped(Route::AgentApiWorkflowDefinition {
        id: WorkflowSegment(id),
        tab,
        run_id: run_id.map(WorkflowSegment),
    })
}

fn workflows_route(source: &str) -> Route {
    scoped(Route::Workflows {
        source: Some(source.to_owned()),
        workflow_id: None,
    })
}

#[component]
pub fn AgentApiWorkflows() -> Element {
    let project = workflow_project().0;
    let resource_project = project.clone();
    let mut catalog = use_resource(move || {
        let project = resource_project.clone();
        async move { list_workflows(&project).await }
    });
    let mut counts = use_resource({
        let project = project.clone();
        move || {
            let project = project.clone();
            async move { run_counts(&project).await }
        }
    });
    use_polling(counts);
    let mut search = use_signal(String::new);
    let mut sort = use_signal(|| None::<Sort>);
    let mut expanded = use_signal(BTreeSet::new);
    let catalog_pending = catalog.state()() == UseResourceState::Pending;
    rsx! {
        main { class: "workflows-agent-api-workflows",
            h1 { class: "workflows-sr-only", "Workflows" }
            div { class: "workflows-list-actions",
                label { r#for: "workflows-workflow-search", "Search workflows" }
                input {
                    id: "workflows-workflow-search",
                    r#type: "search",
                    placeholder: "Search by name or description",
                    value: "{search}",
                    oninput: move |event| search.set(event.value())
                }
                Link { to: workflows_route("agent_api"), "Workflow sources" }
                Link { to: Route::Spans { project: Some(project.clone()) }, "Spans" }
            }
            match &*catalog.read() {
                _ if catalog_pending => rsx! { div { role: "status", aria_label: "Loading workflows", "Loading workflows" } },
                None => rsx! { div { role: "status", aria_label: "Loading workflows", "Loading workflows" } },
                Some(Err(error)) => rsx! { WorkflowLoadError { error: error.clone(), on_retry: move |_| { catalog.restart(); counts.restart(); } } },
                Some(Ok(workflows)) if workflows.is_empty() => rsx! { EmptyAgentApi {} },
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
fn EmptyAgentApi() -> Element {
    rsx! {
        section { class: "workflows-empty",
            h2 { "No Workflows yet" }
            p { "Agent workflows are not configured yet." }
            if let Some(href) = crate::external_links::configured_https(option_env!("SCARLETT_DOCUMENTATION_URL")) {
                a { href, target: "_blank", rel: "noopener noreferrer", "Workflows documentation" }
            }
        }
    }
}

#[component]
fn WorkflowTable(
    workflows: WorkflowCatalog,
    counts: Option<super::agent_api_model::RunCountCatalog>,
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
        div { class: "workflows-table-scroll",
            if rows.is_empty() && !search.trim().is_empty() {
                p { role: "status", "No Workflows match your search" }
            }
            table { class: "workflows-workflow-table",
                thead { tr {
                    th { span { class: "workflows-sr-only", "Expand" } }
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
    counts: super::agent_api_model::RunCountCatalog,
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
                tr { class: "workflows-depth-{depth}",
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
                tr { class: "workflows-depth-{depth}",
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
                        Link { to: workflow_route(entry.id.clone(), None, None), "{entry.name()}" }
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
pub fn AgentApiWorkflow(
    workflow_id: String,
    run_id: Option<String>,
    active_tab: Option<String>,
) -> Element {
    let tab = match active_tab.as_deref() {
        Some("traces") => WorkflowTab::Traces,
        Some("schedules") => WorkflowTab::Schedules,
        _ => WorkflowTab::Graph,
    };
    let project = workflow_project().0;
    let resource_id = workflow_id.clone();
    let mut workflow = use_resource({
        let project = project.clone();
        move || {
            let id = resource_id.clone();
            let project = project.clone();
            async move { get_workflow(&id, &project).await }
        }
    });
    let traces = traces_route(&workflow_id, run_id.as_deref());
    use_shortcut(
        "g$+t",
        EventHandler::new(move |_| go(&traces)),
    );
    let mut packages = use_resource({
        let project = project.clone();
        move || {
            let project = project.clone();
            async move { system_packages(&project).await }
        }
    });
    let schedule_resource_id = workflow_id.clone();
    let mut schedule_page = use_resource({
        let project = project.clone();
        move || {
            let id = schedule_resource_id.clone();
            let project = project.clone();
            async move { schedules(&id, &project).await }
        }
    });
    let package_state = match &*packages.read() {
        None => PackageState::Loading,
        Some(Ok(packages)) if packages.observability() => PackageState::Enabled,
        Some(Ok(_)) => PackageState::Disabled,
        Some(Err(error)) => PackageState::Failed(error.clone()),
    };
    let schedule_count = match &*schedule_page.read() {
        Some(Ok(page)) => Some(page.schedules.len()),
        _ => None,
    };
    let retry_packages = EventHandler::new(move |_| packages.restart());
    rsx! {
        main { class: "workflows-agent-api-workflow",
            h1 { class: "workflows-sr-only", "{workflow_id}" }
            nav { aria_label: "Breadcrumb", Link { to: workflows_route("agent_api"), "Workflows" } }
            a { href: "/swagger-ui", target: "_blank", rel: "noopener noreferrer", "API endpoints" }
            match &*workflow.read() {
                _ if workflow.state()() == UseResourceState::Pending => rsx! { p { role: "status", "Loading workflow" } },
                None => rsx! { p { role: "status", "Loading workflow" } },
                Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| workflow.restart() } },
                Some(Ok(info)) => rsx! {
                    WorkflowTabs { workflow_id: workflow_id.clone(), run_id: run_id.clone(), active: tab, packages: package_state.clone(), on_retry_packages: retry_packages, schedule_count }
                    if tab == WorkflowTab::Traces {
                        match &package_state {
                            PackageState::Loading => rsx! { p { role: "status", "Loading package status" } },
                            PackageState::Disabled => rsx! { p { "Observability is turned off for this workflow." } },
                            PackageState::Failed(error) => rsx! { ReadFailure { error: error.clone(), on_retry: retry_packages } },
                            PackageState::Enabled => rsx! {
                                for (key, workflow_id) in [(format!("{project}/{workflow_id}"), workflow_id.clone())] {
                                    AgentApiWorkflowTraces { key: "{key}", workflow_id, run_id: run_id.clone() }
                                }
                            },
                        }
                    } else if tab == WorkflowTab::Schedules {
                        match &*schedule_page.read() {
                            _ if schedule_page.state()() == UseResourceState::Pending => rsx! { p { role: "status", "Loading schedules" } },
                            None => rsx! { p { role: "status", "Loading schedules" } },
                            Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| schedule_page.restart() } },
                            Some(Ok(page)) => rsx! { WorkflowScheduleLinks { project: project.clone(), workflow_id: workflow_id.clone(), schedules: page.schedules.clone() } },
                        }
                    } else if let Some(run_id) = run_id.clone() {
                        for (key, run_id) in [(format!("{project}/{workflow_id}/{run_id}"), run_id)] {
                            AgentApiRun { key: "{key}", workflow_id: workflow_id.clone(), run_id, workflow: info.clone() }
                        }
                    } else {
                        AgentApiGraph { workflow_id: workflow_id.clone(), workflow: info.clone() }
                    }
                },
            }
        }
    }
}

#[component]
fn WorkflowScheduleLinks(
    project: String,
    workflow_id: String,
    schedules: Vec<crate::screens::automations::api::Schedule>,
) -> Element {
    rsx! {
        section { id: "workflows-panel-schedules", role: "tabpanel", aria_label: "Workflow schedules", class: "workflows-schedules",
            h2 { "Schedules" }
            if schedules.is_empty() {
                p { "No schedules are configured for this workflow." }
            } else {
                ul {
                    for schedule in &schedules {
                        li { key: "{schedule.id}",
                            Link { to: Route::ScheduleDetail { project_id: project.clone(), schedule_id: schedule.id.clone() }, "{schedule.id}" }
                            span { " {schedule.status}" }
                        }
                    }
                }
                Link { to: Route::WorkflowSchedules { project_id: project, workflow_id, query: String::new() }, "Manage workflow schedules" }
            }
        }
    }
}

#[derive(Clone, PartialEq)]
enum PackageState {
    Loading,
    Enabled,
    Disabled,
    Failed(super::client::RequestError),
}

fn traces_route(workflow_id: &str, run_id: Option<&str>) -> String {
    match run_id {
        Some(run_id) => Route::WorkflowTraces {
            id: WorkflowSegment(workflow_id.to_owned()),
            project: Some(workflow_project().0),
            run_id: Some(WorkflowSegment(run_id.to_owned())),
        }.to_string(),
        None => workflow_route(workflow_id.to_owned(), Some("traces".into()), None).to_string(),
    }
}

#[component]
fn WorkflowTabs(
    workflow_id: String,
    run_id: Option<String>,
    active: WorkflowTab,
    packages: PackageState,
    on_retry_packages: EventHandler<()>,
    schedule_count: Option<usize>,
) -> Element {
    let graph = workflow_route(workflow_id.clone(), Some("graph".into()), None).to_string();
    let traces = traces_route(&workflow_id, run_id.as_deref());
    let schedules = workflow_route(workflow_id, Some("schedules".into()), None).to_string();
    let mut items = vec![TabItem::link(
        "graph",
        "Graph".to_owned(),
        graph,
        active == WorkflowTab::Graph,
    )];
    match &packages {
        PackageState::Loading => items.push(TabItem::link(
            "traces",
            "Traces (loading package status)".to_owned(),
            traces,
            active == WorkflowTab::Traces,
        )),
        PackageState::Enabled => items.push(TabItem::link(
            "traces",
            "Traces".to_owned(),
            traces,
            active == WorkflowTab::Traces,
        )),
        PackageState::Disabled => items.push(TabItem::disabled(
            "traces",
            "Traces".to_owned(),
            "Observability is turned off.",
        )),
        PackageState::Failed(_) => items.push(TabItem::link(
            "traces",
            "Traces (package status unavailable)".to_owned(),
            traces,
            active == WorkflowTab::Traces,
        )),
    }
    let schedule_label = schedule_count.map_or_else(
        || "Schedules".to_owned(),
        |count| format!("Schedules ({count})"),
    );
    items.push(TabItem::link(
        "schedules",
        schedule_label,
        schedules,
        active == WorkflowTab::Schedules,
    ));
    let package_error = match &packages {
        PackageState::Failed(error) => Some(error.clone()),
        _ => None,
    };
    rsx! {
        Tabs { items }
        if let Some(error) = package_error {
            ReadFailure { error, on_retry: on_retry_packages }
        }
    }
}

#[component]
fn AgentApiGraph(workflow_id: String, workflow: WorkflowInfo) -> Element {
    let project = workflow_project().0;
    let resource_id = workflow_id.clone();
    let mut runs = use_resource({
        let project = project.clone();
        move || {
            let id = resource_id.clone();
            let project = project.clone();
            async move { list_runs(&id, &project).await }
        }
    });
    use_polling(runs);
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
        div { class: "workflows-workflow-layout",
            aside { class: "workflows-side-panel",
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
                        let project = project.clone();
                        spawn(async move {
                            let result = match serde_json::from_str::<Value>(&input) {
                                Ok(input) => match create_run(&id, None, &project).await {
                                    Ok(run_id) => start_run(&id, &run_id, input, &project).await.map(|_| run_id),
                                    Err(error) => Err(error),
                                },
                                Err(cause) => {
                                    error.set(Some(format!("Invalid JSON input: {cause}")));
                                    busy.set(false);
                                    return;
                                }
                            };
                            match result {
                                Ok(run_id) => go(&workflow_route(id, Some("graph".into()), Some(run_id)).to_string()),
                                Err(cause) => error.set(Some(cause.to_string())),
                            }
                            busy.set(false);
                        });
                    },
                    label { r#for: "workflows-run-input", "JSON input" }
                    textarea { id: "workflows-run-input", value: "{input}", oninput: move |event| input.set(event.value()) }
                    button { r#type: "submit", disabled: *busy.read(), "Run" }
                }
                if let Some(message) = &*error.read() {
                    p { role: "alert", "{message}" }
                }
            }
            section { class: "workflows-graph", aria_label: "Workflow graph",
                h2 { "Graph" }
                pre { "{graph_text}" }
            }
            section {
                h2 { "Recent runs" }
                match &*runs.read() {
                    _ if runs.state()() == UseResourceState::Pending => rsx! { p { role: "status", "Loading workflow runs" } },
                    None => rsx! { p { role: "status", "Loading workflow runs" } },
                    Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| runs.restart() } },
                    Some(Ok(page)) if page.runs.is_empty() => rsx! { p { "Your run history will appear here once you run the workflow" } },
                    Some(Ok(page)) => {
                        let rows = page.runs.iter().map(|run| {
                            let run_id = run.run_id.clone();
                            let href = workflow_route(workflow_id.clone(), Some("graph".into()), Some(run_id.clone()));
                            let status = run.status().unwrap_or("unknown").to_owned();
                            (run_id, href, status)
                        }).collect::<Vec<_>>();
                        rsx! { ul {
                            for (run_id, href, status) in rows {
                                li { key: "{run_id}", Link { to: href, "{run_id}" } " " "{status}" }
                            }
                        } }
                    },
                }
            }
        }
    }
}

#[component]
pub fn AgentApiRun(workflow_id: String, run_id: String, workflow: WorkflowInfo) -> Element {
    let project = workflow_project().0;
    let resource_workflow_id = workflow_id.clone();
    let resource_run_id = run_id.clone();
    let mut run = use_resource({
        let project = project.clone();
        move || {
            let workflow_id = resource_workflow_id.clone();
            let run_id = resource_run_id.clone();
            let project = project.clone();
            async move { get_run(&workflow_id, &run_id, &project).await }
        }
    });
    let mut confirm_delete = use_signal(|| false);
    let mut action_error = use_signal(|| None::<String>);
    let mut inspector = use_signal(|| false);
    let heading = format!("Run {run_id}");
    let workflow_id_action = workflow_id.clone();
    let run_id_action = run_id.clone();
    let workflow_id_delete = workflow_id.clone();
    let run_id_delete = run_id.clone();
    use_polling_while(run, |result| match result {
        Err(_) => true,
        Ok(detail) => detail.status.as_deref().is_some_and(is_active_status),
    });
    rsx! {
        section { class: "workflows-run-detail",
            h2 { "{heading}" }
            match &*run.read() {
                _ if run.state()() == UseResourceState::Pending => rsx! { p { role: "status", "Loading workflow run" } },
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
                    RunActions { project: project.clone(), workflow_id: workflow_id_action.clone(), run_id: run_id_action.clone(), detail: detail.clone(), on_error: move |message| action_error.set(Some(message)), on_reload: move |_| run.restart() }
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
                    let project = project.clone();
                    spawn(async move {
                        if let Err(error) = delete_run(&workflow_id, &run_id, &project).await {
                            action_error.set(Some(error.to_string()));
                        } else {
                            go(&workflow_route(workflow_id, Some("graph".into()), None).to_string());
                        }
                    });
                } }
            }
        }
    }
}

#[component]
fn RunActions(
    project: String,
    workflow_id: String,
    run_id: String,
    detail: RunDetail,
    on_error: EventHandler<String>,
    on_reload: EventHandler<()>,
) -> Element {
    let active = detail
        .status
        .as_deref()
        .is_some_and(|status| matches!(status, "pending" | "running" | "waiting" | "suspended"));
    let cancel_workflow_id = workflow_id.clone();
    let cancel_run_id = run_id.clone();
    let cancel_project = project.clone();
    let resume_workflow_id = workflow_id.clone();
    let resume_on_error = on_error.clone();
    rsx! {
        div { class: "workflows-run-actions",
            if active {
                button { r#type: "button", onclick: move |_| {
                    let workflow_id = cancel_workflow_id.clone();
                    let run_id = cancel_run_id.clone();
                    let project = cancel_project.clone();
                    spawn(async move {
                        match cancel_run(&workflow_id, &run_id, &project).await {
                            Ok(()) => on_reload.call(()),
                            Err(error) => on_error.call(error.to_string()),
                        }
                    });
                }, "Cancel run" }
            }
            if let Some(step) = detail.suspended_steps().into_iter().next() {
                ResumeForm { project: project.clone(), workflow_id: resume_workflow_id.clone(), step: step.clone(), on_error: resume_on_error.clone() }
            }
        }
    }
}

#[component]
fn ResumeForm(
    project: String,
    workflow_id: String,
    step: SuspendedStep,
    on_error: EventHandler<String>,
) -> Element {
    let initial = serde_json::to_string_pretty(&step.payload).unwrap_or_else(|_| "{}".to_owned());
    let mut input = use_signal(move || initial.clone());
    let mut busy = use_signal(|| false);
    let step_id = step
        .step_id
        .split('.')
        .next()
        .unwrap_or(&step.step_id)
        .to_owned();
    let run_id = step.run_id.clone();
    rsx! {
        form { class: "workflows-resume", onsubmit: move |event| {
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
            let project = project.clone();
            spawn(async move {
                match resume_run(&workflow_id, &run_id, &step_id, data, &project).await {
                    Ok(next) => go(&workflow_route(workflow_id, Some("graph".into()), Some(next)).to_string()),
                    Err(error) => on_error.call(error.to_string()),
                }
                busy.set(false);
            });
        },
            label { r#for: "workflows-resume-data", "Resume data for {step_id}" }
            textarea { id: "workflows-resume-data", value: "{input}", oninput: move |event| input.set(event.value()) }
            button { r#type: "submit", disabled: *busy.read(), "Resume" }
        }
    }
}

#[component]
fn DeleteDialog(on_cancel: EventHandler<()>, on_confirm: EventHandler<()>) -> Element {
    rsx! {
        div { class: "workflows-dialog-backdrop",
            div { role: "alertdialog", aria_modal: "true", aria_labelledby: "workflows-delete-title", aria_describedby: "workflows-delete-description", tabindex: "-1", onkeydown: move |event| if event.key() == Key::Escape { on_cancel.call(()); },
                h2 { id: "workflows-delete-title", "Are you absolutely sure?" }
                p { id: "workflows-delete-description", "This action cannot be undone. This will permanently delete the workflow run and remove it from our servers." }
                button { r#type: "button", onclick: move |_| on_cancel.call(()), "Cancel" }
                button { r#type: "button", onclick: move |_| on_confirm.call(()), "Continue" }
            }
        }
    }
}

#[component]
pub fn AgentApiWorkflowTraces(workflow_id: String, #[props(default)] run_id: Option<String>) -> Element {
    let project = workflow_project().0;
    let mut page_number = use_signal(|| 0_u64);
    let resource_id = workflow_id.clone();
    let resource_project = project.clone();
    let resource_run_id = run_id.clone();
    let mut traces = use_resource(move || {
        let page = page_number();
        let id = resource_id.clone();
        let project = resource_project.clone();
        let run_id = resource_run_id.clone();
        async move { workflow_traces(&id, run_id.as_deref(), page, &project).await }
    });
    rsx! {
        section { class: "workflows-traces", aria_label: "Workflow traces",
            h2 { "Traces" }
            if let Some(run_id) = run_id {
                p { "Current run: {run_id}" }
            }
            match &*traces.read() {
                _ if traces.state()() == UseResourceState::Pending => rsx! { p { role: "status", "Loading traces" } },
                None => rsx! { p { role: "status", "Loading traces" } },
                Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| traces.restart() } },
                Some(Ok((entity_id, page))) => {
                    let rows = page.spans.iter().map(|trace| {
                        let name = trace.name.clone().unwrap_or_default();
                        let trace_id = trace.trace_id.clone();
                        let href = trace_route(&project, &trace_id);
                        let started = trace.started_at.clone().unwrap_or_default();
                        let status = if trace.error.is_some() { "Error" } else if trace.ended_at.is_some() { "Success" } else { "Running" };
                        (name, trace_id, href, started, status)
                    }).collect::<Vec<_>>();
                    let empty = rows.is_empty();
                    rsx! {
                        p { class: "workflows-sr-only", "Traces for {entity_id}" }
                        if empty {
                            p { "No traces found." }
                        } else {
                            div { class: "workflows-table-scroll",
                                table {
                                    thead { tr { th { "Name" } th { "Trace" } th { "Started" } th { "Status" } } }
                                    tbody {
                                        for (name, trace_id, href, started, status) in rows {
                                            tr { key: "{trace_id}", tabindex: "0",
                                                td { "{name}" }
                                                td { Link { to: href, "{trace_id}" } }
                                                td { "{started}" }
                                                td { "{status}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        TracePagination { page: page.pagination.clone().unwrap_or_default(), on_page: EventHandler::new(move |next| page_number.set(next)) }
                    }
                },
            }
        }
    }
}
