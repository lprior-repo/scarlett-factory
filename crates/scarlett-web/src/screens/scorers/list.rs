use dioxus::prelude::*;
use wasm_bindgen::JsCast;

use super::api;
use super::common::{
    Direction, EmptyFilters, Notice, PageTitle, ResourceError, ScorerSort, focus, next_scorer_sort,
    scorer_name, sort_label, take_flash, visible_scorers,
};
use super::{
    EMPTY_NO_SCORERS, EMPTY_NO_SCORERS_HINT, SCORERS_DOCUMENTATION_URL, SHORTCUT_CREATE_KEY,
    ScorersRoutes, TITLE_SCORERS,
};

fn list_url(
    routes: &ScorersRoutes,
    query: &str,
    source: &str,
    sort: Option<ScorerSort>,
    direction: Direction,
) -> String {
    format!(
        "{}{}",
        routes.list(),
        api::query(&[
            ("q", query.to_owned()),
            (
                "source",
                (source != "all")
                    .then(|| source.to_owned())
                    .unwrap_or_default()
            ),
            (
                "sort",
                sort.map(|sort| sort.as_str().to_owned())
                    .unwrap_or_default(),
            ),
            (
                "dir",
                sort.map(|_| direction.as_str().to_owned())
                    .unwrap_or_default(),
            ),
        ])
    )
}

fn typing_target(event: &Event<KeyboardData>) -> bool {
    event
        .data()
        .downcast::<web_sys::KeyboardEvent>()
        .and_then(|event| event.target())
        .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
        .is_some_and(|element| {
            matches!(
                element.tag_name().to_ascii_lowercase().as_str(),
                "input" | "textarea" | "select"
            ) || element.get_attribute("contenteditable").as_deref() == Some("true")
        })
}

#[component]
pub fn ScorersListPage(
    project_id: String,
    #[props(default)] q: Option<String>,
    #[props(default)] source: Option<String>,
    #[props(default)] sort: Option<String>,
    #[props(default)] dir: Option<String>,
) -> Element {
    let key = api::encode(&project_id);
    rsx! { ScorersListContent { key: "{key}", project_id, q, source, sort, dir } }
}

#[component]
fn ScorersListContent(
    project_id: String,
    #[props(default)] q: Option<String>,
    #[props(default)] source: Option<String>,
    #[props(default)] sort: Option<String>,
    #[props(default)] dir: Option<String>,
) -> Element {
    let routes = ScorersRoutes::new(project_id);
    let load_project_id = routes.project_id.clone();
    let query = q.unwrap_or_default();
    let filter_routes = routes.clone();
    let source = source
        .filter(|source| matches!(source.as_str(), "code" | "stored" | "fs"))
        .unwrap_or_else(|| "all".to_owned());
    let filter_source = source.clone();
    let sort = ScorerSort::parse_option(sort.as_deref());
    let direction = if dir.as_deref() == Some("desc") {
        Direction::Desc
    } else {
        Direction::Asc
    };
    let navigator = use_navigator();
    let mut scorer_reload = use_signal(|| 0_u64);
    let mut package_reload = use_signal(|| 0_u64);
    let scorers = use_resource(move || {
        let load_project_id = load_project_id.clone();
        let _ = scorer_reload();
        async move { api::list_scorers(&load_project_id).await }
    });
    let packages = use_resource(move || {
        let _ = package_reload();
        async move { api::system_packages().await }
    });
    let mut active_row = use_signal(|| 0_usize);
    let create_path = routes.create();
    let create_shortcut = create_path.clone();
    let packages_enabled = packages
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .is_some_and(|packages| packages.cms_enabled);
    let rows = scorers
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|scorers| visible_scorers(scorers, &query, &source, sort, direction))
        .unwrap_or_default();
    let row_count = rows.len();
    let has_filters = !query.is_empty() || source != "all";
    let clear = {
        let navigator = navigator.clone();
        let routes = routes.clone();
        move || {
            active_row.set(0);
            navigator.replace(list_url(&routes, "", "all", sort, direction));
        }
    };
    let mut clear_button = clear.clone();
    let clear_empty = clear.clone();
    rsx! {
        main {
            class: "scorers-page",
            onkeydown: move |event: Event<KeyboardData>| {
                if packages_enabled
                    && event.key().to_string().eq_ignore_ascii_case(SHORTCUT_CREATE_KEY)
                    && !typing_target(&event)
                    && !event.modifiers().ctrl()
                    && !event.modifiers().meta()
                    && !event.modifiers().alt()
                {
                    event.prevent_default();
                    navigator.push(create_shortcut.clone());
                    return;
                }
                if typing_target(&event) || row_count == 0 {
                    return;
                }
                let current = active_row();
                let next = match event.key() {
                    Key::ArrowDown => Some((current + 1).min(row_count - 1)),
                    Key::ArrowUp => Some(current.saturating_sub(1)),
                    Key::Home => Some(0),
                    Key::End => Some(row_count - 1),
                    Key::PageDown => Some((current + 10).min(row_count - 1)),
                    Key::PageUp => Some(current.saturating_sub(10)),
                    _ => None,
                };
                if let Some(next) = next {
                    event.prevent_default();
                    active_row.set(next);
                    focus(&format!("scorers-scorer-row-{next}"));
                }
            },
            if let Some(message) = take_flash() {
                Notice { message }
            }
            div { class: "scorers-header",
                PageTitle { id: "scorers-title", title: TITLE_SCORERS.to_owned() }
                if packages_enabled {
                    Link {
                        class: "scorers-button scorers-primary",
                        to: routes.create(),
                        title: "Create a scorer",
                        aria_label: "New scorer",
                        "New scorer"
                    }
                }
            }
            nav { class: "scorers-breadcrumbs", aria_label: "Breadcrumb", Link { to: routes.list(), "Scorers" } }
            p { class: "scorers-muted", "Filters and ordering are applied client-side to the loaded scorer list; the server does not paginate this view." }
            if let Some(Err(error)) = packages.read().as_ref() {
                div {
                    Notice { message: format!("Failed to check scorer creation availability: {error}"), error: true }
                    button { r#type: "button", onclick: move |_| package_reload += 1, "Retry" }
                }
            }
            section { class: "scorers-toolbar", aria_label: "Scorer filters",
                label { r#for: "scorers-search", "Search scorers" }
                input {
                    id: "scorers-search",
                    r#type: "search",
                    placeholder: "Search by scorer name, ID or description",
                    value: query.clone(),
                    oninput: move |event| {
                        active_row.set(0);
                        navigator.replace(list_url(&filter_routes, &event.value(), &filter_source, sort, direction));
                    }
                }
                label { r#for: "scorers-source", "Source" }
                select {
                    id: "scorers-source",
                    aria_label: "Source",
                    value: source.clone(),
                    onchange: {
                        let navigator = navigator.clone();
                        let routes = routes.clone();
                        let query = query.clone();
                        move |event| {
                            active_row.set(0);
                            navigator.replace(list_url(&routes, &query, &event.value(), sort, direction));
                        }
                    },
                    option { value: "all", "All sources" }
                    option { value: "code", "Code" }
                    option { value: "stored", "Stored" }
                    option { value: "fs", "Filesystem" }
                }
                if has_filters {
                    button { r#type: "button", aria_label: "Clear filters", title: "Clear filters", onclick: move |_| clear_button(), "Clear filters" }
                }
            }
            match &*scorers.read() {
                None => rsx! { ScorersSkeleton {} },
                Some(Err(error)) => rsx! { ResourceError { error: error.clone(), resource: "scorers", onretry: move |_| scorer_reload += 1 } },
                Some(Ok(scorers)) if scorers.is_empty() => rsx! {
                    section { class: "scorers-state",
                        h2 { "{EMPTY_NO_SCORERS}" }
                        p { "{EMPTY_NO_SCORERS_HINT}" }
                        if let Some(href) = crate::external_links::configured_https(SCORERS_DOCUMENTATION_URL) {
                            a { href, target: "_blank", rel: "noopener noreferrer", "Scorers documentation" }
                        }
                    }
                },
                Some(Ok(_)) if rows.is_empty() => rsx! { EmptyFilters { onclear: clear_empty } },
                Some(Ok(_)) => rsx! { ScorerTable { rows, sort, direction, routes: routes.clone(), active_row, query: query.clone(), source: source.clone() } },
            }
        }
    }
}

#[component]
fn ScorersSkeleton() -> Element {
    rsx! {
        div { class: "scorers-table scorers-skeleton", role: "status", aria_label: "Loading scorers",
            span { "Loading scorers…" }
            span { "Loading scorers…" }
            span { "Loading scorers…" }
        }
    }
}

#[component]
fn ScorerTable(
    rows: Vec<(String, super::models::ScorerEntry)>,
    sort: Option<ScorerSort>,
    direction: Direction,
    routes: ScorersRoutes,
    active_row: Signal<usize>,
    query: String,
    source: String,
) -> Element {
    let navigator = use_navigator();
    rsx! {
        div { class: "scorers-table-scroll",
            div { class: "scorers-table scorers-scorer-table", role: "table", aria_label: "Scorers",
                div { class: "scorers-table-row scorers-table-head", role: "row",
                    SortButton { label: "Name", column: ScorerSort::Name, sort, direction, routes: routes.clone(), query: query.clone(), source: source.clone() }
                    span { role: "columnheader", "Description" }
                    SortButton { label: "Source", column: ScorerSort::Source, sort, direction, routes: routes.clone(), query: query.clone(), source: source.clone() }
                    SortButton { label: "Agents", column: ScorerSort::Agents, sort, direction, routes: routes.clone(), query: query.clone(), source: source.clone() }
                    SortButton { label: "Workflows", column: ScorerSort::Workflows, sort, direction, routes: routes.clone(), query, source }
                }
                for (index, (id, scorer)) in rows.iter().cloned().enumerate() {
                    a {
                        key: "{id}",
                        id: "scorers-scorer-row-{index}",
                        class: "scorers-table-row",
                        role: "row",
                        href: format!("/dioxus{}", routes.detail(&id)),
                           tabindex: if active_row() == index { 0 } else { -1 },
                        onclick: {
                            let routes = routes.clone();
                            let id = id.clone();
                            move |event| {
                                if event.modifiers().ctrl() || event.modifiers().meta() || event.modifiers().shift() || event.modifiers().alt() {
                                    return;
                                }
                                event.prevent_default();
                                navigator.push(routes.detail(&id));
                            }
                        },
                        onfocus: move |_| active_row.set(index),
                        span { role: "cell",
                            "{scorer_name(&id, &scorer)}"
                            if scorer.scorer.config.scorer_type.as_deref() == Some("trajectory") {
                                span { class: "scorers-badge scorers-trajectory", "trajectory" }
                            }
                        }
                        span { role: "cell", "{scorer.scorer.config.description}" }
                        span { role: "cell", span { class: "scorers-badge", "{scorer.source}" } }
                        span { role: "cell", "{scorer_count_label(scorer.agent_ids.len())}" }
                        span { role: "cell", "{scorer_count_label(scorer.workflow_ids.len())}" }
                    }
                }
            }
        }
    }
}

#[component]
fn SortButton(
    label: &'static str,
    column: ScorerSort,
    sort: Option<ScorerSort>,
    direction: Direction,
    routes: ScorersRoutes,
    query: String,
    source: String,
) -> Element {
    let navigator = use_navigator();
    let (next_column, next_direction) = next_scorer_sort(column, sort, direction);
    rsx! {
        button {
            r#type: "button",
            role: "columnheader",
            aria_label: sort_label(label, column, sort, direction),
            onclick: move |_| {
                navigator.replace(list_url(
                    &routes,
                    &query,
                    &source,
                    Some(next_column),
                    next_direction,
                ));
            },
            "{label}"
        }
    }
}

fn scorer_count_label(count: usize) -> String {
    if count == 0 {
        String::new()
    } else {
        count.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_sort_omits_sort_and_direction_from_the_url() {
        let routes = ScorersRoutes::new("project".to_owned());
        let url = list_url(&routes, "", "all", None, Direction::Desc);
        assert!(!url.contains("sort="));
        assert!(!url.contains("dir="));
        let url = list_url(&routes, "", "all", Some(ScorerSort::Name), Direction::Desc);
        assert!(url.contains("dir=desc"));
        assert!(url.contains("sort=name"));
    }

    #[test]
    fn name_clicks_create_ascending_then_descending_urls() {
        let routes = ScorersRoutes::new("project".to_owned());
        let (column, direction) =
            next_scorer_sort(ScorerSort::Name, Some(ScorerSort::Source), Direction::Desc);
        let first = list_url(&routes, "", "all", Some(column), direction);
        assert!(first.contains("sort=name"));
        assert!(first.contains("dir=asc"));
        let (column, direction) = next_scorer_sort(column, Some(ScorerSort::Name), direction);
        let second = list_url(&routes, "", "all", Some(column), direction);
        assert!(second.contains("sort=name"));
        assert!(second.contains("dir=desc"));
    }
}
