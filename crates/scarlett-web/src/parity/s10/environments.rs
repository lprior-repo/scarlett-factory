use dioxus::prelude::*;

use super::actions::{
    DeleteDialog, DeleteState, DeleteTarget, ResourceKind, RowActions, begin_delete, cancel_delete,
    run_delete,
};
use super::api::{Client, Environment, SettingsClient};
use super::common::{EmptyState, ErrorState, LoadingState, Toast, ToastHost, load_message};
use super::environment_form::{
    creatable_providers, image_summary, provider_label, resource_summary,
};
use super::loader::{client_for, use_loaded};

pub fn base_path(project_id: &str) -> String {
    format!("/factories/{project_id}/settings/environments")
}

#[component]
pub fn EnvironmentsScreen(project_id: String, client: Client) -> Element {
    let Some(client) = client_for(&project_id, client) else {
        return rsx! { ErrorState { title: "Environments", message: "Project settings are unavailable.".to_owned(), on_retry: move |_| {} } };
    };
    let (settings, retry_settings) = use_loaded(
        client.clone(),
        project_id.clone(),
        "server-settings".into(),
        |client| client.server_settings(),
    );
    let (environments, retry) = use_loaded(
        client.clone(),
        project_id.clone(),
        "environments".into(),
        |client| client.list_environments(),
    );
    let mut delete = use_signal(DeleteState::default);
    let mut toasts = use_signal(Vec::<Toast>::new);
    let mut toast_id = use_signal(|| 0_u64);
    let providers = settings
        .read()
        .data
        .as_ref()
        .map(provider_map)
        .unwrap_or_default();
    let creatable = creatable_providers(&providers);
    let providers_ready = settings.peek().data.is_some();
    let providers_loading = settings.peek().loading && !providers_ready;
    let can_create = providers_ready && !creatable.is_empty();
    let mut provider_menu = use_signal(|| false);
    let items = environments.read().data.clone();
    let local = items.as_ref().and_then(|items| {
        items
            .iter()
            .find(|environment| environment.id == super::environment_form::LOCAL_PROVIDER)
            .cloned()
    });
    let managed = items.map(|items| {
        items
            .into_iter()
            .filter(|environment| environment.id != super::environment_form::LOCAL_PROVIDER)
            .collect::<Vec<_>>()
    });
    rsx! {
        div { class: "flex flex-col gap-4",
            div { class: "flex flex-wrap items-start justify-between gap-4",
                div {
                    h1 { class: "text-xl font-semibold", "Environments" }
                    p { class: "mt-2 max-w-3xl text-sm text-fg-muted", "Environments are server-managed runtime definitions — provider, image, resources, network, and lifecycle — that workflow runs select by id. They are operator policy stored on this Factory." }
                }
                div { class: "relative",
                    button {
                        r#type: "button",
                        class: "rounded-md border border-line px-2.5 py-1 text-sm disabled:opacity-60",
                        disabled: !providers_ready || creatable.is_empty(),
                        title: if providers_loading { "Loading providers…" } else if !providers_ready { "Couldn't load providers. Please try again." } else if creatable.is_empty() { "Enable a sandbox provider to create environments" } else { "New environment" },
                        aria_expanded: *provider_menu.read(),
                        aria_haspopup: "menu",
                        onclick: move |_| {
                            if can_create {
                                provider_menu.toggle();
                            }
                        },
                        "New environment "
                        span { aria_hidden: "true", "▾" }
                    }
                    if can_create && *provider_menu.read() {
                        div { class: "absolute right-0 z-20 mt-1 flex min-w-44 flex-col rounded-md border border-line bg-panel p-1 shadow-lg", role: "menu",
                            for provider in creatable.iter().cloned() {
                                Link {
                                    key: "{provider}",
                                    role: "menuitem",
                                    to: format!("{}/new?provider={}", base_path(&project_id), super::api::encode(&provider)),
                                    class: "rounded px-3 py-2 text-left text-sm hover:bg-accent",
                                    onclick: move |_| provider_menu.set(false),
                                    "{provider_label(&provider)}"
                                }
                            }
                        }
                    }
                }
            }
            if let Some(error) = &settings.read().error {
                ErrorState { title: "Providers", message: load_message(error, "providers", "Couldn't load providers. Please try again."), on_retry: move |_| retry_settings.call(()) }
            }
            if environments.read().loading && environments.read().data.is_none() {
                LoadingState { label: "Loading environments…" }
            } else if let Some(error) = &environments.read().error {
                ErrorState { title: "Environments", message: load_message(error, "environments", "Couldn't load environments. Please try again."), on_retry: move |_| retry.call(()) }
            } else if let Some(items) = managed {
                super::common::Panel { title: "Environments",
                    if items.is_empty() {
                        EmptyState { message: "No environments defined yet." }
                    } else {
                        div { class: "flex flex-col divide-y divide-line",
                            for environment in items {
                                EnvironmentRow {
                                    key: "{environment.id}",
                                    environment: environment.clone(),
                                    project_id: project_id.clone(),
                                    on_delete: move |_| begin_delete(&mut delete.write(), DeleteTarget { kind: ResourceKind::Environment, name: environment.id.clone(), revision: Some(environment.revision.clone()) }),
                                }
                            }
                        }
                    }
                }
                if let Some(environment) = local {
                    super::common::Panel { title: "Local sandbox",
                        div { class: "flex items-start justify-between gap-4 px-4 py-3",
                            div {
                                div { class: "flex items-center gap-2",
                                    span { class: "font-mono text-sm", "{environment.id}" }
                                    span { class: "rounded-full border border-line px-2 py-0.5 text-xs", "{environment.provider}" }
                                }
                                p { class: "mt-1 text-xs text-fg-muted", "Built-in environment that runs tools directly on the host. It has no configurable settings and can't be edited or deleted." }
                            }
                            span { class: "rounded-full border border-line px-2 py-0.5 text-xs", "reserved" }
                        }
                    }
                }
            }
            DeleteDialog {
                state: delete.read().clone(),
                on_cancel: move |_| cancel_delete(&mut delete.write()),
                on_confirm: move |target| run_delete(client.clone(), target, delete, toasts, toast_id, {
                    let retry = retry;
                    move || retry.call(())
                }, {
                    let retry = retry;
                    move || retry.call(())
                }),
            }
            ToastHost { toasts: toasts.read().clone(), on_dismiss: move |id| toasts.write().retain(|toast| toast.id != id) }
        }
    }
}

fn provider_map(settings: &super::api::ServerSettings) -> std::collections::BTreeMap<String, bool> {
    settings
        .server
        .sandbox
        .providers
        .iter()
        .map(|(name, settings)| (name.clone(), settings.enabled))
        .collect()
}

#[component]
fn EnvironmentRow(
    project_id: String,
    environment: Environment,
    on_delete: EventHandler<()>,
) -> Element {
    let id = environment.id.clone();
    rsx! {
        div { class: "flex flex-wrap items-center gap-4 px-4 py-3",
            div { class: "min-w-0 flex-1",
                div { class: "flex items-center gap-2",
                    span { class: "font-mono text-sm font-medium", "{environment.id}" }
                    span { class: "rounded-full border border-line px-2 py-0.5 text-xs", "{provider_label(&environment.provider)}" }
                }
                p { class: "mt-1 text-xs text-fg-muted", "{resource_summary(&environment)} · {image_summary(&environment)}" }
            }
            RowActions {
                name: id.clone(),
                edit_path: Some(format!("{}/{}/edit", base_path(&project_id), super::api::encode(&id))),
                on_delete,
            }
        }
    }
}
