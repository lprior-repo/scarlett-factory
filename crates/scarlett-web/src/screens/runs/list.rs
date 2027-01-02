use std::collections::BTreeMap;

use dioxus::prelude::*;

use super::client::Api;
use super::common::{
    Empty, Failure, Loading, Notice, action_message, copy_text, run_path, runs_path,
};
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
    #[props(default)] context: BTreeMap<String, Vec<String>>,
) -> Element {
    let InitialView {
        mut query,
        search,
        phase,
        grouped,
    } = initial_view(&context, mode);
    query.parent_id = parent_id.clone();
    let mut query = use_signal(|| query);
    let mut revision = use_signal(|| 0u64);
    let request_project = project.clone();
    let refresh = revision();
    let resource_api = api.clone();
    let resource = use_resource(use_reactive!(|(resource_api, request_project, refresh)| {
        let _ = refresh;
        let query = query();
        async move { resource_api.list_runs(&request_project, &query).await }
    }));
    let mut search = use_signal(|| search);
    let mut phase = use_signal(|| phase);
    let mut grouped = use_signal(|| grouped);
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
        main { class: "runs-runs",
            h1 { "Runs" }
            div { class: "runs-toolbar", role: "search",
                    label { r#for: "runs-run-search", {if mode == ListMode::Children { "Search child runs" } else { "Search runs" }} }
                input {
                    id: "runs-run-search",
                    aria_label: if mode == ListMode::Children { "Search child runs" } else { "Search runs" },
                    placeholder: if mode == ListMode::Preview { "Search runs, repos, branches, PRs" } else if mode == ListMode::Children { "Search child runs…" } else { "Search runs…" },
                    r#type: "search",
                    value: search(),
                    oninput: move |event| {
                        let value = event.value();
                        store_value("s4.search", &value);
                        search.set(value);
                    },
                }
                if mode == ListMode::Preview {
                    label { r#for: "runs-phase-filter", "Status" }
                    select { id: "runs-phase-filter", value: phase().map_or("".to_owned(), |phase| format!("{phase:?}")), onchange: move |event| {
                        let next = match event.value().as_str() {
                            "Running" => Some(Phase::Running),
                            "Blocked" => Some(Phase::Blocked),
                            "Failed" => Some(Phase::Failed),
                            "Complete" => Some(Phase::Complete),
                            "Merged" => Some(Phase::Merged),
                            _ => None,
                        };
                        store_value("s4.phase", next.map_or("", |phase| match phase {
                            Phase::Running => "Running",
                            Phase::Blocked => "Blocked",
                            Phase::Failed => "Failed",
                            Phase::Complete => "Complete",
                            Phase::Merged => "Merged",
                        }));
                        phase.set(next);
                    },
                        option { value: "", selected: phase().is_none(), "All statuses" }
                        for item in Phase::ALL {
                            option { key: "{item:?}", value: format!("{item:?}"), selected: phase() == Some(item), "{item.label()}" }
                        }
                    }
                    button { r#type: "button", aria_pressed: grouped(), onclick: move |_| {
                        let next = !grouped();
                        store_value("s4.grouped", if next { "true" } else { "false" });
                        grouped.set(next);
                    }, "Group" }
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
                    api: api.clone(),
                    on_refresh: move |_| revision += 1,
                    query: query(),
                    search: search(),
                    phase: phase(),
                    grouped: grouped(),
                    mode,
                    on_clear: move |_| {
                        store_value("s4.search", "");
                        store_value("s4.phase", "");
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
    pub api: Api,
    pub on_refresh: EventHandler<()>,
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
    let phase = if props.mode == ListMode::Preview {
        props.phase
    } else {
        None
    };
    let runs: Vec<Run> = filter_runs(&props.page.data, &props.search, phase)
        .into_iter()
        .cloned()
        .collect();
    let filtering = !props.search.trim().is_empty() || phase.is_some();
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
        section { class: "runs-run-list", aria_label: if props.mode == ListMode::Children { "Child runs" } else { "Runs" },
            if filtering && props.mode == ListMode::Preview {
                p { "{runs.len()} of {props.page.data.len()} runs" }
                button { r#type: "button", onclick: move |_| props.on_clear.call(()), "Clear" }
            }
            if runs.is_empty() {
                if props.page.data.is_empty() && !filtering && props.query.offset == 0 && !props.query.include_archived && props.mode == ListMode::Project {
                    Empty { title: "Your runs will appear here.", description: "Run run_api run hello to create your first run." }
                    pre { "run_api auth login --server https://engine.example.com\nrun_api repo init\nrun_api run hello" }
                } else if props.mode == ListMode::Children && !filtering {
                    Empty { title: "No child runs", description: "When you launch another run with this run as its parent, it will appear here." }
                    a { href: "https://docs.run_api.sh/execution/child-runs", "Learn about child runs" }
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
                            RunCards { project: props.project.clone(), api: props.api.clone(), runs: group, on_notice: props.on_notice, on_refresh: props.on_refresh }
                        }
                    }
                }
            } else {
                RunTable { project: props.project.clone(), api: props.api.clone(), runs, query: props.query.clone(), on_query: props.on_query, on_notice: props.on_notice, on_refresh: props.on_refresh }
            }
            if props.mode != ListMode::Preview {
                nav { class: "runs-pagination", aria_label: "Pagination",
                    label { r#for: "runs-page-size", "Rows per page" }
                    select { id: "runs-page-size", value: props.query.limit.to_string(), onchange: {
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
fn RunCards(
    project: String,
    api: Api,
    runs: Vec<Run>,
    on_notice: EventHandler<ActionResult>,
    on_refresh: EventHandler<()>,
) -> Element {
    rsx! {
        ul { class: "runs-run-cards",
            for run in runs {
                li { key: "{run.id}", class: "runs-run-card",
                    a { href: "{run_path(&project, &run.id)}", h3 { "{run.title}" } }
                    p { "{run.repository_name()} · {run.workflow_name()}" }
                    span { class: "runs-status", "{run.status()}" }
                    if run.phase() == Phase::Blocked {
                        a { href: "{run_path(&project, &run.id)}", "Answer Question" }
                    }
                    if run.needs_approval() {
                        ListActionButton { project: project.clone(), api: api.clone(), id: run.id.clone(), action: "approve", label: "Approve", on_notice, on_refresh }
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
    api: Api,
    runs: Vec<Run>,
    on_refresh: EventHandler<()>,
    query: ListQuery,
    on_query: EventHandler<ListQuery>,
    on_notice: EventHandler<ActionResult>,
) -> Element {
    rsx! {
        div { class: "runs-table-scroll",
            table { class: "runs-table",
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
                                details { class: "runs-row-actions",
                                    summary { aria_label: format!("Actions for {}", run.title), "Actions" }
                                    CopyRunId { id: run.id.clone(), on_notice }
                                    if run.can_retry() { ListActionButton { project: project.clone(), api: api.clone(), id: run.id.clone(), action: "retry", label: "Retry", on_notice, on_refresh } }
                                    if run.can_archive() { ListActionButton { project: project.clone(), api: api.clone(), id: run.id.clone(), action: "archive", label: "Archive", on_notice, on_refresh } }
                                    if run.can_unarchive() { ListActionButton { project: project.clone(), api: api.clone(), id: run.id.clone(), action: "unarchive", label: "Unarchive", on_notice, on_refresh } }
                                    if run.needs_approval() { ListActionButton { project: project.clone(), api: api.clone(), id: run.id.clone(), action: "approve", label: "Approve", on_notice, on_refresh } }
                                    if run.can_cancel() { ListActionButton { project: project.clone(), api: api.clone(), id: run.id.clone(), action: "cancel", label: "Cancel", on_notice, on_refresh } }
                                    if run.can_delete() { a { href: "{run_path(&project, &run.id)}", "Delete" } }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn CopyRunId(id: String, on_notice: EventHandler<ActionResult>) -> Element {
    rsx! {
        button { r#type: "button", onclick: move |_| {
            let id = id.clone();
            spawn(async move {
                let result = copy_text(&id).await;
                on_notice.call(match result {
                    Ok(()) => ActionResult::success("copy", "Run ID copied."),
                    Err(error) => ActionResult::failure("copy", error),
                });
            });
        }, "Copy run ID" }
    }
}

#[component]
fn ListActionButton(
    project: String,
    api: Api,
    id: String,
    action: &'static str,
    label: &'static str,
    on_notice: EventHandler<ActionResult>,
    on_refresh: EventHandler<()>,
) -> Element {
    let mut busy = use_signal(|| false);
    rsx! {
        button { r#type: "button", disabled: busy(), onclick: move |_| {
            if busy() { return; }
            busy.set(true);
            on_notice.call(ActionResult::pending(action));
            let api = api.clone();
            let project = project.clone();
            let id = id.clone();
            spawn(async move {
                let result = perform_list_action(&api, &project, &id, action).await;
                on_notice.call(match result {
                    Ok(message) => ActionResult::success(action, message),
                    Err(error) => ActionResult::failure(action, action_message(&error, action)),
                });
                on_refresh.call(());
                busy.set(false);
            });
        }, "{label}" }
    }
}

async fn perform_list_action(
    api: &Api,
    project: &str,
    id: &str,
    action: &str,
) -> Result<String, super::client::ApiError> {
    match action {
        "retry" => api
            .retry(project, id)
            .await
            .map(|_| "Run retried.".to_owned()),
        "archive" => api
            .archive(project, id)
            .await
            .map(|_| "Run archived.".to_owned()),
        "unarchive" => api
            .unarchive(project, id)
            .await
            .map(|_| "Run restored.".to_owned()),
        "approve" => api
            .approve(project, id)
            .await
            .map(|_| "Run approved.".to_owned()),
        "cancel" => api
            .cancel(project, id)
            .await
            .map(|_| "Cancellation requested.".to_owned()),
        _ => Err(super::client::ApiError::transport("Unknown run action.")),
    }
}

struct InitialView {
    query: ListQuery,
    search: String,
    phase: Option<Phase>,
    grouped: bool,
}

fn initial_view(context: &BTreeMap<String, Vec<String>>, mode: ListMode) -> InitialView {
    let first = |key: &str| {
        context
            .get(key)
            .and_then(|values| values.first())
            .map(String::as_str)
    };
    let search = first("search")
        .map(str::to_owned)
        .unwrap_or_else(|| stored_string("s4.search", ""));
    let phase = first("phase").map_or_else(stored_phase, |value| match value {
        "Running" => Some(Phase::Running),
        "Blocked" => Some(Phase::Blocked),
        "Failed" => Some(Phase::Failed),
        "Complete" => Some(Phase::Complete),
        "Merged" => Some(Phase::Merged),
        _ => None,
    });
    let phase = if mode == ListMode::Preview {
        phase
    } else {
        None
    };
    let grouped = first("grouped").map_or_else(
        || stored_bool("s4.grouped", mode == ListMode::Preview),
        |value| value == "true",
    );
    let mut query = ListQuery::default();
    query.include_archived =
        mode == ListMode::Preview || first("archived").is_some_and(|value| value == "true");
    query.limit = first("limit")
        .and_then(|value| value.parse().ok())
        .unwrap_or(25)
        .clamp(1, 100);
    query.offset = first("offset")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    query.sort = first("sort").map(str::to_owned);
    if first("direction") == Some("asc") {
        query.direction = super::model::Direction::Asc;
    }
    InitialView {
        query,
        search,
        phase,
        grouped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_view_ignores_the_preview_phase_filter() {
        let context = BTreeMap::from([("phase".to_owned(), vec!["Blocked".to_owned()])]);
        assert_eq!(initial_view(&context, ListMode::Project).phase, None);
        assert_eq!(initial_view(&context, ListMode::Children).phase, None);
        assert_eq!(
            initial_view(&context, ListMode::Preview).phase,
            Some(Phase::Blocked)
        );
    }

    #[test]
    fn initial_view_uses_decoded_url_before_storage_and_bounds_paging() {
        let context = BTreeMap::from([
            ("search".to_owned(), vec!["repo branch".to_owned()]),
            ("phase".to_owned(), vec!["Blocked".to_owned()]),
            ("grouped".to_owned(), vec!["true".to_owned()]),
            ("archived".to_owned(), vec!["true".to_owned()]),
            ("limit".to_owned(), vec!["1000".to_owned()]),
            ("offset".to_owned(), vec!["50".to_owned()]),
            ("direction".to_owned(), vec!["asc".to_owned()]),
        ]);
        let initial = initial_view(&context, ListMode::Preview);
        assert_eq!(initial.search, "repo branch");
        assert_eq!(initial.phase, Some(Phase::Blocked));
        assert!(initial.grouped);
        assert!(initial.query.include_archived);
        assert_eq!(initial.query.limit, 100);
        assert_eq!(initial.query.offset, 50);
        assert_eq!(initial.query.direction, super::super::model::Direction::Asc);
    }
}

#[cfg(target_arch = "wasm32")]
fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

#[cfg(target_arch = "wasm32")]
fn stored_string(key: &str, fallback: &str) -> String {
    storage()
        .and_then(|storage| storage.get_item(key).ok().flatten())
        .unwrap_or_else(|| fallback.to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
fn stored_string(_key: &str, fallback: &str) -> String {
    fallback.to_owned()
}

fn stored_bool(key: &str, fallback: bool) -> bool {
    stored_string(key, if fallback { "true" } else { "false" }) == "true"
}

fn stored_phase() -> Option<Phase> {
    match stored_string("s4.phase", "").as_str() {
        "Running" => Some(Phase::Running),
        "Blocked" => Some(Phase::Blocked),
        "Failed" => Some(Phase::Failed),
        "Complete" => Some(Phase::Complete),
        "Merged" => Some(Phase::Merged),
        _ => None,
    }
}

#[cfg(target_arch = "wasm32")]
fn store_value(key: &str, value: &str) {
    if let Some(storage) = storage() {
        let _ = storage.set_item(key, value);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn store_value(_key: &str, _value: &str) {}
