use std::{collections::VecDeque, sync::Arc};

use dioxus::{core::Task, prelude::*};

use super::super::{
    AccessContext, ClientError,
    components::{error_notice_for, shell},
    live::{DebugCategory, RunStreamItem, append_live_event, filter_events},
    stream::{EventStreamClient, StreamState, StreamUpdate, StreamUpdateHandler},
};

pub fn live_events_screen(events: Arc<dyn EventStreamClient>, access: AccessContext) -> Element {
    let mut retry = use_signal(|| 0_u64);
    let mut buffer = use_signal(VecDeque::<RunStreamItem>::new);
    let mut connection = use_signal(|| "Reconnecting");
    let mut stream_error = use_signal(|| None::<ClientError>);
    let mut dropped = use_signal(|| false);
    let mut categories = use_signal(Vec::<DebugCategory>::new);
    let mut search = use_signal(String::new);
    let mut selected = use_signal(|| None::<String>);
    let run_ids = access.visible_run_ids.clone();
    let project_id = access.project_id.clone().unwrap_or_default();
    let stream_project_id = project_id.clone();
    let mut generation = use_signal(|| 0_u64);
    let mut stream_task = use_signal(|| None::<Task>);
    use_effect(move || {
        let attempt = retry();
        let current_generation = generation.peek().wrapping_add(1);
        generation.set(current_generation);
        let events = events.clone();
        let run_ids = run_ids.clone();
        let project_id = stream_project_id.clone();
        if let Some(task) = stream_task.write().take() {
            task.cancel();
        }
        let task = spawn(async move {
            connection.set("Reconnecting");
            stream_error.set(None);
            let update: StreamUpdateHandler = Box::new(move |update: StreamUpdate| {
                if *generation.peek() != current_generation {
                    return;
                }
                for item in update.items {
                    if append_live_event(&mut buffer.write(), item) {
                        dropped.set(true);
                    }
                }
                match update.state {
                    StreamState::Live => connection.set("Live"),
                    StreamState::Disconnected => {
                        connection.set("Reconnecting");
                        stream_error.set(Some(
                            ClientError::new(0, "Event stream disconnected.")
                                .at(super::super::api::ATTACH_ROUTE),
                        ));
                    }
                }
            });
            if let Err(error) = events.connect(&project_id, run_ids, attempt, update).await {
                if *generation.peek() != current_generation {
                    return;
                }
                connection.set("Reconnecting");
                stream_error.set(Some(error));
            }
        });
        stream_task.set(Some(task));
    });
    let snapshot = buffer.read().clone();
    let selected_categories = categories.read().clone();
    let rows = filter_events(&snapshot, &selected_categories, &search())
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    let filtering = !selected_categories.is_empty() || !search().is_empty();
    let selected_item = selected
        .read()
        .as_ref()
        .and_then(|key| snapshot.iter().find(|item| &item.key() == key))
        .cloned();
    let body = rsx! {
        div { class: "administration-live-events",
            div { class: "administration-live-toolbar",
                span { class: "administration-badge", role: "status", "{connection()}" }
                div { role: "group", aria_label: "Event categories",
                    button {
                        r#type: "button",
                        aria_pressed: selected_categories.is_empty(),
                        onclick: move |_| categories.set(Vec::new()),
                        if selected_categories.is_empty() { "All types" } else { "Clear types" }
                    }
                    for category in DebugCategory::ALL {
                        button {
                            key: "{category.label()}",
                            r#type: "button",
                            aria_pressed: selected_categories.contains(&category),
                            onclick: move |_| {
                                let mut current = categories.read().clone();
                                if let Some(index) = current.iter().position(|item| *item == category) {
                                    current.remove(index);
                                } else {
                                    current.push(category);
                                }
                                categories.set(current);
                            },
                            "{category.label()}"
                        }
                    }
                }
                input {
                    r#type: "search",
                    name: "event-search",
                    aria_label: "Search events",
                    placeholder: "Search events",
                    autocomplete: "off",
                    spellcheck: "false",
                    value: "{search()}",
                    oninput: move |event| search.set(event.value()),
                    onkeydown: move |event| {
                        if event.key() == Key::Escape {
                            search.set(String::new());
                        }
                    },
                }
                if filtering {
                    button { r#type: "button", onclick: move |_| {
                        categories.set(Vec::new());
                        search.set(String::new());
                    }, "Clear" }
                }
            }
            if let Some(error) = stream_error.read().as_ref() {
                {error_notice_for(error, error.route, EventHandler::new(move |()| retry += 1), !snapshot.is_empty())}
            }
            if dropped() {
                p { class: "administration-notice", role: "status", "Older events dropped; the buffer holds the newest 1000 events." }
            }
            p { class: "administration-event-count", "{rows.len()} events" }
            if rows.is_empty() {
                if filtering {
                    p { class: "administration-empty", "No events match these filters." }
                } else {
                    section { class: "administration-empty",
                        h2 { "Waiting for events" }
                        p { "This page only shows events that arrive after it's opened. Trigger or wait for activity on any run, and events will stream in here." }
                    }
                }
            } else {
                div { class: "administration-event-list",
                    for item in rows {
                        button {
                            key: "{item.key()}",
                            r#type: "button",
                            class: "administration-event-row",
                            aria_expanded: selected.read().as_deref() == Some(item.key().as_str()),
                            onclick: move |_| selected.set(Some(item.key())),
                            span { class: "administration-badge", "{item.category().label()}" }
                            span { class: "administration-badge", "{item.provenance().label()}" }
                            strong { "{item.event_name()}" }
                            span { class: "administration-mono", "{item.run_id}" }
                            time { "{item.recorded_at}" }
                        }
                    }
                }
            }
            if let Some(item) = selected_item {
                section { class: "administration-event-details", aria_label: "Event details",
                    button { r#type: "button", onclick: move |_| selected.set(None), "Close" }
                    pre { "{serde_json::to_string_pretty(&item).unwrap_or_default()}" }
                }
            }
        }
    };
    shell(
        "Live Events",
        Some(project_id.as_str()),
        Some("Live Events"),
        body,
    )
}
