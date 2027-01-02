use dioxus::prelude::*;
use serde_json::{Value, json};

use super::api::{ClientError, StudioClient, TaskFilters, text};
use super::common::{
    ConfirmAction, JsonView, Loading, ResourceError, ScreenContext, parse_object, schema,
};
use super::mcp_model::{
    EventFeed, MAX_PENDING_SSE_BYTES, apply_stream_frame, event_deliveries, next_cursor, sse_data,
    take_sse_frame, task_input_requests, task_rows, task_terminal,
};

#[derive(Clone, Debug, Default, PartialEq)]
enum FeedState {
    #[default]
    Idle,
    Ready(EventFeed),
}

#[component]
pub fn McpEvents(
    context: ScreenContext,
    server_id: String,
    selected: String,
    onselected: EventHandler<String>,
) -> Element {
    let client = context.client.clone();
    let drawer_context = context.clone();
    let drawer_server = server_id.clone();
    let mut retry = use_signal(|| 0usize);
    let resource_id = server_id.clone();
    let events = use_resource(move || {
        let client = client.clone();
        let id = resource_id.clone();
        let _ = retry();
        async move { client.mcp_events(&id).await }
    });
    let content = match events.read().as_ref() {
        None => rsx! { Loading { label: "events" } },
        Some(Err(error)) => {
            rsx! { ResourceError { error: error.clone(), resource: "events", onretry: move |_| retry += 1 } }
        }
        Some(Ok(data)) => {
            let items = data
                .get("events")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let rows = items.iter().map(|event| {
                let name = text(event, "name").to_owned();
                let href_name = name.clone();
                let open = onselected.clone();
                rsx! { tr { key: "{name}", td { a {
                    href: "?event={super::api::encode(&name)}",
                    onclick: move |event| { event.prevent_default(); open.call(href_name.clone()); },
                    "{name}"
                } } td { "{text(event, \"description\")}" } td { "{event_deliveries(event)}" } } }
            }).collect::<Vec<_>>();
            let drawer = if selected.is_empty() {
                None
            } else {
                items.iter().find(|event| text(event, "name") == selected).map(|event| rsx! {
                McpEventDrawer {
                    key: "{selected}",
                    context: drawer_context.clone(), server_id: drawer_server.clone(), event: event.clone(),
                    test_emit: data.get("testEmit").and_then(Value::as_bool).unwrap_or(false),
                    onclose: onselected.clone(),
                }
            })
            };
            rsx! {
                if items.is_empty() { p { "This server declares no events." } } else { table {
                    thead { tr { th { "Name" } th { "Description" } th { "Delivery" } } }
                    tbody { for row in rows { {row} } }
                } }
                if let Some(drawer) = drawer { {drawer} } else if !selected.is_empty() { p { role: "alert", "This server has no event \"{selected}\"." } }
            }
        }
    };
    rsx! { section { h2 { "Events" } {content} } }
}

#[component]
fn McpEventDrawer(
    context: ScreenContext,
    server_id: String,
    event: Value,
    test_emit: bool,
    onclose: EventHandler<String>,
) -> Element {
    let name = text(&event, "name").to_owned();
    let delivery = event_deliveries(&event);
    let can_stream = delivery.split(", ").any(|kind| kind == "push");
    let mut feed = use_signal(|| FeedState::Idle);
    let mut warning = use_signal(|| None::<String>);
    let mut generation = use_signal(|| 0u64);
    let mut emit_generation = use_signal(|| 0u64);
    let mut stream_abort = use_signal(|| None::<web_sys::AbortController>);
    let mut arguments = use_signal(|| "{}".to_string());
    let mut payload = use_signal(|| "{}".to_string());
    let mut emitting = use_signal(|| false);
    let mut emit_result = use_signal(|| None::<Result<(), String>>);
    use_drop(move || {
        generation += 1;
        emit_generation += 1;
        if let Some(controller) = stream_abort.take() {
            controller.abort();
        }
    });
    let poll_client = context.client.clone();
    let poll_server = server_id.clone();
    let poll_name = name.clone();
    let stream_client = context.client.clone();
    let stream_server = server_id.clone();
    let stream_name = name.clone();
    let emit_client = context.client.clone();
    let emit_server = server_id.clone();
    let emit_name = name.clone();
    let keyboard_close = onclose.clone();
    let current_feed = feed();
    let occurrences = match &current_feed {
        FeedState::Ready(feed) => feed.items.clone(),
        _ => Vec::new(),
    };
    let cursor = match &current_feed {
        FeedState::Ready(feed) => feed.cursor.clone(),
        _ => None,
    };
    let feed_status = match &current_feed {
        FeedState::Ready(feed) => feed.status(),
        FeedState::Idle if can_stream => "Not listening",
        FeedState::Idle => "Not polled yet",
    };
    let gap = matches!(&current_feed, FeedState::Ready(feed) if feed.gap);
    let feed_error = match &current_feed {
        FeedState::Ready(feed) => feed.error.clone(),
        _ => None,
    };
    let connecting = matches!(&current_feed, FeedState::Ready(feed) if feed.connecting);
    let busy = matches!(&current_feed, FeedState::Ready(feed) if feed.listening || feed.connecting || feed.polling);
    rsx! { aside { class: "parity-drawer", role: "dialog", aria_label: "Event details", tabindex: "0",
        onkeydown: move |event: Event<KeyboardData>| if event.key() == Key::Escape {
            event.prevent_default();
            generation += 1;
            if let Some(controller) = stream_abort.take() { controller.abort(); }
            keyboard_close.call(String::new());
        },
        header { h2 { "{name}" } button { r#type: "button", aria_label: "Close event", onclick: move |_| {
            generation += 1;
            if let Some(controller) = stream_abort.take() { controller.abort(); }
            onclose.call(String::new());
        }, "×" } }
        p { "{text(&event, \"description\")}" } p { "Delivery: {delivery}" }
        super::mcp_server::Schema { title: "Arguments", schema: schema(&event, "inputSchema"), empty: "This event takes no arguments." }
        super::mcp_server::Schema { title: "Payload", schema: schema(&event, "payloadSchema"), empty: "No payload schema defined." }
        label { r#for: "event-arguments", "Arguments (JSON object)" }
        textarea { id: "event-arguments", value: "{arguments()}", oninput: move |event| arguments.set(event.value()) }
        if can_stream {
            button { r#type: "button", disabled: busy, onclick: move |_| {
                let arguments = match parse_object(&arguments()) {
                    Ok(value) => value,
                    Err(error) => {
                        let mut current = match feed() { FeedState::Ready(feed) => feed, FeedState::Idle => EventFeed::default() };
                        current.error = Some(error);
                        feed.set(FeedState::Ready(current));
                        return;
                    }
                };
                warning.set(None);
                let client = stream_client.clone();
                let server = stream_server.clone();
                let name = stream_name.clone();
                let prior = match feed() { FeedState::Ready(feed) => feed, _ => EventFeed::default() };
                generation += 1;
                let current = generation();
                let controller = web_sys::AbortController::new().ok();
                stream_abort.set(controller.clone());
                let mut initial = prior;
                initial.connecting = true;
                initial.listening = false;
                initial.polled = false;
                initial.error = None;
                feed.set(FeedState::Ready(initial.clone()));
                spawn(async move {
                    let body = StudioClient::event_request_body(arguments, initial.cursor.clone().as_deref());
                    let next = std::rc::Rc::new(std::cell::RefCell::new(initial));
                    let stream_feed = next.clone();
                    let result = stream_event(&client, &server, &name, body, controller.as_ref(), move |frame| {
                        if generation() != current { return; }
                        let mut next = stream_feed.borrow_mut();
                        if let Some(message) = apply_stream_frame(&mut next, frame) { warning.set(Some(message)); }
                        feed.set(FeedState::Ready((*next).clone()));
                    }).await;
                    if generation() != current { return; }
                    stream_abort.set(None);
                    let mut next = next.borrow_mut();
                    apply_stream_frame(&mut next, &json!({"type": "terminated"}));
                    if let Err(error) = result { next.error = Some(error); }
                    feed.set(FeedState::Ready((*next).clone()));
                });
            }, if connecting { "Connecting…" } else { "Start" } }
            button { r#type: "button", disabled: !busy, onclick: move |_| {
                generation += 1;
                warning.set(None);
                if let Some(controller) = stream_abort.take() { controller.abort(); }
                let mut prior = match feed() { FeedState::Ready(feed) => feed, _ => EventFeed::default() };
                prior.connecting = false;
                prior.listening = false;
                prior.error = None;
                feed.set(FeedState::Ready(prior));
            }, "Stop" }
        } else {
            button { r#type: "button", disabled: busy, onclick: move |_| {
                let arguments = match parse_object(&arguments()) {
                    Ok(value) => value,
                    Err(error) => {
                        let mut current = match feed() { FeedState::Ready(feed) => feed, FeedState::Idle => EventFeed::default() };
                        current.error = Some(error);
                        feed.set(FeedState::Ready(current));
                        return;
                    }
                };
                let client = poll_client.clone();
                let server = poll_server.clone();
                let name = poll_name.clone();
                let prior = match feed() { FeedState::Ready(feed) => feed, _ => EventFeed::default() };
                generation += 1;
                let current = generation();
                warning.set(None);
                let mut pending = prior.clone();
                pending.polling = true;
                pending.polled = false;
                pending.error = None;
                feed.set(FeedState::Ready(pending));
                spawn(async move {
                    let result = client.poll_mcp_event(&server, &name, arguments, prior.cursor.as_deref()).await;
                    if generation() != current { return; }
                    let mut next = prior;
                    next.polling = false;
                    match result {
                        Ok(page) => { next.apply_page(&page); next.polled = true; next.error = None; }
                        Err(error) => next.error = Some(event_error(error)),
                    }
                    feed.set(FeedState::Ready(next));
                });
            }, if busy { "Polling…" } else { "Poll once" } }
        }
        if let Some(message) = feed_error { p { role: "alert", "{message}" } }
        if let Some(message) = warning() { p { role: "alert", "{message}" } }
        if context.can_edit_mcp() && test_emit && event.get("emittable").and_then(Value::as_bool) == Some(true) {
            section { aria_label: "Send test event", h3 { "Send test event" }
                label { r#for: "event-payload", "Payload (JSON object)" }
                textarea { id: "event-payload", value: "{payload()}", oninput: move |event| payload.set(event.value()) }
                button { r#type: "button", disabled: emitting(), onclick: move |_| {
                    let data = match parse_object(&payload()) { Ok(value) => value, Err(error) => { emit_result.set(Some(Err(error))); return; } };
                    emitting.set(true);
                    emit_result.set(None);
                    let client = emit_client.clone();
                    let server = emit_server.clone();
                    let name = emit_name.clone();
                    emit_generation += 1;
                    let current = emit_generation();
                    spawn(async move {
                        let result = client.emit_mcp_event(&server, &name, data).await.map(|_| ()).map_err(|error| error.to_string());
                        if emit_generation() == current { emit_result.set(Some(result)); emitting.set(false); }
                    });
                }, if emitting() { "Sending…" } else { "Send test event" } }
                match emit_result() { Some(Ok(())) => rsx! { p { role: "status", "Test event sent." } }, Some(Err(error)) => rsx! { ErrorNotice { message: error, onretry: move |_| emit_result.set(None) } }, None => rsx! {} }
            }
        }
        section { h3 { "Occurrences" } p { role: "status", "Feed status: {feed_status}" }
            if gap { p { role: "alert", "{super::mcp_model::GAP_MESSAGE}" } }
            if occurrences.is_empty() { p { "No occurrences received." } } else { ul { for (index, occurrence) in occurrences.iter().enumerate() {
                li { key: "{index}", JsonView { value: occurrence.clone() } }
            } } }
            if let Some(cursor) = cursor { p { "Cursor: {cursor}" } }
        }
    } }
}

fn event_error(error: ClientError) -> String {
    match error.status {
        Some(401) => "Session Expired. Please log in again before reading events.".to_owned(),
        Some(403) => {
            "Permission Denied. You do not have permission to read these events.".to_owned()
        }
        _ => error.to_string(),
    }
}

async fn stream_event(
    client: &StudioClient,
    server_id: &str,
    name: &str,
    body: Value,
    controller: Option<&web_sys::AbortController>,
    mut on_frame: impl FnMut(&Value),
) -> Result<(), String> {
    let project = client
        .required_project_id()
        .map_err(|error| error.to_string())?;
    let signal = controller.map(web_sys::AbortController::signal);
    let response = gloo_net::http::Request::post(&client.event_stream_url(server_id, name))
        .header("accept", "text/event-stream")
        .header("X-Scarlett-Project", project)
        .abort_signal(signal.as_ref())
        .json(&body)
        .map_err(|error| error.to_string())?
        .send()
        .await
        .map_err(|error| error.to_string())?;
    if !response.ok() {
        let status = response.status();
        let body = response.text().await.map_err(|error| error.to_string())?;
        return match super::api::decode_body(status, &body) {
            Ok(_) => Err(format!("Event stream failed with status {status}")),
            Err(error) => Err(event_error(error)),
        };
    }
    let body = response
        .body()
        .ok_or_else(|| "Response body is null".to_owned())?;
    let reader = web_sys::ReadableStreamDefaultReader::new(&body)
        .map_err(|_| "Could not read event stream".to_owned())?;
    let result = read_event_stream(&reader, &mut on_frame).await;
    let _ = reader.cancel();
    reader.release_lock();
    result
}

async fn read_event_stream(
    reader: &web_sys::ReadableStreamDefaultReader,
    on_frame: &mut impl FnMut(&Value),
) -> Result<(), String> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    let decoder =
        web_sys::TextDecoder::new().map_err(|_| "Could not create stream decoder".to_owned())?;
    let options = web_sys::TextDecodeOptions::new();
    options.set_stream(true);
    let mut pending = String::new();
    loop {
        let result = JsFuture::from(reader.read())
            .await
            .map_err(|_| "Event stream interrupted".to_owned())?;
        let done = js_sys::Reflect::get(&result, &"done".into())
            .ok()
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        if done {
            break;
        }
        let bytes = js_sys::Reflect::get(&result, &"value".into())
            .map_err(|_| "Invalid stream chunk".to_owned())?
            .dyn_into::<js_sys::Uint8Array>()
            .map_err(|_| "Invalid stream chunk".to_owned())?;
        pending.push_str(
            &decoder
                .decode_with_js_u8_array_and_options(&bytes, &options)
                .map_err(|_| "Invalid event stream encoding".to_owned())?,
        );
        while let Some(frame) = take_sse_frame(&mut pending) {
            if accept_event_frame(&frame, on_frame)? {
                return Ok(());
            }
        }
        if pending.len() > MAX_PENDING_SSE_BYTES {
            return Err("Event stream exceeded the pending frame size limit".to_owned());
        }
    }
    pending.push_str(
        &decoder
            .decode()
            .map_err(|_| "Invalid event stream encoding".to_owned())?,
    );
    while let Some(frame) = take_sse_frame(&mut pending) {
        if accept_event_frame(&frame, on_frame)? {
            return Ok(());
        }
    }
    if !pending.trim().is_empty() {
        accept_event_frame(&pending, on_frame)?;
    }
    Ok(())
}

fn accept_event_frame(frame: &str, on_frame: &mut impl FnMut(&Value)) -> Result<bool, String> {
    let Some(data) = sse_data(frame) else {
        return if frame.len() > MAX_PENDING_SSE_BYTES {
            Err("Event stream contained an oversized frame".to_owned())
        } else {
            Ok(false)
        };
    };
    if data == "[DONE]" {
        return Ok(true);
    }
    let value =
        serde_json::from_str(&data).map_err(|error| format!("Invalid event frame: {error}"))?;
    on_frame(&value);
    Ok(false)
}

#[derive(Clone, Debug, Default, PartialEq)]
struct TaskPage {
    tasks: Vec<Value>,
    cursor: Option<String>,
    unavailable: Option<String>,
}

fn latest_page_value(
    initial: &TaskPage,
    extras: &[TaskPage],
    value: impl Fn(&TaskPage) -> Option<String>,
) -> Option<String> {
    value(extras.last().unwrap_or(initial))
}

fn tasks_active(initial: &TaskPage, extras: &[TaskPage]) -> bool {
    std::iter::once(initial)
        .chain(extras)
        .flat_map(|page| page.tasks.iter())
        .any(|task| !task_terminal(task))
}

#[component]
pub fn McpTasks(
    context: ScreenContext,
    server_id: String,
    selected: String,
    status: Option<String>,
    surface: Option<String>,
    client: Option<String>,
    onselected: EventHandler<String>,
    onfilters: EventHandler<(Option<String>, Option<String>, Option<String>)>,
) -> Element {
    let mut retry = use_signal(|| 0usize);
    let resource_client = context.client.clone();
    let resource_server = server_id.clone();
    let resource_status = status.clone();
    let resource_surface = surface.clone();
    let resource_client_filter = client.clone();
    let tasks = use_resource(move || {
        let client = resource_client.clone();
        let server = resource_server.clone();
        let filters = TaskFilters {
            status: resource_status.clone().filter(|value| !value.is_empty()),
            surface: resource_surface.clone().filter(|value| !value.is_empty()),
            client: resource_client_filter
                .clone()
                .filter(|value| !value.is_empty()),
            limit: Some(50),
            ..Default::default()
        };
        let _ = retry();
        async move {
            client
                .mcp_tasks(&server, filters)
                .await
                .map(|value| TaskPage {
                    tasks: task_rows(&value),
                    cursor: next_cursor(&value),
                    unavailable: value
                        .get("unavailable")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
        }
    });
    let mut extra_pages = use_signal(Vec::<TaskPage>::new);
    let mut more_error = use_signal(|| None::<ClientError>);
    let mut loading_more = use_signal(|| false);
    let mut more_generation = use_signal(|| 0u64);
    let mut find_generation = use_signal(|| 0u64);
    let more_client = context.client.clone();
    let more_server = server_id.clone();
    let drawer_context = context.clone();
    let drawer_server = server_id.clone();
    let list_retry = retry;
    let find_client = context.client.clone();
    let find_server = server_id.clone();
    let mut find_id = use_signal(String::new);
    let mut find_result = use_signal(|| None::<Result<Option<Value>, ClientError>>);
    let mut refresh_generation = use_signal(|| 0u64);
    let task_resource = tasks;
    use_effect(move || {
        let active = match &*task_resource.read() {
            Some(Ok(page)) => tasks_active(page, &extra_pages()),
            _ => false,
        };
        refresh_generation += 1;
        let current = refresh_generation.peek();
        if active {
            spawn(async move {
                if super::common::sleep(2000).await && refresh_generation.peek() == current {
                    task_resource.restart();
                }
            });
        }
    });
    use_drop(move || {
        refresh_generation += 1;
        more_generation += 1;
        find_generation += 1;
    });
    let content = match tasks.read().as_ref() {
        None => rsx! { Loading { label: "tasks" } },
        Some(Err(error)) => {
            rsx! { ResourceError { error: error.clone(), resource: "tasks", onretry: move |_| {
                retry += 1;
                extra_pages.set(Vec::new());
                more_error.set(None);
                more_generation += 1;
                loading_more.set(false);
                find_generation += 1;
                find_result.set(None);
            } } }
        }
        Some(Ok(page)) => {
            let extras = extra_pages();
            let page_tasks = std::iter::once(page)
                .chain(extras.iter())
                .flat_map(|page| page.tasks.clone())
                .collect::<Vec<_>>();
            let cursor = latest_page_value(page, &extras, |page| page.cursor.clone());
            let unavailable = latest_page_value(page, &extras, |page| page.unavailable.clone());
            let rows = page_tasks.iter().map(|task| {
                let key = text(task, "taskKey").to_owned();
                let open = onselected.clone();
                rsx! { tr { key: "{key}",
                    td { "{text(task, \"surface\")}" }
                    td { "{text(task, \"status\")}" }
                    td { "{text(task, \"createdAt\")}" }
                    td { "{text(task, \"lastUpdatedAt\")}" }
                    td { if text(task, "expiresAt").is_empty() { "never" } else { "{text(task, \"expiresAt\")}" } }
                    td { "{task_input_requests(task).len()}" }
                    td { a { href: "?task={super::api::encode(&key)}", onclick: move |event| { event.prevent_default(); open.call(key.clone()); }, "{text(task, \"taskKey\")}" } }
                    td { "{text(task, \"clientLabel\")}" }
                } }
            }).collect::<Vec<_>>();
            let status_filter = onfilters.clone();
            let surface_filter = onfilters.clone();
            let client_filter = onfilters.clone();
            let status_surface = surface.clone();
            let status_client = client.clone();
            let surface_status = status.clone();
            let surface_client = client.clone();
            let client_status = status.clone();
            let client_surface = surface.clone();
            let find_open = onselected.clone();
            let status_value = status.clone().unwrap_or_default();
            let surface_value = surface.clone().unwrap_or_default();
            let client_value = client.clone().unwrap_or_default();
            rsx! {
                div { class: "parity-task-filters",
                    label { r#for: "task-status", "Status" }
                    input { id: "task-status", value: "{status_value}", onchange: move |event| status_filter.call(((!event.value().is_empty()).then(|| event.value()), status_surface.clone(), status_client.clone())) }
                    label { r#for: "task-surface", "Surface" }
                    input { id: "task-surface", value: "{surface_value}", onchange: move |event| surface_filter.call((surface_status.clone(), (!event.value().is_empty()).then(|| event.value()), surface_client.clone())) }
                    label { r#for: "task-client", "Client" }
                    input { id: "task-client", value: "{client_value}", onchange: move |event| client_filter.call((client_status.clone(), client_surface.clone(), (!event.value().is_empty()).then(|| event.value()))) }
                }
                div { class: "parity-task-find",
                    label { r#for: "task-find", "Find by MCP task id" }
                    input { id: "task-find", value: "{find_id()}", oninput: move |event| find_id.set(event.value()) }
                    button { r#type: "button", disabled: find_id().trim().is_empty(), onclick: move |_| {
                        let id = find_id();
                        let client = find_client.clone();
                        let server = find_server.clone();
                        find_generation += 1;
                        let current = find_generation();
                        spawn(async move {
                            let result = client.find_mcp_task(&server, &id).await;
                            if find_generation() == current { find_result.set(Some(result)); }
                        });
                    }, "Find" }
                    match find_result() {
                        Some(Ok(Some(task))) => rsx! { div { role: "status", p { "Found task {text(&task, \"taskKey\")}" } button { r#type: "button", onclick: move |_| find_open.call(text(&task, "taskKey").to_owned()), "Open task" } } },
                        Some(Ok(None)) => rsx! { p { role: "alert", "No task with that MCP task id was found." } },
                        Some(Err(error)) => rsx! { ResourceError { error, resource: "task lookup", onretry: move |_| find_result.set(None) } },
                        None => rsx! {},
                    }
                }
                if let Some(reason) = &unavailable { p { "{reason}" } }
                if rows.is_empty() { p { "No tasks match these filters." } } else { table {
                    thead { tr { th { "Surface" } th { "Status" } th { "Created" } th { "Updated" } th { "Expires" } th { "Inputs" } th { "Key" } th { "Client" } } }
                    tbody { for row in rows { {row} } }
                } }
                if cursor.is_some() { button { r#type: "button", disabled: loading_more(), onclick: move |_| {
                    let request_client = more_client.clone();
                    let server = more_server.clone();
                    let filters = TaskFilters {
                        status: status.clone().filter(|value| !value.is_empty()),
                        surface: surface.clone().filter(|value| !value.is_empty()),
                        client: client.clone().filter(|value| !value.is_empty()),
                        cursor: cursor.clone(),
                        limit: Some(50),
                        ..Default::default()
                    };
                    loading_more.set(true);
                    more_error.set(None);
                    more_generation += 1;
                    let current = more_generation();
                    spawn(async move {
                        let result = request_client.mcp_tasks(&server, filters).await.map(|value| TaskPage {
                            tasks: task_rows(&value), cursor: next_cursor(&value),
                            unavailable: value.get("unavailable").and_then(Value::as_str).map(str::to_owned),
                        });
                        if more_generation() == current {
                            match result {
                                Ok(page) => extra_pages.push(page),
                                Err(error) => more_error.set(Some(error)),
                            }
                            loading_more.set(false);
                        }
                    });
                }, if loading_more() { "Loading…" } else { "Load more" } } }
                if let Some(error) = more_error() { ResourceError { error, resource: "more tasks", onretry: move |_| more_error.set(None) } }
                if !selected.is_empty() {
                        McpTaskDrawer {
                        key: "{selected}", context: drawer_context.clone(), server_id: drawer_server.clone(), task_key: selected.clone(),
                        onclose: onselected.clone(), onchanged: move |_| list_retry += 1,
                    }
                }
            }
        }
    };
    rsx! { section { h2 { "Tasks" } {content} } }
}

#[component]
fn McpTaskDrawer(
    context: ScreenContext,
    server_id: String,
    task_key: String,
    onclose: EventHandler<String>,
    onchanged: EventHandler<()>,
) -> Element {
    let client = context.client.clone();
    let id = server_id.clone();
    let key = task_key.clone();
    let mut retry = use_signal(|| 0usize);
    let mut pending = use_signal(|| false);
    let mut action_error = use_signal(|| None::<String>);
    let mut action_generation = use_signal(|| 0u64);
    let mut confirm_cancel = use_signal(|| false);
    let task = use_resource(move || {
        let client = client.clone();
        let server = id.clone();
        let key = key.clone();
        let _ = retry();
        async move {
            client
                .mcp_task(&server, &key)
                .await
                .map_err(|error| error.to_string())
        }
    });
    let mut refresh_generation = use_signal(|| 0u64);
    let task_resource = task;
    use_effect(move || {
        let active = matches!(&*task_resource.read(), Some(Ok(Some(task))) if !task_terminal(task));
        refresh_generation += 1;
        let current = refresh_generation.peek();
        if active {
            spawn(async move {
                if super::common::sleep(2000).await && refresh_generation.peek() == current {
                    task_resource.restart();
                }
            });
        }
    });
    use_drop(move || {
        refresh_generation += 1;
        action_generation += 1;
    });
    let loaded = task.read().clone();
    let close = onclose.clone();
    let changed = onchanged.clone();
    rsx! { aside { class: "parity-drawer", role: "dialog", aria_label: "Task details", tabindex: "0",
        onkeydown: move |event: Event<KeyboardData>| if event.key() == Key::Escape {
            event.prevent_default();
            close.call(String::new());
        },
        header { h2 { "Task" } button { r#type: "button", aria_label: "Close task", onclick: move |_| onclose.call(String::new()), "×" } }
        match loaded {
            None => rsx! { Loading { label: "task" } },
            Some(Err(error)) => rsx! { ErrorNotice { message: error, onretry: move |_| retry += 1 } },
            Some(Ok(None)) => rsx! { p { "This task is no longer listed." } },
            Some(Ok(Some(task))) => {
                let action_task = task.clone();
                let action_server = server_id.clone();
                let cancel_client = context.client.clone();
                let cancel_server = server_id.clone();
                let cancel_task = task.clone();
                rsx! {
                    h3 { "{text(&task, \"surface\")} task" }
                    dl {
                        dt { "Status" } dd { "{text(&task, \"status\")}" }
                        if !text(&task, "statusMessage").is_empty() { dt { "Message" } dd { "{text(&task, \"statusMessage\")}" } }
                        dt { "Created" } dd { "{text(&task, \"createdAt\")}" }
                        dt { "Updated" } dd { "{text(&task, \"lastUpdatedAt\")}" }
                        dt { "Expires" } dd { if text(&task, "expiresAt").is_empty() { "never" } else { "{text(&task, \"expiresAt\")}" } }
                        dt { "Inputs" } dd { "{task_input_requests(&task).len()}" }
                        dt { "Task key" } dd { "{text(&task, \"taskKey\")}" }
                        dt { "Client" } dd { "{text(&task, \"clientLabel\")}" }
                        dt { "Client key" } dd { "{text(&task, \"principalKey\")}" }
                    }
                    p { "Keys are hashes: the task id and the client's credentials stay with the client that started the task." }
                    for (key, request) in task_input_requests(&task) {
                        TaskInputRequest { key: "{key}", request_key: key, request: request.clone(), task: action_task.clone(), server_id: action_server.clone(), context: context.clone(), can_edit: context.can_edit_mcp(), pending, action_error, action_generation, onchanged: move |_| { retry += 1; onchanged.call(()); } }
                    }
                    if !task_terminal(&task) && context.can_edit_mcp() {
                        button { r#type: "button", disabled: pending(), onclick: move |_| {
                            if pending.peek() { return; }
                            confirm_cancel.set(true);
                        }, "Cancel task" }
                        if confirm_cancel() {
                            ConfirmAction {
                                title: "Cancel task?".to_owned(),
                                description: "This stops the running task and cannot be undone.".to_owned(),
                                confirm_label: "Cancel task",
                                pending: pending(),
                                oncancel: move |_| confirm_cancel.set(false),
                                onconfirm: move |_| {
                                    if pending.peek() { return; }
                                    pending.set(true);
                                    action_error.set(None);
                                    action_generation += 1;
                                    let generation = action_generation();
                                    let client = cancel_client.clone();
                                    let server = cancel_server.clone();
                                    let key = text(&cancel_task, "taskKey").to_owned();
                                    spawn(async move {
                                        let result = client.cancel_mcp_task(&server, &key).await.map_err(|error| request_error(&error.to_string()));
                                        if action_generation() != generation { return; }
                                        pending.set(false);
                                        confirm_cancel.set(false);
                                        match result { Ok(_) => { retry += 1; changed.call(()); }, Err(error) => action_error.set(Some(error)) }
                                    });
                                },
                            }
                        }
                    } else if !task_terminal(&task) { p { "Cancelling or answering a task needs the mcp:write permission." } }
                    if let Some(error) = action_error() { ErrorNotice { message: error, onretry: move |_| action_error.set(None) } }
                    if let Some(result) = task.get("result") { section { h3 { "Result" } JsonView { value: result.clone() } } }
                    if let Some(error) = task.get("error") { section { h3 { "Error" } JsonView { value: error.clone() } } }
                }
            }
        }
    } }
}

#[component]
fn TaskInputRequest(
    request_key: String,
    request: Value,
    task: Value,
    server_id: String,
    context: ScreenContext,
    can_edit: bool,
    pending: Signal<bool>,
    action_error: Signal<Option<String>>,
    mut action_generation: Signal<u64>,
    onchanged: EventHandler<()>,
) -> Element {
    let mut answer = use_signal(|| "{}".to_owned());
    let mut confirm_decline = use_signal(|| false);
    let client = context.client.clone();
    let key = request_key;
    let answer_id = format!("task-answer-{key}");
    let accept_key = key.clone();
    let decline_key = key.clone();
    let accept_client = client.clone();
    let accept_server = server_id.clone();
    let accept_task = task.clone();
    let decline_client = client.clone();
    let decline_server = server_id.clone();
    rsx! { section { key: "{key}", aria_label: "Input request {key}", h3 { "Input requested" }
        if text(&request, "method") == "elicitation/create" {
            p { "{text(request.get(\"params\").unwrap_or(&Value::Null), \"message\")}" }
            label { r#for: "{answer_id}", "Response (JSON object)" }
            textarea { id: "{answer_id}", value: "{answer()}", oninput: move |event| answer.set(event.value()) }
            if can_edit {
                button { r#type: "button", disabled: pending(), onclick: move |_| {
                    if pending.peek() { return; }
                    let value = match parse_object(&answer()) { Ok(value) => value, Err(error) => { action_error.set(Some(error)); return; } };
                    let response = json!({(accept_key.clone()): {"action": "accept", "content": value}});
                    pending.set(true);
                    action_error.set(None);
                    action_generation += 1;
                    let generation = action_generation();
                    let client = accept_client.clone();
                    let server = accept_server.clone();
                    let task_key = text(&accept_task, "taskKey").to_owned();
                    spawn(async move {
                        let result = client.answer_mcp_task(&server, &task_key, response).await.map_err(|error| request_error(&error.to_string()));
                        if action_generation() != generation { return; }
                        pending.set(false);
                        match result { Ok(_) => onchanged.call(()), Err(error) => action_error.set(Some(error)) }
                    });
                }, "Accept" }
                button { r#type: "button", disabled: pending(), onclick: move |_| {
                    if pending.peek() { return; }
                    confirm_decline.set(true);
                }, "Decline" }
                if confirm_decline() {
                    ConfirmAction {
                        title: "Decline input request?".to_owned(),
                        description: "The client will receive a declined response and the task may stop waiting for input.".to_owned(),
                        confirm_label: "Decline request",
                        pending: pending(),
                        oncancel: move |_| confirm_decline.set(false),
                        onconfirm: move |_| {
                            if pending.peek() { return; }
                            let response = json!({(decline_key.clone()): {"action": "decline"}});
                            pending.set(true);
                            action_error.set(None);
                            action_generation += 1;
                            let generation = action_generation();
                            let client = decline_client.clone();
                            let server = decline_server.clone();
                            let task_key = text(&task, "taskKey").to_owned();
                            spawn(async move {
                                let result = client.answer_mcp_task(&server, &task_key, response).await.map_err(|error| request_error(&error.to_string()));
                                if action_generation() != generation { return; }
                                pending.set(false);
                                confirm_decline.set(false);
                                match result { Ok(_) => onchanged.call(()), Err(error) => action_error.set(Some(error)) }
                            });
                        },
                    }
                }
            }
        } else {
            p { "Studio can't answer a {text(&request, \"method\")} request; the client that started the task has to." }
        }
        JsonView { value: request }
    } }
}

fn request_error(message: &str) -> String {
    if message == "Task not found" {
        "The task is no longer waiting for this; the list has been refreshed.".into()
    } else {
        message.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_ends_the_frame_without_emitting_it() {
        let mut received = Vec::new();
        assert!(
            accept_event_frame("data: [DONE]", &mut |frame| received.push(frame.clone())).unwrap()
        );
        assert!(received.is_empty());
        assert!(
            !accept_event_frame("data: {\"type\":\"heartbeat\"}", &mut |frame| received
                .push(frame.clone()))
            .unwrap()
        );
        assert_eq!(received.len(), 1);
    }

    #[test]
    fn task_errors_distinguish_authentication_from_permission() {
        assert!(event_error(ClientError::new(Some(401), "no")).contains("Session Expired"));
        assert!(event_error(ClientError::new(Some(403), "no")).contains("Permission Denied"));
    }

    #[test]
    fn terminal_extra_page_does_not_restore_the_initial_cursor() {
        let initial = TaskPage {
            cursor: Some("first".into()),
            unavailable: Some("initial".into()),
            ..Default::default()
        };
        let extras = vec![
            TaskPage {
                cursor: Some("second".into()),
                ..Default::default()
            },
            TaskPage::default(),
        ];
        assert_eq!(
            latest_page_value(&initial, &extras, |page| page.cursor.clone()),
            None
        );
        assert_eq!(
            latest_page_value(&initial, &extras, |page| page.unavailable.clone()),
            None
        );
        assert_eq!(
            latest_page_value(&initial, &[], |page| page.cursor.clone()).as_deref(),
            Some("first")
        );
    }

    #[test]
    fn polling_stops_only_when_every_loaded_task_is_terminal() {
        let mut initial = TaskPage {
            tasks: vec![json!({"status": "completed"})],
            ..Default::default()
        };
        assert!(!tasks_active(&initial, &[]));
        initial.tasks.push(json!({"status": "input_required"}));
        assert!(tasks_active(&initial, &[]));
        initial.tasks.pop();
        let extras = vec![TaskPage {
            tasks: vec![json!({"status": "working"})],
            ..Default::default()
        }];
        assert!(tasks_active(&initial, &extras));
    }
}
