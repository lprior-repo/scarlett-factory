use dioxus::prelude::*;
use serde_json::Value;

use super::api::{array, display_name, text};
use super::common::{
    CopyButton, Loading, ResourceError, RowKeyboard, ScreenContext, SearchInput, Tabs,
    builtin_badge, endpoint, matches, snippets, truncated,
};

#[component]
fn BuiltinCard(context: ScreenContext) -> Element {
    let client = context.client.clone();
    let mut tab = use_signal(|| 0usize);
    let descriptor_client = client.clone();
    let mut descriptor_retry = use_signal(|| 0usize);
    let descriptor = use_resource(move || {
        let client = descriptor_client.clone();
        let _ = descriptor_retry();
        async move { client.builtin_mcp().await }
    });
    let loaded = descriptor.read();
    let value = match loaded.as_ref() {
        None => return rsx! { Loading { label: "built-in MCP server" } },
        Some(Err(error)) if error.status == Some(404) => return rsx! {},
        Some(Err(error)) => {
            return rsx! { ResourceError { error: error.clone(), resource: "built-in MCP server", onretry: move |_| descriptor_retry += 1 } };
        }
        Some(Ok(value)) => value,
    };
    let enabled = value
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let installed = value
        .get("mcpPackageInstalled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let auth = value.get("auth").cloned().unwrap_or(Value::Null);
    let protected = text(&auth, "type") == "protected";
    let url = format!(
        "{}{}",
        context.origin.trim_end_matches('/'),
        text(value, "path")
    );
    let options = snippets(&url, protected);
    let selected = tab().min(options.len() - 1);
    rsx! { section { class: "parity-card", aria_label: "Scarlett (built-in) MCP server",
        h2 { "Scarlett (built-in)" } span { class: "parity-badge", "{builtin_badge(value)}" }
        if value.get("readOnly").and_then(Value::as_bool) == Some(true) { span { class: "parity-badge", "Read-only" } }
        if !enabled {
            if text(value, "disabledReason") == "config" { p { "The built-in MCP server is turned off because server.mcp.enabled is false." } }
            else { p { "The built-in MCP server only runs under development unless the server has auth." } }
        } else if !installed {
            p { "The built-in MCP server is enabled, but it needs the @mastra/mcp package." }
            code { "npm install @mastra/mcp" } CopyButton { value: "npm install @mastra/mcp", label: "Copy install command", success: "Copied" }
        } else {
            p { class: "parity-label", "Endpoint" } code { "{url}" } CopyButton { value: url.clone(), label: "Copy endpoint", success: "Copied" }
            Tabs { tabs: vec!["Claude Code", "Cursor", "VS Code", "MCP Inspector"], selected, disabled: vec![], onselect: move |index| tab.set(index) }
            pre { class: "parity-json", "{options[selected].1}" }
            CopyButton { value: options[selected].1.clone(), label: "Copy snippet", success: "Copied" }
        }
    } }
}

#[component]
pub fn McpsScreen(context: ScreenContext) -> Element {
    let client = context.client.clone();
    let mut query = use_signal(String::new);
    let mut selected = use_signal(|| 0usize);
    let mut retry = use_signal(|| 0usize);
    let servers = use_resource(move || {
        let client = client.clone();
        let _ = retry();
        async move { client.list_mcp_servers().await }
    });
    let loaded = servers.read();
    let content = match loaded.as_ref() {
        None => rsx! { Loading { label: "MCP servers" } },
        Some(Err(error)) => {
            rsx! { ResourceError { error: error.clone(), resource: "MCP servers", onretry: move |_| retry += 1 } }
        }
        Some(Ok(servers)) => {
            let filtered = servers
                .iter()
                .filter(|server| matches(server, &query()))
                .cloned()
                .collect::<Vec<_>>();
            rsx! {
                SearchInput { id: "mcp-server-search", label: "Search MCP servers", value: query(), onsearch: move |next: String| { query.set(next); selected.set(0); } }
                if servers.is_empty() { p { "No MCP Servers yet" } }
                else if filtered.is_empty() { p { "No MCP Servers match your search" } }
                else { RowKeyboard { selected: selected(), count: filtered.len(), onchange: move |index| selected.set(index),
                    table { thead { tr { th { "Name" } th { "URL" } th { "Agents" } th { "Tools" } th { "Workflows" } } }
                        tbody { for (index, server) in filtered.iter().enumerate() {
                            ServerRow { server: server.clone(), index, selected, origin: context.origin.clone(), project_id: context.client.project_id().unwrap_or_default().to_owned() }
                        } }
                    }
                } }
            }
        }
    };
    rsx! { section { class: "parity-screen parity-mcps", h1 { "MCP Servers" } BuiltinCard { context: context.clone() } {content} } }
}

#[component]
fn ServerRow(
    server: Value,
    index: usize,
    selected: Signal<usize>,
    origin: String,
    project_id: String,
) -> Element {
    let id = text(&server, "id").to_owned();
    let transport = if super::common::has_sse(&server) {
        "sse"
    } else {
        "mcp"
    };
    let url = endpoint(&origin, &id, transport);
    let (agents, default_total, workflows) = tool_counts(&server);
    let total = server
        .get("toolCount")
        .and_then(Value::as_u64)
        .map_or(default_total, |count| count as usize);
    let path = format!("/mcps/{}", super::api::encode(&id));
    let href = if project_id.is_empty() {
        path.clone()
    } else {
        format!("/factories/{}{}", super::api::encode(&project_id), path)
    };
    let navigator = use_navigator();
    let key_href = href.clone();
    let click_href = href.clone();
    let click_navigator = navigator.clone();
    rsx! { tr { key: "{id}", id: "parity-row-{index}", "data-row-index": "{index}", tabindex: "0", class: if selected() == index { "selected" } else { "" }, onfocus: move |_| selected.set(index),
        onkeydown: move |event: Event<KeyboardData>| if event.key() == Key::Enter { event.prevent_default(); let _ = navigator.push(key_href.clone()); },
        td { a { href, onclick: move |event| { event.prevent_default(); event.stop_propagation(); let _ = click_navigator.push(click_href.clone()); }, onkeydown: move |event: Event<KeyboardData>| event.stop_propagation(), "{truncated(display_name(&server), 50)}" } }
        td { code { "{url}" } } td { "{agents}" } td { "{total}" } td { "{workflows}" }
    } }
}

pub fn tool_counts(value: &Value) -> (usize, usize, usize) {
    let tools = array(value, "tools");
    (
        tools
            .iter()
            .filter(|tool| text(tool, "toolType") == "agent")
            .count(),
        tools.len(),
        tools
            .iter()
            .filter(|tool| text(tool, "toolType") == "workflow")
            .count(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn server_tool_counts_use_tool_types() {
        assert_eq!(
            tool_counts(&json!({"tools": [{"toolType": "agent"}, {"toolType": "workflow"}]})),
            (1, 2, 1)
        );
    }
}
