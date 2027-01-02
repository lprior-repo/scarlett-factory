use dioxus::prelude::*;

use super::client::Api;
use super::common::{Empty, Failure, Loading, Notice, run_path, runs_path};
use super::model::{ActionResult, ListQuery, Page, Phase, Run, filter_runs};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListMode {
    Project,
    Children,
    Preview,
}

#[component]
pub fn RunsListScreen(
    project: String,
    api: Api,
    mode: ListMode,
    parent_id: Option<String>,
) -> Element {
    let mut query = use_signal(|| ListQuery {
        include_archived: mode == ListMode::Preview,
        parent_id: parent_id.clone(),
        ..ListQuery::default()
    });
    let mut revision = use_signal(|| 0u64);
    let request_project = project.clone();
    let resource = use_resource(move || {
        let api = api.clone();
        let project = request_project.clone();
        let query = query();
        let _ = revision();
        async move { api.list_runs(&project, &query).await }
    });
    let mut search = use_signal(String::new);
    let mut phase = use_signal(|| None::<Phase>);
    let mut grouped = use_signal(|| mode == ListMode::Preview);
    let mut notice = use_signal(|| None::<ActionResult>);
    let loaded = resource.read();
    let project_path = runs_path(&project);
    let loading = if mode == ListMode::Children {
        "Loading child runs…"
    } else {
        "Loading runs…"
    };
    let failure = if mode == ListMode::Children {
        "Couldn't load child runs"
    } else {
        "Couldn't load runs"
    };
    rsx! {
        main { class: "s4-runs",
            h1 { "Runs" }
            div { class: "s4-toolbar", role: "search",
                    label { r#for: "s4-run-search", {if mode == ListMode::Children { "Search child runs" } else { "Search runs" }} }
                input {
                    id: "s4-run-search",
                    aria_label: if mode == ListMode::Children { "Search child runs" } else { "Search runs" },
                    placeholder: if mode == ListMode::Preview { "Search runs, repos, branches, PRs" } else if mode == ListMode::Children { "Search child runs…" } else { "Search runs…" },
                    r#type: "search",
                    value: search(),
                    oninput: move |event| search.set(event.value()),
                }
                if mode == ListMode::Preview {
                    label { r#for: "s4-phase-filter", "Status" }
                    select { id: "s4-phase-filter", value: phase().map_or("".to_owned(), |phase| format!("{phase:?}")), onchange: move |event| {
                        phase.set(match event.value().as_str() {
                            "Running" => Some(Phase::Running),
                            "Blocked" => Some(Phase::Blocked),
                            "Failed" => Some(Phase::Failed),
                            "Complete" => Some(Phase::Complete),
                            "Merged" => Some(Phase::Merged),
                            _ => None,
                        });
                    },
                        option { value: "", "All statuses" }
                        for item in Phase::ALL {
                            option { key: "{item:?}", value: format!("{item:?}"), "{item.label()}" }
                        }
                    }
                    button { r#type: "button", aria_pressed: grouped(), onclick: move |_| grouped.toggle(), "Group" }
                }
                if mode != ListMode::Preview {
                    button { r#type: "button", aria_pressed: query().include_archived, title: if query().include_archived { "Hide archived runs" } else { "Show archived runs" }, onclick: move |_| {
                        query.write().include_archived = !query().include_archived;
                        query.write().offset = 0;
                    }, if query().include_archived { "Hide archived" } else { "Show archived" } }
                }
                button { r#type: "button", aria_label: if mode == ListMode::Children { "Refresh child runs" } else { "Refresh runs" }, onclick: move |_| revision += 1, "Refresh" }
            }
            if let Some(message) = notice() {
                if message.error {
                    Notice { message: message.message, tone: "error" }
                } else {
                    Notice { message: message.message, tone: "success" }
                }
            }
            match &*loaded {
                None => rsx! { Loading { label: loading } },
                Some(Err(error)) => rsx! { Failure {
                    title: failure,
                    message: error.to_string(),
                    on_retry: move |_| revision += 1,
                } },
                Some(Ok(page)) => rsx! { RunListView {
                    project: project.clone(),
                    page: page.clone(),
                    query: query(),
                    search: search(),
                    phase: phase(),
                    grouped: grouped(),
                    mode,
                    on_clear: move |_| {
                        search.set(String::new());
                        phase.set(None);
                    },
                    on_query: move |next| query.set(next),
                    on_notice: move |next| notice.set(Some(next)),
                } },
            }
            if mode == ListMode::Project {
                a { href: project_path, "Runs" }
            }
        }
    }
}

#[derive(Clone, PartialEq, Props)]
pub struct RunListViewProps {
    pub project: String,
    pub page: Page<Run>,
    pub query: ListQuery,
    pub search: String,
    pub phase: Option<Phase>,
    pub grouped: bool,
    pub mode: ListMode,
    pub on_clear: EventHandler<()>,
    pub on_query: EventHandler<ListQuery>,
    pub on_notice: EventHandler<ActionResult>,
}

#[component]
pub fn RunListView(props: RunListViewProps) -> Element {
    let runs: Vec<Run> = filter_runs(&props.page.data, &props.search, props.phase)
        .into_iter()
        .cloned()
        .collect();
    let filtering = !props.search.trim().is_empty() || props.phase.is_some();
    let page_number = props.query.page_number();
    let total_pages = props
        .page
        .meta
        .total
        .map(|total| total.div_ceil(props.query.limit.max(1)))
        .filter(|pages| *pages > 0);
    let groups: Vec<(Phase, Vec<Run>)> = Phase::ALL
        .into_iter()
        .map(|phase| {
            let group = runs
                .iter()
                .filter(|run| run.phase() == phase)
                .cloned()
                .collect::<Vec<Run>>();
            (phase, group)
        })
        .collect();
    rsx! {
        section { class: "s4-run-list", aria_label: if props.mode == ListMode::Children { "Child runs" } else { "Runs" },
            if filtering && props.mode == ListMode::Preview {
                p { "{runs.len()} of {props.page.data.len()} runs" }
                button { r#type: "button", onclick: move |_| props.on_clear.call(()), "Clear" }
            }
            if runs.is_empty() {
                if props.page.data.is_empty() && !filtering && props.query.offset == 0 && !props.query.include_archived && props.mode == ListMode::Project {
                    Empty { title: "Your runs will appear here.", description: "Run fabro run hello to create your first run." }
                    pre { "fabro auth login --server https://fabro.sh\nfabro repo init\nfabro run hello" }
                } else if props.mode == ListMode::Children && !filtering {
                    Empty { title: "No child runs", description: "When you launch another run with this run as its parent, it will appear here." }
                    a { href: "https://docs.fabro.sh/execution/child-runs", "Learn about child runs" }
                } else if props.mode == ListMode::Preview {
                    Empty { title: "No runs match.", description: "Try clearing the search or status filter." }
                } else {
                    Empty { title: "No matching runs", description: "Try clearing the search or repo filter." }
                }
            } else if props.grouped {
                for (item, group) in groups {
                    if !group.is_empty() {
                        section { key: "{item:?}", aria_label: format!("{} runs", item.label()),
                            h2 { "{item.label()}" }
                            RunCards { project: props.project.clone(), runs: group, on_notice: props.on_notice }
                        }
                    }
                }
            } else {
                RunTable { project: props.project.clone(), runs, query: props.query.clone(), on_query: props.on_query, on_notice: props.on_notice }
            }
            if props.mode != ListMode::Preview {
                nav { class: "s4-pagination", aria_label: "Pagination",
                    label { r#for: "s4-page-size", "Rows per page" }
                    select { id: "s4-page-size", value: props.query.limit.to_string(), onchange: {
                        let query = props.query.clone();
                        let on_query = props.on_query;
                        move |event| {
                            let mut next = query.clone();
                            next.limit = event.value().parse().unwrap_or(25).clamp(1, 100);
                            next.offset = 0;
                            on_query.call(next);
                        }
                    },
                        for size in [10u64, 25, 50, 100] {
                            option { key: "{size}", value: "{size}", selected: props.query.limit == size, "{size}" }
                        }
                    }
                    span { "Page {page_number}" }
                    button { r#type: "button", disabled: page_number <= 1, onclick: {
                        let query = props.query.clone();
                        let on_query = props.on_query;
                        move |_| { let mut next = query.clone(); next.offset = 0; on_query.call(next); }
                    }, "First page" }
                    button { r#type: "button", disabled: page_number <= 1, onclick: {
                        let query = props.query.clone();
                        let on_query = props.on_query;
                        move |_| { let mut next = query.clone(); next.offset = next.offset.saturating_sub(next.limit); on_query.call(next); }
                    }, "Previous page" }
                    button { r#type: "button", disabled: !props.page.meta.has_more, onclick: {
                        let query = props.query.clone();
                        let on_query = props.on_query;
                        move |_| { let mut next = query.clone(); next.offset = next.offset.saturating_add(next.limit); on_query.call(next); }
                    }, "Next page" }
                    button { r#type: "button", disabled: total_pages.is_none_or(|pages| page_number >= pages), onclick: {
                        let query = props.query.clone();
                        let on_query = props.on_query;
                        move |_| {
                            if let Some(pages) = total_pages { let mut next = query.clone(); next.offset = pages.saturating_sub(1).saturating_mul(next.limit); on_query.call(next); }
                        }
                    }, "Last page" }
                }
            }
        }
    }
}

#[component]
fn RunCards(project: String, runs: Vec<Run>, on_notice: EventHandler<ActionResult>) -> Element {
    rsx! {
        ul { class: "s4-run-cards",
            for run in runs {
                li { key: "{run.id}", class: "s4-run-card",
                    a { href: "{run_path(&project, &run.id)}", h3 { "{run.title}" } }
                    p { "{run.repository_name()} · {run.workflow_name()}" }
                    span { class: "s4-status", "{run.status()}" }
                    if run.phase() == Phase::Blocked {
                        a { href: "{run_path(&project, &run.id)}", "Answer Question" }
                    }
                    if run.needs_approval() {
                        button { r#type: "button", onclick: move |_| on_notice.call(ActionResult::failure("approve", "Open the run to approve it after its details load.")), "Approve" }
                    }
                }
            }
        }
    }
}

#[component]
fn SortButton(
    query: ListQuery,
    column: &'static str,
    label: &'static str,
    on_query: EventHandler<ListQuery>,
) -> Element {
    rsx! {
        button { r#type: "button", onclick: move |_| {
            let mut next = query.clone();
            next.toggle_sort(column);
            on_query.call(next);
        }, "{label}" }
    }
}

#[component]
fn RunTable(
    project: String,
    runs: Vec<Run>,
    query: ListQuery,
    on_query: EventHandler<ListQuery>,
    on_notice: EventHandler<ActionResult>,
) -> Element {
    rsx! {
        div { class: "s4-table-scroll",
            table { class: "s4-table",
                caption { "Recorded runs" }
                thead { tr {
                    for (key, label) in [("status", "Status"), ("repo", "Repo"), ("title", "Title"), ("workflow", "Workflow"), ("created_at", "Created"), ("updated_at", "Updated"), ("elapsed", "Elapsed"), ("size", "Size"), ("changes", "Changes")] {
                        th { key: "{key}", scope: "col", aria_sort: if query.sort.as_deref() == Some(key) { if query.direction == super::model::Direction::Asc { "ascending" } else { "descending" } } else { "none" },
                            SortButton { query: query.clone(), column: key, label, on_query }
                        }
                    }
                    th { scope: "col", "PR" }
                    th { scope: "col", "Actions" }
                } }
                tbody {
                    for run in runs {
                        tr { key: "{run.id}",
                            td { "{run.status()}" }
                            td { "{run.repository_name()}" }
                            td { a { href: "{run_path(&project, &run.id)}", "{run.title}" } }
                            td { "{run.workflow_name()}" }
                            td { {super::model::display_timestamp(&run.timestamps.created_at)} }
                            td { {run.timestamps.last_event_at.as_deref().map(super::model::display_timestamp).unwrap_or_else(|| "—".to_owned())} }
                            td { {super::model::run_duration(&run).map_or("—".to_owned(), super::model::duration)} }
                            td { {run.size.as_deref().unwrap_or("—")} }
                            td { {run.diff.as_ref().and_then(|diff| diff.summary.as_ref()).map_or("—".to_owned(), |diff| format!("{} +{} −{}", diff.files_changed, diff.additions, diff.deletions))} }
                            td { if run.pull_request.is_some() { "Open" } else { "—" } }
                            td {
                                details { class: "s4-row-actions",
                                    summary { aria_label: format!("Actions for {}", run.title), "Actions" }
                                    a { href: "{run_path(&project, &run.id)}?copy=true", "Copy run ID" }
                                    if run.can_retry() { button { r#type: "button", onclick: move |_| on_notice.call(ActionResult::failure("retry", "Open the run to retry it.")), "Retry" } }
                                    if run.can_archive() { button { r#type: "button", onclick: move |_| on_notice.call(ActionResult::failure("archive", "Open the run to archive it.")), "Archive" } }
                                    if run.can_unarchive() { button { r#type: "button", onclick: move |_| on_notice.call(ActionResult::failure("unarchive", "Open the run to unarchive it.")), "Unarchive" } }
                                    if run.needs_approval() { button { r#type: "button", onclick: move |_| on_notice.call(ActionResult::failure("approve", "Open the run to approve it after its details load.")), "Approve" } }
                                    if run.can_cancel() { button { r#type: "button", onclick: move |_| on_notice.call(ActionResult::failure("cancel", "Open the run to cancel it.")), "Cancel" } }
                                    if run.can_delete() { button { r#type: "button", onclick: move |_| on_notice.call(ActionResult::failure("delete", "Open the run to confirm permanent deletion.")), "Delete" } }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
