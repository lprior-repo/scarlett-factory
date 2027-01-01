use dioxus::prelude::*;
use wasm_bindgen::JsCast;

use crate::shell::ErrorNotice;

use super::draft::{Draft, MAX_HEADERS};
use super::feedback::{ConnectionResult, Feedback, ReplyResult};
use super::wire::{self, AuthScheme, Provider, Scope};

#[derive(Clone, Copy, PartialEq)]
struct EditorState {
    draft: Signal<Draft>,
    feedback: Signal<Feedback>,
    chosen: Signal<Option<String>>,
}

impl EditorState {
    fn edit_connection(mut self, edit: impl FnOnce(&mut Draft)) {
        edit(&mut self.draft.write());
        self.feedback.write().invalidate();
    }

    fn set_models(mut self, models: String) {
        self.draft.write().models = models;
        self.feedback.write().error = None;
    }
}

#[derive(Clone, Copy)]
enum Action {
    List,
    Message,
    Save { checked: bool },
}

#[component]
pub(super) fn ProviderEditor(
    provider: Option<Provider>,
    scope: Scope,
    pending: Signal<bool>,
    on_saved: EventHandler<()>,
    on_cancel: EventHandler<()>,
) -> Element {
    let mut state = EditorState {
        draft: use_signal(|| Draft::new(provider.as_ref())),
        feedback: use_signal(Feedback::default),
        chosen: use_signal(|| None),
    };
    let title = provider.as_ref().map_or_else(
        || "Add custom endpoint".to_owned(),
        |p| format!("Edit {}", p.name),
    );
    let has_key = provider.as_ref().is_some_and(|p| p.has_api_key);
    let previous = provider.map(|p| p.id);
    let audience = match scope {
        Scope::Org => "Everyone in your organization can use it.",
        Scope::User => "Only you can use it.",
    };
    let action = EventHandler::new(move |action| {
        if !pending() {
            start_action(state, action, scope, previous.clone(), pending, on_saved);
        }
    });
    rsx! {
        dialog { role: "dialog", class: "provider-dialog", aria_labelledby: "custom-endpoint-title",
            onmounted: move |event| {
                if let Err(error) = open_dialog(event) {
                    state.feedback.write().error = Some(error);
                }
            },
            oncancel: move |event| { event.prevent_default(); if !pending() { on_cancel.call(()); } },
            h3 { id: "custom-endpoint-title", "{title}" }
            p { class: "muted", "Any OpenAI-compatible API. {audience}" }
            form { onsubmit: move |event| { event.prevent_default(); action.call(Action::Save { checked: true }); },
                fieldset { class: "provider-fields", disabled: pending(),
                    ProviderFields { state, has_key }
                    HeaderFields { state }
                    ModelFields { state, action }
                }
                EditorFeedback { state, pending: pending() }
                EditorActions { state, action, on_cancel, pending: pending() }
            }
        }
    }
}

fn open_dialog(event: MountedEvent) -> Result<(), String> {
    let dialog = event
        .downcast::<web_sys::Element>()
        .and_then(|element| element.dyn_ref::<web_sys::HtmlDialogElement>())
        .ok_or_else(|| "The custom endpoint editor could not be opened.".to_owned())?;
    dialog
        .show_modal()
        .map_err(|_| "The custom endpoint editor could not be opened.".to_owned())
}

fn start_action(
    mut state: EditorState,
    action: Action,
    scope: Scope,
    previous: Option<String>,
    mut pending: Signal<bool>,
    on_saved: EventHandler<()>,
) {
    let draft = state.draft.read();
    let saving = matches!(action, Action::Save { .. });
    let problem = if saving && (draft.name.trim().is_empty() || draft.url.trim().is_empty()) {
        Some("Name and URL are required.".to_owned())
    } else {
        draft.connection_problem()
    };
    if let Some(problem) = problem {
        state.feedback.write().error = Some(problem);
        return;
    }
    let model = match action {
        Action::Message => {
            let chosen = state.chosen.read();
            let Some(model) = draft.test_model(chosen.as_deref()) else {
                return;
            };
            Some(model.to_owned())
        }
        _ => None,
    };
    let draft = draft.clone();
    if saving {
        state.feedback.write().error = None;
    } else {
        state.feedback.write().start_check(model.is_some());
    }
    pending.set(true);
    spawn(async move {
        let connection = draft.connection();
        let previous = previous.as_deref();
        let saved = match action {
            Action::List | Action::Message => {
                match wire::check_draft(scope, previous, &connection, model.as_deref()).await {
                    Ok(check) => state.feedback.write().checked(check, model),
                    Err(error) => state.feedback.write().error = Some(error.to_string()),
                }
                false
            }
            Action::Save { checked } => {
                let models = draft.model_ids().collect::<Vec<_>>();
                match wire::save(
                    scope,
                    previous,
                    &connection,
                    draft.name.trim(),
                    &models,
                    checked,
                )
                .await
                {
                    Ok(()) => true,
                    Err(error) => {
                        state.feedback.write().refused(error);
                        false
                    }
                }
            }
        };
        pending.set(false);
        if saved {
            on_saved.call(());
        }
    });
}

#[component]
fn ProviderFields(mut state: EditorState, has_key: bool) -> Element {
    let draft = state.draft.read();
    rsx! {
        label { r#for: "provider-name", "Name" }
        input { id: "provider-name", value: draft.name.as_str(), oninput: move |event| {
            state.draft.write().name = event.value();
            state.feedback.write().error = None;
        } }
        label { r#for: "provider-url", "Base URL" }
        input { id: "provider-url", value: draft.url.as_str(), placeholder: "https://api.example.com/v1",
            oninput: move |event| state.edit_connection(|draft| draft.url = event.value()),
        }
        label { r#for: "provider-key", "API key" }
        input { id: "provider-key", r#type: "password", autocomplete: "new-password", value: draft.api_key.as_str(),
            placeholder: if has_key { "Leave blank to keep the saved key" } else { "Optional" },
            oninput: move |event| state.edit_connection(|draft| draft.api_key = event.value()),
        }
        label { r#for: "provider-auth", "Auth scheme" }
        select { id: "provider-auth", value: draft.auth_scheme.key(),
            onchange: move |event| state.edit_connection(|draft| {
                draft.auth_scheme = if event.value() == AuthScheme::XApiKey.key() { AuthScheme::XApiKey } else { AuthScheme::Bearer };
            }),
            option { value: "bearer", "Bearer token" }
            option { value: "x-api-key", "X-API-Key" }
        }
    }
}

#[component]
fn HeaderFields(state: EditorState) -> Element {
    let draft = state.draft.read();
    rsx! {
        fieldset { class: "provider-fields",
            legend { "Headers" }
            for (index, header) in draft.headers.iter().enumerate() {
                HeaderRow { key: "{header.id}", state, index }
            }
            button { r#type: "button", disabled: draft.headers.len() >= MAX_HEADERS,
                onclick: move |_| state.edit_connection(Draft::add_header), "Add header"
            }
        }
    }
}

#[component]
fn HeaderRow(state: EditorState, index: usize) -> Element {
    let draft = state.draft.read();
    let Some(header) = draft.headers.get(index) else {
        return rsx! {};
    };
    let number = index + 1;
    let id = header.id;
    rsx! {
        div { class: "provider-header",
            label { r#for: "header-{id}-name", "Header {number} name" }
            input { id: "header-{id}-name", value: header.name.as_str(),
                oninput: move |event| state.edit_connection(|draft| {
                    if let Some(header) = draft.headers.get_mut(index) { header.name = event.value(); }
                }),
            }
            label { r#for: "header-{id}-value", "Header {number} value" }
            input { id: "header-{id}-value", value: header.value.as_str(),
                r#type: if header.secret { "password" } else { "text" },
                placeholder: if header.keeps_secret() { "Leave blank to keep saved value" } else { "Value" },
                oninput: move |event| state.edit_connection(|draft| {
                    if let Some(header) = draft.headers.get_mut(index) { header.value = event.value(); }
                }),
            }
            label { r#for: "header-{id}-secret", "Header {number} secret" }
            input { id: "header-{id}-secret", r#type: "checkbox", checked: header.secret,
                onchange: move |event| state.edit_connection(|draft| {
                    if let Some(header) = draft.headers.get_mut(index) { header.secret = event.checked(); }
                }),
            }
            button { r#type: "button", onclick: move |_| state.edit_connection(|draft| {
                if index < draft.headers.len() { draft.headers.remove(index); }
            }), "Remove header {number}" }
        }
    }
}

#[component]
fn ModelFields(mut state: EditorState, action: EventHandler<Action>) -> Element {
    let draft = state.draft.read();
    let feedback = state.feedback.read();
    let chosen = state.chosen.read();
    let model = draft.test_model(chosen.as_deref());
    let offered = feedback
        .listing
        .iter()
        .filter(|listed| !draft.model_ids().any(|id| id == *listed));
    rsx! {
        label { r#for: "provider-models", "Models" }
        textarea { id: "provider-models", rows: "3", value: draft.models.as_str(), oninput: move |event| state.set_models(event.value()) }
        p { class: "muted", "Enter one model ID per line, or add models found by a test." }
        if offered.clone().next().is_some() {
            div { class: "provider-actions", role: "group", aria_label: "Models found by the endpoint",
                for id in offered {
                    button { key: "{id}", r#type: "button", onclick: {
                        let id = id.clone();
                        move |_| state.draft.write().add_model(&id)
                    }, "Add {id}" }
                }
            }
        }
        label { r#for: "provider-model-test", "Model to test" }
        select { id: "provider-model-test", disabled: model.is_none(), value: model.map_or("", |id| id),
            onchange: move |event| state.chosen.set(Some(event.value())),
            if model.is_none() { option { value: "", "Add a model first" } }
            for id in draft.model_ids() { option { value: "{id}", "{id}" } }
        }
        div { class: "provider-actions",
            button { r#type: "button", onclick: move |_| action.call(Action::List), "Test" }
            button { r#type: "button", disabled: model.is_none(), onclick: move |_| action.call(Action::Message), "Send test message" }
        }
    }
}

fn reveal_result(event: MountedEvent) {
    if let Some(node) = event.downcast::<web_sys::Element>() {
        node.scroll_into_view_with_bool(false);
    }
}

#[component]
fn EditorFeedback(state: EditorState, pending: bool) -> Element {
    let draft = state.draft.read();
    let chosen = state.chosen.read();
    let feedback = state.feedback.read();
    rsx! {
        if pending { p { role: "status", "Checking or saving the endpoint…" } }
        if feedback.outdated { p { role: "status", "The settings changed after the last test. Test again to check them." } }
        if let Some(error) = feedback.error.as_ref() { ErrorNotice { message: error.clone() } }
        if let Some(notice) = feedback.connection.as_ref() {
            div { onmounted: reveal_result, ConnectionResult { notice: notice.clone() } }
        }
        if let Some((model, result)) = feedback.reply.as_ref().filter(|(model, _)| draft.test_model(chosen.as_deref()) == Some(model)) {
            div { onmounted: reveal_result, ReplyResult { model: model.clone(), result: result.clone() } }
        }
    }
}

#[component]
fn EditorActions(
    state: EditorState,
    action: EventHandler<Action>,
    on_cancel: EventHandler<()>,
    pending: bool,
) -> Element {
    rsx! {
        footer { class: "provider-actions",
            crate::ui::Button { primary: true, submit: true, disabled: pending, "Test & save" }
            if state.feedback.read().can_save_untested() {
                button { r#type: "button", disabled: pending, onclick: move |_| action.call(Action::Save { checked: false }), "Save anyway" }
            }
            button { r#type: "button", disabled: pending, onclick: move |_| on_cancel.call(()), "Cancel" }
        }
    }
}
