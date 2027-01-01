use dioxus::prelude::*;

use super::api::{self, Automation, AutomationRun};
use super::common::QueryParams;
use super::common_ui::{ErrorState, Loading, Toast, access_error, automations_path, navigate, replace_query, request_error};

pub fn parse_page(raw: &str) -> u32 {
    raw.parse::<u32>().ok().filter(|page| *page > 0).unwrap_or(1)
}

pub fn parse_page_size(raw: &str) -> u32 {
    raw.parse::<u32>().ok().filter(|size| [10, 25, 50, 100].contains(size)).unwrap_or(25)
}

pub fn created_cutoff_ms(filter: &str, now_ms: f64) -> Option<i64> {
    let days = match filter {
        "today" => {
            let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(now_ms));
            date.set_hours(0);
            return date.get_time().is_finite().then_some(date.get_time() as i64);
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
    run.timing.as_ref().map(|timing| format_duration(timing.wall_time_ms)).unwrap_or_else(|| "—".to_owned())
}

pub fn run_size(run: &AutomationRun) -> &str {
    run.size.as_deref().unwrap_or("—")
}

pub fn pull_request_label(run: &AutomationRun) -> String {
    run.pull_request.as_ref().map(|pr| format!("#{}", pr.number)).unwrap_or_default()
}

pub fn run_changes(run: &AutomationRun) -> String {
    run.diff.as_ref().map(|diff| diff.summary()).unwrap_or_else(|| "—".to_owned())
}

pub fn visible_optional_columns(query: &QueryParams) -> Vec<&'static str> {
    let hidden = query.get("hide").unwrap_or("updated,elapsed,changes");
    ["created_by", "updated", "elapsed", "size", "changes", "pr"]
        .into_iter().filter(|column| !hidden.split(',').any(|value| value.trim() == *column)).collect()
}

pub fn filtered_runs<'a>(runs: &'a [AutomationRun], query: &str, status: &str, repo: &str, created: &str, now_ms: f64) -> Vec<&'a AutomationRun> {
    let cutoff = created_cutoff_ms(created, now_ms);
    runs.iter().filter(|run| {
        run.matches(query, status, repo) && cutoff.is_none_or(|cutoff| run.timestamps.created_at_ms().is_some_and(|created| created >= cutoff))
    }).collect()
}

#[component]
pub fn AutomationDetailScreen(project_id: String, id: String) -> Element {
    let params = super::common_ui::current_query();
    let search = params.value("search");
    let status = params.value("status");
    let repo = params.value("repo");
    let created = params.value("created");
    let sort = params.value("sort");
    let direction = params.value("direction");
    let page = parse_page(&params.value("page"));
    let page_size = parse_page_size(&params.value("size"));
    let mut refresh = use_signal(|| 0_u32);
    let mut running = use_signal(|| false);
    let mut toast = use_signal(|| None::<(String, bool)>);
    let automation_id = id.clone();
    let automation = use_resource(move || {
        let id = automation_id.clone();
        async move {
            refresh();
            api::automation(&id).await
        }
    });
    let mut run_refresh = use_signal(|| 0_u32);
    let runs = use_resource(move || {
        let id = id.clone();
        async move {
            run_refresh();
            api::automation_runs(&id, page_size, (page - 1).saturating_mul(page_size)).await
        }
    });
    let current = automation.read().as_ref().cloned();
    let run_data = runs.read().as_ref().map(|result| result.as_ref().map(|page| (page.data.clone(), page.has_more)).map_err(Clone::clone));
    let path = automations_path(&project_id);
    let detail_path = current.as_ref().and_then(|result| result.as_ref().ok()).map(|record| format!("{path}/{}", api::encode(&record.id))).unwrap_or_else(|| path.clone());
    let search_path = detail_path.clone();
    let status_path = detail_path.clone();
    let repo_path = detail_path.clone();
    let created_path = detail_path.clone();

    rsx! {
        main { class: "s8-page", "data-testid": "automation-detail-screen",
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
                        spawn(async move {
                            match api::create_automation_run(&automation.id).await {
                                Ok(run_id) => {
                                    toast.set(Some((format!("Started run for “{name}”."), false)));
                                    navigate(super::common_ui::run_path(&run_id));
                                }
                                Err(cause) => toast.set(Some((request_error(&cause, "Couldn't start a run. Please try again."), true))),
                            }
                            running.set(false);
                        });
                    },
                }
                section { class: "s8-runs",
                    h2 { "Runs" }
                    form { class: "s8-filters", onsubmit: |event| event.prevent_default(),
                        label { r#for: "run-search", "Search runs" }
                        input { id: "run-search", r#type: "search", placeholder: "Search runs…", value: "{search}",
                            oninput: move |event| replace_query(search_path.clone(), &super::common_ui::current_query(), &[("search", Some(event.value())), ("page", None)]) }
                        label { r#for: "run-status", "Status" }
                        select { id: "run-status", value: "{status}", onchange: move |event| replace_query(status_path.clone(), &super::common_ui::current_query(), &[("status", Some(event.value())), ("page", None)]),
                            option { value: "", "All statuses" }
                            for value in ["pending", "runnable", "starting", "running", "succeeded", "failed", "terminated", "archived"] {
                                option { value: "{value}", "{value}" }
                            }
                        }
                        label { r#for: "run-repo", "Repo" }
                        select { id: "run-repo", value: "{repo}", onchange: move |event| replace_query(repo_path.clone(), &super::common_ui::current_query(), &[("repo", Some(event.value())), ("page", None)]),
                            option { value: "", "All repos" }
                        }
                        label { r#for: "run-created", "Time" }
                        select { id: "run-created", value: "{created}", onchange: move |event| replace_query(created_path.clone(), &super::common_ui::current_query(), &[("created", Some(event.value())), ("page", None)]),
                            option { value: "", "All time" }
                            option { value: "today", "Today" }
                            option { value: "1h", "Last hour" }
                            option { value: "1d", "Last day" }
                            option { value: "7d", "Last 7 days" }
                            option { value: "30d", "Last 30 days" }
                        }
                        button { r#type: "button", aria_label: "Refresh runs", title: "Refresh", onclick: move |_| *run_refresh.write() = run_refresh().wrapping_add(1), "Refresh" }
                    }
                    if let Some(cause) = run_data.as_ref().and_then(|result| result.as_ref().err()) {
                        if let Some(element) = access_error(cause) {
                            {element}
                        } else {
                            ErrorState { title: "Couldn't load runs".to_owned(), message: format!("Server returned {}.", cause.status.map(|status| status.to_string()).unwrap_or_else(|| "an error".to_owned())), on_retry: move |_| *run_refresh.write() = run_refresh().wrapping_add(1) }
                        }
                    } else if run_data.is_none() {
                        Loading { message: "Loading runs…".to_owned() }
                    } else {
                        RunsTable {
                            project_id: project_id.clone(),
                            automation_id: record.id.clone(),
                            runs: run_data.as_ref().and_then(|result| result.as_ref().ok()).map(|(runs, _)| runs.clone()).unwrap_or_default(),
                            query: search.clone(),
                            status: status.clone(),
                            repo: repo.clone(),
                            created: created.clone(),
                            sort,
                            direction,
                            page,
                            page_size,
                            has_more: run_data.as_ref().and_then(|result| result.as_ref().ok()).is_some_and(|(_, has_more)| *has_more),
                        }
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
fn AutomationHeader(project_id: String, automation: Automation, running: bool, on_run: EventHandler<Automation>) -> Element {
    let path = automations_path(&project_id);
    let detail = format!("{path}/{}", api::encode(&automation.id));
    let target = automation.target.git();
    let disabled = super::common_ui::automation_run_disabled(&automation);
    rsx! {
        header {
            nav { aria_label: "Breadcrumb", a { href: "{path}", "Automations" } " › {automation.name}" }
            div { class: "s8-detail-heading",
                h1 { "{automation.name}" }
                code { "{automation.id}" }
                a { href: "{detail}/edit", "Edit" }
                button { r#type: "button", disabled: running || disabled.is_some(), title: disabled.unwrap_or("Run automation"), onclick: move |_| on_run.call(automation.clone()),
                    if running { "Starting…" } else { "Run" } }
            }
            div { class: "s8-chips",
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
    query: String,
    status: String,
    repo: String,
    created: String,
    sort: String,
    direction: String,
    page: u32,
    page_size: u32,
    has_more: bool,
) -> Element {
    let params = super::common_ui::current_query();
    let detail = format!("{}/{}", automations_path(&project_id), api::encode(&automation_id));
    let rows = filtered_runs(&runs, &query, &status, &repo, &created, js_sys::Date::now());
    let columns = visible_optional_columns(&params);
    rsx! {
        div { class: "s8-table-scroll",
            table { class: "s8-table",
                thead { tr {
                    th { scope: "col", "Status" }
                    if columns.contains(&"created_by") { th { "By" } }
                    th { "Repo" }
                    th { "Title" }
                    if columns.contains(&"workflow") { th { "Workflow" } }
                    th { "Created" }
                    if columns.contains(&"updated") { th { "Updated" } }
                    if columns.contains(&"elapsed") { th { "Elapsed" } }
                    if columns.contains(&"size") { th { "Size" } }
                    if columns.contains(&"changes") { th { "Changes" } }
                    if columns.contains(&"pr") { th { "PR" } }
                    th { "Actions" }
                } }
                tbody {
                    for run in rows {
                        tr { key: "{run.id}",
                            td { "{run.status()}" }
                            if columns.contains(&"created_by") { td { "—" } }
                            td { "{run.repository()}" }
                            td { a { href: super::common_ui::run_path(&run.id), "{run.title()}" } }
                            if columns.contains(&"workflow") { td { "{run.workflow()}" } }
                            td { "{super::common::format_timestamp(run.timestamps.created_at_ms().unwrap_or_default())}" }
                            if columns.contains(&"updated") { td { "{super::common::format_timestamp(run.timestamps.last_event_at_ms().unwrap_or_default())}" } }
                            if columns.contains(&"elapsed") { td { "{run_elapsed(run)}" } }
                            if columns.contains(&"size") { td { "{run_size(run)}" } }
                            if columns.contains(&"changes") { td { "{run_changes(run)}" } }
                            if columns.contains(&"pr") { td { if let Some(pr) = &run.pull_request { a { href: "{pr.html_url}", "{pull_request_label(run)}" } } else { "—" } } }
                            td { a { href: super::common_ui::run_path(&run.id), "Open" } }
                        }
                    }
                }
            }
        }
        if runs.is_empty() {
            div { class: "s8-empty", h3 { "No runs yet" } p { "When this automation runs, the runs will appear here." } }
        } else if filtered_runs(&runs, &query, &status, &repo, &created, js_sys::Date::now()).is_empty() {
            p { class: "s8-empty", "No matching runs" }
        }
        if page > 1 || has_more {
            nav { aria_label: "Runs pages",
                if page > 1 { a { href: super::common::with_query(&detail, &params.update(&[("page", Some((page - 1).to_string()))])), "Previous" } }
                span { "Page {page}" }
                if has_more { a { href: super::common::with_query(&detail, &params.update(&[("page", Some((page + 1).to_string()))])), "Next" } }
            }
        }
        span { class: "s8-sort-state", "data-sort": "{sort}", "data-direction": "{direction}", "data-page-size": "{page_size}" }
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
    fn default_hidden_columns_and_explicit_empty_differ() {
        let absent = QueryParams::default();
        let shown = QueryParams::parse("hide=");
        assert!(!visible_optional_columns(&absent).contains(&"updated"));
        assert!(visible_optional_columns(&shown).contains(&"updated"));
    }
}
