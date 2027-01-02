use dioxus::prelude::*;
use serde_json::{Value, json};

use super::api::{display_name, text};
use super::common::{
    CopyButton, ErrorNotice, JsonView, Loading, ResourceError, RowKeyboard, SchemaSection,
    ScreenContext, SearchInput, Tabs, duration, matches, matches_name_or_description, parse_object,
    query_url, request_id, schema, tool_agents, truncated,
};

#[derive(Clone, Debug, PartialEq)]
enum RunState {
    Idle,
    Running,
    Success(Value, String),
    Failed(String),
    Invalid(String),
}

#[derive(Clone, Debug, PartialEq)]
struct ToolRunRequest {
    tool_id: String,
    data: Value,
    context: Value,
}

#[component]
fn ToolRow(
    tool: Value,
    agents: Vec<Value>,
    index: usize,
    selected: Signal<usize>,
    onopen: EventHandler<String>,
) -> Element {
    let id = text(&tool, "id").to_owned();
    let description = text(&tool, "description").to_owned();
    let name = truncated(display_name(&tool), 50);
    let click_id = id.clone();
    let key_id = id.clone();
    let click_open = onopen.clone();
    let key_open = onopen.clone();
    rsx! { tr {
        id: "screen-row-{index}", key: "{id}", class: if selected() == index { "selected" } else { "" },
        "data-row-index": "{index}", tabindex: "0",
        onfocus: move |_| selected.set(index),
        onclick: move |_| click_open.call(click_id.clone()),
        onkeydown: move |event: Event<KeyboardData>| if event.key() == Key::Enter { event.prevent_default(); key_open.call(key_id.clone()); },
        td { "{name}" }
        td { "{truncated(&description, 200)}" }
        td { "{agents.len()}" }
    } }
}

#[component]
fn ToolDrawer(context: ScreenContext, id: String, onclose: EventHandler<()>) -> Element {
    let can_run = context.can_execute_tools();
    let mut tab = use_signal(|| 0usize);
    let mut input = use_signal(|| "{}".to_string());
    let mut request_context = use_signal(|| "{}".to_string());
    let mut input_tab = use_signal(|| 0usize);
    let mut run = use_signal(|| RunState::Idle);
    let mut expanded = use_signal(|| false);
    let mut retry = use_signal(|| 0usize);
    let mut run_generation = use_signal(|| 0u64);
    let mut last_run = use_signal(|| None::<ToolRunRequest>);
    use_drop(move || run_generation += 1);
    let agents_client = context.client.clone();
    let mut agents_retry = use_signal(|| 0usize);
    let agents = use_resource(move || {
        let client = agents_client.clone();
        let _ = agents_retry();
        async move { client.agents().await }
    });
    let resource_client = context.client.clone();
    let resource_id = id.clone();
    let tool = use_resource(move || {
        let client = resource_client.clone();
        let id = resource_id.clone();
        let _ = retry();
        async move { client.tool(&id).await }
    });
    let loaded = tool.read().clone();
    let selected_tab = if can_run { tab() } else { 0 };
    let missing_id = id.clone();
    let action_client = context.client.clone();
    let run_tool = use_callback(move |request: ToolRunRequest| {
        run.set(RunState::Running);
        last_run.set(Some(request.clone()));
        run_generation += 1;
        let current = run_generation();
        let client = action_client.clone();
        let run_id = request_id();
        let started = js_sys::Date::now();
        spawn(async move {
            let ToolRunRequest {
                tool_id,
                data,
                context,
            } = request;
            let response = client.execute_tool(&tool_id, &run_id, data, context).await;
            if run_generation() != current {
                return;
            }
            match response {
                Ok(value) => run.set(RunState::Success(
                    value,
                    duration(js_sys::Date::now() - started),
                )),
                Err(error) => run.set(RunState::Failed(error.to_string())),
            }
        });
    });
    let run_tool_retry = run_tool.clone();
    let retry_run = move |_: ()| {
        let request = last_run.peek().clone();
        if let Some(request) = request {
            run_tool_retry.call(request);
        } else {
            run.set(RunState::Idle);
        }
    };
    let content = match loaded {
        None => rsx! { Loading { label: "tool" } },
        Some(Err(error)) => {
            rsx! { ResourceError { error, resource: "tool", onretry: move |_| retry += 1 } }
        }
        Some(Ok(None)) => rsx! { p { role: "alert", "Tool \"{missing_id}\" not found." } },
        Some(Ok(Some(tool))) => {
            let description = text(&tool, "description").to_owned();
            let has_input = schema(&tool, "inputSchema").is_some();
            rsx! {
                Tabs { tabs: vec!["Overview", "Playground"], selected: selected_tab, disabled: vec![false, !can_run], onselect: move |index| tab.set(index) }
                if selected_tab == 0 {
                    section {
                        p { if description.chars().count() > 200 && !expanded() { "{truncated(&description, 200)}" } else { "{description}" } }
                        if description.chars().count() > 200 { button { r#type: "button", onclick: move |_| expanded.toggle(), if expanded() { "Read less" } else { "Read more" } } }
                        section { h3 { "Used by" }
                            match agents.read().as_ref() {
                                None => rsx! { p { "Loading agents…" } },
                                Some(Err(_)) => rsx! { p { role: "alert", "Couldn't load the agents that use this tool." button { r#type: "button", onclick: move |_| agents_retry += 1, "Retry" } } },
                                Some(Ok(agents)) => {
                                    let used = tool_agents(std::slice::from_ref(&tool), agents).remove(0).1;
                                    if used.is_empty() { rsx! { p { "No agents use this tool yet." } } } else { rsx! { ul { for agent in used { li { key: "{text(&agent, \"id\")}", "{display_name(&agent)}" } } } } }
                                }
                            }
                        }
                        SchemaSection { title: "Input", schema: schema(&tool, "inputSchema"), empty: "This tool takes no input." }
                        SchemaSection { title: "Output", schema: schema(&tool, "outputSchema"), empty: "No output schema defined." }
                        SchemaSection { title: "Request context", schema: schema(&tool, "requestContextSchema"), empty: "No request context fields." }
                    }
                } else if can_run {
                    section { class: "screen-tool-playground",
                        h3 { "Request" }
                        Tabs { tabs: vec!["Form", "JSON"], selected: input_tab(), disabled: vec![false, false], onselect: move |index| input_tab.set(index) }
                        if input_tab() == 0 {
                            label { r#for: "tool-data", "Data (JSON object)" }
                            textarea { id: "tool-data", value: "{input()}", oninput: move |event| input.set(event.value()) }
                            label { r#for: "tool-context", "Request context (JSON object)" }
                            textarea { id: "tool-context", value: "{request_context()}", oninput: move |event| request_context.set(event.value()) }
                        } else {
                            match (parse_object(&input()), parse_object(&request_context())) {
                                (Ok(data), Ok(request_context)) => rsx! { JsonView { value: json!({"data": data, "requestContext": request_context}) } },
                                (Err(error), _) | (_, Err(error)) => rsx! { p { role: "alert", "{error}" } },
                            }
                        }
                        if !has_input { p { "This tool takes no input. Run it as is." } }
                        button { r#type: "button", disabled: matches!(run(), RunState::Running), onclick: move |_| {
                            let data = match parse_object(&input()) { Ok(value) => value, Err(error) => { last_run.set(None); run.set(RunState::Invalid(error)); return; } };
                            let context = match parse_object(&request_context()) { Ok(value) => value, Err(error) => { last_run.set(None); run.set(RunState::Invalid(error)); return; } };
                            run_tool.call(ToolRunRequest { tool_id: text(&tool, "id").to_owned(), data, context });
                        }, "Run" }
                        match run() {
                            RunState::Idle => rsx! { section { h3 { "No response yet" } p { "Run the tool to see its output here." } } },
                            RunState::Running => rsx! { section { h3 { "Running…" } p { "Waiting for the tool to respond." } } },
                            RunState::Success(value, elapsed) => rsx! { section {
                                span { class: "screen-badge", "Success" } span { "{elapsed}" }
                                JsonView { value: value.clone() }
                                CopyButton { value: value.to_string(), label: "Copy response", success: "Response copied" }
                            } },
                            RunState::Failed(error) => rsx! { section {
                                span { class: "screen-badge", "Error" }
                                JsonView { value: json!({"error": error}) }
                                ErrorNotice { message: "Tool execution failed".to_owned(), onretry: retry_run }
                            } },
                            RunState::Invalid(error) => rsx! { section {
                                span { class: "screen-badge", "Error" }
                                JsonView { value: json!({"error": error}) }
                            } },
                        }
                    }
                }
            }
        }
    };
    rsx! { aside { class: "screen-drawer", role: "dialog", aria_label: "Tool details", tabindex: "0",
        onmounted: move |event| async move {
            let _ = event.data().set_focus(true).await;
        },
        onkeydown: move |event: Event<KeyboardData>| if event.key() == Key::Escape { event.prevent_default(); onclose.call(()); },
        button { r#type: "button", onclick: move |_| onclose.call(()), "Close" }
        {content}
    } }
}

#[component]
pub fn ToolsScreen(context: ScreenContext, tool: Option<String>) -> Element {
    let selected_tool = tool;
    let mut query = use_signal(String::new);
    let mut selected = use_signal(|| 0usize);
    let mut retry = use_signal(|| 0usize);
    let resource_client = context.client.clone();
    let resources = use_resource(move || {
        let client = resource_client.clone();
        let _ = retry();
        async move { futures::join!(client.list_tools(), client.agents()) }
    });
    let loaded = resources.read().clone();
    let navigation = context.navigation.clone();
    let close_navigation = context.navigation.clone();
    let content = match loaded.as_ref() {
        None => rsx! { Loading { label: "tools" } },
        Some((Err(error), _)) | Some((_, Err(error))) => {
            rsx! { ResourceError { error: error.clone(), resource: "tools", onretry: move |_| retry += 1 } }
        }
        Some((Ok(tools), Ok(agents))) => {
            let rows = tool_agents(tools, agents);
            let filtered = rows
                .iter()
                .filter(|(tool, _)| matches(tool, &query()) || matches_name_or_description(tool, &query()))
                .cloned()
                .collect::<Vec<_>>();
            let rows = filtered.iter().enumerate().map(|(index, (tool, agents))| {
                let navigation = navigation.clone();
                rsx! { ToolRow {
                    key: "{text(tool, \"id\")}", tool: tool.clone(), agents: agents.clone(), index,
                    selected, onopen: move |id: String| navigation.push(&query_url("/tools", &[("tool", Some(&id))], &[]))
                } }
            });
            rsx! {
                h1 { "Tools" }
                p { "{tools.len()} tools available" }
                SearchInput { id: "tools-search", label: "Search tools", value: query(), onsearch: move |next: String| { query.set(next); selected.set(0); } }
                if tools.is_empty() { section { h2 { "No Tools yet" } p { "Create a tool to make it available in the studio." } } }
                else if filtered.is_empty() { p { "No Tools match your search" } } else {
                    RowKeyboard { selected: selected(), count: filtered.len(), onchange: move |index| selected.set(index),
                        table { thead { tr { th { "Name" } th { "Description" } th { "Used by agents" } } } tbody { {rows} } }
                    }
                }
            }
        }
    };
    rsx! {
        section { class: "screen-screen screen-tools", {content} }
        if let Some(id) = selected_tool {
            for row_key in [id.clone()] {
                ToolDrawer { key: "{row_key}", context: context.clone(), id: row_key.clone(), onclose: { let navigation = close_navigation.clone(); move |_| navigation.push("/tools") } }
            }
        }
    }
}
