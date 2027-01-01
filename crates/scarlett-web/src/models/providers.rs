mod draft;
mod editor;
mod feedback;
mod wire;

use dioxus::prelude::*;

use crate::shell::ErrorNotice;

use editor::ProviderEditor;
use feedback::{ConnectionNotice, ConnectionResult};
use wire::{Provider, Scope};

#[derive(Clone, PartialEq)]
enum Edit {
    Add,
    Existing(String),
}

#[derive(Clone, PartialEq)]
enum RowAction {
    Edit(String),
    Check(String),
    ConfirmRemove(String),
}

#[component]
pub(super) fn CustomProviders(
    personal: bool,
    writable: bool,
    pending: Signal<bool>,
    on_catalog_change: EventHandler<()>,
) -> Element {
    let scope = if personal { Scope::User } else { Scope::Org };
    let mut list = use_resource(wire::list);
    let mut edit = use_signal(|| None::<Edit>);
    let mut removal = use_signal(|| None::<String>);
    let mut error = use_signal(|| None::<String>);
    let mut outcome = use_signal(|| None::<ConnectionNotice>);
    let refreshing = list.state()() == UseResourceState::Pending;
    let disabled = !writable || refreshing || pending() || edit.read().is_some();
    let action = EventHandler::new(move |action| {
        if !writable || pending() || list.pending() || edit.read().is_some() {
            return;
        }
        error.set(None);
        outcome.set(None);
        match action {
            RowAction::Edit(id) => {
                removal.set(None);
                edit.set(Some(Edit::Existing(id)));
            }
            RowAction::ConfirmRemove(id) => removal.set(Some(id)),
            RowAction::Check(id) => {
                removal.set(None);
                check(scope, id, pending, list, error, outcome);
            }
        }
    });
    let saved = move |()| {
        edit.set(None);
        list.restart();
        on_catalog_change.call(());
    };
    let remove = EventHandler::new(move |id| {
        if writable && !pending() && !list.pending() {
            remove(scope, id, pending, list, error, removal, on_catalog_change);
        }
    });
    let contents = match &*list.read() {
        Some(Ok(providers)) => rsx! {
            ProviderList { scope, providers: list, disabled, action }
            if let Some(id) = removal.read().as_deref() {
                if let Some(provider) = providers.iter().find(|provider| provider.scope == scope && provider.id == id) {
                    RemoveEndpoint { id: provider.id.clone(), name: provider.name.clone(), busy: pending(), remove,
                        cancel: move |()| removal.set(None),
                    }
                }
            }
            match edit() {
                Some(Edit::Add) => rsx! { ProviderEditor { provider: None, scope, pending, on_saved: saved,
                    on_cancel: move |()| edit.set(None),
                } },
                Some(Edit::Existing(id)) => match providers.iter().find(|provider| provider.scope == scope && provider.id == id) {
                    Some(provider) => rsx! { ProviderEditor { key: "edit-{id}", provider: Some(provider.clone()), scope, pending, on_saved: saved,
                        on_cancel: move |()| edit.set(None),
                    } },
                    None => rsx! {},
                },
                None => rsx! {},
            }
        },
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        None => rsx! { p { role: "status", "Loading custom endpoints…" } },
    };
    rsx! {
        section { class: "custom-providers", aria_label: "Custom endpoints",
            crate::ui::SectionHeader { title: "Custom endpoints",
                if list.read().as_ref().is_some_and(Result::is_ok) {
                    crate::ui::Button { icon: crate::ui::Icon::Add, disabled, onclick: move |_| {
                        if !disabled {
                            removal.set(None);
                            error.set(None);
                            outcome.set(None);
                            edit.set(Some(Edit::Add));
                        }
                    }, "Add custom endpoint" }
                }
            }
            if !writable { p { class: "muted", "Only organization admins can manage org-wide providers." } }
            if let Some(message) = error() { ErrorNotice { message } }
            if let Some(notice) = outcome() { ConnectionResult { notice } }
            {contents}
        }
    }
}

#[component]
fn ProviderList(
    scope: Scope,
    providers: Resource<Result<Vec<Provider>, crate::api::ApiError>>,
    disabled: bool,
    action: EventHandler<RowAction>,
) -> Element {
    let value = providers.read();
    let Some(Ok(providers)) = value.as_ref() else {
        return rsx! {};
    };
    let rows = providers.iter().filter(|provider| provider.scope == scope);
    if rows.clone().next().is_none() {
        return rsx! { p { class: "muted", "No custom endpoints in this scope." } };
    }
    rsx! {
        ul { class: "provider-list",
            for provider in rows {
                {provider_row(provider, disabled, action)}
            }
        }
    }
}

fn provider_row(provider: &Provider, disabled: bool, action: EventHandler<RowAction>) -> Element {
    let Provider {
        id,
        name,
        url,
        models,
        url_problem,
        last_check,
        ..
    } = provider;
    let edit = id.clone();
    let remove = id.clone();
    let check = id.clone();
    let model_count = models.len();
    rsx! {
        li { key: "{id}",
            h3 { "{name}" }
            p { class: "muted", "{url}" }
            if let Some(problem) = url_problem.as_ref() {
                p { "URL not allowed" }
                p { class: "error", "{problem}" }
            } else if let Some(check) = last_check {
                if check.ok {
                    p { if model_count == 1 { "1 model" } else { "{model_count} models" } }
                } else {
                    p { "Check failed" }
                    if let Some(message) = check.message.as_ref() { p { class: "error", "{message}" } }
                }
            } else {
                p { "Not verified" }
            }
            div { class: "provider-actions",
                button { r#type: "button", disabled, onclick: move |_| action.call(RowAction::Edit(edit.clone())), "Edit" }
                button { r#type: "button", disabled: disabled || url_problem.is_some(),
                    onclick: move |_| action.call(RowAction::Check(check.clone())), "Test connection" }
                button { r#type: "button", disabled, onclick: move |_| action.call(RowAction::ConfirmRemove(remove.clone())), "Remove" }
            }
        }
    }
}

#[component]
fn RemoveEndpoint(
    id: String,
    name: String,
    busy: bool,
    remove: EventHandler<String>,
    cancel: EventHandler<()>,
) -> Element {
    rsx! {
        div { class: "confirmation", role: "group", aria_label: "Confirm endpoint removal",
            p { "Remove {name}?" }
            crate::ui::Actions {
                button { class: "danger", r#type: "button", disabled: busy, onclick: move |_| remove.call(id.clone()), "Remove endpoint" }
                button { r#type: "button", disabled: busy, onclick: move |_| cancel.call(()), "Cancel" }
            }
        }
    }
}

fn check(
    scope: Scope,
    id: String,
    mut pending: Signal<bool>,
    mut list: Resource<Result<Vec<Provider>, crate::api::ApiError>>,
    mut error: Signal<Option<String>>,
    mut outcome: Signal<Option<ConnectionNotice>>,
) {
    pending.set(true);
    spawn(async move {
        match wire::check_saved(scope, &id).await {
            Ok(check) => {
                outcome.set(Some(ConnectionNotice::checked(check.models)));
                list.restart();
            }
            Err(failure) => error.set(Some(failure.to_string())),
        }
        pending.set(false);
    });
}

fn remove(
    scope: Scope,
    id: String,
    mut pending: Signal<bool>,
    mut list: Resource<Result<Vec<Provider>, crate::api::ApiError>>,
    mut error: Signal<Option<String>>,
    mut removal: Signal<Option<String>>,
    on_catalog_change: EventHandler<()>,
) {
    pending.set(true);
    spawn(async move {
        match wire::remove(scope, &id).await {
            Ok(()) => {
                removal.set(None);
                list.restart();
                on_catalog_change.call(());
            }
            Err(failure) => error.set(Some(failure.to_string())),
        }
        pending.set(false);
    });
}
