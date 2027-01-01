use dioxus::prelude::*;
use dioxus::router::Navigator;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InitialRowsAction {
    Current,
    Pending,
    Replace,
}

fn initial_rows_action(loaded_key: &str, key: &str, completed: bool) -> InitialRowsAction {
    if loaded_key == key {
        InitialRowsAction::Current
    } else if completed {
        InitialRowsAction::Replace
    } else {
        InitialRowsAction::Pending
    }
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
    let routes = ScorersRoutes::new(project_id.clone());
    let entity = entity
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "all".to_owned());
    let sort = ScoreSort::parse(sort.as_deref());
    let direction = if dir.as_deref() == Some("desc") {
        Direction::Desc
    } else {
        Direction::Asc
    };
    let selected_score = score_id.filter(|value| !value.is_empty());
    let navigator = use_navigator();
    let mut reload = use_signal(|| 0_u64);
    let scorer = use_resource({
        let scorer_id = scorer_id.clone();
        let project_id = project_id.clone();
        move || {
            let scorer_id = scorer_id.clone();
            let project_id = project_id.clone();
            let _ = reload();
            async move { api::get_scorer(&project_id, &scorer_id).await }
        }
    });
    let entry = scorer
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .cloned()
        .flatten();
    let options = entry.as_ref().map(entity_options).unwrap_or_default();
    let entity_kind = entry
        .as_ref()
        .map(|entry| entity_kind_for(entry, &entity))
        .unwrap_or(EntityKind::All);
    let scorer_for_initial = scorer;
    let initial = use_resource({
        let scorer_id = scorer_id.clone();
        let entity = entity.clone();
        let project_id = project_id.clone();
        move || {
            let scorer_id = scorer_id.clone();
            let entity = entity.clone();
            let project_id = project_id.clone();
            let scorer_snapshot = scorer_for_initial.read().clone();
            let _ = reload();
            async move {
                match scorer_snapshot {
                    None => None,
                    Some(Err(error)) => Some(Err(error)),
                    Some(Ok(None)) => Some(Ok(ScorePage::default())),
                    Some(Ok(Some(entry))) => {
                        let kind = entity_kind_for(&entry, &entity);
                        let requested = (entity != "all").then_some(entity.as_str());
                        Some(
                            api::list_scores(&project_id, &scorer_id, 0, requested, kind.into())
                                .await,
                        )
                    }
                }
            }
        }
    });
    let initial_page = initial.read().clone().flatten();
    let key = format!("{scorer_id}:{entity}:{entity_kind:?}");
    let load_more_entity_kind = entity_kind;
    let mut loaded_key = use_signal(String::new);
    let mut rows = use_signal(Vec::new);
    let mut has_more = use_signal(|| false);
    let mut page = use_signal(|| 1_usize);
    let mut loading_more = use_signal(|| false);
    let mut load_error = use_signal(|| None::<api::ClientError>);
    let mut stale = use_signal(|| false);
    let mut show_input = use_signal(|| true);
    let mut show_entity = use_signal(|| true);
    let mut new_experiment_open = use_signal(|| false);
    use_effect(move || {
        let snapshot = initial.read().clone().flatten();
        match initial_rows_action(&loaded_key.peek(), &key, snapshot.is_some()) {
            InitialRowsAction::Current => {}
            InitialRowsAction::Pending => {
                rows.set(Vec::new());
                has_more.set(false);
                page.set(1);
                load_error.set(None);
            }
            InitialRowsAction::Replace => {
                if let Some(Ok(result)) = snapshot {
                    loaded_key.set(key.clone());
                    rows.set(result.scores);
                    has_more.set(result.pagination.has_more);
                    page.set(1);
                    load_error.set(None);
                }
            }
        }
    });
    let scorer_for_poll = scorer;
    use_future({
        let scorer_id = scorer_id.clone();
        let entity = entity.clone();
        let project_id = project_id.clone();
        move || {
            let scorer_id = scorer_id.clone();
            let entity = entity.clone();
            let project_id = project_id.clone();
            async move {
                let _ = reload();
                let _ = initial.read();
                loop {
                    sleep(POLL_INTERVAL_MS).await;
                    let scorer_snapshot = scorer_for_poll.read().clone();
                    let Some(Ok(Some(entry))) = scorer_snapshot else {
                        stale.set(true);
                        continue;
                    };
                    let kind = entity_kind_for(&entry, &entity);
                    let requested = (entity != "all").then_some(entity.as_str());
                    match api::list_scores(&project_id, &scorer_id, 0, requested, kind.into()).await
                    {
                        Ok(result) => {
                            let mut current = rows.peek().clone();
                            merge_score_page(&mut current, result.scores);
                            rows.set(current);
                            has_more.set(result.pagination.has_more);
                            stale.set(false);
                        }
                        Err(_) => stale.set(true),
                    }
                }
            }
        }
    });
    let title = entry
        .as_ref()
        .map(|entry| super::common::scorer_name(&scorer_id, entry))
        .unwrap_or(&scorer_id)
        .to_owned();
    let flash = take_flash();
    let entity_label = |row: &ScoreRow| row.entity_id.clone().unwrap_or_else(|| "-".to_owned());
    let mut visible_rows = rows();
    sorted_scores(&mut visible_rows, sort, direction);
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
            loading_more.set(true);
            spawn(async move {
                let requested = (entity != "all").then_some(entity.as_str());
                match api::list_scores(
                    &project_id,
                    &scorer_id,
                    page_number,
                    requested,
                    load_more_entity_kind.into(),
                )
                .await
                {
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
                loading_more.set(false);
            });
        }
    });
    let drawer_previous_routes = routes.clone();
    let drawer_previous_scorer_id = scorer_id.clone();
    let drawer_previous_entity = entity.clone();
    let drawer_previous_rows = visible_rows.clone();
    let drawer_next_routes = routes.clone();
    let drawer_next_scorer_id = scorer_id.clone();
    let drawer_next_entity = entity.clone();
    let drawer_next_rows = visible_rows.clone();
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
                if entry.as_ref().is_some_and(|entry| entry.source == "stored") {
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
                        reload += 1;
                    }, "Retry" }
                }
            }
            match (&*scorer.read(), &initial_page) {
                (None, _) | (_, None) => rsx! { p { role: "status", "Loading scorer…" } },
                (Some(Err(error)), _) | (_, Some(Err(error))) => rsx! {
                    ResourceError { error: error.clone(), resource: "scorer", onretry: move |_| reload += 1 }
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
                            has_next: selected_index.is_some_and(|index| index + 1 < visible_rows.len()),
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
    use super::{InitialRowsAction, initial_rows_action, next_page_number};

    #[test]
    fn failed_page_retry_keeps_the_same_page_number() {
        assert_eq!(next_page_number(2, false), 2);
        assert_eq!(next_page_number(2, true), 3);
    }

    #[test]
    fn pending_detail_response_clears_old_rows_without_marking_them_loaded() {
        assert_eq!(
            initial_rows_action("old", "new", false),
            InitialRowsAction::Pending
        );
        assert_eq!(
            initial_rows_action("old", "new", true),
            InitialRowsAction::Replace
        );
        assert_eq!(
            initial_rows_action("new", "new", true),
            InitialRowsAction::Current
        );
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

fn date_label(timestamp: &str) -> String {
    timestamp.get(0..10).unwrap_or(timestamp).to_owned()
}

fn time_label(timestamp: &str) -> String {
    timestamp.get(11..19).unwrap_or(timestamp).to_owned()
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
