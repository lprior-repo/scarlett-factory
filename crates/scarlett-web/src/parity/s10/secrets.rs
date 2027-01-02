use dioxus::prelude::*;

use super::actions::{
    DeleteDialog, DeleteState, DeleteTarget, ResourceKind, begin_delete, cancel_delete, run_delete,
};
use super::api::{Client, CreateSecretRequest, SecretMetadata, SettingsClient};
use super::common::{
    Breadcrumb, EmptyState, ErrorState, InlineError, LoadingState, Panel, Toast, ToastHost,
    ToastTone, load_message, optional, push_toast, relative_time,
};
use super::forms::{SecretForm, SecretValues};
use super::loader::{client_for, use_loaded};

pub fn base_path(project_id: &str) -> String {
    format!("/factories/{project_id}/settings/secrets")
}

#[component]
pub fn SecretsScreen(project_id: String, client: Client) -> Element {
    let Some(client) = client_for(&project_id, client) else {
        return rsx! { ErrorState { title: "Secrets", message: "Project settings are unavailable.".to_owned(), on_retry: move |_| {} } };
    };
    let (secrets, retry) = use_loaded(
        client.clone(),
        project_id.clone(),
        "secrets".into(),
        |client| client.list_secrets(),
    );
    let mut delete = use_signal(DeleteState::default);
    let mut toasts = use_signal(Vec::<Toast>::new);
    let mut toast_id = use_signal(|| 0_u64);
    let path = base_path(&project_id);
    rsx! {
        div { class: "flex flex-col gap-4",
            div { class: "flex items-start justify-between gap-4",
                div {
                    h1 { class: "text-xl font-semibold", "Secrets" }
                    p { class: "mt-2 max-w-3xl text-sm text-fg-muted", "Secrets are values stored on this Factory and made available to workflow runs. Values are write-only — they can be replaced or deleted, but never read back through the UI." }
                }
                Link { to: format!("{path}/new"), class: "rounded-md border border-line px-2.5 py-1 text-sm", "New secret" }
            }
            if secrets.read().loading && secrets.read().data.is_none() {
                LoadingState { label: "Loading secrets…" }
            } else if let Some(error) = &secrets.read().error {
                ErrorState { title: "Stored secrets", message: load_message(error, "secrets", "Couldn't load secrets. Please try again."), on_retry: move |_| retry.call(()) }
            } else if let Some(items) = secrets.read().data.clone() {
                Panel { title: "Stored secrets",
                    if items.is_empty() { EmptyState { message: "No secrets stored yet." } } else {
                        div { class: "flex flex-col divide-y divide-line",
                            for secret in items {
                                SecretRow { key: "{secret.name}", secret: secret.clone(),
                                    on_delete: move |_| begin_delete(&mut delete.write(), DeleteTarget { kind: ResourceKind::Secret, name: secret.name.clone(), revision: None }) }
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
fn SecretRow(secret: SecretMetadata, on_delete: EventHandler<()>) -> Element {
    let name = secret.name.clone();
    let kind_label = match secret.kind {
        super::api::SecretType::Token => "token",
        super::api::SecretType::Oauth => "oauth",
        super::api::SecretType::File => "file",
    };
    rsx! {
        div { class: "flex flex-wrap items-center gap-4 px-4 py-3",
            div { class: "min-w-0 flex-1",
                div { class: "flex items-center gap-2",
                    span { class: "font-mono text-sm font-medium", "{secret.name}" }
                    span { class: "rounded-full border border-line px-2 py-0.5 text-xs", "{kind_label}" }
                }
                p { class: "mt-1 text-xs text-fg-muted",
                    if let Some(description) = secret.description.as_deref().filter(|d| !d.is_empty()) {
                        "{description} · "
                    }
                    "Updated {relative_time(&secret.updated_at)}"
                }
            }
            button {
                r#type: "button",
                class: "rounded-md border border-line px-2 py-1 text-sm text-coral",
                aria_label: "Delete secret {name}",
                onclick: move |_| on_delete.call(()),
                "Delete"
            }
        }
    }
}

#[component]
pub fn SecretNewScreen(project_id: String, client: Client, name: Option<String>) -> Element {
    let Some(client) = client_for(&project_id, client) else {
        return rsx! { InlineError { message: Some("Project settings are unavailable.".to_owned()) } };
    };
    let mut values = use_signal(|| SecretValues {
        name: name.clone().unwrap_or_default(),
        ..SecretValues::default()
    });
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut toasts = use_signal(Vec::<Toast>::new);
    let mut toast_id = use_signal(|| 0_u64);
    let nav = navigator();
    let path = base_path(&project_id);
    rsx! {
        div { class: "flex flex-col gap-4",
            Breadcrumb { section_label: "Secrets", section_path: path.clone(), current: "New secret".to_owned() }
            SecretForm { values: values.read().clone(), busy: *busy.read(), error: error.read().clone(), cancel_path: path.clone(),
                on_change: move |next| values.set(next),
                on_submit: move |next: SecretValues| {
                    if *busy.peek() { return; }
                    busy.set(true); error.set(None);
                    let client = client.clone(); let name = next.name.trim().to_owned(); let nav = nav; let path = path.clone();
                    let mut busy = busy; let mut error = error; let mut toasts = toasts; let mut toast_id = toast_id;
                    spawn(async move {
                        match client.create_secret(CreateSecretRequest { name: name.clone(), value: next.value, kind: next.kind, description: optional(&next.description) }).await {
                            Ok(_) => { push_toast(toasts, toast_id, format!("Secret “{name}” saved."), ToastTone::Default); nav.push(path); }
                            Err(request_error) => error.set(Some(request_error.description("Couldn't save the secret. Please try again."))),
                        }
                        busy.set(false);
                    });
                }
            }
            ToastHost { toasts: toasts.read().clone(), on_dismiss: move |id| toasts.write().retain(|toast| toast.id != id) }
        }
    }
}
