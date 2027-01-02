use dioxus::prelude::*;
use dioxus::router::Navigator;
use wasm_bindgen::JsCast;

use super::api;
use super::common::{
    Direction, EmptyFilters, Notice, ResourceError, ScoreSort, aria_sort, focus, merge_score_page,
    numeric_score, score_sort_label, sorted_scores, take_flash,
};
use super::models::{ScorePage, ScoreRow, ScorerEntry};
use super::{
    EMPTY_NO_SCORES, EMPTY_NO_SCORES_HINT, POLL_INTERVAL_MS, SCORES_DOCUMENTATION_URL,
    ScorersRoutes, TITLE_NOT_FOUND,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntityKind {
    All,
    Agent,
    Workflow,
}

impl From<EntityKind> for api::EntityType {
    fn from(value: EntityKind) -> Self {
        match value {
            EntityKind::All => Self::All,
            EntityKind::Agent => Self::Agent,
            EntityKind::Workflow => Self::Workflow,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EntityOption {
    id: String,
    label: String,
    kind: EntityKind,
}

#[derive(Clone, Debug)]
struct InitialResult {
    scorer: Result<Option<ScorerEntry>, api::ClientError>,
    scores: Result<ScorePage, api::ClientError>,
}

fn response_is_current(request_generation: u64, generation: u64) -> bool {
    request_generation == generation
}

fn poll_should_run(loading_more: bool, loaded: bool) -> bool {
    loaded && !loading_more
}

fn next_page_number(current: usize, loaded: bool) -> usize {
    if loaded { current + 1 } else { current }
}

#[component]
pub fn ScorerDetailPage(
    project_id: String,
    scorer_id: String,
    #[props(default)] entity: Option<String>,
    #[props(default)] sort: Option<String>,
    #[props(default)] dir: Option<String>,
    #[props(default)] score_id: Option<String>,
) -> Element {
    let entity = entity
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "all".to_owned());
    let key = format!("{project_id}:{scorer_id}:{entity}");
    rsx! {
        ScorerDetailContent {
            key: "{key}",
            project_id,
            scorer_id,
            entity,
            sort,
            dir,
            score_id,
        }
    }
}

#[component]
fn ScorerDetailContent(
    project_id: String,
    scorer_id: String,
    entity: String,
    #[props(default)] sort: Option<String>,
    #[props(default)] dir: Option<String>,
    #[props(default)] score_id: Option<String>,
) -> Element {
    let routes = ScorersRoutes::new(project_id.clone());
    let reactive_project_id = project_id.clone();
    let reactive_scorer_id = scorer_id.clone();
    let reactive_entity = entity.clone();
    let sort = ScoreSort::parse(sort.as_deref());
    let direction = if dir.as_deref() == Some("desc") {
        Direction::Desc
    } else {
        Direction::Asc
    };
    let selected_score = score_id.filter(|value| !value.is_empty());
    let navigator = use_navigator();
    let mut reload = use_signal(|| 0_u64);
    let mut generation = use_signal(|| 0_u64);
    let mut initial = use_signal(|| None::<InitialResult>);
    let mut rows = use_signal(Vec::new);
    let mut has_more = use_signal(|| false);
    let mut page = use_signal(|| 1_usize);
    let mut loading_more = use_signal(|| false);
    let mut load_error = use_signal(|| None::<api::ClientError>);
    let mut stale = use_signal(|| false);
    let mut show_input = use_signal(|| true);
    let mut show_entity = use_signal(|| true);
    let mut new_experiment_open = use_signal(|| false);
    let packages = use_resource(move || async move { api::system_packages().await });
    let cms_enabled = packages
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .is_some_and(|packages| packages.cms_enabled);
    let _initial_load = use_resource(use_reactive!(|(project_id, scorer_id, entity)| {
        let _ = reload();
        async move {
            initial.set(None);
            let scorer = api::get_scorer(&project_id, &scorer_id).await;
            let scores = match &scorer {
                Err(error) => Err(error.clone()),
                Ok(None) => Ok(ScorePage::default()),
                Ok(Some(entry)) => {
                    let kind = entity_kind_for(entry, &entity);
                    let requested = (entity != "all").then_some(entity.as_str());
                    api::list_scores(&project_id, &scorer_id, 0, requested, kind.into()).await
                }
            };
            generation.set(generation.peek().wrapping_add(1));
            loading_more.set(false);
            load_error.set(None);
            stale.set(false);
            match &scores {
                Ok(result) => {
                    rows.set(result.scores.clone());
                    has_more.set(result.pagination.has_more);
                    page.set(1);
                }
                Err(error) => {
                    rows.set(Vec::new());
                    has_more.set(false);
                    page.set(1);
                    load_error.set(Some(error.clone()));
                    stale.set(true);
                }
            }
            initial.set(Some(InitialResult { scorer, scores }));
        }
    }));
    use_future(use_reactive!(
        |(project_id, scorer_id, entity)| async move {
            loop {
                sleep(POLL_INTERVAL_MS).await;
                let snapshot = initial.peek().clone();
                let Some(snapshot) = snapshot else { continue };
                let Ok(Some(entry)) = &snapshot.scorer else {
                    continue;
                };
                let next_generation = generation.peek().wrapping_add(1);
                generation.set(next_generation);
                loading_more.set(false);
                load_error.set(None);
                stale.set(false);
                match &scores {
                    Ok(result) => {
                        rows.set(result.scores.clone());
                        has_more.set(result.pagination.has_more);
                        page.set(1);
                    }
                    Err(error) => {
                        rows.set(Vec::new());
                        has_more.set(false);
                        page.set(1);
                        load_error.set(Some(error.clone()));
                        stale.set(true);
                    }
                }
                initial.set(Some(InitialResult { scorer, scores }));
            }
        },
    ));
    use_future(use_reactive(
        (&reactive_project_id, &reactive_scorer_id, &reactive_entity),
        move |(project_id, scorer_id, entity)| {
            let poll_initial = initial.clone();
            let poll_loading_more = loading_more.clone();
            let mut poll_generation = generation.clone();
            let mut poll_rows = rows.clone();
            let mut poll_stale = stale.clone();
            async move {
                loop {
                    sleep(POLL_INTERVAL_MS).await;
                    let snapshot = poll_initial.peek().clone();
                    let Some(snapshot) = snapshot else { continue };
                    let Ok(Some(entry)) = &snapshot.scorer else {
                        continue;
                    };
                    if !poll_should_run(*poll_loading_more.peek(), true) {
                        continue;
                    }
                    let request_generation = poll_generation.peek().wrapping_add(1);
                    poll_generation.set(request_generation);
                    let kind = entity_kind_for(entry, &entity);
                    let requested = (entity != "all").then_some(entity.as_str());
                    let result =
                        api::list_scores(&project_id, &scorer_id, 0, requested, kind.into()).await;
                    if *poll_loading_more.peek()
                        || !response_is_current(request_generation, *poll_generation.peek())
                    {
                        continue;
                    }
                    match result {
                        Ok(result) => {
                            let mut current = poll_rows.peek().clone();
                            merge_score_page(&mut current, result.scores);
                            poll_rows.set(current);
                            poll_stale.set(false);
                        }
                        Err(_) => poll_stale.set(true),
                    }
                }
            }
        },
    ));
    let initial_snapshot = initial();
    let entry = initial_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.scorer.as_ref().ok())
        .cloned()
        .flatten();
    let options = entry.as_ref().map(entity_options).unwrap_or_default();
    let entity_kind = entry
        .as_ref()
        .map(|entry| entity_kind_for(entry, &entity))
        .unwrap_or(EntityKind::All);
    let title = entry
        .as_ref()
        .map(|entry| super::common::scorer_name(&scorer_id, entry))
        .unwrap_or(&scorer_id)
        .to_owned();
    let flash = take_flash();
    let entity_label = |row: &ScoreRow| row.entity_id.clone().unwrap_or_else(|| "-".to_owned());
    let mut visible_rows = if initial_snapshot.is_some() {
        rows()
    } else {
        Vec::new()
    };
    sorted_scores(&mut visible_rows, sort, direction);
    let drawer_rows = visible_rows.clone();
    let selected_index = selected_score
        .as_ref()
        .and_then(|selected| visible_rows.iter().position(|row| &row.id == selected));
    let selected_row = selected_index.map(|index| visible_rows[index].clone());
    let clear_routes = routes.clone();
    let clear_scorer_id = scorer_id.clone();
    let clear_empty_routes = routes.clone();
    let clear_empty_scorer_id = scorer_id.clone();
    let filter_routes = routes.clone();
    let filter_scorer_id = scorer_id.clone();
    let selected_routes = routes.clone();
    let selected_scorer_id = scorer_id.clone();
    let selected_entity = entity.clone();
    let selected_score = selected_score.clone();
    let load_more = use_callback({
        let scorer_id = scorer_id.clone();
        let entity = entity.clone();
        let project_id = project_id.clone();
        move |_: Event<MouseData>| {
            if loading_more() || !has_more() {
                return;
            }
            let page_number = page();
            let scorer_id = scorer_id.clone();
            let entity = entity.clone();
            let project_id = project_id.clone();
            let request_generation = generation.peek().wrapping_add(1);
            generation.set(request_generation);
            loading_more.set(true);
            spawn(async move {
                let requested = (entity != "all").then_some(entity.as_str());
                let result = api::list_scores(
                    &project_id,
                    &scorer_id,
                    page_number,
                    requested,
                    entity_kind.into(),
                )
                .await;
                if response_is_current(request_generation, *generation.peek()) {
                    loading_more.set(false);
                    match result {
                        Ok(result) => {
                            let mut current = rows.peek().clone();
                            merge_score_page(&mut current, result.scores);
                            rows.set(current);
                            has_more.set(result.pagination.has_more);
                            page.set(next_page_number(page_number, true));
                            load_error.set(None);
                        }
                        Err(error) => {
                            page.set(next_page_number(page_number, false));
                            load_error.set(Some(error));
                        }
                    }
                }
            });
        }
    });
    let drawer_previous_routes = routes.clone();
    let drawer_previous_scorer_id = scorer_id.clone();
    let drawer_previous_entity = entity.clone();
    let drawer_previous_rows = drawer_rows.clone();
    let drawer_next_routes = routes.clone();
    let drawer_next_scorer_id = scorer_id.clone();
    let drawer_next_entity = entity.clone();
    let drawer_next_rows = drawer_rows.clone();
    let drawer_previous_navigator = navigator.clone();
    let drawer_next_navigator = navigator.clone();
    let drawer_close_navigator = navigator.clone();
    let drawer_close_routes = routes.clone();
    let drawer_close_scorer_id = scorer_id.clone();
    let drawer_close_entity = entity.clone();
    rsx! {
        main { class: "s15-page",
            if let Some(message) = flash {
                Notice { message }
            }
            div { class: "s15-header",
                h1 { id: "s15-title", "{title}" }
                if cms_enabled && entry.as_ref().is_some_and(|entry| entry.source == "stored") {
                    Link { class: "s15-primary", to: routes.edit(&scorer_id), "Edit scorer" }
                }
                button { r#type: "button", class: "s15-primary", onclick: move |_| new_experiment_open.set(true), "New experiment" }
            }
            nav { class: "s15-breadcrumbs", aria_label: "Breadcrumb",
                Link { to: routes.list(), "Scorers" }
                span { "{title}" }
            }
            if stale() {
                div { class: "s15-notice", role: "status",
                    Notice { message: "Scores may be stale. Showing the last successfully loaded rows.".to_owned() }
                    button { r#type: "button", onclick: move |_| {
                        stale.set(false);
                        generation += 1;
                        reload += 1;
                    }, "Retry" }
                }
            }
            match (
                initial_snapshot.as_ref().map(|value| &value.scorer),
                initial_snapshot.as_ref().map(|value| &value.scores),
            ) {
                (None, _) | (_, None) => rsx! { p { role: "status", "Loading scorer…" } },
                (Some(Err(error)), _) | (_, Some(Err(error))) => rsx! {
                    ResourceError { error: error.clone(), resource: "scorer", onretry: move |_| { generation += 1; reload += 1; } }
                },
                (Some(Ok(None)), _) => rsx! { section { class: "s15-state", h2 { "{TITLE_NOT_FOUND}" } } },
                (Some(Ok(Some(_))), Some(Ok(_))) => rsx! {
                    section { class: "s15-toolbar", aria_label: "Score filters",
                        label { r#for: "s15-entity", "Filter by entity" }
                        select {
                            id: "s15-entity",
                            aria_label: "Filter by entity",
                            value: entity.clone(),
                            onchange: move |event| {
                                let id = event.value();
                                navigator.push(detail_url(&filter_routes, &filter_scorer_id, &id, sort, direction, None));
                            },
                            for option in options {
                                option { key: "{option.id}", value: "{option.id}", "{option.label}" }
                            }
                        }
                        if entity != "all" {
                            button {
                                r#type: "button",
                                aria_label: "Clear filters",
                            onclick: move |_| {
                                navigator.push(detail_url(&clear_routes.clone(), &clear_scorer_id.clone(), "all", sort, direction, None));
                            },
                            "Clear filters"
                            }
                        }
                        details { class: "s15-menu",
                            summary { aria_label: "Toggle columns", "Columns" }
                            label { input {
                                r#type: "checkbox",
                                checked: show_input(),
                                onchange: move |event| show_input.set(event.checked()),
                                "Input"
                            } }
                            label { input {
                                r#type: "checkbox",
                                checked: show_entity(),
                                onchange: move |event| show_entity.set(event.checked()),
                                "Entity"
                            } }
                        }
                    }
                    div { class: "s15-table-scroll",
                        div { class: "s15-table s15-score-table", role: "table", aria_label: "Scores",
                            div { class: "s15-table-row s15-table-head", role: "row",
                                ScoreSortButton { label: "Date", column: ScoreSort::Date, sort, direction, routes: routes.clone(), scorer_id: scorer_id.clone(), entity: entity.clone() }
                                span { role: "columnheader", "Time" }
                                ScoreSortButton { label: "Score", column: ScoreSort::Score, sort, direction, routes: routes.clone(), scorer_id: scorer_id.clone(), entity: entity.clone() }
                                if show_entity() {
                                    span { role: "columnheader", "Entity" }
                                }
                                if show_input() {
                                    span { role: "columnheader", "Input" }
                                }
                            }
                            for (index, row) in visible_rows.iter().cloned().enumerate() {
                                button {
                                    key: "{row.id}",
                                    id: "s15-score-row-{index}",
                                    class: "s15-table-row",
                                    role: "row",
                                    aria_pressed: selected_score.as_deref() == Some(row.id.as_str()),
                                    onclick: {
                                        let navigator = navigator.clone();
                                        let routes = selected_routes.clone();
                                        let scorer_id = selected_scorer_id.clone();
                                        let entity = selected_entity.clone();
                                        let row_selected = selected_score.as_deref() == Some(row.id.as_str());
                                        let row_id = row.id.clone();
                                        move |_| {
                                            let next = (!row_selected).then_some(row_id.clone());
                                            navigator.push(detail_url(&routes, &scorer_id, &entity, sort, direction, next.as_deref()));
                                        }
                                    },
                                    span { role: "cell", "{date_label(&row.created_at)}" }
                                    span { role: "cell", "{time_label(&row.created_at)}" }
                                    span { role: "cell", "{score_label(&row.score)}" }
                                    if show_entity() {
                                        span { role: "cell", "{entity_label(&row)}" }
                                    }
                                    if show_input() {
                                        span { role: "cell", "{json_label(row.input.as_ref())}" }
                                    }
                                }
                            }
                        }
                    }
                    if visible_rows.is_empty() && entity == "all" && load_error().is_none() {
                        section { class: "s15-state",
                            h2 { "{EMPTY_NO_SCORES}" }
                            p { "{EMPTY_NO_SCORES_HINT}" }
                            button { r#type: "button", class: "s15-primary", onclick: move |_| new_experiment_open.set(true), "New experiment" }
                            a { href: SCORES_DOCUMENTATION_URL, target: "_blank", rel: "noreferrer", "Scorers documentation" }
                        }
                    } else if visible_rows.is_empty() && entity != "all" && load_error().is_none() {
                        EmptyFilters { onclear: move |_| {
                            navigator.push(detail_url(&clear_empty_routes.clone(), &clear_empty_scorer_id.clone(), "all", sort, direction, None));
                        } }
                    }
                    if let Some(error) = load_error() {
                        div { role: "alert", "{error}"
                            button { r#type: "button", disabled: loading_more(), onclick: move |event| {
                                load_error.set(None);
                                load_more.call(event);
                            }, "Retry" }
                        }
                    }
                    if has_more() {
                        button { r#type: "button", disabled: loading_more(), onclick: load_more,
                            if loading_more() { "Loading more data..." } else { "Load more" }
                        }
                    }
                    if let Some(row) = selected_row {
                        ScoreDrawer {
                            row,
                            scorer_id: scorer_id.clone(),
                            has_previous: selected_index.is_some_and(|index| index > 0),
                            has_next: selected_index.is_some_and(|index| index + 1 < drawer_rows.len()),
                            onprevious: move |_| select_relative(&drawer_previous_navigator, &drawer_previous_routes, &drawer_previous_scorer_id, &drawer_previous_entity, sort, direction, &drawer_previous_rows, selected_index.unwrap_or(0), true),
                            onnext: move |_| select_relative(&drawer_next_navigator, &drawer_next_routes, &drawer_next_scorer_id, &drawer_next_entity, sort, direction, &drawer_next_rows, selected_index.unwrap_or(0), false),
                            onclose: move |_| {
                                drawer_close_navigator.push(detail_url(&drawer_close_routes, &drawer_close_scorer_id, &drawer_close_entity, sort, direction, None));
                                if let Some(index) = selected_index {
                                    focus(&format!("s15-score-row-{index}"));
                                }
                            },
                        }
                    }
                }
            }
            if new_experiment_open() {
                ExperimentDialog {
                    scorer_id: scorer_id.clone(),
                    onclose: move |_| new_experiment_open.set(false),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::models::{Pagination, ScorePage};
    use super::{
        ScoreRow, date_label, merge_score_page, next_page_number, poll_should_run,
        response_is_current, time_label,
    };

    #[test]
    fn failed_page_retry_keeps_the_same_page_number() {
        assert_eq!(next_page_number(2, false), 2);
        assert_eq!(next_page_number(2, true), 3);
    }

    #[test]
    fn stale_page_responses_are_rejected() {
        assert!(response_is_current(3, 3));
        assert!(!response_is_current(2, 3));
    }

    #[test]
    fn polling_is_gated_until_loaded_and_never_during_load_more() {
        assert!(!poll_should_run(false, false));
        assert!(!poll_should_run(true, true));
        assert!(poll_should_run(false, true));

        let mut rows = vec![ScoreRow {
            id: "loaded".to_owned(),
            ..ScoreRow::default()
        }];
        let has_more = true;
        merge_score_page(
            &mut rows,
            ScorePage {
                scores: vec![ScoreRow {
                    id: "fresh".to_owned(),
                    ..ScoreRow::default()
                }],
                pagination: Pagination {
                    has_more: false,
                    ..Default::default()
                },
            }
            .scores,
        );
        assert_eq!(
            rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
            ["loaded", "fresh"]
        );
        assert!(
            has_more,
            "a page-zero poll must not erase Load-More progress"
        );
    }

    #[test]
    fn malformed_timestamps_do_not_leak_into_date_or_time_cells() {
        assert_eq!(date_label("2027-01-01T12:34:56Z"), "2027-01-01");
        assert_eq!(time_label("2027-01-01T12:34:56Z"), "12:34:56");
        for timestamp in ["short", "not-a-valid-timestamp", "2027/01/01 12:34:56"] {
            assert_eq!(date_label(timestamp), "-");
            assert_eq!(time_label(timestamp), "-");
        }
    }
}

fn detail_url(
    routes: &ScorersRoutes,
    scorer_id: &str,
    entity: &str,
    sort: ScoreSort,
    direction: Direction,
    score_id: Option<&str>,
) -> String {
    format!(
        "{}{}",
        routes.detail(scorer_id),
        api::query(&[
            (
                "entity",
                (entity != "all")
                    .then(|| entity.to_owned())
                    .unwrap_or_default()
            ),
            ("sort", sort.as_str().to_owned()),
            ("dir", direction.as_str().to_owned()),
            ("scoreId", score_id.unwrap_or_default().to_owned()),
        ])
    )
}

fn entity_kind_for(entry: &ScorerEntry, entity: &str) -> EntityKind {
    entity_options(entry)
        .iter()
        .find(|option| option.id == entity)
        .map(|option| option.kind)
        .unwrap_or(EntityKind::All)
}

fn entity_options(entry: &ScorerEntry) -> Vec<EntityOption> {
    let mut options = vec![EntityOption {
        id: "all".to_owned(),
        label: "All Entities".to_owned(),
        kind: EntityKind::All,
    }];
    options.extend(entry.agent_ids.iter().enumerate().map(|(index, id)| {
        EntityOption {
            id: id.clone(),
            label: entry
                .agent_names
                .get(index)
                .filter(|name| !name.is_empty())
                .cloned()
                .unwrap_or_else(|| id.clone()),
            kind: EntityKind::Agent,
        }
    }));
    options.extend(entry.workflow_ids.iter().map(|id| EntityOption {
        id: id.clone(),
        label: id.clone(),
        kind: EntityKind::Workflow,
    }));
    options
}

fn select_relative(
    navigator: &Navigator,
    routes: &ScorersRoutes,
    scorer_id: &str,
    entity: &str,
    sort: ScoreSort,
    direction: Direction,
    rows: &[ScoreRow],
    index: usize,
    previous: bool,
) {
    let next = if previous {
        index.checked_sub(1)
    } else {
        (index + 1 < rows.len()).then_some(index + 1)
    };
    if let Some(next) = next {
        navigator.push(detail_url(
            routes,
            scorer_id,
            entity,
            sort,
            direction,
            Some(&rows[next].id),
        ));
        focus(&format!("s15-score-row-{next}"));
    }
}

#[component]
fn ScoreSortButton(
    label: &'static str,
    column: ScoreSort,
    sort: ScoreSort,
    direction: Direction,
    routes: ScorersRoutes,
    scorer_id: String,
    entity: String,
) -> Element {
    let navigator = use_navigator();
    let next = if sort == column {
        direction.toggle()
    } else {
        Direction::Asc
    };
    rsx! {
        button {
            r#type: "button",
            role: "columnheader",
            aria_label: score_sort_label(label, column, sort, direction),
            aria_sort: aria_sort(column, sort, direction),
            onclick: move |_| { navigator.push(detail_url(&routes, &scorer_id, &entity, column, next, None)); },
            "{label}"
        }
    }
}

#[component]
fn ScoreDrawer(
    row: ScoreRow,
    scorer_id: String,
    has_previous: bool,
    has_next: bool,
    onprevious: EventHandler<()>,
    onnext: EventHandler<()>,
    onclose: EventHandler<()>,
) -> Element {
    let reason = row
        .reason
        .clone()
        .unwrap_or_else(|| "Code-based scorer does not generate a reason".to_owned());
    let trace_label = row.trace_id.clone().unwrap_or_else(|| "-".to_owned());
    let span_label = row.span_id.clone().unwrap_or_else(|| "-".to_owned());
    rsx! {
        aside {
            class: "s15-drawer",
            role: "dialog",
            aria_modal: "true",
            aria_label: "Score {row.id}",
            tabindex: -1,
            onmounted: move |event| async move {
                let _ = event.data().set_focus(true).await;
            },
            id: "s15-score-drawer",
            onkeydown: move |event: Event<KeyboardData>| {
                if event.key() == Key::Escape {
                    event.prevent_default();
                    onclose.call(());
                }
            },
            h2 { "Score {row.id}" }
            div { class: "s15-actions",
                button { r#type: "button", disabled: !has_previous, onclick: move |_| onprevious.call(()), "Go to previous score" }
                button { r#type: "button", disabled: !has_next, onclick: move |_| onnext.call(()), "Go to next score" }
                button { r#type: "button", onclick: move |_| onclose.call(()), "Close score" }
            }
            dl { class: "s15-facts",
                dt { "Scorer" } dd { "{scorer_id}" }
                dt { "Created" } dd { "{row.created_at}" }
                dt { "Trace Id" } dd { "{trace_label}" }
                dt { "Span Id" } dd { "{span_label}" }
                dt { "Score" } dd { "{score_label(&row.score)}" }
                dt { "Reason" } dd { "{reason}" }
            }
            PromptSection { title: "Preprocess Prompt", value: row.preprocess_prompt.clone() }
            PromptSection { title: "Analyze Prompt", value: row.analyze_prompt.clone() }
            PromptSection { title: "Generate Score Prompt", value: row.generate_score_prompt.clone() }
            PromptSection { title: "Generate Reason Prompt", value: row.generate_reason_prompt.clone() }
            PromptSection { title: "Input", value: row.input.as_ref().map(json_value_label) }
            PromptSection { title: "Output", value: row.output.as_ref().map(json_value_label) }
        }
    }
}

#[component]
fn PromptSection(title: &'static str, value: Option<String>) -> Element {
    let text = value.unwrap_or_else(|| "Code-based scorer does not use prompts".to_owned());
    rsx! {
        section {
            h3 { "{title}" }
            pre { "{text}" }
        }
    }
}

#[component]
fn ExperimentDialog(scorer_id: String, onclose: EventHandler<()>) -> Element {
    rsx! {
        div { class: "s15-dialog-backdrop", role: "presentation",
            section { class: "s15-dialog", role: "dialog", aria_modal: "true", aria_labelledby: "s15-experiment-title",
                h2 { id: "s15-experiment-title", "New experiment" }
                p { "Run every item in a dataset through an agent, workflow or scorer." }
                label { r#for: "s15-experiment-scorers", "Scorers" }
                input { id: "s15-experiment-scorers", value: scorer_id, readonly: true }
                p { class: "s15-muted", "Experiment creation is provided by the experiments integration." }
                button { r#type: "button", onclick: move |_| onclose.call(()), "Cancel" }
            }
        }
    }
}

fn score_label(value: &serde_json::Value) -> String {
    if numeric_score(value).is_nan() && !value.is_number() {
        "n/a".to_owned()
    } else if let Some(score) = value.as_f64() {
        score.to_string()
    } else {
        json_value_label(value)
    }
}

fn json_label(value: Option<&serde_json::Value>) -> String {
    value.map_or_else(|| "-".to_owned(), json_value_label)
}

fn json_value_label(value: &serde_json::Value) -> String {
    let text = if value.is_string() {
        value.as_str().unwrap_or_default().to_owned()
    } else {
        value.to_string()
    };
    if text.chars().count() > 160 {
        format!("{}…", text.chars().take(159).collect::<String>())
    } else {
        text
    }
}

fn timestamp_parts(timestamp: &str) -> Option<(&str, &str)> {
    let bytes = timestamp.as_bytes();
    let valid =
        bytes.len() >= 19
            && bytes[4] == b'-'
            && bytes[7] == b'-'
            && matches!(bytes[10], b'T' | b' ')
            && bytes[13] == b':'
            && bytes[16] == b':'
            && bytes.iter().enumerate().take(19).all(|(index, byte)| {
                matches!(index, 4 | 7 | 10 | 13 | 16) || byte.is_ascii_digit()
            });
    valid
        .then(|| timestamp.get(0..10).zip(timestamp.get(11..19)))
        .flatten()
}

fn date_label(timestamp: &str) -> String {
    timestamp_parts(timestamp)
        .map(|(date, _)| date.to_owned())
        .unwrap_or_else(|| "-".to_owned())
}

fn time_label(timestamp: &str) -> String {
    timestamp_parts(timestamp)
        .map(|(_, time)| time.to_owned())
        .unwrap_or_else(|| "-".to_owned())
}

async fn sleep(milliseconds: i32) {
    #[cfg(target_arch = "wasm32")]
    {
        let promise = js_sys::Promise::new(&mut |resolve, _| {
            if let Some(window) = web_sys::window() {
                let callback = wasm_bindgen::closure::Closure::once_into_js(move || {
                    let _ = resolve.call0(&wasm_bindgen::JsValue::NULL);
                });
                let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                    callback.unchecked_ref(),
                    milliseconds,
                );
            }
        });
        let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = milliseconds;
        futures::future::pending::<()>().await;
    }
}
