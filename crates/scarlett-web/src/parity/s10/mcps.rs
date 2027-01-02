use dioxus::prelude::*;

use super::actions::{
    DeleteDialog, DeleteState, DeleteTarget, ResourceKind, RowActions, begin_delete, cancel_delete,
    run_delete,
};
use super::api::{Client, McpServer, SettingsClient};
use super::common::{EmptyState, ErrorState, LoadingState, Panel, Toast, ToastHost, load_message};
use super::loader::{client_for, use_loaded};
use super::mcp_form::{McpTransportKind, transport_kind, transport_summary};

pub fn base_path(project_id: &str) -> String {
    format!("/factories/{project_id}/settings/mcps")
}

#[component]
pub fn McpsScreen(project_id: String, client: Client) -> Element {
    let Some(client) = client_for(&project_id, client) else {
        return rsx! { ErrorState { title: "MCP servers", message: "Project settings are unavailable.".to_owned(), on_retry: move |_| {} } };
    };
    let (mut servers, retry) = use_loaded(
        client.clone(),
        project_id.clone(),
        "mcps".into(),
        |client| client.list_mcps(),
    );
    let mut delete = use_signal(DeleteState::default);
    let mut toasts = use_signal(Vec::<Toast>::new);
    let mut toast_id = use_signal(|| 0_u64);
    let path = base_path(&project_id);
    rsx! {
        div { class: "flex flex-col gap-4",
            div { class: "flex flex-wrap items-start justify-between gap-4",
                div {
                    h1 { class: "text-xl font-semibold", "MCP servers" }
                    p { class: "mt-2 max-w-3xl text-sm text-fg-muted", "MCP servers are server-managed tool providers stored on this Factory. Workflows can enable a stored server by name without embedding connection details in each run." }
                }
                div { class: "flex flex-wrap gap-2",
                    for kind in McpTransportKind::ALL {
                        Link { key: "{kind.as_str()}", to: format!("{path}/new?type={}", kind.as_str()), class: "rounded-md border border-line px-2.5 py-1 text-sm", "New {kind.label()}" }
                    }
                }
            }
            if servers.read().loading && servers.read().data.is_none() {
                LoadingState { label: "Loading MCP servers…" }
            } else if let Some(error) = &servers.read().error {
                ErrorState { title: "MCP servers", message: load_message(error, "MCP servers", "Couldn't load MCP servers. Please try again."), on_retry: move |_| retry.call(()) }
            } else if let Some(items) = servers.read().data.clone() {
                Panel { title: "MCP servers",
                    if items.is_empty() {
                        EmptyState { message: "No MCP servers defined yet." }
                    } else {
                        div { class: "flex flex-col divide-y divide-line",
                            for server in items {
                                McpRow {
                                    key: "{server.id}",
                                    server: server.clone(),
                                    project_id: project_id.clone(),
                                    on_delete: move |_| begin_delete(&mut delete.write(), DeleteTarget { kind: ResourceKind::McpServer, name: server.id.clone(), revision: Some(server.revision.clone()) }),
                                }
                            }
                        }
                    }
                }
            }
            DeleteDialog {
                state: delete.read().clone(),
                on_cancel: move |_| cancel_delete(&mut delete.write()),
                on_confirm: move |target: DeleteTarget| {
                    let removed = target.name.clone();
                    run_delete(client.clone(), target, delete, toasts, toast_id, {
                        let retry = retry;
                        move || {
                            if let Some(items) = servers.write().data.as_mut() {
                                items.retain(|server| server.id != removed);
                            }
                            retry.call(());
                        }
                    }, { let retry = retry; move || retry.call(()) });
                },
            }
            ToastHost { toasts: toasts.read().clone(), on_dismiss: move |id| toasts.write().retain(|toast| toast.id != id) }
        }
    }
}

#[component]
fn McpRow(project_id: String, server: McpServer, on_delete: EventHandler<()>) -> Element {
    let id = server.id.clone();
    rsx! {
        div { class: "flex flex-wrap items-center gap-4 px-4 py-3",
            div { class: "min-w-0 flex-1",
                div { class: "flex items-center gap-2",
                    span { class: "text-sm font-medium", "{server.display_name}" }
                    span { class: "rounded-full border border-line px-2 py-0.5 text-xs", "{transport_kind(&server.transport)}" }
                }
                p { class: "mt-1 font-mono text-xs text-fg-muted", "{server.id}" }
                if let Some(description) = &server.description {
                    p { class: "mt-1 text-xs text-fg-muted", "{description}" }
                }
            }
            p { class: "max-w-md flex-1 break-all font-mono text-xs", "{transport_summary(&server)}" }
            RowActions {
                name: id.clone(),
                edit_path: Some(format!("{}/{}/edit", base_path(&project_id), super::api::encode(&id))),
                on_delete,
            }
        }
    }
}
