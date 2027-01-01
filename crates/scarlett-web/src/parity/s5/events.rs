use dioxus::prelude::*;

use super::client::{ApiError, Run, Stage};
use super::model::events::{self, EventOrder, EventView, RowStatus};
use super::shell::{self, EvidenceShell, EvidenceTab, ScreenContext};
use super::stream::{self, EventBuffer, StreamStatus};

pub const CATEGORIES: [&str; 7] = [
    "System",
    "Petri",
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

#[component]
pub fn EventsScreen(context: ScreenContext) -> Element {
    let mut revision = use_signal(|| 0u64);
    let mut generation = use_signal(|| 0u64);
    let mut data = use_signal(|| None::<Result<EventsData, ApiError>>);
    let mut error = use_signal(|| None::<ApiError>);
    let mut waterfall = use_signal(|| context.first("view") != Some("events"));
    let mut search = use_signal(String::new);
    let mut category = use_signal(|| None::<String>);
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
            match replayed {
                Ok(_) => {
                    error.set(None);
                    data.set(Some(Ok(EventsData {
                        buffer: buffer.borrow().clone(),
                        run: run_info,
                        stages,
                        status: StreamStatus::Live,
                    })));
                }
                Err(next_error) => {
                    error.set(Some(next_error.clone()));
                    if data.peek().is_none() {
                        data.set(Some(Err(next_error)));
                    }
                    return;
                }
            }
            loop {
                if *generation.peek() != request_generation {
                    return;
                }
                if let Some(Ok(current)) = data.peek().as_ref() {
                    data.set(Some(Ok(EventsData {
                        status: StreamStatus::Reconnecting,
                        ..current.clone()
                    })));
                }
                let cursor = buffer.borrow().cursor();
                let result = stream::attach(&run, cursor, |item| {
                    let append = buffer.borrow_mut().append(item);
                    if let Some(Ok(current)) = data.peek().as_ref() {
                        data.set(Some(Ok(EventsData {
                            buffer: buffer.borrow().clone(),
                            status: StreamStatus::Live,
                            ..current.clone()
                        })));
                    }
                    append
                })
                .await;
                match result {
                    Ok(()) => {
                        if let Some(Ok(current)) = data.peek().as_ref() {
                            data.set(Some(Ok(EventsData {
                                status: StreamStatus::Stale,
                                ..current.clone()
                            })));
                        }
                        shell::retry(&mut revision);
                        return;
                    }
                    Err(next_error) => {
                        error.set(Some(next_error.clone()));
                        if next_error.message.contains("sequence gap") {
                            shell::retry(&mut revision);
                            return;
                        }
                        gloo_timers::future::TimeoutFuture::new(1_000).await;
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
                    None => rsx! { shell::Loading { label: if waterfall() { "Loading waterfall…" } else { "Loading events…" } } },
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
    let views = events::filtered(
        &items,
        &search(),
        category().as_deref(),
        stage().as_deref(),
        order(),
    );
    let origin_ms = timestamp_millis(&current.run.timestamps.created_at);
    let rows = events::waterfall(&items);
    let phases = stream::phases(&items, origin_ms);
    let filtering = !search().is_empty() || category().is_some() || stage().is_some();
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
                div { class: "s5-event-controls",
                    label { r#for: "s5-event-search", "Search events" }
                    input { id: "s5-event-search", r#type: "search", placeholder: "Search events", value: "{search}", oninput: move |event| search.set(event.value()) }
                    label { r#for: "s5-event-category", "Category" }
                    select { id: "s5-event-category", value: category().unwrap_or_default(), onchange: move |event| category.set((!event.value().is_empty()).then(|| event.value())),
                        option { value: "", "All types" }
                        for item in CATEGORIES { option { value: "{item}", "{item}" } }
                    }
                    label { r#for: "s5-event-stage", "Stage" }
                    select { id: "s5-event-stage", value: stage().unwrap_or_default(), onchange: move |event| stage.set((!event.value().is_empty()).then(|| event.value())),
                        option { value: "", "All stages" }
                        for item in stages { option { value: "{item}", "{item}" } }
                    }
                    button { r#type: "button", onclick: move |_| order.set(if order() == EventOrder::NewestFirst { EventOrder::OldestFirst } else { EventOrder::NewestFirst }),
                        if order() == EventOrder::NewestFirst { "Newest first" } else { "Oldest first" }
                    }
                    if filtering {
                        button { r#type: "button", onclick: move |_| { search.set(String::new()); category.set(None); stage.set(None); }, "Clear" }
                    }
                    span { role: "status", if filtering { "{views.len()} of {items.len()} items" } else { "{items.len()} items" } }
                }
                if items.is_empty() {
                    let (title, description) = events::empty_copy(false);
                    shell::Empty { title, description }
                } else if views.is_empty() {
                    p { role: "status", "{events::no_match_copy()}" }
                } else {
                    ol { class: "s5-events",
                        for view in views {
                            EventRow {
                                key: "{view.id}",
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
        div { class: "s5-view-toggle", aria_label: "Events view",
            button { r#type: "button", aria_pressed: waterfall, onclick: move |_| on_change.call(true), "Waterfall" }
            button { r#type: "button", aria_pressed: !waterfall, onclick: move |_| on_change.call(false), "Events" }
        }
    }
}

#[component]
fn EventRow(
    view: EventView,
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
    let recorded_at = view.recorded_at.to_string();
    let detail_id = view.id.clone();
    let detail_cursor = view.cursor.to_string();
    let detail_kind = view.kind.clone();
    let detail = view.detail.clone();
    rsx! {
        li { class: "s5-event",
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
        section { class: "s5-waterfall", aria_label: "Run waterfall",
            div { class: "s5-waterfall-axis", aria_hidden: "true", span { "0s" } }
            if phases.is_empty() && rows.is_empty() {
                let (title, description) = events::empty_copy(true);
                shell::Empty { title, description }
            } else {
                h2 { "Phases" }
                ol {
                    for phase in phases {
                        li { key: "{phase.label}",
                            span { "{phase.label}" }
                            span { "{stream::format_duration((phase.start_ms - origin_ms).max(0))}" }
                            span { phase.end_ms.map(|end| stream::format_duration((end - phase.start_ms).max(0))).unwrap_or_else(|| "In flight".to_owned()) }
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
