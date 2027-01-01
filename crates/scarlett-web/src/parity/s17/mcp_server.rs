use dioxus::prelude::*;
use serde_json::Value;

use super::api::{McpToolExecution, display_name, text};
use super::common::{CopyButton, ErrorNotice, JsonView, Loading, ResourceError, ScreenContext, SearchInput, Tabs, parse_object, schema};
use super::mcp_extras::{McpEvents, McpTasks};

#[derive(Clone, Debug, PartialEq)]
enum Run {
    Idle,
    Running,
    Done(Result<Value, String>),
}

#[component]
pub fn McpServerScreen(context: ScreenContext, server_id: String) -> Element {
    let client = context.client.clone();
    let mut tool_param = use_signal(|| super::common::query_param("tool").unwrap_or_default());
    let mut event_param = use_signal(|| super::common::query_param("event").unwrap_or_default());
    let mut task_param = use_signal(|| super::common::query_param("task").unwrap_or_default());
    let mut retry = use_signal(|| 0usize);
    let server = use_resource(move || {
        let client = client.clone();
        let id = server_id.clone();
        let _ = retry();
        async move { client.mcp_server(&id).await }
    });
    let content = match server.read().as_ref() {
        None => rsx! { Loading { label: "MCP server" } },
        Some(Err(error)) => rsx! { ResourceError { error: error.clone(), resource: "MCP server", onretry: move |_| retry += 1 } },
        Some(Ok(None)) => rsx! { p { role: "alert", "Server not found" } },
        Some(Ok(Some(server))) => {
            let id = text(server, "id").to_owned();
            rsx! {
                h1 { "{display_name(server)}" }
                span { class: "parity-badge", "v{super::api::server_version(server)}" }
                p { if super::common::has_sse(server) { "This MCP server can be accessed through multiple transport methods. Choose the one that best fits your use case." } else { "This MCP server speaks Streamable HTTP only (protocol 2026-07-28)." } }
                ConnectCard { context: context.clone(), server: server.clone() }
                McpTools { context: context.clone(), server_id: id.clone(), selected: tool_param(), tasks_capability: server.get("tasks_capability").and_then(Value::as_bool) == Some(true), onselected: move |name| { tool_param.set(name); } }
                if server.get("events_capability").and_then(Value::as_bool) == Some(true) {
                    McpEvents { context: context.clone(), server_id: id.clone(), selected: event_param(), onselected: move |name| { event_param.set(name); } }
                }
                if server.get("tasks_capability").and_then(Value::as_bool) == Some(true) {
                    McpTasks { context: context.clone(), server_id: id, selected: task_param(), onselected: move |key| { task_param.set(key); } }
                }
            }
        }
    };
    rsx! { section { class: "parity-screen parity-mcp-server",
        nav { class: "breadcrumb", aria_label: "breadcrumb", ol { li { a { href: "/mcps", "MCP Servers" } } } }
        {content}
    } }
}

#[component]
fn ConnectCard(context: ScreenContext, server: Value) -> Element {
    let id = text(&server, "id");
    let http = super::common::endpoint(&context.origin, id, "mcp");
    let sse = super::common::endpoint(&context.origin, id, "sse");
    let config = format!("{{\n  \"mcpServers\": {{\n    \"{}\": {{\n      \"command\": \"npx\",\n      \"args\": [\"-y\", \"mcp-remote\", \"{}\"]\n    }}\n  }}\n}}", display_name(&server), http);
    let tabs = if super::common::has_sse(&server) { vec!["HTTP", "SSE", "CLI"] } else { vec!["HTTP", "CLI"] };
    let mut selected = use_signal(|| 0usize);
    let index = selected().min(tabs.len() - 1);
    let content = match tabs[index] {
        "SSE" => sse,
        "CLI" => config,
        _ => http,
    };
    rsx! { section { class: "parity-card", h2 { "Connect" }
        Tabs { tabs: tabs.clone(), selected: index, disabled: vec![], onselect: move |index| selected.set(index) }
        p { match tabs[index] { "CLI" => "Use for local command-line access via npx and mcp-remote.", "SSE" => "Use for real-time communication via SSE.", _ => "Use for stateless HTTP transport with streamable responses." } }
        pre { class: "parity-json", "{content}" }
        CopyButton { value: content, label: "Copy connection configuration", success: "Copied" }
    } }
}

#[component]
fn McpTools(context: ScreenContext, server_id: String, selected: String, tasks_capability: bool, onselected: EventHandler<String>) -> Element {
    let mut retry = use_signal(|| 0usize);
    let mut query = use_signal(String::new);
    let tools_client = context.client.clone();
    let tools_id = server_id.clone();
    let tools = use_resource(move || {
        let client = tools_client.clone(); let id = tools_id.clone(); let _ = retry();
        async move { client.mcp_tools(&id).await }
    });
    let surfaces_client = context.client.clone();
    let surfaces_id = server_id.clone();
    let surfaces = use_resource(move || {
        let client = surfaces_client.clone(); let id = surfaces_id.clone();
        async move {
            if tasks_capability { client.mcp_task_surfaces(&id).await } else { Ok(Vec::new()) }
        }
    });
    let surface_items = surfaces.read().as_ref().and_then(|result| result.as_ref().ok()).cloned().unwrap_or_default();
    rsx! { section { h2 { "Available tools" }
        SearchInput { id: "mcp-tools-search", label: "Search tools", value: query(), oninput: move |event: Event<FormData>| query.set(event.value()) }
        match tools.read().as_ref() {
            None => rsx! { Loading { label: "tools" } },
            Some(Err(error)) => rsx! { ResourceError { error: error.clone(), resource: "tools", onretry: move |_| retry += 1 } },
            Some(Ok(items)) => {
                let filtered = items.iter().filter(|tool| super::common::matches_name_or_description(tool, &query())).cloned().collect::<Vec<_>>();
                rsx! {
                    if filtered.is_empty() && !query().is_empty() { p { "No tools match your search" } }
                    else if filtered.is_empty() { p { "This server has no tools." } }
                    else { table { thead { tr { th { "Name" } th { "Description" } th { "Type" } if tasks_capability { th { "Task" } } } }
                        tbody { for tool in filtered {
                            McpToolRow { tool: tool.clone(), surfaces: surface_items.clone(), tasks_capability, onselected }
                        } }
                    } }
                }
            },
        }
        if !selected.is_empty() { McpToolDrawer { context, server_id, id: selected } }
    } }
}

#[component]
fn McpToolRow(tool: Value, surfaces: Vec<Value>, tasks_capability: bool, onselected: EventHandler<String>) -> Element {
    let id = text(&tool, "id").to_owned();
    let name = text(&tool, "name").to_owned();
    let surface = surfaces.iter().find(|surface| text(surface, "name") == name);
    rsx! { tr { key: "{id}", td { a { href: "?tool={super::api::encode(&name)}", onclick: move |event| { event.prevent_default(); onselected.call(name.clone()); }, "{display_name(&tool)}" } }
        td { "{text(&tool, \"description\")}" } td { "{text(&tool, \"toolType\")}" }
        if tasks_capability { td { if let Some(surface) = surface {
            span { class: "parity-badge", "{text(surface, \"mode\")}" }
            if surface.get("required").and_then(Value::as_bool) == Some(true) { span { class: "parity-badge", "required" } }
            if surface.get("recover").and_then(Value::as_bool) == Some(true) { span { class: "parity-badge", "recover" } }
        } } }
    } }
}

#[component]
fn McpToolDrawer(context: ScreenContext, server_id: String, id: String) -> Element {
    let mut tab = use_signal(|| 0usize);
    let mut input = use_signal(|| "{}".to_string());
    let mut result = use_signal(|| Run::Idle);
    let mut retry = use_signal(|| 0usize);
    let resource_context = context.clone();
    let resource_server = server_id.clone();
    let resource_id = id.clone();
    let tool = use_resource(move || {
        let client = resource_context.client.clone();
        let server = resource_server.clone();
        let id = resource_id.clone();
        let _ = retry();
        async move { client.mcp_tool(&server, &id).await }
    });
    let loaded = tool.read().clone();
    let close_server = server_id.clone();
    let missing_id = id.clone();
    let action_context = context.clone();
    let action_server = server_id.clone();
    rsx! { aside { class: "parity-drawer", aria_label: "Tool details",
        header { h2 { "Tool" } button { r#type: "button", aria_label: "Close tool", onclick: move |_| context.navigation.push(&format!("/mcps/{}", super::api::encode(&close_server))), "×" } }
        match loaded {
            None => rsx! { Loading { label: "tool" } },
            Some(Err(error)) => rsx! { ResourceError { error, resource: "tool", onretry: move |_| retry += 1 } },
            Some(Ok(None)) => rsx! { p { "This server has no tool \"{missing_id}\"." } },
            Some(Ok(Some(tool))) => rsx! {
                h3 { "{display_name(&tool)}" } p { "{text(&tool, \"description\")}" }
                Tabs { tabs: vec!["Overview", "Playground"], selected: tab(), disabled: vec![false, !context.can_execute_tools], onselect: move |index| tab.set(index) }
                if tab() == 0 { Schema { title: "Input", schema: schema(&tool, "inputSchema"), empty: "This tool takes no input." } }
                else if context.can_execute_tools {
                    label { r#for: "mcp-tool-input", "Input (JSON object)" }
                    textarea { id: "mcp-tool-input", value: "{input()}", oninput: move |event| input.set(event.value()) }
                    button { r#type: "button", disabled: matches!(result(), Run::Running), onclick: move |_| {
                        let data = match parse_object(&input()) { Ok(value) => value, Err(error) => { result.set(Run::Done(Err(error))); return; } };
                        result.set(Run::Running);
                        let client = action_context.client.clone(); let server = action_server.clone(); let name = text(&tool, "name").to_owned();
                        spawn(async move { result.set(Run::Done(client.execute_mcp_tool(&server, &name, McpToolExecution { data: Some(data), ..Default::default() }).await.map_err(|error| error.to_string()))); });
                    }, if matches!(result(), Run::Running) { "Running…" } else { "Run tool" } }
                    if let Run::Done(Err(error)) = result() { ErrorNotice { message: error, onretry: move |_| result.set(Run::Idle) } }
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
