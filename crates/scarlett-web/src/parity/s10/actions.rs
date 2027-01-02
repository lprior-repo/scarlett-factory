use dioxus::prelude::*;

use super::api::{Client, SettingsClient};
use super::common::{ClientError, ConfirmDialog, Toast, ToastTone, app_path, push_toast};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceKind {
    Environment,
    McpServer,
    Variable,
    Secret,
}

impl ResourceKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Environment => "environment",
            Self::McpServer => "MCP server",
            Self::Variable => "variable",
            Self::Secret => "secret",
        }
    }

    pub fn delete_description(self, name: &str) -> String {
        match self {
            Self::Environment => format!(
                "Delete {name}? Runs that select this environment will fail until it is recreated."
            ),
            Self::McpServer => format!(
                "Delete {name}? Workflows that enable this server will fail until it is recreated."
            ),
            Self::Variable | Self::Secret => format!(
                "Delete {name}? Workflow runs that depend on it will no longer have access."
            ),
        }
    }

    pub fn deleted_message(self, name: &str) -> String {
        let title = match self {
            Self::Environment => "Environment",
            Self::McpServer => "MCP server",
            Self::Variable => "Variable",
            Self::Secret => "Secret",
        };
        format!("{title} “{name}” deleted.")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteTarget {
    pub kind: ResourceKind,
    pub name: String,
    pub revision: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeleteState {
    pub target: Option<DeleteTarget>,
    pub pending: bool,
    pub error: Option<String>,
}

pub fn begin_delete(state: &mut DeleteState, target: DeleteTarget) {
    if !state.pending {
        state.target = Some(target);
        state.error = None;
    }
}

pub fn cancel_delete(state: &mut DeleteState) {
    if !state.pending {
        state.target = None;
        state.error = None;
    }
}

pub fn delete_fallback(kind: ResourceKind) -> String {
    format!("Couldn't delete the {}. Please try again.", kind.label())
}

pub fn deletion_error(kind: ResourceKind, error: &ClientError) -> String {
    if kind == ResourceKind::McpServer && error.status == Some(409) {
        "This MCP server changed before it could be deleted. Refresh and try again.".to_owned()
    } else {
        error.description(&delete_fallback(kind))
    }
}

#[derive(Props, Clone, PartialEq)]
pub struct DeleteDialogProps {
    pub state: DeleteState,
    pub on_cancel: EventHandler<()>,
    pub on_confirm: EventHandler<DeleteTarget>,
}

#[component]
pub fn DeleteDialog(props: DeleteDialogProps) -> Element {
    let Some(target) = props.state.target.clone() else {
        return rsx! {};
    };
    rsx! {
        div {
            ConfirmDialog {
                title: format!("Delete {}", target.kind.label()),
                description: target.kind.delete_description(&target.name),
                pending: props.state.pending,
                pending_label: "Deleting…",
                on_cancel: move |_| props.on_cancel.call(()),
                on_confirm: move |_| props.on_confirm.call(target.clone()),
            }
            super::common::InlineError { message: props.state.error.clone() }
        }
    }
}

pub fn run_delete(
    client: Client,
    target: DeleteTarget,
    mut state: Signal<DeleteState>,
    mut toasts: Signal<Vec<Toast>>,
    mut toast_id: Signal<u64>,
    on_deleted: impl FnOnce() + 'static,
    on_retry_needed: impl FnOnce() + 'static,
) {
    if state.peek().pending {
        return;
    }
    state.write().pending = true;
    state.write().error = None;
    spawn(async move {
        let result = match target.kind {
            ResourceKind::Environment => {
                client
                    .delete_environment(
                        target.name.clone(),
                        target.revision.clone().unwrap_or_default(),
                    )
                    .await
            }
            ResourceKind::McpServer => {
                client
                    .delete_mcp(
                        target.name.clone(),
                        target.revision.clone().unwrap_or_default(),
                    )
                    .await
            }
            ResourceKind::Variable => client.delete_variable(target.name.clone()).await,
            ResourceKind::Secret => client.delete_secret(target.name.clone()).await,
        };
        state.write().pending = false;
        match result {
            Ok(()) => {
                push_toast(
                    toasts,
                    toast_id,
                    target.kind.deleted_message(&target.name),
                    ToastTone::Default,
                );
                state.write().target = None;
                on_deleted();
            }
            Err(error) => {
                let message = deletion_error(target.kind, &error);
                push_toast(toasts, toast_id, message.clone(), ToastTone::Error);
                state.write().error = Some(message);
                if error.status == Some(409) {
                    on_retry_needed();
                }
            }
        }
    });
}

#[derive(Props, Clone, PartialEq)]
pub struct RowActionsProps {
    pub name: String,
    pub edit_path: Option<String>,
    pub on_delete: EventHandler<()>,
}

#[component]
pub fn RowActions(props: RowActionsProps) -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        div { class: "relative",
            button {
                r#type: "button",
                class: "rounded-md border border-line px-2 py-1 text-sm",
                aria_label: "Actions for {props.name}",
                aria_expanded: *open.read(),
                title: "Actions",
                onclick: move |_| open.toggle(),
                "Actions"
            }
            if *open.read() {
                div { class: "absolute right-0 z-20 mt-1 flex min-w-28 flex-col rounded-md border border-line bg-panel p-1 shadow-lg", role: "menu",
                    if let Some(path) = props.edit_path.clone() {
                        a { role: "menuitem", href: app_path(&path), class: "rounded px-2 py-1 text-sm hover:bg-accent", onclick: move |_| open.set(false), "Edit" }
                    }
                    button {
                        r#type: "button",
                        role: "menuitem",
                        class: "rounded px-2 py-1 text-left text-sm text-coral hover:bg-accent",
                        onclick: move |_| {
                            open.set(false);
                            props.on_delete.call(());
                        },
                        "Delete"
                    }
                }
            }
        }
    }
}
