use dioxus::prelude::*;
use gloo_net::http::Request;
use js_sys::Date;
use serde::{Deserialize, Serialize, de::IgnoredAny};
use wasm_bindgen::JsCast;

use crate::{api, shell::ErrorNotice};

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Scope {
    Build,
    Runtime,
    Both,
}

impl Scope {
    fn from_targets(build: bool, runtime: bool) -> Option<Self> {
        match (build, runtime) {
            (true, true) => Some(Self::Both),
            (true, false) => Some(Self::Build),
            (false, true) => Some(Self::Runtime),
            (false, false) => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Build => "Build",
            Self::Runtime => "Runtime",
            Self::Both => "Build, Runtime",
        }
    }
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Variable {
    name: String,
    applies_to: Scope,
    updated_at: String,
}

#[derive(Deserialize)]
struct Environment {
    envs: Vec<Variable>,
    writable: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SaveVariable<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<&'a str>,
    applies_to: Scope,
}

fn path(project: &str) -> String {
    format!("{}/sandbox-envs", api::project_path(project))
}

async fn update(
    project: &str,
    name: &str,
    change: Option<SaveVariable<'_>>,
) -> Result<(), api::ApiError> {
    let url = format!("{}/{}", path(project), api::encode(name));
    let request = match change {
        Some(change) if change.value.is_some() => Request::put(&url).json(&change)?,
        Some(change) => Request::patch(&url).json(&change)?,
        None => Request::delete(&url).build()?,
    };
    let response = request.send().await?;
    if !response.ok() {
        api::decode::<IgnoredAny>(response).await?;
    }
    Ok(())
}

#[derive(Clone, PartialEq)]
enum Dialog {
    Add,
    Edit(Variable),
    Delete(String),
}

#[component]
pub(super) fn SandboxEnvsBlock(project_id: String) -> Element {
    let mut env = use_resource(use_reactive!(|project_id| async move {
        api::get::<Environment>(&path(&project_id)).await
    }));
    let mut dialog = use_signal(|| None::<Dialog>);
    let mut notice = use_signal(|| None::<String>);
    let cancel = move |()| {
        close_dialog();
        dialog.set(None);
    };
    let saved = move |message: String| {
        close_dialog();
        dialog.set(None);
        notice.set(Some(message));
        env.restart();
    };
    let data = env.read();
    let now = Date::new_0();
    let writable = matches!(&*data, Some(Ok(env)) if env.writable);
    rsx! {
        section { class: "sandbox-envs", aria_labelledby: "sandbox-env-heading",
            header { class: "sandbox-envs-header",
                h2 { id: "sandbox-env-heading", "Environment variables" }
                button { r#type: "button", disabled: !writable, onclick: move |_| dialog.set(Some(Dialog::Add)), "Add variable" }
            }
            p { class: "muted", "Added to every sandbox in this Factory." }
            if let Some(message) = &*notice.read() { p { role: "status", "{message}" } }
            match &*data {
                None => rsx! { p { role: "status", "Loading environment variables…" } },
                Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
                Some(Ok(env)) => rsx! {
                    if !writable {
                        p { class: "error", role: "alert", "Environment variables can't be saved until a credential encryption key is configured on the server." }
                    }
                    if env.envs.is_empty() {
                        p { class: "muted", "No variables yet." }
                    } else {
                        div { class: "sandbox-env-table",
                            table { aria_label: "Environment variables",
                                thead { tr { th { "Name" } th { "Value" } th { "Applies to" } th { "Updated" } th { "Actions" } } }
                                tbody {
                                    for variable in &env.envs {
                                        { render_row(variable, writable, dialog, &now) }
                                    }
                                }
                            }
                        }
                    }
                    match &*dialog.read() {
                        Some(Dialog::Add) => rsx! { EditVariable {
                            project_id: project_id.clone(), names: env.envs.iter().map(|variable| variable.name.clone()).collect::<Vec<_>>(),
                            on_cancel: cancel, on_saved: saved,
                        } },
                        Some(Dialog::Edit(variable)) => rsx! { EditVariable {
                            project_id: project_id.clone(), variable: variable.clone(),
                            on_cancel: cancel, on_saved: saved,
                        } },
                        Some(Dialog::Delete(name)) => rsx! { DeleteVariable {
                            project_id: project_id.clone(), name: name.clone(),
                            on_cancel: cancel, on_saved: saved,
                        } },
                        None => rsx! {},
                    }
                },
            }
        }
    }
}

fn render_row(
    variable: &Variable,
    writable: bool,
    mut dialog: Signal<Option<Dialog>>,
    now: &Date,
) -> Element {
    let edit = writable.then(|| variable.clone());
    let name = variable.name.clone();
    rsx! {
        tr { key: "{variable.name}",
            td { code { "{variable.name}" } }
            td { span { aria_label: "{variable.name} value hidden", "••••••••••••" } }
            td { "{variable.applies_to.label()}" }
            td { time { datetime: "{variable.updated_at}", "{crate::dates::updated_time(&variable.updated_at, now)}" } }
            td {
                div { class: "sandbox-env-actions",
                    button {
                        r#type: "button", disabled: !writable, aria_label: "Edit {variable.name}",
                        onclick: move |_| { if let Some(variable) = &edit { dialog.set(Some(Dialog::Edit(variable.clone()))); } },
                        "Edit"
                    }
                    button {
                        r#type: "button", aria_label: "Delete {variable.name}",
                        onclick: move |_| dialog.set(Some(Dialog::Delete(name.clone()))), "Delete"
                    }
                }
            }
        }
    }
}

const DIALOG_ID: &str = "sandbox-variable-dialog";

fn close_dialog() {
    let dialog = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id(DIALOG_ID))
        .and_then(|element| element.dyn_into::<web_sys::HtmlDialogElement>().ok());
    if let Some(dialog) = dialog.filter(web_sys::HtmlDialogElement::open) {
        dialog.close();
    }
}

fn open_dialog(event: MountedEvent) {
    if let Some(dialog) = event
        .downcast::<web_sys::Element>()
        .and_then(|element| element.dyn_ref::<web_sys::HtmlDialogElement>())
    {
        let _ = dialog.show_modal();
    }
}

#[component]
fn EditVariable(
    project_id: String,
    on_cancel: EventHandler<()>,
    on_saved: EventHandler<String>,
    #[props(default)] names: Vec<String>,
    variable: Option<Variable>,
) -> Element {
    let editing = variable.is_some();
    let original_scope = variable.as_ref().map(|variable| variable.applies_to);
    let start = original_scope.unwrap_or(Scope::Runtime);
    let mut name = use_signal(|| variable.map_or_else(String::new, |variable| variable.name));
    let mut value = use_signal(String::new);
    let mut build = use_signal(|| start != Scope::Runtime);
    let mut runtime = use_signal(|| start != Scope::Build);
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let scope = Scope::from_targets(build(), runtime());
    let input_name = name.read();
    let trimmed = input_name.trim();
    let taken = !editing && names.iter().any(|name| name == trimmed);
    let has_value = !value.read().is_empty();
    let changed = if editing {
        has_value || scope != original_scope
    } else {
        !trimmed.is_empty() && has_value
    };
    let can_save = changed && scope.is_some() && !taken && !pending();
    rsx! {
        dialog { id: DIALOG_ID, class: "sandbox-env-dialog", aria_labelledby: "sandbox-variable-title",
            onmounted: open_dialog,
            oncancel: move |event| { event.prevent_default(); if !pending() { on_cancel.call(()); } },
            h3 { id: "sandbox-variable-title", if editing { "Edit {input_name}" } else { "Add variable" } }
            p { "Values are encrypted and can't be viewed after saving." }
            form {
                onsubmit: move |event| {
                    event.prevent_default();
                    let project_id = project_id.clone();
                    async move {
                        if !can_save || pending() { return; }
                        let Some(applies_to) = scope else { return; };
                        let name = name.read().trim().to_owned();
                        let secret = value.read().clone();
                        pending.set(true);
                        error.set(None);
                        let change = SaveVariable { value: (!secret.is_empty()).then_some(secret.as_str()), applies_to };
                        match update(&project_id, &name, Some(change)).await {
                            Ok(()) => on_saved.call(format!("Saved {name}")),
                            Err(failure) => {
                                pending.set(false);
                                error.set(Some(failure.to_string()));
                            }
                        }
                    }
                },
                label { r#for: "sandbox-env-name", "Name" }
                input {
                    id: "sandbox-env-name", value: "{input_name}", disabled: editing || pending(), autofocus: !editing,
                    autocomplete: "off", spellcheck: "false", placeholder: "NAME", oninput: move |event| name.set(event.value()),
                }
                if taken { p { class: "error", role: "alert", "{trimmed} already exists. Edit it instead." } }
                label { r#for: "sandbox-env-value", "Value" }
                input {
                    id: "sandbox-env-value", r#type: "password", disabled: pending(), autofocus: editing,
                    autocomplete: "new-password", spellcheck: "false", oninput: move |event| value.set(event.value()),
                    placeholder: if editing { "Leave empty to keep the current value" } else { "Value" },
                }
                fieldset { disabled: pending(),
                    legend { "Applies to" }
                    label { input { r#type: "checkbox", checked: build(), onchange: move |event| build.set(event.checked()) } " Build" }
                    label { input { r#type: "checkbox", checked: runtime(), onchange: move |event| runtime.set(event.checked()) } " Runtime" }
                    p { class: "muted", "Build: template builds and setup commands. Runtime: every command, from the next one on." }
                    if scope.is_none() { p { class: "error", role: "alert", "Pick at least one." } }
                }
                if let Some(message) = error() { ErrorNotice { message } }
                footer {
                    button { r#type: "button", disabled: pending(), onclick: move |_| on_cancel.call(()), "Cancel" }
                    crate::ui::Button { primary: true, submit: true, disabled: !can_save, "Save" }
                }
            }
        }
    }
}

#[component]
fn DeleteVariable(
    project_id: String,
    name: String,
    on_cancel: EventHandler<()>,
    on_saved: EventHandler<String>,
) -> Element {
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let title = format!("Delete {name}?");
    rsx! {
        dialog { id: DIALOG_ID, class: "sandbox-env-dialog", role: "alertdialog", aria_labelledby: "sandbox-variable-title",
            onmounted: open_dialog,
            oncancel: move |event| { event.prevent_default(); if !pending() { on_cancel.call(()); } },
            h3 { id: "sandbox-variable-title", "{title}" }
            p { "New commands and builds stop seeing it. Its value can't be recovered." }
            if let Some(message) = error() { ErrorNotice { message } }
            footer {
                button { r#type: "button", autofocus: true, disabled: pending(), onclick: move |_| on_cancel.call(()), "Cancel" }
                button { r#type: "button", disabled: pending(),
                    onclick: move |_| {
                        let name = name.clone();
                        let project_id = project_id.clone();
                        async move {
                            if pending() { return; }
                            pending.set(true);
                            error.set(None);
                            match update(&project_id, &name, None).await {
                                Ok(()) => on_saved.call(format!("Deleted {name}")),
                                Err(failure) => {
                                    pending.set(false);
                                    error.set(Some(failure.to_string()));
                                }
                            }
                        }
                    },
                    "Delete"
                }
            }
        }
    }
}
