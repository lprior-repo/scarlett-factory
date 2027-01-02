use dioxus::prelude::*;
use serde_json::Value;

use super::api::{McpToolExecution, display_name, text};
use super::common::{
    CopyButton, ErrorNotice, JsonView, Loading, ResourceError, ScreenContext, SearchInput, Tabs,
    parse_object, query_url, schema,
};
use super::mcp_extras::{McpEvents, McpTasks};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct McpQuery {
    pub tool: Option<String>,
    pub task: Option<String>,
    pub event: Option<String>,
    pub status: Option<String>,
    pub surface: Option<String>,
    pub client: Option<String>,
}

impl McpQuery {
    pub fn pairs(&self) -> Vec<(String, String)> {
        [
            ("tool", &self.tool),
            ("task", &self.task),
            ("event", &self.event),
            ("status", &self.status),
            ("surface", &self.surface),
            ("client", &self.client),
        ]
        .into_iter()
        .filter_map(|(key, value)| {
            value
                .as_ref()
                .filter(|value| !value.is_empty())
                .map(|value| (key.to_owned(), value.clone()))
        })
        .collect()
    }

    pub fn url(&self, server_id: &str, updates: &[(&str, Option<&str>)]) -> String {
        query_url(
            &format!("/mcps/{}", super::api::encode(server_id)),
            updates,
            &self.pairs(),
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Run {
    Idle,
    Running,
    Done(Result<Value, String>),
    Invalid(String),
}

#[derive(Clone, Debug, PartialEq)]
struct McpToolRunRequest {
    server: String,
    name: String,
    execution: McpToolExecution,
}

#[component]
pub fn McpServerScreen(
    context: ScreenContext,
    server_id: String,
    tool: Option<String>,
    task: Option<String>,
    event: Option<String>,
    status: Option<String>,
    surface: Option<String>,
    client: Option<String>,
) -> Element {
    let query = McpQuery {
        tool,
        task,
        event,
        status,
        surface,
        client,
    };
    let resource_client = context.client.clone();
    let resource_id = server_id.clone();
    let mut retry = use_signal(|| 0usize);
    let server = use_resource(move || {
        let client = resource_client.clone();
        let id = resource_id.clone();
        let _ = retry();
        async move { client.mcp_server(&id).await }
    });
    let list_href = context.path("/mcps");
    let content = match server.read().as_ref() {
        None => rsx! { Loading { label: "MCP server" } },
        Some(Err(error)) => {
            rsx! { ResourceError { error: error.clone(), resource: "MCP server", onretry: move |_| retry += 1 } }
        }
        Some(Ok(None)) => rsx! { p { role: "alert", "Server not found" } },
        Some(Ok(Some(server))) => {
            let id = text(server, "id").to_owned();
            let tasks_capability =
                server.get("tasks_capability").and_then(Value::as_bool) == Some(true);
            let events_capability =
                server.get("events_capability").and_then(Value::as_bool) == Some(true);
            let tool_navigation = context.navigation.clone();
            let tool_query = query.clone();
            let tool_server = id.clone();
            let event_navigation = context.navigation.clone();
            let event_query = query.clone();
            let event_server = id.clone();
            let task_navigation = context.navigation.clone();
            let task_query = query.clone();
            let task_server = id.clone();
            let filter_navigation = context.navigation.clone();
            let filter_query = query.clone();
            let filter_server = id.clone();
            let status_debug = format!("{:?}", query.status);
            let surface_debug = format!("{:?}", query.surface);
            let client_debug = format!("{:?}", query.client);
            rsx! {
                h1 { "{display_name(server)}" }
                span { class: "screen-badge", "v{super::api::server_version(server)}" }
                p {
                    match (super::common::has_http(server), super::common::has_sse(server)) {
                        (true, true) => "This MCP server supports Streamable HTTP and SSE.",
                        (true, false) => "This MCP server supports Streamable HTTP.",
                        (false, true) => "This MCP server supports SSE.",
                        (false, false) => "This MCP server does not advertise a connection transport.",
                    }
                }
                ConnectCard { context: context.clone(), server: server.clone() }
                McpTools {
                    context: context.clone(), server_id: id.clone(), selected: query.tool.clone().unwrap_or_default(), tasks_capability,
                    onselected: move |name: String| tool_navigation.push(&tool_query.url(&tool_server, &[("tool", Some(&name))])),
                }
                if events_capability {
                    McpEvents {
                        context: context.clone(), server_id: id.clone(), selected: query.event.clone().unwrap_or_default(),
                        onselected: move |name: String| event_navigation.push(&event_query.url(&event_server, &[("event", Some(&name)), ("task", None)])),
                    }
                } else {
                    section { h2 { "Events" } p { class: "muted", "This Scarlett server does not advertise event capability metadata, so the event feed is unavailable." } }
                }
                if tasks_capability {
                    for row_key in [format!("{id}:{status_debug}:{surface_debug}:{client_debug}")] {
                        McpTasks {
                            key: "{row_key}",
                            context: context.clone(), server_id: id.clone(), selected: query.task.clone().unwrap_or_default(),
                            status: query.status.clone(), surface: query.surface.clone(), client: query.client.clone(),
                            onselected: {
                                let navigation = task_navigation.clone();
                                let query = task_query.clone();
                                let server = task_server.clone();
                                move |key: String| navigation.push(&query.url(&server, &[("task", Some(&key)), ("event", None)]))
                            },
                            onfilters: {
                                let navigation = filter_navigation.clone();
                                let query = filter_query.clone();
                                let server = filter_server.clone();
                                move |(status, surface, client): (Option<String>, Option<String>, Option<String>)| {
                                    navigation.push(&query.url(&server, &[
                                        ("status", status.as_deref()), ("surface", surface.as_deref()), ("client", client.as_deref()), ("task", None),
                                    ]));
                                }
                            },
                        }
                    }
                } else {
                    section { h2 { "Tasks" } p { class: "muted", "This Scarlett server does not advertise task capability metadata, so task management is unavailable." } }
                }
            }
        }
    };
    rsx! { section { class: "screen-screen screen-mcp-server",
        nav { class: "breadcrumb", aria_label: "breadcrumb", ol { li {
            Link { to: list_href, "MCP Servers" }
        } } }
        {content}
    } }
}

#[component]
fn ConnectCard(context: ScreenContext, server: Value) -> Element {
    let id = text(&server, "id");
    let supports_sse = super::common::has_sse(&server);
    let supports_http = super::common::has_http(&server);
    let http = super::common::endpoint(&context.origin, id, "mcp");
    let sse = super::common::endpoint(&context.origin, id, "sse");
    let config_url = if supports_sse { &sse } else { &http };
    let config = super::common::remote_config(config_url);
    let mut selected = use_signal(|| 0usize);
    if !supports_http && !supports_sse {
        return rsx! { section { class: "screen-card", h2 { "Connect" } p { "No connection transport advertised." } } };
    }
    let mut tabs = Vec::with_capacity(3);
    if supports_http {
        tabs.push("HTTP");
    }
    if supports_sse {
        tabs.push("SSE");
    }
    tabs.push("CLI");
    let index = selected().min(tabs.len() - 1);
    let content = match tabs[index] {
        "SSE" => sse,
        "CLI" => config,
        _ => http,
    };
    rsx! { section { class: "screen-card", h2 { "Connect" }
        Tabs { tabs: tabs.clone(), selected: index, disabled: vec![], onselect: move |index| selected.set(index) }
        p { match tabs[index] { "CLI" => "Use for local command-line access via npx and mcp-remote.", "SSE" => "Use for real-time communication via SSE.", _ => "Use for stateless HTTP transport with streamable responses." } }
        pre { class: "screen-json", "{content}" }
        CopyButton { value: content, label: "Copy connection configuration", success: "Copied" }
    } }
}

#[component]
fn McpTools(
    context: ScreenContext,
    server_id: String,
    selected: String,
    tasks_capability: bool,
    onselected: EventHandler<String>,
) -> Element {
    let mut retry = use_signal(|| 0usize);
    let mut surfaces_retry = use_signal(|| 0usize);
    let mut query = use_signal(String::new);
    let tools_client = context.client.clone();
    let tools_id = server_id.clone();
    let tools = use_resource(move || {
        let client = tools_client.clone();
        let id = tools_id.clone();
        let _ = retry();
        async move { client.mcp_tools(&id).await }
    });
    let surfaces_client = context.client.clone();
    let surfaces_id = server_id.clone();
    let surfaces = use_resource(move || {
        let client = surfaces_client.clone();
        let id = surfaces_id.clone();
        let _ = surfaces_retry();
        async move {
            if tasks_capability {
                client.mcp_task_surfaces(&id).await
            } else {
                Ok(Vec::new())
            }
        }
    });
    let surface_items = surfaces
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .cloned()
        .unwrap_or_default();
    let close_selected = onselected.clone();
    let page_selected = onselected.clone();
    rsx! { section { h2 { "Available tools" }
        SearchInput { id: "mcp-tools-search", label: "Search tools", value: query(), onsearch: move |next: String| query.set(next) }
        match tools.read().as_ref() {
            None => rsx! { Loading { label: "tools" } },
            Some(Err(error)) => rsx! { ResourceError { error: error.clone(), resource: "tools", onretry: move |_| retry += 1 } },
            Some(Ok(items)) => {
                let filtered = items.iter().filter(|tool| super::common::matches_name_or_description(tool, &query())).cloned().collect::<Vec<_>>();
                let position = filtered.iter().position(|tool| text(tool, "name") == selected || text(tool, "id") == selected);
                let page_items = filtered.clone();
                rsx! {
                    if filtered.is_empty() && !query().is_empty() { p { "No tools match your search" } }
                    else if filtered.is_empty() { p { "This server has no tools." } }
                    else { table { thead { tr { th { "Name" } th { "Description" } th { "Type" } if tasks_capability { th { "Task" } } } }
                        tbody { for tool in filtered.iter() {
                            McpToolRow { tool: tool.clone(), surfaces: surface_items.clone(), tasks_capability, onselected: onselected.clone() }
                        } }
                    } }
                    if !selected.is_empty() && position.is_some() {
                        for row_key in [selected.clone()] {
                            McpToolDrawer {
                                key: "{row_key}", context: context.clone(), server_id: server_id.clone(), id: row_key.clone(),
                                onclose: move |_| close_selected.call(String::new()),
                                onpage: {
                                    let page_position = position;
                                    let page_items_for_page = page_items.clone();
                                    move |direction: i32| {
                                        let Some(position) = page_position else { return; };
                                    if page_items_for_page.is_empty() { return; }
                                    let next = (position as i32 + direction * 10).clamp(0, page_items_for_page.len() as i32 - 1) as usize;
                                    page_selected.call(text(&page_items_for_page[next], "name").to_owned());
                                }
                                },
                            }
                        }
                    }
                    if tasks_capability {
                        if let Some(Err(error)) = surfaces.read().as_ref() {
                            ResourceError { error: error.clone(), resource: "task surfaces", onretry: move |_| surfaces_retry += 1 }
                        }
                    }
                }
            },
        }
    } }
}

#[component]
fn McpToolRow(
    tool: Value,
    surfaces: Vec<Value>,
    tasks_capability: bool,
    onselected: EventHandler<String>,
) -> Element {
    let id = text(&tool, "id").to_owned();
    let name = text(&tool, "name").to_owned();
    let surface = surfaces
        .iter()
        .find(|surface| text(surface, "name") == name);
    rsx! { tr { key: "{id}", td { a { href: "?tool={super::api::encode(&name)}", onclick: move |event| { event.prevent_default(); onselected.call(name.clone()); }, "{display_name(&tool)}" } }
        td { "{text(&tool, \"description\")}" } td { "{text(&tool, \"toolType\")}" }
        if tasks_capability { td { if let Some(surface) = surface {
            span { class: "screen-badge", "{text(surface, \"mode\")}" }
            if surface.get("required").and_then(Value::as_bool) == Some(true) { span { class: "screen-badge", "required" } }
            if surface.get("recover").and_then(Value::as_bool) == Some(true) { span { class: "screen-badge", "recover" } }
        } else { span { class: "muted", "No task surface advertised" } } } }
    } }
}

#[component]
fn McpToolDrawer(
    context: ScreenContext,
    server_id: String,
    id: String,
    onclose: EventHandler<()>,
    onpage: EventHandler<i32>,
) -> Element {
    let mut tab = use_signal(|| 0usize);
    let mut input = use_signal(|| "{}".to_string());
    let mut result = use_signal(|| Run::Idle);
    let mut retry = use_signal(|| 0usize);
    let mut generation = use_signal(|| 0u64);
    let mut last_run = use_signal(|| None::<McpToolRunRequest>);
    use_drop(move || generation += 1);
    let resource_client = context.client.clone();
    let resource_server = server_id.clone();
    let resource_id = id.clone();
    let tool = use_resource(move || {
        let client = resource_client.clone();
        let server = resource_server.clone();
        let id = resource_id.clone();
        let _ = retry();
        async move { client.mcp_tool(&server, &id).await }
    });
    let loaded = tool.read().clone();
    let selected_tab = if context.can_execute_tools() {
        tab()
    } else {
        0
    };
    let close = onclose.clone();
    let missing_id = id.clone();
    let action_client = context.client.clone();
    let action_server = server_id.clone();
    let run_tool = use_callback(move |request: McpToolRunRequest| {
        result.set(Run::Running);
        last_run.set(Some(request.clone()));
        generation += 1;
        let current = generation();
        let client = action_client.clone();
        spawn(async move {
            let response = client
                .execute_mcp_tool(&request.server, &request.name, request.execution)
                .await
                .map_err(|error| error.to_string());
            if generation() == current {
                result.set(Run::Done(response));
            }
        });
    });
    let run_tool_retry = run_tool.clone();
    let retry_run = move |_: ()| {
        let request = last_run.peek().clone();
        if let Some(request) = request {
            run_tool_retry.call(request);
        } else {
            result.set(Run::Idle);
        }
    };
    rsx! { aside { class: "screen-drawer", role: "dialog", aria_label: "Tool details", tabindex: "0",
        onmounted: move |event| async move {
            let _ = event.data().set_focus(true).await;
        },
        onkeydown: move |event: Event<KeyboardData>| match event.key() {
            Key::Escape => { event.prevent_default(); close.call(()); }
            Key::PageDown => { event.prevent_default(); onpage.call(1); }
            Key::PageUp => { event.prevent_default(); onpage.call(-1); }
            _ => {}
        },
        header { h2 { "Tool" } button { r#type: "button", aria_label: "Close tool", onclick: move |_| onclose.call(()), "×" } }
        match loaded {
            None => rsx! { Loading { label: "tool" } },
            Some(Err(error)) => rsx! { ResourceError { error, resource: "tool", onretry: move |_| retry += 1 } },
            Some(Ok(None)) => rsx! { p { "This server has no tool \"{missing_id}\"." } },
            Some(Ok(Some(tool))) => rsx! {
                h3 { "{display_name(&tool)}" } p { "{text(&tool, \"description\")}" }
                Tabs { tabs: vec!["Overview", "Playground"], selected: selected_tab, disabled: vec![false, !context.can_execute_tools()], onselect: move |index| tab.set(index) }
                if selected_tab == 0 { Schema { title: "Input", schema: schema(&tool, "inputSchema"), empty: "This tool takes no input." } }
                else if context.can_execute_tools() {
                    label { r#for: "mcp-tool-input", "Input (JSON object)" }
                    textarea { id: "mcp-tool-input", value: "{input()}", oninput: move |event| input.set(event.value()) }
                    button { r#type: "button", disabled: matches!(result(), Run::Running), onclick: move |_| {
                        let data = match parse_object(&input()) { Ok(value) => value, Err(error) => { last_run.set(None); result.set(Run::Invalid(error)); return; } };
                        run_tool.call(McpToolRunRequest {
                            server: action_server.clone(),
                            name: text(&tool, "name").to_owned(),
                            execution: McpToolExecution { data: Some(data), ..Default::default() },
                        });
                    }, if matches!(result(), Run::Running) { "Running…" } else { "Run tool" } }
                    if let Run::Done(Err(error)) = result() { ErrorNotice { message: error, onretry: retry_run } }
                    if let Run::Invalid(error) = result() { p { role: "alert", "{error}" } }
                    if let Run::Done(Ok(value)) = result() {
                        if value.get("status").and_then(Value::as_str) == Some("suspended") { p { role: "alert", "This tool asked for more input. The suspend payload below shows what it needs; call it from an MCP client with an inputRequests handler to finish the request." } }
                        JsonView { value: value.clone() } CopyButton { value: value.to_string(), label: "Copy result", success: "Copied" }
                    }
                }
            },
        }
    } }
}

#[component]
pub fn Schema(title: &'static str, schema: Option<Value>, empty: &'static str) -> Element {
    rsx! { section { h3 { "{title}" } match schema { Some(value) => rsx! { JsonView { value } }, None => rsx! { p { "{empty}" } } } } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_updates_preserve_other_mcp_params() {
        let query = McpQuery {
            tool: Some("weather".into()),
            status: Some("failed".into()),
            ..Default::default()
        };
        assert_eq!(
            query.url("server/a", &[("tool", None), ("task", Some("key/1"))]),
            "/mcps/server%2Fa?status=failed&task=key%2F1"
        );
    }
}
