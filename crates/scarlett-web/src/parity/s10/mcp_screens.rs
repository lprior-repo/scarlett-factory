use super::api::{Client, SettingsClient};
use super::common::{
    Breadcrumb, ErrorState, InlineError, LoadingState, Toast, ToastHost, ToastTone,
    edit_load_message, push_toast,
};
use super::loader::{LoadKey, client_for, use_loaded};
use super::mcp_form::{
    McpServerForm, McpServerFormValues, McpTransportKind, has_write_only_values,
};
use dioxus::prelude::*;
use dioxus::router::Navigator;

#[component]
pub fn McpNewScreen(project_id: String, client: Client, transport: Option<String>) -> Element {
    let Some(client) = client_for(&project_id, client) else {
        return rsx! { InlineError { message: Some("Project settings are unavailable.".to_owned()) } };
    };
    let kind = McpTransportKind::parse(transport.as_deref().unwrap_or("stdio"));
    let mut values = use_signal(|| McpServerFormValues::new(kind));
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut toasts = use_signal(Vec::<Toast>::new);
    let mut toast_id = use_signal(|| 0_u64);
    let nav = navigator();
    let path = super::mcps::base_path(&project_id);
    let secret_path = super::secrets::base_path(&project_id);
    rsx! {
        div { class: "flex flex-col gap-4",
            Breadcrumb { section_label: "MCP servers", section_path: path.clone(), current: "New MCP server".to_owned() }
            h1 { class: "text-xl font-semibold", "New MCP server" }
            McpServerForm {
                values: values.read().clone(), lock_id: false, lock_transport: false, is_edit: false,
                busy: *busy.read(), error: error.read().clone(), submit_label: "Create MCP server".to_owned(),
                pending_label: "Creating…", cancel_path: path.clone(),
                on_change: move |next| values.set(next),
                on_store_secret: move |name: String| {
                    super::common::open_secret_new_tab(&secret_path, &name);
                },
                on_submit: move |next: McpServerFormValues| submit_create(client.clone(), next, busy, error, toasts, toast_id, nav, path.clone()),
            }
            ToastHost { toasts: toasts.read().clone(), on_dismiss: move |id| toasts.write().retain(|toast| toast.id != id) }
        }
    }
}

#[component]
pub fn McpEditScreen(project_id: String, client: Client, mcp_id: String) -> Element {
    let Some(client) = client_for(&project_id, client) else {
        return rsx! { InlineError { message: Some("Project settings are unavailable.".to_owned()) } };
    };
    let id = mcp_id.clone();
    let (server_key, server, retry) = use_loaded(
        client.clone(),
        project_id.clone(),
        id.clone(),
        move |client| client.mcp(id.clone()),
    );
    let mut values = use_signal(|| None::<(LoadKey, String, McpServerFormValues)>);
    if values
        .peek()
        .as_ref()
        .is_none_or(|(key, _, _)| key != &server_key)
    {
        if let Some(server) = server.peek().data_for(&server_key) {
            values.set(Some((
                server_key.clone(),
                server.revision.clone(),
                McpServerFormValues::from_server(server),
            )));
        }
    }
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut toasts = use_signal(Vec::<Toast>::new);
    let mut toast_id = use_signal(|| 0_u64);
    let nav = navigator();
    let path = super::mcps::base_path(&project_id);
    let secret_path = super::secrets::base_path(&project_id);
    let current = server.read().data_for(&server_key).cloned();
    let form_key = server_key.cache_key();
    rsx! {
        div { class: "flex flex-col gap-4",
            Breadcrumb { section_label: "MCP servers", section_path: path.clone(), current: mcp_id.clone() }
            if server.read().loading && current.is_none() {
                LoadingState { label: "Loading MCP server…" }
            } else if let Some(load_error) = &server.read().error {
                ErrorState { title: "MCP server", message: edit_load_message(load_error, "MCP server", "Couldn't load this MCP server. It may have been deleted."), on_retry: move |_| retry.call(()) }
            } else if let (Some(server), Some((_, revision, form))) = (current, values.read().clone()) {
                if has_write_only_values(&server) {
                    div {
                        class: "rounded-md bg-amber/10 px-3 py-2 text-sm/6 text-fg-2 outline-1 -outline-offset-1 outline-amber/40",
                        "Existing environment variable and header values are write-only and are not shown. Saving replaces the full set — re-enter every value you want to keep."
                    }
                }
                McpServerForm {
                    key: "{form_key}", values: form, lock_id: true, lock_transport: true, is_edit: true,
                    busy: *busy.read(), error: error.read().clone(), submit_label: "Save changes".to_owned(),
                    pending_label: "Saving…", cancel_path: path.clone(),
                    on_change: move |next| {
                        let mut current = values.write();
                        if let Some((_, _, form)) = current.as_mut() { *form = next; }
                    },
                    on_store_secret: move |name: String| {
                        super::common::open_secret_new_tab(&secret_path, &name);
                    },
                    on_submit: move |next: McpServerFormValues| {
                        if *busy.peek() { return; }
                        busy.set(true); error.set(None);
                        let client = client.clone(); let id = server.id.clone(); let revision = revision.clone();
                        let nav = nav; let path = path.clone(); let mut busy = busy; let mut error = error;
                        let mut toasts = toasts; let mut toast_id = toast_id;
                        spawn(async move {
                            match client.replace_mcp(id.clone(), revision, next.settings()).await {
                                Ok(_) => {
                                    push_toast(toasts, toast_id, format!("MCP server “{id}” updated."), ToastTone::Default);
                                    nav.push(path);
                                }
                                Err(request_error) => {
                                    let message = if request_error.status == Some(409) {
                                        "This MCP server changed since you opened it. Reload the page to get the latest version, then reapply your edits.".to_owned()
                                    } else { request_error.description("Couldn't update the MCP server. Please try again.") };
                                    error.set(Some(message));
                                }
                            }
                            busy.set(false);
                        });
                    },
                }
            }
            ToastHost { toasts: toasts.read().clone(), on_dismiss: move |id| toasts.write().retain(|toast| toast.id != id) }
        }
    }
}

fn submit_create(
    client: Client,
    next: McpServerFormValues,
    mut busy: Signal<bool>,
    mut error: Signal<Option<String>>,
    mut toasts: Signal<Vec<Toast>>,
    mut toast_id: Signal<u64>,
    nav: Navigator,
    path: String,
) {
    if *busy.peek() {
        return;
    }
    busy.set(true);
    error.set(None);
    let name = next.id.trim().to_owned();
    spawn(async move {
        match client.create_mcp(next.create_request()).await {
            Ok(_) => {
                push_toast(
                    toasts,
                    toast_id,
                    format!("MCP server “{name}” created."),
                    ToastTone::Default,
                );
                nav.push(path);
            }
            Err(request_error) => error.set(Some(
                request_error.description("Couldn't create the MCP server. Please try again."),
            )),
        }
        busy.set(false);
    });
}
