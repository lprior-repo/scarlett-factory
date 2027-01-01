use dioxus::prelude::*;

use super::actions::{DeleteDialog, DeleteState, DeleteTarget, ResourceKind, RowActions, begin_delete, cancel_delete, run_delete};
use super::api::{Client, Environment, SettingsClient};
use super::common::{EmptyState, ErrorState, LoadingState, Toast, ToastHost, load_message};
use super::environment_form::{creatable_providers, image_summary, provider_label, resource_summary};
use super::loader::{client_for, use_loaded};

pub fn base_path(project_id: &str) -> String {
    format!("/factories/{project_id}/settings/environments")
}

#[component]
pub fn EnvironmentsScreen(project_id: String, client: Client) -> Element {
    let Some(client) = client_for(&project_id, client) else {
        return rsx! { ErrorState { title: "Environments", message: "Project settings are unavailable.".to_owned(), on_retry: move |_| {} } };
    };
    let (settings, retry_settings) = use_loaded(client.clone(), project_id.clone(), |client| client.server_settings());
    let (environments, retry) = use_loaded(client.clone(), project_id.clone(), |client| client.list_environments());
    let mut delete = use_signal(DeleteState::default);
    let mut toasts = use_signal(Vec::<Toast>::new);
    let mut toast_id = use_signal(|| 0_u64);
    let providers = settings.read().data.as_ref().map(provider_map).unwrap_or_default();
    let creatable = creatable_providers(&providers);
    rsx! {
        div { class: "flex flex-col gap-4",
            div { class: "flex flex-wrap items-start justify-between gap-4",
                div {
                    h1 { class: "text-xl font-semibold", "Environments" }
                    p { class: "mt-2 max-w-3xl text-sm text-fg-muted", "Environments are server-managed runtime definitions — provider, image, resources, network, and lifecycle — that workflow runs select by id. They are operator policy stored on this Factory." }
                }
                div { class: "flex gap-2",
                    if !creatable.is_empty() {
                        for provider in creatable {
                            Link { key: "{provider}", to: format!("{}/new?provider={provider}", base_path(&project_id)), class: "rounded-md border border-line px-2.5 py-1 text-sm", "New {provider_label(&provider)}" }
                        }
                    } else {
                        button { r#type: "button", disabled: true, title: "Enable a sandbox provider to create environments.", class: "rounded-md border border-line px-2.5 py-1 text-sm", "New environment" }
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
            } else if let Some(items) = environments.read().data.clone() {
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
                super::common::Panel { title: "Local sandbox",
                    p { class: "px-4 py-4 text-sm text-fg-muted", "Local sandbox is reserved for this Factory and is not an environment definition." }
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
    settings.server.sandbox.providers.iter().map(|(name, settings)| (name.clone(), settings.enabled)).collect()
}

#[component]
fn EnvironmentRow(project_id: String, environment: Environment, on_delete: EventHandler<()>) -> Element {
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
