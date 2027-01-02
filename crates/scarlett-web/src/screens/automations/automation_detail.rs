use dioxus::prelude::*;
use std::cmp::Ordering;

use super::api::{self, Automation, AutomationRun, AutomationRuns, RequestError};
use super::common::QueryParams;
use super::common_ui::{
    ErrorState, Loading, Toast, access_error, automations_path, navigate, replace_query,
    request_error,
};

pub fn parse_page(raw: &str) -> u32 {
    raw.parse::<u32>()
        .ok()
        .filter(|page| *page > 0)
        .unwrap_or(1)
}

pub fn parse_page_size(raw: &str) -> u32 {
    raw.parse::<u32>()
        .ok()
        .filter(|size| [10, 25, 50, 100].contains(size))
        .unwrap_or(25)
}

pub fn created_cutoff_ms(filter: &str, now_ms: f64) -> Option<i64> {
    let days = match filter {
        "today" => {
            let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(now_ms));
            date.set_hours(0);
            return date
                .get_time()
                .is_finite()
                .then_some(date.get_time() as i64);
        }
        "1h" => 1.0 / 24.0,
        "1d" => 1.0,
        "7d" => 7.0,
        "30d" => 30.0,
        _ => return None,
    };
    Some((now_ms - days * 86_400_000.0) as i64)
}

pub fn run_elapsed(run: &AutomationRun) -> String {
    run.timing
        .as_ref()
        .map(|timing| format_duration(timing.wall_time_ms))
        .unwrap_or_else(|| "—".to_owned())
}

pub fn run_size(run: &AutomationRun) -> &str {
    run.size.as_deref().unwrap_or("—")
}

pub fn pull_request_label(run: &AutomationRun) -> String {
    run.pull_request
        .as_ref()
        .map(|pr| format!("#{}", pr.number))
        .unwrap_or_default()
}

pub fn run_changes(run: &AutomationRun) -> String {
    run.diff
        .as_ref()
        .map(|diff| diff.summary())
        .unwrap_or_else(|| "—".to_owned())
}

pub fn visible_optional_columns(query: &QueryParams) -> Vec<&'static str> {
    let hidden = query.get("hide").unwrap_or("updated,elapsed,changes");
    ["created_by", "updated", "elapsed", "size", "changes", "pr"]
        .into_iter()
        .filter(|column| !hidden.split(',').any(|value| value.trim() == *column))
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunSort {
    Status,
    Repo,
    Title,
    Workflow,
    #[default]
    Created,
    Updated,
    Elapsed,
    Size,
    Changes,
}

impl RunSort {
    pub fn from_query(value: &str) -> Self {
        match value {
            "status" => Self::Status,
            "repo" => Self::Repo,
            "title" => Self::Title,
            "workflow" => Self::Workflow,
            "created_at" => Self::Created,
            "updated_at" => Self::Updated,
            "elapsed" => Self::Elapsed,
            "size" => Self::Size,
            "changes" => Self::Changes,
            _ => Self::Created,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Repo => "repo",
            Self::Title => "title",
            Self::Workflow => "workflow",
            Self::Created => "created_at",
            Self::Updated => "updated_at",
            Self::Elapsed => "elapsed",
            Self::Size => "size",
            Self::Changes => "changes",
        }
    }

    fn compare(self, left: &AutomationRun, right: &AutomationRun) -> Ordering {
        match self {
            Self::Status => left.status().cmp(right.status()),
            Self::Repo => left.repository().cmp(&right.repository()),
            Self::Title => left.title().cmp(right.title()),
            Self::Workflow => left.workflow().cmp(right.workflow()),
            Self::Created => left
                .timestamps
                .created_at_ms()
                .cmp(&right.timestamps.created_at_ms()),
            Self::Updated => left
                .timestamps
                .last_event_at_ms()
                .cmp(&right.timestamps.last_event_at_ms()),
            Self::Elapsed => left
                .timing
                .as_ref()
                .map(|timing| timing.wall_time_ms)
                .cmp(&right.timing.as_ref().map(|timing| timing.wall_time_ms)),
            Self::Size => {
                run_size_rank(left.size.as_deref()).cmp(&run_size_rank(right.size.as_deref()))
            }
            Self::Changes => left
                .diff
                .as_ref()
                .map(|diff| diff.files_changed)
                .cmp(&right.diff.as_ref().map(|diff| diff.files_changed)),
        }
    }
}

fn run_size_rank(size: Option<&str>) -> u8 {
    match size.unwrap_or_default().to_ascii_uppercase().as_str() {
        "XS" => 1,
        "S" => 2,
        "M" => 3,
        "L" => 4,
        "XL" => 5,
        _ => 0,
    }
}

pub fn sorted_runs<'a>(
    mut runs: Vec<&'a AutomationRun>,
    sort: RunSort,
    ascending: bool,
) -> Vec<&'a AutomationRun> {
    runs.sort_by(|left, right| {
        let ordering = sort
            .compare(left, right)
            .then_with(|| left.id.cmp(&right.id));
        if ascending {
            ordering
        } else {
            ordering.reverse()
        }
    });
    runs
}

pub fn filtered_runs<'a>(
    runs: &'a [AutomationRun],
    query: &str,
    status: &str,
    repo: &str,
    created: &str,
    now_ms: f64,
) -> Vec<&'a AutomationRun> {
    let cutoff = created_cutoff_ms(created, now_ms);
    runs.iter()
        .filter(|run| {
            run.matches(query, status, repo)
                && cutoff.is_none_or(|cutoff| {
                    run.timestamps
                        .created_at_ms()
                        .is_some_and(|created| created >= cutoff)
                })
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
struct RunRouteSnapshot {
    params: QueryParams,
    page: u32,
    page_size: u32,
    sort: RunSort,
    ascending: bool,
}

impl RunRouteSnapshot {
    fn from_location(location: &str) -> Self {
        let params = QueryParams::from_location(location);
        Self {
            page: parse_page(&params.value("page")),
            page_size: parse_page_size(&params.value("size")),
            sort: RunSort::from_query(&params.value("sort")),
            ascending: params.value("direction") == "asc",
            params,
        }
    }

    fn direction(&self) -> &'static str {
        if self.ascending { "asc" } else { "desc" }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RunRequestKey {
    automation_id: String,
    page: u32,
    page_size: u32,
}

impl RunRequestKey {
    fn new(automation_id: &str, snapshot: &RunRouteSnapshot) -> Self {
        Self {
            automation_id: automation_id.to_owned(),
            page: snapshot.page,
            page_size: snapshot.page_size,
        }
    }
}

#[derive(Clone, Debug)]
struct RunRequest {
    key: RunRequestKey,
    snapshot: RunRouteSnapshot,
}

impl PartialEq for RunRequest {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

#[derive(Clone, Debug)]
struct RunData {
    key: RunRequestKey,
    generation: u64,
    page: AutomationRuns,
}

#[derive(Clone, Debug)]
struct RunError {
    key: RunRequestKey,
    generation: u64,
    error: RequestError,
}

#[derive(Clone, Debug, Default)]
struct RunResultsState {
    active_key: Option<RunRequestKey>,
    generation: u64,
    request: u64,
    data: Option<RunData>,
    error: Option<RunError>,
}

impl RunResultsState {
    fn begin_request(&mut self, key: RunRequestKey) -> (u64, u64) {
        if self.active_key.as_ref() != Some(&key) {
            self.generation = self.generation.wrapping_add(1);
            self.active_key = Some(key);
            self.data = None;
            self.error = None;
        }
        self.request = self.request.wrapping_add(1);
        (self.generation, self.request)
    }

    fn finish_request(
        &mut self,
        key: RunRequestKey,
        generation: u64,
        request: u64,
        result: Result<AutomationRuns, RequestError>,
    ) {
        if self.active_key.as_ref() != Some(&key)
            || self.generation != generation
            || self.request != request
        {
            return;
        }
        match result {
            Ok(page) => {
                self.data = Some(RunData {
                    key,
                    generation,
                    page,
                });
                self.error = None;
            }
            Err(error) => {
                self.error = Some(RunError {
                    key,
                    generation,
                    error,
                })
            }
        }
    }

    fn data(&self, key: &RunRequestKey) -> Option<&AutomationRuns> {
        self.data
            .as_ref()
            .filter(|data| &data.key == key && data.generation == self.generation)
            .map(|data| &data.page)
    }

    fn error(&self, key: &RunRequestKey) -> Option<&RequestError> {
        self.error
            .as_ref()
            .filter(|error| &error.key == key && error.generation == self.generation)
            .map(|error| &error.error)
    }
}

#[derive(Clone, Copy)]
struct RunResults {
    refresh: Signal<u32>,
    state: Signal<RunResultsState>,
    request: Memo<RunRequest>,
}

fn use_run_results(
    project_id: String,
    automation_id: String,
    router: dioxus::router::RouterContext,
) -> RunResults {
    let mut refresh = use_signal(|| 0_u32);
    let request = use_memo(move || {
        let snapshot = RunRouteSnapshot::from_location(&router.full_route_string());
        RunRequest {
            key: RunRequestKey::new(&automation_id, &snapshot),
            snapshot,
        }
    });
    let mut state = use_signal(RunResultsState::default);
    let results_project_id = project_id.clone();
    let _resource = use_resource(move || {
        let project_id = results_project_id.clone();
        async move {
            refresh();
            let request = request();
            let key = request.key.clone();
            let snapshot = request.snapshot;
            let (generation, sequence) = state.write().begin_request(key.clone());
            let offset = snapshot
                .page
                .saturating_sub(1)
                .saturating_mul(snapshot.page_size);
            let result = api::automation_runs(&project_id, &key.automation_id, snapshot.page_size, offset)
                .await;
            state.write().finish_request(key, generation, sequence, result);
        }
    });
    RunResults {
        refresh,
        state,
        request,
    }
}

#[component]
pub fn AutomationDetailScreen(project_id: String, id: String) -> Element {
    let router = dioxus::router::use_router();
    let location = router.full_route_string();
    let snapshot = RunRouteSnapshot::from_location(&location);
    let search = snapshot.params.value("search");
    let status = snapshot.params.value("status");
    let repo = snapshot.params.value("repo");
    let created = snapshot.params.value("created");
    let mut refresh = use_signal(|| 0_u32);
    let mut running = use_signal(|| false);
    let mut toast = use_signal(|| None::<(String, bool)>);
    let automation_id = id.clone();
    let automation_project_id = project_id.clone();
    let run_project_id = project_id.clone();
    let automation = use_resource(move || {
        let id = automation_id.clone();
        let project_id = automation_project_id.clone();
        async move {
            refresh();
            api::automation(&project_id, &id).await
        }
    });
    let run_results = use_run_results(project_id.clone(), id.clone(), router);
    let mut run_refresh = run_results.refresh;
    let current = automation.read().as_ref().cloned();
    let run_key = RunRequestKey::new(&id, &snapshot);
    let run_state = run_results.state;
    let run_page = run_state.read().data(&run_key).cloned();
    let run_error = run_state.read().error(&run_key).cloned();
    let repositories: std::collections::BTreeSet<String> = run_page.as_ref()
        .into_iter().flat_map(|page| page.data.iter())
        .map(|run| run.repository())
        .filter(|repo| !repo.is_empty() && repo != "unknown").collect();
    let path = automations_path(&project_id);
    let detail_path = current
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|record| format!("{path}/{}", api::encode(&record.id)))
        .unwrap_or_else(|| path.clone());
    let search_path = detail_path.clone();
    let status_path = detail_path.clone();
    let repo_path = detail_path.clone();
    let created_path = detail_path.clone();
    let search_params = snapshot.params.clone();
    let status_params = snapshot.params.clone();
    let repo_params = snapshot.params.clone();
    let created_params = snapshot.params.clone();

    rsx! {
        main { class: "automations-page", "data-testid": "automation-detail-screen",
            if let Some(Err(cause)) = &current {
                if let Some(element) = access_error(cause) {
                    {element}
                } else {
                    ErrorState { title: "Couldn't load this automation".to_owned(), message: "It may have been deleted, or the server returned an error.".to_owned(), on_retry: move |_| *refresh.write() = refresh().wrapping_add(1) }
                }
            } else if current.is_none() {
                Loading { message: "Loading automation…".to_owned() }
            } else if let Some(Ok(record)) = &current {
                AutomationHeader {
                    project_id: project_id.clone(),
                    automation: record.clone(),
                    running: running(),
                    on_run: move |automation: Automation| {
                        running.set(true);
                        let name = automation.name.clone();
                        let run_project = run_project_id.clone();
                        spawn(async move {
                            match api::create_automation_run(&run_project, &automation.id).await {
                                Ok(run_id) => {
                                    toast.set(Some((format!("Started run for “{name}”."), false)));
                                    navigate(super::common_ui::run_path(&run_project, &run_id));
                                }
                                Err(cause) => toast.set(Some((request_error(&cause, "Couldn't start a run. Please try again."), true))),
                            }
                            running.set(false);
                        });
                    },
                }
                section { class: "automations-runs",
                    h2 { "Runs" }
                    form { class: "automations-filters", onsubmit: |event| event.prevent_default(),
                        label { r#for: "run-search", "Search runs" }
                        input { id: "run-search", r#type: "search", placeholder: "Search runs…", value: "{search}",
                            oninput: move |event| replace_query(search_path.clone(), &search_params, &[("search", Some(event.value())), ("page", None)]) }
                        label { r#for: "run-status", "Status" }
                        select { id: "run-status", value: "{status}", onchange: move |event| replace_query(status_path.clone(), &status_params, &[("status", Some(event.value())), ("page", None)]),
                            option { value: "", selected: status.is_empty(), "All statuses" }
                            for value in ["pending", "runnable", "starting", "running", "succeeded", "failed", "terminated", "archived"] {
                                option { value: "{value}", selected: status == value, "{value}" }
                            }
                        }
                        label { r#for: "run-repo", "Repo" }
                        select { id: "run-repo", value: "{repo}", onchange: move |event| replace_query(repo_path.clone(), &repo_params, &[("repo", Some(event.value())), ("page", None)]),
                            option { value: "", selected: repo.is_empty(), "All repos" }
                            for repository in repositories.iter() {
                                option { value: "{repository}", selected: repo == repository.as_str(), "{repository}" }
                            }
                        }
                        label { r#for: "run-created", "Time" }
                        select { id: "run-created", value: "{created}", onchange: move |event| replace_query(created_path.clone(), &created_params, &[("created", Some(event.value())), ("page", None)]),
                            option { value: "", selected: created.is_empty(), "All time" }
                            option { value: "today", selected: created == "today", "Today" }
                            option { value: "1h", selected: created == "1h", "Last hour" }
                            option { value: "1d", selected: created == "1d", "Last day" }
                            option { value: "7d", selected: created == "7d", "Last 7 days" }
                            option { value: "30d", selected: created == "30d", "Last 30 days" }
                        }
                        button { r#type: "button", aria_label: "Refresh runs", title: "Refresh", onclick: move |_| *run_refresh.write() = run_refresh().wrapping_add(1), "Refresh" }
                    }
                    if let Some(cause) = &run_error {
                        if let Some(element) = access_error(cause) {
                            {element}
                        } else {
                            ErrorState { title: "Couldn't load runs".to_owned(), message: format!("Server returned {}.", cause.status.map(|status| status.to_string()).unwrap_or_else(|| "an error".to_owned())), on_retry: move |_| *run_refresh.write() = run_refresh().wrapping_add(1) }
                        }
                    }
                    if let Some(run_page) = run_page {
                        RunsTable {
                            project_id: project_id.clone(),
                            automation_id: record.id.clone(),
                            runs: run_page.data,
                            snapshot: snapshot.clone(),
                            has_more: run_page.has_more,
                        }
                    } else if run_error.is_none() {
                        Loading { message: "Loading runs…".to_owned() }
                    }
                }
            }
            if let Some((message, error)) = toast() {
                Toast { message, error, on_dismiss: move |_| toast.set(None) }
            }
        }
    }
}

#[component]
fn AutomationHeader(
    project_id: String,
    automation: Automation,
    running: bool,
    on_run: EventHandler<Automation>,
) -> Element {
    let path = automations_path(&project_id);
    let detail = format!("{path}/{}", api::encode(&automation.id));
    let target = automation.target.git();
    let disabled = super::common_ui::automation_run_disabled(&automation);
    let run_automation = automation.clone();
    rsx! {
        header {
            nav { aria_label: "Breadcrumb", Link { to: NavigationTarget::Internal(path.clone()), "Automations" } " › {automation.name}" }
            div { class: "automations-detail-heading",
                h1 { "{automation.name}" }
                code { "{automation.id}" }
                Link { to: NavigationTarget::Internal(format!("{detail}/edit")), "Edit" }
                if automation.schedules().next().is_none() {
                    button { r#type: "button", disabled: running || disabled.is_some(), title: disabled.unwrap_or("Run automation"), onclick: move |_| on_run.call(run_automation.clone()),
                        if running { "Starting…" } else { "Run" } }
                }
            }
            div { class: "automations-chips",
                span {
                    "Run target · {automation.repository()}"
                    if let Some(target) = &target {
                        " · {target.branch}"
                        if let Some(tag) = &target.tag { " · {tag}" }
                        if let Some(sha) = &target.sha { " · {sha:.8}" }
                    }
                }
                span { "Workflow · {automation.workflow} · {automation.source_summary()}" }
                span { if let Some(environment) = &automation.environment_id { "{environment}" } else { "Environment required" } }
                for schedule in automation.schedules() {
                    if let Some((id, enabled, expression)) = schedule.schedule() {
                        span { "{id} · {expression}" if !enabled { " · Paused" } }
                    }
                }
            }
            if let Some(description) = &automation.description {
                p { "{description}" }
            }
            if let Some(error) = &automation.last_error {
                p { role: "alert", "Last scheduled run failed: {error}" }
            }
        }
    }
}

#[component]
fn RunsTable(
    project_id: String,
    automation_id: String,
    runs: Vec<AutomationRun>,
    snapshot: RunRouteSnapshot,
    has_more: bool,
) -> Element {
    let detail = format!(
        "{}/{}",
        automations_path(&project_id),
        api::encode(&automation_id)
    );
    let filtered = filtered_runs(
        &runs,
        &snapshot.params.value("search"),
        &snapshot.params.value("status"),
        &snapshot.params.value("repo"),
        &snapshot.params.value("created"),
        js_sys::Date::now(),
    );
    let rows = sorted_runs(filtered, snapshot.sort, snapshot.ascending);
    let match_count = rows.len();
    let columns = visible_optional_columns(&snapshot.params);
    let page = snapshot.page;
    let page_size = snapshot.page_size;
    let sort = snapshot.sort.key();
    let direction = snapshot.direction();
    rsx! {
        div { class: "automations-table-scroll",
            table { class: "automations-table",
                thead { tr {
                    RunSortHeader { label: "Status".to_owned(), sort_key: RunSort::Status, snapshot: snapshot.clone(), path: detail.clone() }
                    if columns.contains(&"created_by") { th { scope: "col", "By" } }
                    RunSortHeader { label: "Repo".to_owned(), sort_key: RunSort::Repo, snapshot: snapshot.clone(), path: detail.clone() }
                    RunSortHeader { label: "Title".to_owned(), sort_key: RunSort::Title, snapshot: snapshot.clone(), path: detail.clone() }
                    if columns.contains(&"workflow") { RunSortHeader { label: "Workflow".to_owned(), sort_key: RunSort::Workflow, snapshot: snapshot.clone(), path: detail.clone() } }
                    RunSortHeader { label: "Created".to_owned(), sort_key: RunSort::Created, snapshot: snapshot.clone(), path: detail.clone() }
                    if columns.contains(&"updated") { RunSortHeader { label: "Updated".to_owned(), sort_key: RunSort::Updated, snapshot: snapshot.clone(), path: detail.clone() } }
                    if columns.contains(&"elapsed") { RunSortHeader { label: "Elapsed".to_owned(), sort_key: RunSort::Elapsed, snapshot: snapshot.clone(), path: detail.clone() } }
                    if columns.contains(&"size") { RunSortHeader { label: "Size".to_owned(), sort_key: RunSort::Size, snapshot: snapshot.clone(), path: detail.clone() } }
                    if columns.contains(&"changes") { RunSortHeader { label: "Changes".to_owned(), sort_key: RunSort::Changes, snapshot: snapshot.clone(), path: detail.clone() } }
                    if columns.contains(&"pr") { th { scope: "col", "PR" } }
                    th { "Actions" }
                } }
                tbody {
                    for run in rows {
                        tr { key: "{run.id}",
                            td { "{run.status()}" }
                            if columns.contains(&"created_by") { td { "—" } }
                            td { "{run.repository_label()}" }
                            td { Link { to: NavigationTarget::Internal(super::common_ui::run_path(&project_id, &run.id)), "{run.title()}" } }
                            if columns.contains(&"workflow") { td { "{run.workflow()}" } }
                            td { "{super::schedules::optional_timestamp(run.timestamps.created_at_ms())}" }
                            if columns.contains(&"updated") { td { "{super::schedules::optional_timestamp(run.timestamps.last_event_at_ms())}" } }
                            if columns.contains(&"elapsed") { td { "{run_elapsed(run)}" } }
                            if columns.contains(&"size") { td { "{run_size(run)}" } }
                            if columns.contains(&"changes") { td { "{run_changes(run)}" } }
                            if columns.contains(&"pr") { td { if let Some(pr) = &run.pull_request { a { href: "{pr.html_url}", "{pull_request_label(run)}" } } else { "—" } } }
                            td { Link { to: NavigationTarget::Internal(super::common_ui::run_path(&project_id, &run.id)), "Open" } }
                        }
                    }
                }
            }
        }
        if runs.is_empty() {
            div { class: "automations-empty", h3 { "No runs yet" } p { "When this automation runs, the runs will appear here." } }
        } else if match_count == 0 {
            p { class: "automations-empty", "No matching runs" }
        }
        if page > 1 || has_more {
            nav { aria_label: "Runs pages",
                if page > 1 { Link { to: NavigationTarget::Internal(super::common::with_query(&detail, &snapshot.params.update(&[("page", Some((page - 1).to_string()))]))), "Previous" } }
                span { "Page {page}" }
                if has_more { Link { to: NavigationTarget::Internal(super::common::with_query(&detail, &snapshot.params.update(&[("page", Some((page + 1).to_string()))]))), "Next" } }
            }
        }
        span { class: "automations-sort-state", "data-sort": "{sort}", "data-direction": "{direction}", "data-page-size": "{page_size}" }
    }
}

#[component]
fn RunSortHeader(
    label: String,
    sort_key: RunSort,
    snapshot: RunRouteSnapshot,
    path: String,
) -> Element {
    let selected = snapshot.sort == sort_key;
    let next_ascending = if selected { !snapshot.ascending } else { false };
    let destination = super::common::with_query(
        &path,
        &snapshot.params.update(&[
            ("sort", Some(sort_key.key().to_owned())),
            (
                "direction",
                Some(if next_ascending { "asc" } else { "desc" }.to_owned()),
            ),
            ("page", None),
        ]),
    );
    let state = if selected && snapshot.ascending {
        "ascending"
    } else if selected {
        "descending"
    } else {
        "none"
    };
    let next_direction = if next_ascending {
        "ascending"
    } else {
        "descending"
    };
    let aria_label = format!("{label}, {state}, sort {next_direction}");
    rsx! {
        th { scope: "col", aria_sort: state,
            Link { to: NavigationTarget::Internal(destination), aria_label: "{aria_label}", "{label}" }
        }
    }
}

pub fn format_duration(milliseconds: i64) -> String {
    if milliseconds <= 0 {
        return "—".to_owned();
    }
    if milliseconds < 1_000 {
        return format!("{milliseconds}ms");
    }
    if milliseconds < 60_000 {
        return format!("{:.1}s", milliseconds as f64 / 1_000.0);
    }
    let minutes = milliseconds / 60_000;
    let seconds = (milliseconds % 60_000) / 1_000;
    if minutes >= 60 {
        format!("{}h {}m", minutes / 60, minutes % 60)
    } else {
        format!("{minutes}m {seconds}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_match_upstream_defaults_and_bounds() {
        assert_eq!(parse_page("0"), 1);
        assert_eq!(parse_page("2"), 2);
        assert_eq!(parse_page_size("11"), 25);
        assert_eq!(parse_page_size("100"), 100);
        assert_eq!(format_duration(1_200), "1.2s");
        assert_eq!(format_duration(90_000), "1m 30s");
    }

    #[test]
    fn url_sort_direction_and_page_control_rendered_rows() {
        let runs: Vec<AutomationRun> = ["c", "a", "b"]
            .into_iter()
            .map(|id| {
                serde_json::from_value(serde_json::json!({
                    "id": id,
                    "title": id,
                    "lifecycle": {"status": {"kind": id}, "archived": false},
                    "timestamps": {"created_at": "2027-01-01T00:00:00Z"},
                    "workflow": {"name": "Patch"}
                }))
                .unwrap()
            })
            .collect();
        let filtered = filtered_runs(&runs, "", "", "", "", 0.0);
        let sorted = sorted_runs(filtered, RunSort::Status, true);
        assert_eq!(
            sorted.iter().map(|run| run.id.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert_eq!(RunSort::from_query("status").key(), "status");
        assert_eq!(RunSort::from_query("created_at").key(), "created_at");
        assert_eq!(RunSort::from_query("unknown"), RunSort::Created);
    }

    #[test]
    fn size_sort_uses_run_size_rank() {
        let runs: Vec<AutomationRun> = ["XL", "M", "XS"]
            .into_iter()
            .map(|size| {
                serde_json::from_value(serde_json::json!({
                    "id": size,
                    "size": size,
                    "lifecycle": {"status": {"kind": "succeeded"}, "archived": false},
                    "timestamps": {"created_at": "2027-01-01T00:00:00Z"},
                    "workflow": {"name": "Patch"}
                }))
                .unwrap()
            })
            .collect();
        let sorted = sorted_runs(runs.iter().collect(), RunSort::Size, true);
        assert_eq!(
            sorted.iter().map(|run| run.id.as_str()).collect::<Vec<_>>(),
            ["XS", "M", "XL"]
        );
    }

    #[test]
    fn default_hidden_columns_and_explicit_empty_differ() {
        let absent = QueryParams::default();
        let shown = QueryParams::parse("hide=");
        assert!(!visible_optional_columns(&absent).contains(&"updated"));
        assert!(visible_optional_columns(&shown).contains(&"updated"));
    }
}
