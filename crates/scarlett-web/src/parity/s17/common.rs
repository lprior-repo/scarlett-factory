use std::rc::Rc;

use dioxus::html::ModifiersInteraction;
use dioxus::prelude::*;
use serde_json::Value;

use super::api::{ClientError, StudioClient, display_name, text};

#[derive(Clone)]
pub struct Navigation(Rc<dyn Fn(&str, bool)>);

impl Navigation {
    pub fn new(callback: impl Fn(&str, bool) + 'static) -> Self {
        Self(Rc::new(callback))
    }

    pub fn push(&self, url: &str) {
        (self.0)(url, false);
    }
}

impl PartialEq for Navigation {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub can_execute_tools: bool,
    pub can_edit_mcp: bool,
    pub tool_provider_admin: bool,
}

#[derive(Clone)]
pub struct ScreenContext {
    pub client: StudioClient,
    pub navigation: Navigation,
    pub origin: String,
    pub capabilities: Capabilities,
}

impl ScreenContext {
    pub fn new(
        client: StudioClient,
        navigation: Navigation,
        base_path: String,
        capabilities: Capabilities,
    ) -> Self {
        let origin = web_sys::window()
            .and_then(|window| window.location().origin().ok())
            .unwrap_or_default();
        let navigate = navigation.clone();
        let navigation = Navigation::new(move |path, replace| {
            let path = if path.starts_with('/') {
                format!("{}{}", base_path.trim_end_matches('/'), path)
            } else {
                path.to_owned()
            };
            (navigate.0)(path.as_str(), replace);
        });
        Self {
            client,
            navigation,
            origin,
            capabilities,
        }
    }

    pub fn can_execute_tools(&self) -> bool {
        self.capabilities.can_execute_tools
    }
    pub fn can_edit_mcp(&self) -> bool {
        self.capabilities.can_edit_mcp
    }
    pub fn tool_provider_admin(&self) -> bool {
        self.capabilities.tool_provider_admin
    }

    pub fn path(&self, path: &str) -> String {
        format!(
            "{}{}",
            self.client
                .project_id()
                .map(|id| format!("/factories/{}", super::api::encode(id)))
                .unwrap_or_default(),
            path
        )
    }
}

impl PartialEq for ScreenContext {
    fn eq(&self, other: &Self) -> bool {
        self.origin == other.origin
            && self.capabilities == other.capabilities
            && self.navigation == other.navigation
    }
}

pub fn matches(value: &Value, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty() || display_name(value).to_lowercase().contains(&query)
}

pub fn matches_name_or_description(value: &Value, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty()
        || text(value, "name").to_lowercase().contains(&query)
        || text(value, "description").to_lowercase().contains(&query)
}

pub fn phase_description(phase: &str) -> &'static str {
    match phase {
        "input" => "Input - Process input messages before LLM (once at start)",
        "inputStep" => "Input Step - Process at each agentic loop step",
        "outputStream" => "Output Stream - Process streaming chunks",
        "outputResult" => "Output Result - Process complete output after streaming",
        "outputStep" => "Output Step - Process after each LLM response (before tools)",
        "toolResult" => "Tool Result - Process tool output before it is added to the message list",
        "llmRequest" => "LLM Request - Transform the provider prompt before each LLM call",
        _ => "",
    }
}

pub fn truncated(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_owned();
    }
    format!("{}…", value.chars().take(limit).collect::<String>())
}

pub fn schema(value: &Value, key: &str) -> Option<Value> {
    let schema = value.get(key)?;
    if schema.is_null() {
        return None;
    }
    match schema.as_str() {
        Some(source) => serde_json::from_str(source)
            .ok()
            .or_else(|| Some(Value::String(source.to_owned()))),
        None => Some(schema.clone()),
    }
}

pub fn parse_object(source: &str) -> Result<Value, String> {
    let value: Value = serde_json::from_str(source).map_err(|error| error.to_string())?;
    if value.is_object() {
        Ok(value)
    } else {
        Err("Input must be a JSON object".to_owned())
    }
}

pub fn duration(milliseconds: f64) -> String {
    if milliseconds >= 1000.0 {
        format!("{:.2} s", milliseconds / 1000.0)
    } else {
        format!("{} ms", milliseconds.round() as u64)
    }
}

pub fn request_id() -> String {
    format!(
        "run-{}-{}",
        js_sys::Date::now() as u64,
        (js_sys::Math::random() * 1_000_000_000.0) as u64
    )
}

pub fn next_row(key: Key, selected: usize, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match key {
        Key::ArrowDown => Some((selected + 1).min(count - 1)),
        Key::ArrowUp => Some(selected.saturating_sub(1)),
        Key::PageDown => Some((selected + 10).min(count - 1)),
        Key::PageUp => Some(selected.saturating_sub(10)),
        Key::Home => Some(0),
        Key::End => Some(count - 1),
        _ => None,
    }
}

pub fn tool_agents(tools: &[Value], agents: &[Value]) -> Vec<(Value, Vec<Value>)> {
    tools
        .iter()
        .map(|tool| {
            let id = text(tool, "id");
            let used_by = agents
                .iter()
                .filter(|agent| {
                    agent
                        .get("tools")
                        .and_then(Value::as_object)
                        .is_some_and(|tools| {
                            tools.values().any(|candidate| text(candidate, "id") == id)
                                || tools.contains_key(id)
                        })
                })
                .cloned()
                .collect();
            (tool.clone(), used_by)
        })
        .collect()
}

pub fn phase_label(phase: &str) -> &'static str {
    match phase {
        "input" => "Input",
        "inputStep" => "Input Step",
        "outputStream" => "Output Stream",
        "outputResult" => "Output Result",
        "outputStep" => "Output Step",
        "toolResult" => "Tool Result",
        "llmRequest" => "LLM Request",
        _ => "Unknown phase",
    }
}

pub const PHASES: [&str; 7] = [
    "input",
    "inputStep",
    "outputStream",
    "outputResult",
    "outputStep",
    "toolResult",
    "llmRequest",
];

pub fn phase_warning(phase: &str) -> Option<&'static str> {
    match phase {
        "outputStream" => {
            Some("Output Stream phase cannot be executed directly. Use streaming instead.")
        }
        "llmRequest" => Some(
            "LLM Request phase cannot be executed directly. It runs on the provider prompt during an agent call.",
        ),
        _ => None,
    }
}

pub fn message_role(phase: &str) -> &'static str {
    if matches!(phase, "outputStep" | "outputResult") {
        "assistant"
    } else {
        "user"
    }
}

pub fn processor_phases(processor: &Value) -> Vec<String> {
    match processor.get("phases") {
        Some(Value::Array(phases)) => phases
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Some(Value::Object(phases)) => phases
            .iter()
            .filter(|(_, enabled)| enabled.as_bool() == Some(true))
            .map(|(phase, _)| phase.clone())
            .collect(),
        _ => Vec::new(),
    }
}

pub fn has_sse(server: &Value) -> bool {
    has_transport(server, "sse")
}

pub fn has_http(server: &Value) -> bool {
    has_transport(server, "streamable-http") || has_transport(server, "http")
}

fn has_transport(server: &Value, expected: &str) -> bool {
    server
        .get("transports")
        .and_then(Value::as_array)
        .map_or(expected == "sse", |transports| {
            transports
                .iter()
                .any(|transport| transport.as_str() == Some(expected))
        })
}

pub fn endpoint(origin: &str, server_id: &str, transport: &str) -> String {
    format!(
        "{}/api/mcp/{}/{}",
        origin.trim_end_matches('/'),
        super::api::encode(server_id),
        transport
    )
}

pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn snippets(url: &str, protected: bool) -> Vec<(&'static str, String)> {
    let quoted = shell_quote(url);
    let header = protected
        .then(|| " --header \"Authorization: Bearer <your-token>\"")
        .unwrap_or_default();
    let headers = if protected {
        serde_json::json!({"Authorization": "Bearer <your-token>"})
    } else {
        serde_json::json!({})
    };
    let cursor = serde_json::json!({"mcpServers": {"mastra": {"url": url, "headers": headers}}});
    let vscode = serde_json::json!({"servers": {"mastra": {"type": "http", "url": url, "headers": headers}}});
    vec![
        (
            "Claude Code",
            format!("claude mcp add --transport http mastra {quoted}{header}"),
        ),
        (
            "Cursor",
            serde_json::to_string_pretty(&cursor).unwrap_or_default(),
        ),
        (
            "VS Code",
            serde_json::to_string_pretty(&vscode).unwrap_or_default(),
        ),
        (
            "MCP Inspector",
            format!(
                "npx @modelcontextprotocol/inspector --cli {quoted} --transport http{header} --method tools/list"
            ),
        ),
    ]
}

pub fn remote_config(server_name: &str, url: &str, transport: &str) -> String {
    let strategy = match transport {
        "sse" => "sse-only",
        _ => "http-only",
    };
    let config = serde_json::json!({
        "mcpServers": {
            server_name: {
                "command": "npx",
                "args": ["-y", "mcp-remote", url, "--transport", strategy]
            }
        }
    });
    serde_json::to_string_pretty(&config).unwrap_or_default()
}

pub fn builtin_badge(value: &Value) -> String {
    let enabled = value
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let installed = value
        .get("mcpPackageInstalled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let auth = value.get("auth").cloned().unwrap_or(Value::Null);
    if !enabled {
        "Disabled".into()
    } else if !installed {
        "Not installed".into()
    } else if text(&auth, "type") == "protected" {
        format!("Protected by {}", text(&auth, "provider"))
    } else if auth.get("devOnly").and_then(Value::as_bool) == Some(true) {
        "Open in dev only".into()
    } else {
        "Open to anyone".into()
    }
}

pub fn author_key(connection: &Value) -> String {
    let scope = text(connection, "scope");
    let id = text(connection, "authorId").trim();
    if scope == "shared" || id.is_empty() {
        "shared".into()
    } else {
        id.into()
    }
}

pub fn author_label(connection: &Value) -> String {
    if let Some(author) = connection.get("author") {
        for key in ["email", "name", "id"] {
            if let Some(value) = author
                .get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
            {
                return value.to_owned();
            }
        }
    }
    author_key(connection)
}

pub fn group_connections(connections: &[Value], admin: bool) -> Vec<(String, Vec<Value>)> {
    if !admin {
        return Vec::new();
    }
    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    for connection in connections {
        let key = author_key(connection);
        match groups.iter_mut().find(|(group, _)| *group == key) {
            Some((_, rows)) => rows.push(connection.clone()),
            None => groups.push((key, vec![connection.clone()])),
        }
    }
    if groups.len() <= 1 {
        return Vec::new();
    }
    groups.sort_by(|(a, _), (b, _)| match (a.as_str(), b.as_str()) {
        ("shared", "shared") => std::cmp::Ordering::Equal,
        ("shared", _) => std::cmp::Ordering::Greater,
        (_, "shared") => std::cmp::Ordering::Less,
        _ => a.cmp(b),
    });
    groups
}

pub fn owner_labels(groups: &[(String, Vec<Value>)]) -> Vec<(String, String)> {
    let names: Vec<(String, String)> = groups
        .iter()
        .map(|(key, rows)| {
            (
                key.clone(),
                rows.first()
                    .map(author_label)
                    .unwrap_or_else(|| key.clone()),
            )
        })
        .collect();
    names
        .iter()
        .map(|(key, name)| {
            if names.iter().filter(|(_, other)| other == name).count() <= 1 {
                return (key.clone(), name.clone());
            }
            let detail = groups
                .iter()
                .find(|(group, _)| group == key)
                .and_then(|(_, rows)| rows.first())
                .and_then(|row| row.get("author"))
                .and_then(|author| author.get("email").or_else(|| author.get("id")))
                .and_then(Value::as_str)
                .filter(|detail| *detail != name)
                .unwrap_or(key);
            (key.clone(), format!("{name} ({detail})"))
        })
        .collect()
}

pub fn focus(id: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        let script = format!(
            "const e=document.getElementById({});if(e){{e.focus();if(e.select)e.select()}};true",
            serde_json::to_string(id).unwrap_or_default()
        );
        spawn(async move {
            let _ = document::eval(&script).join::<bool>().await;
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = id;
}

#[cfg(not(target_arch = "wasm32"))]
fn install_search_shortcut() {}

pub async fn copy(value: &str) -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    {
        let script = format!(
            "navigator.clipboard.writeText({}).then(()=>true).catch(e=>String(e))",
            serde_json::to_string(value).unwrap_or_default()
        );
        match document::eval(&script).join::<Value>().await {
            Ok(Value::Bool(true)) => Ok(()),
            Ok(Value::String(error)) => Err(error),
            Ok(_) => Err("Clipboard is unavailable".to_owned()),
            Err(error) => Err(error.to_string()),
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = value;
        Err("Clipboard is unavailable outside the browser".to_owned())
    }
}

pub fn open_popup(url: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        return web_sys::window()
            .and_then(|window| {
                window
                    .open_with_url_and_target_and_features(
                        url,
                        "_blank",
                        "popup,width=600,height=700",
                    )
                    .ok()
                    .flatten()
            })
            .is_some();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = url;
        false
    }
}

pub async fn sleep(milliseconds: i32) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let Some(window) = web_sys::window() else {
            return false;
        };
        let promise = js_sys::Promise::new(&mut |resolve, reject| {
            if let Err(error) =
                window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, milliseconds)
            {
                let _ = reject.call1(&wasm_bindgen::JsValue::UNDEFINED, &error);
            }
        });
        return wasm_bindgen_futures::JsFuture::from(promise).await.is_ok();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = milliseconds;
        false
    }
}

pub fn query_url(
    path: &str,
    updates: &[(&str, Option<&str>)],
    current: &[(String, String)],
) -> String {
    let mut values = current.to_vec();
    for (key, value) in updates {
        values.retain(|(candidate, _)| candidate != key);
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            values.push(((*key).to_owned(), (*value).to_owned()));
        }
    }
    let query = values
        .iter()
        .map(|(key, value)| format!("{}={}", super::api::encode(key), super::api::encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    }
}

#[component]
pub fn SearchInput(
    id: &'static str,
    label: &'static str,
    value: String,
    onsearch: EventHandler<String>,
) -> Element {
    let mut draft = use_signal(|| value.clone());
    let mut generation = use_signal(|| 0u64);
    use_effect(use_reactive!(|value| draft.set(value)));
    use_effect(|| install_search_shortcut());
    rsx! { div { class: "parity-search",
        label { r#for: id, "{label}" }
        input { id, r#type: "search", placeholder: "Search by name", value: "{draft()}", oninput: move |event| {
            let next = event.value();
            draft.set(next.clone());
            generation += 1;
            let current = generation();
            spawn(async move {
                if sleep(300).await && generation() == current { onsearch.call(next); }
            });
        } }
    } }
}

#[cfg(target_arch = "wasm32")]
fn install_search_shortcut() {
    let script = r#"(()=>{
        if(window.__scarlettS17Shortcuts)return true;
        window.__scarlettS17Shortcuts=true;
        let prefix=false;
        window.addEventListener('keydown',event=>{
            const target=event.target;
            const editing=target&&(target.tagName==='INPUT'||target.tagName==='TEXTAREA'||target.tagName==='SELECT'||target.isContentEditable);
            if(event.key.toLowerCase()==='f'&&event.shiftKey&&(event.ctrlKey||event.metaKey)){event.preventDefault();const field=document.querySelector('.parity-screen .parity-search input[type="search"]');if(field){field.focus();if(field.select)field.select();}return;}
            if(editing||event.ctrlKey||event.metaKey||event.altKey){prefix=false;return;}
            if(event.key.toLowerCase()==='g'){prefix=true;return;}
            if(prefix&&['c','m','o'].includes(event.key.toLowerCase())){event.preventDefault();const parts=location.pathname.split('/');const index=parts.indexOf('factories');if(index>=0&&parts[index+1]){const base='/factories/'+parts[index+1];const page={c:'processors',m:'mcps',o:'tools'}[event.key.toLowerCase()];location.href=base+'/'+page;}}
            prefix=false;
        });
        return true;
    }})()"#;
    spawn(async move {
        let _ = document::eval(script).join::<bool>().await;
    });
}

#[component]
pub fn ResourceError(
    error: ClientError,
    resource: &'static str,
    onretry: EventHandler<()>,
) -> Element {
    match error.status {
        Some(401) => {
            rsx! { section { class: "parity-auth-state", role: "alert", h2 { "Session Expired" } p { "Your session has expired. Please log in again to continue." } a { href: "/signin", "Log in" } } }
        }
        Some(403) => {
            rsx! { section { class: "parity-auth-state", role: "alert", h2 { "Permission Denied" } p { "You don't have permission to access {resource}. Contact your administrator for access." } } }
        }
        _ => {
            rsx! { div { class: "error", role: "alert", p { "Failed to load {resource}: {error}" } button { r#type: "button", onclick: move |_| onretry.call(()), "Retry" } } }
        }
    }
}

#[component]
pub fn ErrorNotice(message: String, onretry: EventHandler<()>) -> Element {
    rsx! { div { class: "error", role: "alert", p { "{message}" } button { r#type: "button", onclick: move |_| onretry.call(()), "Retry" } } }
}

#[component]
pub fn Loading(label: &'static str) -> Element {
    rsx! { p { class: "parity-loading", role: "status", "Loading {label}…" } }
}

#[component]
pub fn JsonView(value: Value) -> Element {
    let formatted = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
    rsx! { pre { class: "parity-json", tabindex: "0", "{formatted}" } }
}

#[component]
pub fn SchemaSection(title: &'static str, schema: Option<Value>, empty: &'static str) -> Element {
    rsx! { section { class: "parity-schema", h3 { "{title}" }
        if let Some(schema) = schema.filter(|value| !value.is_null()) { JsonView { value: schema } } else { p { class: "muted", "{empty}" } }
    } }
}

#[component]
pub fn Tabs(
    tabs: Vec<&'static str>,
    selected: usize,
    onselect: EventHandler<usize>,
    disabled: Vec<bool>,
) -> Element {
    let count = tabs.len();
    rsx! { div { class: "parity-tabs", role: "tablist",
        for (index, tab) in tabs.into_iter().enumerate() {
            button { key: "{tab}", r#type: "button", role: "tab", id: "parity-tab-{index}",
                tabindex: if index == selected { "0" } else { "-1" }, aria_selected: index == selected,
                disabled: disabled.get(index).copied().unwrap_or(false), class: if index == selected { "active" } else { "" },
                title: if disabled.get(index).copied().unwrap_or(false) { "You don't have permission to execute tools." } else { "" },
                onclick: move |_| onselect.call(index),
                onkeydown: move |event: Event<KeyboardData>| {
                    let next = match event.key() { Key::ArrowRight => Some((index + 1) % count), Key::ArrowLeft => Some((index + count - 1) % count), Key::Home => Some(0), Key::End => Some(count - 1), _ => None };
                    if let Some(next) = next { event.prevent_default(); onselect.call(next); focus(&format!("parity-tab-{next}")); }
                }, "{tab}"
            }
        }
    } }
}

#[component]
pub fn CopyButton(value: String, label: &'static str, success: &'static str) -> Element {
    let mut copied = use_signal(|| false);
    let mut failed = use_signal(|| None::<String>);
    rsx! {
        button { r#type: "button", onclick: move |_| { let value = value.clone(); spawn(async move {
            match copy(&value).await { Ok(()) => { copied.set(true); failed.set(None); sleep(2000).await; copied.set(false); }, Err(error) => failed.set(Some(error)) }
        }); }, if copied() { "{success}" } else { "{label}" } }
        if copied() { span { role: "status", "{success}" } }
        if let Some(error) = failed() { span { role: "alert", "{error}" } }
    }
}

#[component]
pub fn RowKeyboard(
    selected: usize,
    count: usize,
    onchange: EventHandler<usize>,
    children: Element,
) -> Element {
    rsx! { div { class: "parity-table-scroll", tabindex: "0",
        onkeydown: move |event: Event<KeyboardData>| {
            let modifiers = event.modifiers();
            if modifiers.ctrl() || modifiers.meta() || modifiers.alt() || modifiers.shift() {
                if (modifiers.ctrl() || modifiers.meta()) && !modifiers.alt() && !modifiers.shift() {
                    let next = match event.key() { Key::Home => Some(0), Key::End => Some(count.saturating_sub(1)), _ => None };
                    if let Some(next) = next { event.prevent_default(); onchange.call(next); focus(&format!("parity-row-{next}")); }
                }
                return;
            }
            if let Some(next) = next_row(event.key(), selected, count) { event.prevent_default(); onchange.call(next); focus(&format!("parity-row-{next}")); }
        }, {children}
    } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn connection_config_escapes_names_and_tracks_supported_transports() {
        let config = remote_config(
            "server \"quoted\"",
            "https://example.test/mcp?a=1&b=2",
            "mcp",
        );
        let value: Value = serde_json::from_str(&config).unwrap_or(Value::Null);
        assert_eq!(
            value["mcpServers"]["server \"quoted\""]["args"][2],
            "https://example.test/mcp?a=1&b=2"
        );
        assert_eq!(
            value["mcpServers"]["server \"quoted\""]["args"][4],
            "http-only"
        );
        let sse: Value =
            serde_json::from_str(&remote_config("legacy", "https://example.test/sse", "sse"))
                .unwrap_or(Value::Null);
        assert_eq!(sse["mcpServers"]["legacy"]["args"][4], "sse-only");
        assert!(has_http(&json!({"transports": ["streamable-http"]})));
        assert!(!has_http(&json!({"transports": ["sse"]})));
        assert!(has_sse(&json!({"transports": ["sse"]})));
        assert!(!has_sse(&json!({"transports": ["streamable-http"]})));
    }

    #[test]
    fn tool_agents_walk_each_agents_tool_dictionary() {
        let tools = vec![json!({"id": "weather"}), json!({"id": "unused"})];
        let agents = vec![json!({"id": "a1", "tools": {"w": {"id": "weather"}}})];
        let rows = tool_agents(&tools, &agents);
        assert_eq!(rows[0].1.len(), 1);
        assert!(rows[1].1.is_empty());
    }

    #[test]
    fn row_navigation_has_page_and_home_end_boundaries() {
        assert_eq!(next_row(Key::PageDown, 0, 25), Some(10));
        assert_eq!(next_row(Key::PageDown, 20, 25), Some(24));
        assert_eq!(next_row(Key::PageUp, 3, 25), Some(0));
        assert_eq!(next_row(Key::End, 0, 25), Some(24));
        assert_eq!(next_row(Key::ArrowDown, 0, 0), None);
    }

    #[test]
    fn processor_roles_and_warnings_match_the_panel() {
        assert_eq!(message_role("outputStep"), "assistant");
        assert_eq!(message_role("outputResult"), "assistant");
        assert_eq!(message_role("inputStep"), "user");
        assert!(phase_warning("outputStream").is_some());
        assert!(phase_warning("llmRequest").is_some());
        assert_eq!(
            processor_phases(&json!({"phases": {"inputStep": true, "outputStep": false}})),
            vec!["inputStep"]
        );
    }

    #[test]
    fn builtin_status_and_snippets_keep_auth_placeholders() {
        assert_eq!(
            builtin_badge(&json!({"enabled": true, "auth": {"type": "open", "devOnly": true}})),
            "Open in dev only"
        );
        assert_eq!(
            builtin_badge(
                &json!({"enabled": true, "auth": {"type": "protected", "provider": "operator"}})
            ),
            "Protected by operator"
        );
        assert_eq!(builtin_badge(&json!({"enabled": false})), "Disabled");
        assert_eq!(
            builtin_badge(&json!({"enabled": true, "mcpPackageInstalled": false})),
            "Not installed"
        );
        let snippets = snippets("https://example.test/api/mcp", true);
        assert_eq!(snippets.len(), 4);
        assert!(snippets[0].1.contains("Authorization: Bearer <your-token>"));
    }

    #[test]
    fn transport_absence_means_sse() {
        assert!(has_sse(&json!({})));
        assert!(has_sse(&json!({"transports": ["streamable-http", "sse"]})));
        assert!(!has_sse(&json!({"transports": ["streamable-http"]})));
        assert_eq!(
            endpoint("https://host/", "a/b", "sse"),
            "https://host/api/mcp/a%2Fb/sse"
        );
    }

    #[test]
    fn admin_groups_are_shared_last_and_disambiguate_owners() {
        let connections = vec![
            json!({"connectionId": "1", "authorId": "a", "author": {"name": "Same", "email": "a@example.test"}}),
            json!({"connectionId": "2", "authorId": "b", "author": {"name": "Same", "email": "b@example.test"}}),
            json!({"connectionId": "3", "scope": "shared"}),
        ];
        let groups = group_connections(&connections, true);
        assert_eq!(
            groups
                .iter()
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b", "shared"]
        );
        assert!(
            owner_labels(&groups)
                .iter()
                .any(|(_, label)| label.contains("a@example.test"))
        );
        assert!(group_connections(&connections, false).is_empty());
    }

    #[test]
    fn mcp_search_matches_description_and_phase_descriptions_match_upstream() {
        assert!(matches_name_or_description(
            &json!({"name":"weather","description":"Forecast"}),
            "cast"
        ));
        assert!(!matches_name_or_description(
            &json!({"name":"weather","description":"Forecast"}),
            "news"
        ));
        assert_eq!(
            phase_description("outputStream"),
            "Output Stream - Process streaming chunks"
        );
    }

    #[test]
    fn json_input_must_be_an_object_and_queries_keep_other_filters() {
        assert!(parse_object("{\"x\":1}").is_ok());
        assert_eq!(
            parse_object("[]").err(),
            Some("Input must be a JSON object".into())
        );
        let current = vec![("status".into(), "failed".into())];
        assert_eq!(
            query_url("/mcps/a", &[("tool", Some("two"))], &current),
            "/mcps/a?status=failed&tool=two"
        );
    }
}
