use dioxus::prelude::*;

use super::api::{Client, CreateEnvironmentRequest, SettingsClient};
use super::common::{
    Breadcrumb, ErrorState, InlineError, LoadingState, Toast, ToastHost, ToastTone,
    edit_load_message, load_message, push_toast,
};
use super::environment_form::{EnvironmentForm, EnvironmentFormValues, parse_creatable_provider};
use super::loader::{client_for, use_loaded};

#[component]
pub fn EnvironmentNewScreen(
    project_id: String,
    client: Client,
    provider: Option<String>,
) -> Element {
    let Some(client) = client_for(&project_id, client) else {
        return rsx! { InlineError { message: Some("Project settings are unavailable.".to_owned()) } };
    };
    let (settings, retry) = use_loaded(
        client.clone(),
        project_id.clone(),
        "server-settings".into(),
        |client| client.server_settings(),
    );
    let selected = parse_creatable_provider(provider.as_deref());
    let mut values = use_signal(|| None::<EnvironmentFormValues>);
    if settings.peek().data.is_some() && values.peek().is_none() {
        let mut initial = EnvironmentFormValues::default();
        initial.provider = selected.clone();
        values.set(Some(initial));
    }
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut toasts = use_signal(Vec::<Toast>::new);
    let mut toast_id = use_signal(|| 0_u64);
    let nav = navigator();
    let path = super::environments::base_path(&project_id);
    rsx! {
        div { class: "flex flex-col gap-4",
            Breadcrumb { section_label: "Environments", section_path: path.clone(), current: "New environment".to_owned() }
            h1 { class: "text-xl font-semibold", "New environment" }
            if settings.read().loading && settings.read().data.is_none() {
                LoadingState { label: "Loading providers…" }
            } else if let Some(load_error) = &settings.read().error {
                ErrorState { title: "Providers", message: load_message(load_error, "providers", "Couldn't load providers. Please try again."), on_retry: move |_| retry.call(()) }
            } else {
                EnvironmentForm {
                    key: "{selected}",
                    values: values.read().clone().unwrap_or_default(),
                    lock_id: false,
                    busy: *busy.read(),
                    error: error.read().clone(),
                    submit_label: "Create environment".to_owned(),
                    pending_label: "Creating…",
                    cancel_path: path.clone(),
                    on_change: move |next| values.set(Some(next)),
                    on_submit: move |next: EnvironmentFormValues| {
                        if *busy.peek() { return; }
                        busy.set(true);
                        error.set(None);
                        let client = client.clone();
                        let request = CreateEnvironmentRequest { id: next.id.trim().to_owned(), settings: next.settings() };
                        let name = request.id.clone();
                        let nav = nav;
                        let path = path.clone();
                        let mut busy = busy;
                        let mut error = error;
                        let mut toasts = toasts;
                        let mut toast_id = toast_id;
                        spawn(async move {
                            match client.create_environment(request).await {
                                Ok(_) => {
                                    push_toast(toasts, toast_id, format!("Environment “{name}” created."), ToastTone::Default);
                                    nav.push(path);
                                }
                                Err(request_error) => error.set(Some(request_error.description("Couldn't create the environment. Please try again."))),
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

#[component]
pub fn EnvironmentEditScreen(
    project_id: String,
    client: Client,
    environment_id: String,
) -> Element {
    let Some(client) = client_for(&project_id, client) else {
        return rsx! { InlineError { message: Some("Project settings are unavailable.".to_owned()) } };
    };
    let id = environment_id.clone();
    let (environment, retry) = use_loaded(
        client.clone(),
        project_id.clone(),
        format!("environment:{environment_id}"),
        move |client| client.environment(id.clone()),
    );
    let mut values = use_signal(|| None::<(String, EnvironmentFormValues)>);
    if values.peek().is_none() {
        if let Some(environment) = environment.peek().data.as_ref() {
            values.set(Some((
                environment.revision.clone(),
                EnvironmentFormValues::from_environment(environment),
            )));
        }
    }
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut toasts = use_signal(Vec::<Toast>::new);
    let mut toast_id = use_signal(|| 0_u64);
    let nav = navigator();
    let path = super::environments::base_path(&project_id);
    let current = environment.read().data.clone();
    rsx! {
        div { class: "flex flex-col gap-4",
            Breadcrumb { section_label: "Environments", section_path: path.clone(), current: environment_id.clone() }
            if environment.read().loading && current.is_none() {
                LoadingState { label: "Loading environment…" }
            } else if let Some(load_error) = &environment.read().error {
                ErrorState { title: "Environment", message: edit_load_message(load_error, "environment", "Couldn't load this environment. It may have been deleted."), on_retry: move |_| retry.call(()) }
            } else if let (Some(environment), Some((revision, form))) = (current, values.read().clone()) {
                EnvironmentForm {
                    key: "{revision}",
                    values: form,
                    lock_id: true,
                    busy: *busy.read(),
                    error: error.read().clone(),
                    submit_label: "Save changes".to_owned(),
                    pending_label: "Saving…",
                    cancel_path: path.clone(),
                    on_change: move |next| {
                        let mut current = values.write();
                        if let Some((_, form)) = current.as_mut() { *form = next; }
                    },
                    on_submit: move |next: EnvironmentFormValues| {
                        if *busy.peek() { return; }
                        busy.set(true);
                        error.set(None);
                        let client = client.clone();
                        let id = environment.id.clone();
                        let revision = environment.revision.clone();
                        let nav = nav;
                        let path = path.clone();
                        let mut busy = busy;
                        let mut error = error;
                        let mut toasts = toasts;
                        let mut toast_id = toast_id;
                        spawn(async move {
                            match client.replace_environment(id.clone(), revision, next.settings()).await {
                                Ok(_) => {
                                    push_toast(toasts, toast_id, format!("Environment “{id}” updated."), ToastTone::Default);
                                    nav.push(path);
                                }
                                Err(request_error) => {
                                    let message = if request_error.status == Some(409) {
                                        "This environment changed since you opened it. Reload the page to get the latest version, then reapply your edits.".to_owned()
                                    } else {
                                        request_error.description("Couldn't update the environment. Please try again.")
                                    };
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
