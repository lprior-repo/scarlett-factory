use dioxus::prelude::*;

use super::client::{ApiError, Run, Stage};
use super::model::events::{self, EventOrder, EventView, RowStatus};
use super::shell::{self, EvidenceShell, EvidenceTab, ScreenContext};
use super::stream::{self, EventBuffer, StreamStatus};

pub const CATEGORIES: [&str; 7] = [
    "System",
    "Workflow",
    "Platform",
    "Agent",
    "Command",
    "Lifecycle",
    "Human",
];

#[derive(Clone, Debug)]
struct EventsData {
    buffer: EventBuffer,
    run: Run,
    stages: Vec<Stage>,
    status: StreamStatus,
}

fn update_data(
    data: &mut Signal<Option<Result<EventsData, ApiError>>>,
    update: impl FnOnce(&EventsData) -> EventsData,
) {
    let mut current = data.write();
    if let Some(Ok(existing)) = current.as_ref() {
        let next = update(existing);
        *current = Some(Ok(next));
    }
}

fn set_data(data: &mut Signal<Option<Result<EventsData, ApiError>>>, next: EventsData) {
    *data.write() = Some(Ok(next));
}

#[component]
pub fn EventsScreen(context: ScreenContext) -> Element {
    let mut revision = use_signal(|| 0u64);
    let mut generation = use_signal(|| 0u64);
    let mut data = use_signal(|| None::<Result<EventsData, ApiError>>);
    let mut error = use_signal(|| None::<ApiError>);
    let mut waterfall = use_signal(|| context.first("view") != Some("events"));
    let mut search = use_signal(String::new);
    let mut categories = use_signal(|| {
        CATEGORIES
            .iter()
            .map(|category| (*category).to_owned())
            .collect::<std::collections::HashSet<_>>()
    });
    let mut stage = use_signal(|| None::<String>);
    let mut order = use_signal(|| EventOrder::NewestFirst);
    let mut open = use_signal(|| None::<String>);
    let run = context.run();
    use_effect(move || {
        let _ = revision();
        let request_generation = generation.peek().wrapping_add(1);
        *generation.write() = request_generation;
        let run = run.clone();
        spawn(async move {
            let (run_info, stages) = futures::future::join(run.run(), run.stages()).await;
            if *generation.peek() != request_generation {
                return;
            }
            let (run_info, stages) = match (run_info, stages) {
                (Ok(run_info), Ok(stages)) => (run_info, stages),
                (Err(load_error), _) | (_, Err(load_error)) => {
                    error.set(Some(load_error.clone()));
                    if data.peek().is_none() {
                        data.set(Some(Err(load_error)));
                    }
                    return;
                }
            };
            let buffer = std::rc::Rc::new(std::cell::RefCell::new(
                data.peek()
                    .as_ref()
                    .and_then(|result| result.as_ref().ok())
                    .map(|data| data.buffer.clone())
                    .unwrap_or_default(),
            ));
            let replayed = {
                let mut snapshot = buffer.borrow_mut();
                stream::replay(&run, &mut snapshot).await
            };
            if *generation.peek() != request_generation {
                return;
            }
            let mut replay_required = false;
            match replayed {
                Ok(_) => {
                    error.set(None);
                    set_data(
                        &mut data,
                        EventsData {
                            buffer: buffer.borrow().clone(),
                            run: run_info.clone(),
                            stages: stages.clone(),
                            status: StreamStatus::Live,
                        },
                    );
                }
                Err(next_error) => {
                    error.set(Some(next_error.clone()));
                    if next_error.message.contains("sequence gap") {
                        buffer.borrow_mut().clear();
                        replay_required = true;
                    } else {
                        if data.peek().is_none() {
                            *data.write() = Some(Err(next_error));
                        }
                        return;
                    }
                }
            }
            loop {
                if *generation.peek() != request_generation {
                    return;
                }
                if replay_required {
                    buffer.borrow_mut().clear();
                    let snapshot = buffer.borrow().clone();
                    update_data(&mut data, |current| EventsData {
                        buffer: snapshot,
                        status: StreamStatus::Reconnecting,
                        ..current.clone()
                    });
                    let replayed = {
                        let mut snapshot = buffer.borrow_mut();
                        stream::replay(&run, &mut snapshot).await
                    };
                    if *generation.peek() != request_generation {
                        return;
                    }
                    match replayed {
                        Ok(_) => {
                            replay_required = false;
                            error.set(None);
                            set_data(
                                &mut data,
                                EventsData {
                                    buffer: buffer.borrow().clone(),
                                    run: run_info.clone(),
                                    stages: stages.clone(),
                                    status: StreamStatus::Reconnecting,
                                },
                            );
                        }
                        Err(replay_error) => {
                            error.set(Some(replay_error));
                            gloo_timers::future::TimeoutFuture::new(1_000).await;
                            if *generation.peek() != request_generation {
                                return;
                            }
                            continue;
                        }
                    }
                }
                update_data(&mut data, |current| EventsData {
                    status: StreamStatus::Reconnecting,
                    ..current.clone()
                });
                let cursor = buffer.borrow().cursor();
                let result = stream::attach(&run, cursor, |item| {
                    if *generation.peek() != request_generation {
                        return stream::Append::Gap;
                    }
                    let append = buffer.borrow_mut().append(item);
                    if matches!(
                        &append,
                        stream::Append::Added(_) | stream::Append::Duplicate
                    ) && *generation.peek() == request_generation
                    {
                        let snapshot = buffer.borrow().clone();
                        update_data(&mut data, |current| EventsData {
                            buffer: snapshot,
                            status: StreamStatus::Live,
                            ..current.clone()
                        });
                    }
                    append
                })
                .await;
                if *generation.peek() != request_generation {
                    return;
                }
                match result {
                    Ok(()) => {
                        let latest = run.run().await;
                        if *generation.peek() != request_generation {
                            return;
                        }
                        if latest.as_ref().is_ok_and(Run::running) {
                            update_data(&mut data, |current| EventsData {
                                status: StreamStatus::Reconnecting,
                                ..current.clone()
                            });
                            gloo_timers::future::TimeoutFuture::new(1_000).await;
                            continue;
                        }
                        update_data(&mut data, |current| EventsData {
                            status: StreamStatus::Stale,
                            ..current.clone()
                        });
                        return;
                    }
                    Err(next_error) => {
                        error.set(Some(next_error.clone()));
                        if stream::recovery(&mut buffer.borrow_mut(), &next_error)
                            == stream::Recovery::ResetAndReplay
                        {
                            replay_required = true;
                            continue;
                        }
                        gloo_timers::future::TimeoutFuture::new(1_000).await;
                        if *generation.peek() != request_generation {
                            return;
                        }
                    }
                }
            }
        });
    });
    let loaded = data();
    let Some(current) = loaded.as_ref().and_then(|result| result.as_ref().ok()) else {
        return rsx! {
            EvidenceShell { context, active: Some(EvidenceTab::Events), stages: None,
                h1 { "Run Events" }
                ViewToggle { waterfall: waterfall(), on_change: move |next| { waterfall.set(next); shell::set_query("view", (!next).then_some("events"), true); } }
                match loaded.as_ref() {
                    None => if waterfall() { rsx! { shell::Loading { label: "Loading waterfall…" } } } else { rsx! { shell::Loading { label: "Loading events…" } } },
                    Some(Err(load_error)) => {
                        let (title, description) = events::error_copy(waterfall(), load_error.status);
                        rsx! { shell::Failure { title: title.to_owned(), message: shell::error_text(load_error, &description), on_retry: move |_| shell::retry(&mut revision) } }
                    }
                    _ => rsx! {},
                }
            }
        };
    };
    let items = current.buffer.items().to_vec();
    let stages = items
        .iter()
        .filter_map(stream::stage_label)
        .collect::<std::collections::BTreeSet<_>>();
    let selected_categories = categories();
    let available_categories = CATEGORIES
        .iter()
        .map(|category| (*category).to_owned())
        .collect::<std::collections::HashSet<_>>();
    let category_summary =
        stream::category_summary(Some(&selected_categories), &available_categories);
    let views = events::filtered(
        &items,
        &search(),
        Some(&selected_categories),
        stage().as_deref(),
        order(),
    );
    let origin_ms = timestamp_millis(&current.run.timestamps.created_at);
    let rows = events::waterfall(&items);
    let phases = stream::phases(&items, origin_ms);
    let filtering =
        !search().is_empty() || selected_categories != available_categories || stage().is_some();
    let stream_status = current.status;
    rsx! {
        EvidenceShell { context: context.clone(), active: Some(EvidenceTab::Events), stages: Some(Ok(current.stages.clone())),
            h1 { "Run Events" }
            ViewToggle { waterfall: waterfall(), on_change: move |next| { waterfall.set(next); shell::set_query("view", (!next).then_some("events"), true); open.set(None); } }
            span { role: "status", "Stream: {stream_status.label()}" }
            button { r#type: "button", onclick: move |_| shell::retry(&mut revision), "Reload events" }
            if let Some(next_error) = error() {
                shell::Notice { message: shell::error_text(&next_error, "Live events were interrupted."), error: true, on_retry: Some(EventHandler::new(move |_| shell::retry(&mut revision))) }
            }
            if waterfall() {
                Waterfall { phases, rows, stages: current.stages.clone(), origin_ms }
            } else {
                div { class: "run-outputs-event-controls",
                    label { r#for: "run-outputs-event-search", "Search events" }
                    input { id: "run-outputs-event-search", r#type: "search", placeholder: "Search events", value: "{search}", oninput: move |event| search.set(event.value()) }
                    fieldset { id: "run-outputs-event-category", aria_label: "Categories",
                        legend { "{category_summary}" }
                        for item in CATEGORIES {
                            label { r#for: "run-outputs-event-category-{item}",
                                input {
                                    id: "run-outputs-event-category-{item}",
                                    r#type: "checkbox",
                                    value: "{item}",
                                    checked: selected_categories.contains(item),
                                    onchange: move |event| {
                                        let mut selected = categories.peek().clone();
                                        if event.checked() {
                                            selected.insert(item.to_owned());
                                        } else {
                                            selected.remove(item);
                                        }
                                        categories.set(selected);
                                    }
                                }
                                "{item}"
                            }
                        }
                    }
                    label { r#for: "run-outputs-event-stage", "Stage" }
                    select { id: "run-outputs-event-stage", value: stage().unwrap_or_default(), onchange: move |event| stage.set((!event.value().is_empty()).then(|| event.value())),
                        option { value: "", selected: stage().is_none(), "All stages" }
                        for item in stages { option { value: "{item}", selected: stage().as_deref() == Some(item.as_str()), "{item}" } }
                    }
                    button { r#type: "button", onclick: move |_| order.set(if order() == EventOrder::NewestFirst { EventOrder::OldestFirst } else { EventOrder::NewestFirst }),
                        if order() == EventOrder::NewestFirst { "Newest first" } else { "Oldest first" }
                    }
                    if filtering {
                        button { r#type: "button", onclick: move |_| {
                            search.set(String::new());
                            categories.set(CATEGORIES.iter().map(|category| (*category).to_owned()).collect());
                            stage.set(None);
                        }, "Clear" }
                    }
                    span { role: "status", if filtering { "{views.len()} of {items.len()} items" } else { "{items.len()} items" } }
                }
                if items.is_empty() {
                    shell::Empty { title: events::empty_copy(false).0, description: events::empty_copy(false).1 }
                } else if views.is_empty() {
                    p { role: "status", "{events::no_match_copy()}" }
                } else {
                    ol { class: "run-outputs-events",
                        for view in views {
                            EventRow {
                                key: "{view.id}",
                                origin_ms,
                                open: open().as_deref() == Some(&view.id),
                                on_open: move |id: String| open.set(Some(id)),
                                on_close: move |_| { open.set(None); },
                                view,
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ViewToggle(waterfall: bool, on_change: EventHandler<bool>) -> Element {
    rsx! {
        div { class: "run-outputs-view-toggle", aria_label: "Events view",
            button { r#type: "button", aria_pressed: waterfall, onclick: move |_| on_change.call(true), "Waterfall" }
            button { r#type: "button", aria_pressed: !waterfall, onclick: move |_| on_change.call(false), "Events" }
        }
    }
}

#[component]
fn EventRow(
    view: EventView,
    origin_ms: i64,
    open: bool,
    on_open: EventHandler<String>,
    on_close: EventHandler<()>,
) -> Element {
    let id = format!("event-details:{}", view.id);
    let open_id = view.id.clone();
    let key_id = id.clone();
    let close_id = id.clone();
    let button_key_id = id.clone();
    let panel_id = format!("{id}:panel");
    let event_category = view.event_category.clone();
    let detail_category = view.event_category.clone();
    let category = view.category.clone();
    let event_name = view.event_name.clone();
    let stage = view.stage.clone().unwrap_or_else(|| "run".to_owned());
    let recorded_at =
        stream::format_duration((view.recorded_at as i64).saturating_sub(origin_ms).max(0));
    let detail_id = view.id.clone();
    let detail_cursor = view.cursor.to_string();
    let detail_kind = view.kind.clone();
    let detail = view.detail.clone();
    rsx! {
        li { class: "run-outputs-event",
            button {
                id: "{id}",
                r#type: "button",
                aria_expanded: open,
                aria_controls: "{panel_id}",
                onclick: move |_| on_open.call(open_id.clone()),
                onkeydown: move |event| {
                    if open && event.key().to_string() == "Escape" {
                        on_close.call(());
                        shell::focus_element(&button_key_id);
                        event.prevent_default();
                    }
                },
                span { "{event_category}" }
                span { "{category}" }
                span { "{event_name}" }
                span { "{stage}" }
                span { "{recorded_at}" }
            }
            if open {
                section { id: "{panel_id}", role: "dialog", aria_label: "Event details", tabindex: "-1",
                    onkeydown: move |event| {
                        if event.key().to_string() == "Escape" {
                            on_close.call(());
                            shell::focus_element(&key_id);
                            event.prevent_default();
                        }
                    },
                    h2 { "Event details" }
                    dl {
                        div { dt { "Event ID" } dd { "{detail_id}" } }
                        div { dt { "Sequence" } dd { "{detail_cursor}" } }
                        div { dt { "Transport" } dd { "{detail_kind}" } }
                        div { dt { "Category" } dd { "{detail_category}" } }
                    }
                    pre { "{detail}" }
                    button { r#type: "button", onclick: move |_| { on_close.call(()); shell::focus_element(&close_id); }, "Close details" }
                }
            }
        }
    }
}

#[component]
fn Waterfall(
    phases: Vec<stream::Phase>,
    rows: Vec<events::WaterfallRow>,
    stages: Vec<Stage>,
    origin_ms: i64,
) -> Element {
    rsx! {
        section { class: "run-outputs-waterfall", aria_label: "Run waterfall",
            div { class: "run-outputs-waterfall-axis", aria_hidden: "true", span { "0s" } }
            if phases.is_empty() && rows.is_empty() {
                shell::Empty { title: events::empty_copy(true).0, description: events::empty_copy(true).1 }
            } else {
                h2 { "Phases" }
                ol {
                    for phase in phases {
                        li { key: "{phase.label}",
                            span { "{phase.label}" }
                            span { "{stream::format_duration((phase.start_ms - origin_ms).max(0))}" }
                            span { "{phase.end_ms.map(|end| stream::format_duration((end - phase.start_ms).max(0))).unwrap_or_else(|| \"In flight\".to_owned())}" }
                        }
                    }
                }
                h2 { "Stages" }
                ol {
                    for row in &rows {
                        li {
                            key: "{row.stage}:{row.stage_key:?}",
                            span { "{row.stage}" }
                            span { "{stream::format_duration(row.first_ms.saturating_sub(origin_ms.max(0) as u64) as i64)}" }
                            span { "{stream::format_duration(row.last_ms.saturating_sub(row.first_ms) as i64)}" }
                            span { match row.status { RowStatus::Running => "Running", RowStatus::Complete => "Complete", RowStatus::Failed => "Failed" } }
                        }
                    }
                    for stage in stages.iter().filter(|stage| !rows.iter().any(|row| row.stage == stage.label())) {
                        li { key: "{stage.id}", span { "{stage.label()}" } span { "{stage.status}" } }
                    }
                }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn timestamp_millis(timestamp: &str) -> i64 {
    let value = js_sys::Date::parse(timestamp);
    value.is_finite().then_some(value as i64).unwrap_or(0)
}

#[cfg(not(target_arch = "wasm32"))]
fn timestamp_millis(_timestamp: &str) -> i64 {
    0
}
