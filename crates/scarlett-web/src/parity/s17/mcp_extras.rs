use dioxus::prelude::*;
use serde_json::{Value, json};

use super::api::{StudioClient, text};
use super::common::{ErrorNotice, JsonView, Loading, ResourceError, ScreenContext, parse_object, schema};
use super::mcp_model::{EventFeed, apply_stream_frame, event_deliveries, next_cursor, task_input_requests, task_rows, task_terminal};

#[derive(Clone, Debug, Default, PartialEq)]
enum FeedState {
    #[default]
    Idle,
    Busy,
    Ready(EventFeed),
    Failed(String),
}

#[component]
pub fn McpEvents(context: ScreenContext, server_id: String, selected: String, onselected: EventHandler<String>) -> Element {
    let client = context.client.clone();
    let drawer_context = context.clone();
    let drawer_server = server_id.clone();
    let mut retry = use_signal(|| 0usize);
    let events = use_resource(move || { let client = client.clone(); let id = server_id.clone(); let _ = retry(); async move { client.mcp_events(&id).await } });
    let content = match events.read().as_ref() {
        None => rsx! { Loading { label: "events" } },
        Some(Err(error)) => rsx! { ResourceError { error: error.clone(), resource: "events", onretry: move |_| retry += 1 } },
        Some(Ok(data)) => {
            let items = data.get("events").and_then(Value::as_array).cloned().unwrap_or_default();
            let rows = items.iter().map(|event| {
                let name = text(event, "name").to_owned();
                rsx! { tr { key: "{name}", td { a { href: "?event={super::api::encode(&name)}", "{name}" } } td { "{text(event, \"description\")}" } td { "{event_deliveries(event)}" } } }
            }).collect::<Vec<_>>();
            let drawer = if selected.is_empty() { None } else { items.iter().find(|event| text(event, "name") == selected).map(|event| rsx! { McpEventDrawer { context: drawer_context.clone(), server_id: drawer_server.clone(), event: event.clone(), test_emit: data.get("testEmit").and_then(Value::as_bool).unwrap_or(false) } }) };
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
fn McpEventDrawer(context: ScreenContext, server_id: String, event: Value, test_emit: bool) -> Element {
    let name = text(&event, "name").to_owned();
    let delivery = event_deliveries(&event);
    let can_stream = delivery.split(", ").any(|kind| kind == "push");
    let mut feed = use_signal(|| FeedState::Idle);
    let mut warning = use_signal(|| None::<String>);
    let mut arguments = use_signal(|| "{}".to_string());
    let mut payload = use_signal(|| "{}".to_string());
    let mut emitting = use_signal(|| false);
    let mut emit_result = use_signal(|| None::<Result<(), String>>);
    let poll_client = context.client.clone();
    let poll_server = server_id.clone();
    let poll_name = name.clone();
    let stream_client = context.client.clone();
    let stream_server = server_id.clone();
    let stream_name = name.clone();
    let emit_client = context.client.clone();
    let emit_server = server_id.clone();
    let emit_name = name.clone();
    let current_feed = feed();
    let occurrences = match &current_feed { FeedState::Ready(feed) => feed.items.clone(), _ => Vec::new() };
    let cursor = match &current_feed { FeedState::Ready(feed) => feed.cursor.clone(), _ => None };
    let busy = matches!(current_feed, FeedState::Busy);
    rsx! { aside { class: "parity-drawer", aria_label: "Event details",
        header { h2 { "{name}" } a { href: ".", aria_label: "Close event", "×" } }
        p { "{text(&event, \"description\")}" } p { "Delivery: {delivery}" }
        super::mcp_server::Schema { title: "Arguments", schema: schema(&event, "inputSchema"), empty: "This event takes no arguments." }
        super::mcp_server::Schema { title: "Payload", schema: schema(&event, "payloadSchema"), empty: "No payload schema defined." }
        label { r#for: "event-arguments", "Arguments (JSON object)" }
        textarea { id: "event-arguments", value: "{arguments()}", oninput: move |event| arguments.set(event.value()) }
        if can_stream {
            button { r#type: "button", disabled: busy, onclick: move |_| {
                let arguments = match parse_object(&arguments()) { Ok(value) => value, Err(error) => { feed.set(FeedState::Failed(error)); return; } };
                let client = stream_client.clone(); let server = stream_server.clone(); let name = stream_name.clone();
                let prior = match feed() { FeedState::Ready(feed) => feed, _ => EventFeed::default() };
                feed.set(FeedState::Busy);
                spawn(async move {
                    let body = StudioClient::event_request_body(arguments, prior.cursor.as_deref());
                    match stream_event(&client, &server, &name, body).await {
                        Ok(frames) => {
                            let mut next = prior;
                            next.listening = true;
                            for frame in frames {
                                if let Some(message) = apply_stream_frame(&mut next, &frame) { warning.set(Some(message)); }
                            }
                            next.listening = false;
                            feed.set(FeedState::Ready(next));
                        }
                        Err(error) => feed.set(FeedState::Failed(error)),
                    }
                });
            }, if busy { "Connecting…" } else { "Start" } }
            button { r#type: "button", disabled: !busy, onclick: move |_| feed.set(FeedState::Idle), "Stop" }
        } else {
            button { r#type: "button", disabled: busy, onclick: move |_| {
                let arguments = match parse_object(&arguments()) { Ok(value) => value, Err(error) => { feed.set(FeedState::Failed(error)); return; } };
                let client = poll_client.clone(); let server = poll_server.clone(); let name = poll_name.clone();
                let prior = match feed() { FeedState::Ready(feed) => feed, _ => EventFeed::default() };
                feed.set(FeedState::Busy);
                spawn(async move {
                    match client.poll_mcp_event(&server, &name, arguments, prior.cursor.as_deref()).await {
                        Ok(page) => { let mut next = prior; next.apply_page(&page); feed.set(FeedState::Ready(next)); }
                        Err(error) => feed.set(FeedState::Failed(error.to_string())),
                    }
                });
            }, if busy { "Polling…" } else { "Poll once" } }
        }
        if let FeedState::Failed(error) = feed() { ErrorNotice { message: error, onretry: move |_| feed.set(FeedState::Idle) } }
        if let Some(message) = warning() { p { role: "alert", "{message}" } }
        if context.can_edit_mcp && test_emit && event.get("emittable").and_then(Value::as_bool) == Some(true) {
            section { aria_label: "Send test event", h3 { "Send test event" }
                label { r#for: "event-payload", "Payload (JSON object)" }
                textarea { id: "event-payload", value: "{payload()}", oninput: move |event| payload.set(event.value()) }
                button { r#type: "button", disabled: emitting(), onclick: move |_| {
                    let data = match parse_object(&payload()) { Ok(value) => value, Err(error) => { emit_result.set(Some(Err(error))); return; } };
                    emitting.set(true); emit_result.set(None);
                    let client = emit_client.clone(); let server = emit_server.clone(); let name = emit_name.clone();
                    spawn(async move { emit_result.set(Some(client.emit_mcp_event(&server, &name, data).await.map(|_| ()).map_err(|error| error.to_string()))); emitting.set(false); });
                }, if emitting() { "Sending…" } else { "Send test event" } }
                match emit_result() { Some(Ok(())) => rsx! { p { role: "status", "Test event sent." } }, Some(Err(error)) => rsx! { ErrorNotice { message: error, onretry: move |_| emit_result.set(None) } }, None => rsx! {} }
            }
        }
        section { h3 { "Occurrences" }
            if occurrences.is_empty() { p { "No occurrences received." } } else { ul { for (index, occurrence) in occurrences.iter().enumerate() {
                li { key: "{index}", JsonView { value: occurrence.clone() } }
            } } }
            if let Some(cursor) = cursor { p { "Cursor: {cursor}" } }
        }
    } }
}

async fn stream_event(client: &StudioClient, server_id: &str, name: &str, body: Value) -> Result<Vec<Value>, String> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    let window = web_sys::window().ok_or_else(|| "Browser window unavailable".to_owned())?;
    let options = web_sys::RequestInit::new();
    options.set_method("POST");
    let headers = js_sys::Object::new();
    js_sys::Reflect::set(&headers, &"content-type".into(), &"application/json".into()).map_err(|_| "Could not create stream headers".to_owned())?;
    js_sys::Reflect::set(&headers, &"accept".into(), &"text/event-stream".into()).map_err(|_| "Could not create stream headers".to_owned())?;
    options.set_headers(&headers);
    options.set_body(&body.to_string().into());
    let response = JsFuture::from(window.fetch_with_str_and_init(&client.event_stream_url(server_id, name), &options)).await.map_err(|error| format!("{error:?}"))?;
    let response: web_sys::Response = response.dyn_into().map_err(|_| "Invalid stream response".to_owned())?;
    if !response.ok() { return Err(format!("Event stream failed with status {}", response.status())); }
    let body = response.body().ok_or_else(|| "Response body is null".to_owned())?;
    let reader = body.get_reader().dyn_into::<web_sys::ReadableStreamDefaultReader>().map_err(|_| "Could not read event stream".to_owned())?;
    let decoder = web_sys::TextDecoder::new().map_err(|_| "Could not create stream decoder".to_owned())?;
    let mut buffer = String::new();
    let mut frames = Vec::new();
    loop {
        let result = JsFuture::from(reader.read()).await.map_err(|_| "Event stream interrupted".to_owned())?;
        let done = js_sys::Reflect::get(&result, &"done".into()).ok().and_then(|value| value.as_bool()).unwrap_or(false);
        if done { break; }
        let value = js_sys::Reflect::get(&result, &"value".into()).map_err(|_| "Invalid stream chunk".to_owned())?;
        let bytes = js_sys::Uint8Array::new(&value);
        let options = web_sys::TextDecodeOptions::new();
        options.set_stream(true);
        let chunk = decoder.decode_with_u8_array_and_options(&bytes.to_vec(), &options).map_err(|_| "Invalid event stream encoding".to_owned())?;
        buffer.push_str(&chunk);
        while let Some(end) = buffer.find("\n\n") {
            let block = buffer[..end].to_owned();
            buffer.drain(..end + 2);
            for line in block.lines().filter(|line| line.starts_with("data:")) {
                let data = line.trim_start_matches("data:").trim();
                if data != "[DONE]" { frames.push(serde_json::from_str(data).map_err(|error| format!("Invalid event frame: {error}"))?); }
            }
        }
    }
    Ok(frames)
}

#[derive(Clone, Debug, Default, PartialEq)]
struct TaskPage {
    tasks: Vec<Value>,
    cursor: Option<String>,
    unavailable: Option<String>,
}

#[component]
pub fn McpTasks(context: ScreenContext, server_id: String, selected: String, onselected: EventHandler<String>) -> Element {
    let client = context.client.clone();
    let retry_client = client.clone();
    let retry_server = server_id.clone();
    let more_client = client.clone();
    let more_server = server_id.clone();
    let filter_client = client.clone();
    let filter_server = server_id.clone();
    let drawer_context = context.clone();
    let drawer_server = server_id.clone();
    let mut filters = use_signal(|| super::api::TaskFilters { limit: Some(50), ..Default::default() });
    let mut status = use_signal(String::new);
    let mut surface = use_signal(String::new);
    let mut client_filter = use_signal(String::new);
    let mut page_signal = use_signal(|| None::<Result<TaskPage, String>>);
    let mut loading = use_signal(|| false);
    let load = move |client: StudioClient, server: String, filters: super::api::TaskFilters, append: bool| {
        let mut page_signal = page_signal.clone();
        let mut loading = loading.clone();
        loading.set(true);
        spawn(async move {
            let result = client.mcp_tasks(&server, filters).await.map(|value| TaskPage {
                tasks: task_rows(&value), cursor: next_cursor(&value), unavailable: value.get("unavailable").and_then(Value::as_str).map(str::to_owned),
            }).map_err(|error| error.to_string());
            let mut next = if append { page_signal().and_then(Result::ok).unwrap_or_default() } else { TaskPage::default() };
            match result {
                Ok(page) => { next.tasks.extend(page.tasks); next.cursor = page.cursor; next.unavailable = page.unavailable; page_signal.set(Some(Ok(next))); }
                Err(error) => page_signal.set(Some(Err(error))),
            }
            loading.set(false);
        });
    };
    load(client.clone(), server_id.clone(), filters.peek().clone(), false);
    let content = match page_signal() {
        None => rsx! { Loading { label: "tasks" } },
        Some(Err(error)) => rsx! { ErrorNotice { message: error, onretry: move |_| load(retry_client.clone(), retry_server.clone(), filters.peek().clone(), false) } },
        Some(Ok(page)) => {
            let rows = page.tasks.iter().map(|task| {
                let key = text(task, "taskKey").to_owned();
                let task_id = text(task, "id").to_owned();
                rsx! { tr { key: "{key}", td { "{text(task, \"surface\")}" } td { "{text(task, \"status\")}" }
                    td { a { href: "?task={super::api::encode(&task_id)}", "{text(task, \"taskKey\")}" } } td { "{text(task, \"lastUpdatedAt\")}" } } }
            }).collect::<Vec<_>>();
            rsx! {
                if let Some(reason) = &page.unavailable { p { "{reason}" } }
                if rows.is_empty() { p { "No tasks match these filters." } } else { table {
                    thead { tr { th { "Surface" } th { "Status" } th { "Task" } th { "Updated" } } }
                    tbody { for row in rows { {row} } }
                } }
                if page.cursor.is_some() { button { r#type: "button", disabled: loading(), onclick: move |_| {
                    let mut next = filters.peek().clone(); next.cursor = page.cursor.clone(); load(more_client.clone(), more_server.clone(), next, true);
                }, "Load more" } }
                if !selected.is_empty() { McpTaskDrawer { context: drawer_context.clone(), server_id: drawer_server.clone(), task_id: selected } }
            }
        }
    };
    rsx! { section { h2 { "Tasks" }
        div { class: "parity-task-filters",
            label { r#for: "task-status", "Status" } input { id: "task-status", value: "{status()}", oninput: move |event| status.set(event.value()) }
            label { r#for: "task-surface", "Surface" } input { id: "task-surface", value: "{surface()}", oninput: move |event| surface.set(event.value()) }
            label { r#for: "task-client", "Client" } input { id: "task-client", value: "{client_filter()}", oninput: move |event| client_filter.set(event.value()) }
            button { r#type: "button", onclick: move |_| {
                let next = super::api::TaskFilters { status: (!status().is_empty()).then(|| status()), surface: (!surface().is_empty()).then(|| surface()), client: (!client_filter().is_empty()).then(|| client_filter()), limit: Some(50), ..Default::default() };
                filters.set(next.clone()); load(filter_client.clone(), filter_server.clone(), next, false);
            }, "Apply filters" }
        }
        {content}
    } }
}

#[component]
fn McpTaskDrawer(context: ScreenContext, server_id: String, task_id: String) -> Element {
    let client = context.client.clone();
    let id = server_id.clone();
    let raw_id = task_id.clone();
    let mut retry = use_signal(|| 0usize);
    let mut pending = use_signal(|| false);
    let mut action_error = use_signal(|| None::<String>);
    let task = use_resource(move || {
        let client = client.clone(); let server = id.clone(); let raw_id = raw_id.clone(); let _ = retry();
        async move { client.find_mcp_task(&server, &raw_id).await.map_err(|error| error.to_string()) }
    });
    let loaded = task.read().clone();
    rsx! { aside { class: "parity-drawer", aria_label: "Task details",
        header { h2 { "Task" } a { href: ".", aria_label: "Close task", "×" } }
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
                        dt { "Task key" } dd { "{text(&task, \"taskKey\")}" }
                        dt { "Client" } dd { "{text(&task, \"clientLabel\")}" }
                        dt { "Client key" } dd { "{text(&task, \"principalKey\")}" }
                    }
                    p { "Keys are hashes: the task id and the client's credentials stay with the client that started the task." }
                    for (key, request) in task_input_requests(&task) {
                        TaskInputRequest { key: "{key}", request_key: key, request: request.clone(), task: action_task.clone(), server_id: action_server.clone(), context: context.clone(), can_edit: context.can_edit_mcp, pending, action_error, onchanged: move |_| retry += 1 }
                    }
                    if !task_terminal(&task) && context.can_edit_mcp {
                        button { r#type: "button", disabled: pending(), onclick: move |_| {
                            pending.set(true);
                            let client = cancel_client.clone(); let server = cancel_server.clone(); let key = text(&cancel_task, "taskKey").to_owned();
                            spawn(async move { let result = client.cancel_mcp_task(&server, &key).await.map_err(|error| request_error(&error.to_string())); pending.set(false); match result { Ok(_) => retry += 1, Err(error) => action_error.set(Some(error)) } });
                        }, "Cancel task" }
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
fn TaskInputRequest(request_key: String, request: Value, task: Value, server_id: String, context: ScreenContext, can_edit: bool, pending: Signal<bool>, action_error: Signal<Option<String>>, onchanged: EventHandler<()>) -> Element {
    let mut answer = use_signal(|| "{}".to_owned());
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
                    let value = match parse_object(&answer()) { Ok(value) => value, Err(error) => { action_error.set(Some(error)); return; } };
                    let response = json!({accept_key.clone(): {"action": "accept", "content": value}});
                    pending.set(true); action_error.set(None);
                    let client = accept_client.clone(); let server = accept_server.clone(); let task_key = text(&accept_task, "taskKey").to_owned();
                    spawn(async move {
                        let result = client.answer_mcp_task(&server, &task_key, response).await.map_err(|error| request_error(&error.to_string()));
                        pending.set(false);
                        match result { Ok(_) => onchanged.call(()), Err(error) => action_error.set(Some(error)) }
                    });
                }, "Accept" }
                button { r#type: "button", disabled: pending(), onclick: move |_| {
                    let response = json!({decline_key.clone(): {"action": "decline"}});
                    pending.set(true);
                    let client = decline_client.clone(); let server = decline_server.clone(); let task_key = text(&task, "taskKey").to_owned();
                    spawn(async move { let result = client.answer_mcp_task(&server, &task_key, response).await.map_err(|error| request_error(&error.to_string())); pending.set(false); match result { Ok(_) => onchanged.call(()), Err(error) => action_error.set(Some(error)) } });
                }, "Decline" }
            }
        } else {
            p { "Studio can't answer a {text(&request, \"method\")} request; the client that started the task has to." }
        }
        JsonView { value: request }
    } }
}

fn request_error(message: &str) -> String {
    if message == "Task not found" { "The task is no longer waiting for this; the list has been refreshed.".into() } else { message.into() }
}
