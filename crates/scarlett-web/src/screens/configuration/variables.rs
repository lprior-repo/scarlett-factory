use dioxus::prelude::*;

use super::actions::{
    DeleteDialog, DeleteState, DeleteTarget, ResourceKind, RowActions, begin_delete, cancel_delete,
    run_delete,
};
use super::api::{Client, CreateVariableRequest, SettingsClient, UpdateVariableRequest};
use super::common::{
    Breadcrumb, EmptyState, ErrorState, InlineError, LoadingState, Panel, Toast, ToastHost,
    ToastTone, edit_load_message, load_message, optional, push_toast, relative_time,
};
use super::forms::{VariableForm, VariableValues, variable_edit_values};
use super::loader::{LoadKey, client_for, use_loaded};

pub fn base_path(project_id: &str) -> String {
    format!("/factories/{project_id}/settings/variables")
}

#[component]
pub fn VariablesScreen(project_id: String, client: Client) -> Element {
    let Some(client) = client_for(&project_id, client) else {
        return rsx! { ErrorState { title: "Variables", message: "Project settings are unavailable.".to_owned(), on_retry: move |_| {} } };
    };
    let (_, variables, retry) =
        use_loaded(client.clone(), project_id.clone(), "variables", |client| {
            client.list_variables()
        });
    let mut delete = use_signal(DeleteState::default);
    let mut toasts = use_signal(Vec::<Toast>::new);
    let mut toast_id = use_signal(|| 0_u64);
    let path = base_path(&project_id);
    rsx! {
        div { class: "flex flex-col gap-4",
            div { class: "flex items-start justify-between gap-4",
                div {
                    h1 { class: "text-xl font-semibold", "Variables" }
                    p { class: "mt-2 max-w-3xl text-sm text-fg-muted", "Variables are non-sensitive values stored on this Factory and available to workflow runs through variable interpolation. Values are visible — use Secrets for credentials." }
                }
                Link { to: format!("{path}/new"), class: "rounded-md border border-line px-2.5 py-1 text-sm", "New variable" }
            }
            if variables.read().loading && variables.read().data.is_none() {
                LoadingState { label: "Loading variables…" }
            } else if let Some(error) = &variables.read().error {
                ErrorState { title: "Stored variables", message: load_message(error, "variables", "Couldn't load variables. Please try again."), on_retry: move |_| retry.call(()) }
            } else if let Some(items) = variables.read().data.clone() {
                Panel { title: "Stored variables",
                    if items.is_empty() { EmptyState { message: "No variables stored yet." } } else {
                        div { class: "flex flex-col divide-y divide-line",
                            for variable in items {
                                div { key: "{variable.name}", class: "flex flex-wrap items-center gap-4 px-4 py-3",
                                    div { class: "min-w-0 flex-1",
                                        p { class: "font-mono text-sm font-medium", "{variable.name}" }
                                        p { class: "mt-1 text-xs text-fg-muted",
                                            if let Some(description) = variable.description.as_deref().filter(|d| !d.is_empty()) {
                                                "{description} · "
                                            }
                                            "Updated {relative_time(&variable.updated_at)}"
                                        }
                                    }
                                    div { class: "min-w-0 flex-1 font-mono text-sm",
                                        if variable.value.is_empty() {
                                            span { class: "text-fg-muted", "(empty)" }
                                        } else {
                                            "{variable.value}"
                                        }
                                    }
                                    RowActions {
                                        name: variable.name.clone(),
                                        edit_path: Some(format!("{}/{}/edit", path, super::api::encode(&variable.name))),
                                        on_delete: move |_| begin_delete(&mut delete.write(), DeleteTarget { kind: ResourceKind::Variable, name: variable.name.clone(), revision: None }),
                                    }
                                }
                            }
                        }
                    }
                }
            }
            DeleteDialog { state: delete.read().clone(), on_cancel: move |_| cancel_delete(&mut delete.write()),
                on_confirm: move |target| run_delete(client.clone(), target, delete, toasts, toast_id, { let retry = retry; move || retry.call(()) }, { let retry = retry; move || retry.call(()) }) }
            ToastHost { toasts: toasts.read().clone(), on_dismiss: move |id| toasts.write().retain(|toast| toast.id != id) }
        }
    }
}

#[component]
pub fn VariableNewScreen(project_id: String, client: Client) -> Element {
    let Some(client) = client_for(&project_id, client) else {
        return rsx! { InlineError { message: Some("Project settings are unavailable.".to_owned()) } };
    };
    let mut values = use_signal(VariableValues::default);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut toasts = use_signal(Vec::<Toast>::new);
    let mut toast_id = use_signal(|| 0_u64);
    let nav = navigator();
    let path = base_path(&project_id);
    rsx! {
        div { class: "flex flex-col gap-4",
            Breadcrumb { section_label: "Variables", section_path: path.clone(), current: "New variable".to_owned() }
            VariableForm { values: values.read().clone(), edit: false, dirty: true, busy: *busy.read(), error: error.read().clone(), cancel_path: path.clone(),
                on_change: move |next| values.set(next),
                on_submit: move |next: VariableValues| {
                    if *busy.peek() { return; }
                    busy.set(true); error.set(None);
                    let client = client.clone(); let name = next.name.trim().to_owned(); let nav = nav; let path = path.clone();
                    let mut busy = busy; let mut error = error; let mut toasts = toasts; let mut toast_id = toast_id;
                    spawn(async move {
                        match client.create_variable(CreateVariableRequest { name: name.clone(), value: next.value, description: optional(&next.description) }).await {
                            Ok(_) => { push_toast(toasts, toast_id, format!("Variable “{name}” saved."), ToastTone::Default); nav.push(path); }
                            Err(request_error) => error.set(Some(request_error.description("Couldn't save the variable. Please try again."))),
                        }
                        busy.set(false);
                    });
                }
            }
            ToastHost { toasts: toasts.read().clone(), on_dismiss: move |id| toasts.write().retain(|toast| toast.id != id) }
        }
    }
}

#[component]
pub fn VariableEditScreen(project_id: String, client: Client, name: String) -> Element {
    let Some(client) = client_for(&project_id, client) else {
        return rsx! { InlineError { message: Some("Project settings are unavailable.".to_owned()) } };
    };
    let requested = name.clone();
    let (variable_key, variable, retry) = use_loaded(
        client.clone(),
        project_id.clone(),
        requested.clone(),
        move |client| client.variable(requested.clone()),
    );
    let loaded = variable.peek().data_for(&variable_key).cloned();
    let mut original = use_signal(|| None::<(LoadKey, VariableValues)>);
    if original
        .peek()
        .as_ref()
        .is_none_or(|(key, _)| key != &variable_key)
    {
        if let Some(variable) = &loaded {
            original.set(Some((
                variable_key.clone(),
                variable_edit_values(
                    &variable.name,
                    &variable.value,
                    variable.description.as_deref(),
                ),
            )));
        }
    }
    let mut values = use_signal(|| None::<(LoadKey, VariableValues)>);
    if values
        .peek()
        .as_ref()
        .is_none_or(|(key, _)| key != &variable_key)
    {
        if let Some((key, initial)) = original.peek().clone() {
            values.set(Some((key, initial)));
        }
    }
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut toasts = use_signal(Vec::<Toast>::new);
    let mut toast_id = use_signal(|| 0_u64);
    let nav = navigator();
    let path = base_path(&project_id);
    let dirty = match (values.peek().clone(), original.peek().clone()) {
        (Some((current_key, current)), Some((original_key, initial)))
            if current_key == original_key =>
        {
            current.is_dirty(&initial)
        }
        _ => false,
    };
    rsx! {
        div { class: "flex flex-col gap-4",
            Breadcrumb { section_label: "Variables", section_path: path.clone(), current: name.clone() }
            if variable.read().loading && variable.read().data_for(&variable_key).is_none() {
                LoadingState { label: "Loading variable…" }
            } else if let Some(load_error) = &variable.read().error {
                ErrorState { title: "Variable", message: edit_load_message(load_error, "variable", "Couldn't load this variable. It may have been deleted."), on_retry: move |_| retry.call(()) }
            } else if let Some((_, form)) = values.read().clone() {
                VariableForm { values: form, edit: true, dirty, busy: *busy.read(), error: error.read().clone(), cancel_path: path.clone(),
                    on_change: move |next| values.set(Some((variable_key.clone(), next))),
                    on_submit: move |next: VariableValues| {
                        if *busy.peek() { return; }
                        busy.set(true); error.set(None);
                        let client = client.clone(); let name = next.name.clone(); let nav = nav; let path = path.clone();
                        let mut busy = busy; let mut error = error; let mut toasts = toasts; let mut toast_id = toast_id;
                        spawn(async move {
                            match client.replace_variable(name.clone(), UpdateVariableRequest { value: next.value, description: optional(&next.description) }).await {
                                Ok(_) => { push_toast(toasts, toast_id, format!("Variable “{name}” updated."), ToastTone::Default); nav.push(path); }
                                Err(request_error) => error.set(Some(request_error.description("Couldn't update the variable. Please try again."))),
                            }
                            busy.set(false);
                        });
                    }
                }
            } else {
                ErrorState { title: "Variable", message: "Couldn't load this variable. It may have been deleted.".to_owned(), on_retry: move |_| retry.call(()) }
            }
            ToastHost { toasts: toasts.read().clone(), on_dismiss: move |id| toasts.write().retain(|toast| toast.id != id) }
        }
    }
}
