use dioxus::prelude::*;
use serde_json::json;

use super::{
    client::{Choice, read_choices},
    mcp_form::McpForm,
    model::McpClient,
    probe,
    widgets::{Dialog, FieldError, NumberInput, use_editor, use_listing},
};
use crate::ui::{Button, Field, Icon};

#[derive(Clone, PartialEq)]
enum Editing {
    Closed,
    New,
    Client(u64),
}

#[component]
pub(super) fn McpClients() -> Element {
    let editor = use_editor();
    let mut session = editor.session;
    let mut editing = use_signal(|| Editing::Closed);
    let state = session.read();
    let clients = state.shown().mcp_clients.clone();
    let none = clients.is_empty();
    rsx! {
        section { class: "cms-card", aria_label: "MCP Clients",
            header { class: "section-header",
                h3 { "MCP Clients" }
                Button { icon: Icon::Add, onclick: move |_| editing.set(Editing::New), "Add MCP client" }
            }
            if none {
                p { class: "muted", "No MCP clients configured yet. Add one to get started." }
            }
            ul { class: "cms-entities",
                for client in clients {
                    li { key: "{client.key}", class: "cms-entity",
                        div { class: "cms-entity-text",
                            strong { "{client.name}" }
                            if !client.description.is_empty() { span { class: "muted", "{client.description}" } }
                            span { class: "muted",
                                {format!("{} server{} configured, {} tool{} selected", client.server_count(), if client.server_count() == 1 { "" } else { "s" }, client.selected.len(), if client.selected.len() == 1 { "" } else { "s" })}
                            }
                        }
                        Button { onclick: move |_| editing.set(Editing::Client(client.key)), "Edit {client.name}" }
                        button { r#type: "button", class: "cms-icon danger", aria_label: "Remove {client.name}",
                            onclick: move |_| {
                                let mut state = session.write();
                                state.draft.mcp_clients.retain(|other| other.key != client.key);
                                if let Some(id) = &client.id { state.draft.mcp_to_delete.push(id.clone()); }
                            },
                            {Icon::Cancel.draw()}
                        }
                    }
                }
            }
        }
        match editing() {
            Editing::Closed => rsx! {},
            Editing::New => rsx! { ClientDialog { client: None, on_close: move |()| editing.set(Editing::Closed) } },
            Editing::Client(key) => rsx! {
                ClientDialog { client: state.draft.mcp_clients.iter().find(|client| client.key == key).cloned(),
                    on_close: move |()| editing.set(Editing::Closed),
                }
            },
        }
    }
}

fn submit_client(
    mut session: Signal<super::session::Session>,
    form: Signal<McpForm>,
    mut problem: Signal<Option<String>>,
    key: Option<u64>,
    stored: bool,
    on_close: EventHandler<()>,
) {
    let held = form.read();
    if !stored && let Some(message) = held.problem() {
        problem.set(Some(message.into()));
        return;
    }
    let mut state = session.write();
    let existing = key.and_then(|key| {
        state
            .draft
            .mcp_clients
            .iter_mut()
            .find(|client| client.key == key)
    });
    match existing {
        Some(client) => {
            client.selected.clone_from(&held.selected);
            if !stored {
                client.name = held.name.trim().into();
                client.description = held.description.trim().into();
                client.servers = held.servers();
            }
        }
        None => {
            let key = state.draft.fresh_key();
            state.draft.mcp_clients.push(McpClient {
                key,
                id: None,
                name: held.name.trim().into(),
                description: held.description.trim().into(),
                servers: held.servers(),
                selected: held.selected.clone(),
            });
        }
    }
    drop(state);
    on_close.call(());
}

#[component]
fn ClientDialog(client: Option<McpClient>, on_close: EventHandler<()>) -> Element {
    let session = use_editor().session;
    let stored = client.as_ref().is_some_and(|client| client.id.is_some());
    let key = client.as_ref().map(|client| client.key);
    let title = match (&client, stored) {
        (None, _) => "Create MCP Client",
        (Some(_), false) => "Update MCP Client",
        (Some(_), true) => "Update tool selection",
    };
    let form = use_signal(|| {
        client
            .as_ref()
            .map_or_else(McpForm::default, |client| McpForm {
                selected: client.selected.clone(),
                ..McpForm::read(&client.name, &client.description, &client.servers)
            })
    });
    let problem = use_signal(|| None::<String>);
    let submit = move |event: FormEvent| {
        event.prevent_default();
        submit_client(session, form, problem, key, stored, on_close);
    };
    rsx! {
        Dialog { title, wide: true, on_close,
            form { class: "form-stack", novalidate: true, onsubmit: submit,
                fieldset { class: "cms-plain", disabled: stored, ServerFields { form, locked: stored } }
                ToolPicker { form }
                FieldError { message: problem() }
                div { class: "actions",
                    Button { onclick: move |_| on_close.call(()), "Cancel" }
                    Button { primary: true, submit: true, "{title}" }
                }
            }
        }
    }
}

#[component]
fn ServerFields(form: Signal<McpForm>, locked: bool) -> Element {
    let held = form.read();
    let stdio = held.stdio;
    rsx! {
        if locked { p { class: "muted", "This client is saved. Only its tool selection can be changed here." } }
        else { Prefill { form } }
        Field { id: "mcp-name", label: "Name",
            input { id: "mcp-name", placeholder: "My MCP Client", value: "{held.name}", oninput: move |event| form.write().name = event.value() }
        }
        Field { id: "mcp-description", label: "Description",
            input { id: "mcp-description", value: "{held.description}", oninput: move |event| form.write().description = event.value() }
        }
        Field { id: "mcp-server", label: "Server Name",
            input { id: "mcp-server", value: "{held.server}", oninput: move |event| form.write().server = event.value() }
        }
        Field { id: "mcp-type", label: "Type",
            select { id: "mcp-type", value: if stdio { "stdio" } else { "http" }, onchange: move |event| form.write().stdio = event.value() == "stdio",
                option { value: "http", selected: !stdio, "HTTP" }
                option { value: "stdio", selected: stdio, "Stdio" }
            }
        }
        if stdio {
            Field { id: "mcp-command", label: "Command",
                input { id: "mcp-command", placeholder: "npx", value: "{held.command}", oninput: move |event| form.write().command = event.value() }
            }
            Field { id: "mcp-arguments", label: "Arguments (one per line)",
                textarea { id: "mcp-arguments", rows: "3", value: "{held.arguments}", oninput: move |event| form.write().arguments = event.value() }
            }
            strong { "Environment Variables" }
            for (index, (name, value)) in held.environment.iter().enumerate() {
                div { key: "{index}", class: "cms-variable",
                    input { aria_label: "Environment variable name", placeholder: "KEY", value: "{name}", oninput: move |event| form.write().environment[index].0 = event.value() }
                    input { aria_label: "Environment variable value", r#type: "password", autocomplete: "off", value: "{value}", oninput: move |event| form.write().environment[index].1 = event.value() }
                    button { r#type: "button", class: "cms-icon", aria_label: "Remove environment variable",
                        onclick: move |_| { form.write().environment.remove(index); }, {Icon::Cancel.draw()}
                    }
                }
            }
            Button { icon: Icon::Add, onclick: move |_| form.write().environment.push((String::new(), String::new())), "Add environment variable" }
        } else {
            Field { id: "mcp-url", label: "URL",
                input { id: "mcp-url", r#type: "url", placeholder: "https://example.com/mcp", value: "{held.url}", oninput: move |event| form.write().url = event.value() }
            }
            NumberInput { id: "mcp-timeout", label: "Timeout (ms)", value: held.timeout, min: 1.0, placeholder: "30000",
                on_change: move |timeout| form.write().timeout = timeout,
            }
        }
    }
}

#[component]
fn Prefill(form: Signal<McpForm>) -> Element {
    let listing = use_listing(|| Some("/api/mcp/v0/servers".to_owned()));
    let loaded = listing.read();
    let Some(Ok(raw)) = &*loaded else {
        return rsx! {};
    };
    let servers = read_choices(raw, "servers");
    if servers.is_empty() {
        return rsx! {};
    }
    let listed = servers.clone();
    rsx! {
        Field { id: "mcp-prefill", label: "Pre-fill from server",
            select { id: "mcp-prefill",
                onchange: move |event| if let Some(server) = listed.iter().find(|server| server.id == event.value()) {
                    let origin = match web_sys::window()
                        .and_then(|window| window.location().origin().ok())
                    {
                        Some(origin) => origin,
                        None => String::new(),
                    };
                    let mut form = form.write();
                    form.name.clone_from(&server.name);
                    form.description.clone_from(&server.description);
                    form.stdio = false;
                    form.url = format!("{origin}/api/mcp/{}/mcp", crate::api::encode(&server.id));
                },
                option { value: "", "Select a server" }
                for server in servers { option { key: "{server.id}", value: "{server.id}", "{server.name}" } }
            }
        }
    }
}

#[component]
fn ToolPicker(form: Signal<McpForm>) -> Element {
    let mut found = use_signal(Vec::<Choice>::new);
    let mut error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let held = form.read();
    let tools = super::entities::with_selected(found(), &held.selected);
    let count = held.selected.len();
    let connect = move |_| {
        let url = form.read().url.trim().to_owned();
        busy.set(true);
        error.set(None);
        spawn(async move {
            match probe::list_tools(&url).await {
                Ok(tools) => found.set(tools),
                Err(message) => error.set(Some(format!("Couldn't connect: {message}"))),
            }
            busy.set(false);
        });
    };
    rsx! {
        if !held.stdio {
            div { class: "actions",
                Button { disabled: busy() || held.url.trim().is_empty(), onclick: connect,
                    if busy() { "Connecting..." } else { "Try to connect" }
                }
            }
        }
        FieldError { message: error() }
        if !tools.is_empty() {
            strong { "Available Tools ({count}/{tools.len()} selected)" }
            ul { class: "cms-options",
                for tool in tools {
                    li { key: "{tool.id}",
                        label {
                            input { r#type: "checkbox", checked: held.selected.contains_key(&tool.id),
                                onchange: move |event| {
                                    let selected = &mut form.write().selected;
                                    if event.checked() {
                                        let config = if tool.description.is_empty() { json!({}) } else { json!({"description": tool.description}) };
                                        selected.insert(tool.id.clone(), config);
                                    } else {
                                        selected.remove(&tool.id);
                                    }
                                },
                            }
                            span { strong { "{tool.name}" } " " span { class: "muted", "{tool.description}" } }
                        }
                    }
                }
            }
        }
    }
}
