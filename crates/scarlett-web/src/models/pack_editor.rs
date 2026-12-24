use dioxus::prelude::*;

use crate::ui::{Actions, Button, Field, Icon, SectionHeader};

use super::{DEFAULT_THINKING, MAX_MODELS, ModelPack, PackModel, THINKING_LEVELS, name_error};

fn empty_model() -> PackModel {
    PackModel {
        model_id: String::new(),
        thinking_level: DEFAULT_THINKING.to_owned(),
    }
}

fn valid_model_id(id: &str) -> bool {
    id.chars().take(257).count() <= 256
        && id.split_once('/').is_some_and(|(provider, model)| {
            !provider.is_empty()
                && !provider.chars().any(char::is_whitespace)
                && model.starts_with(|c: char| !c.is_whitespace())
                && !model.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        })
}

fn models_error(models: &[PackModel]) -> Option<&'static str> {
    for (index, model) in models.iter().enumerate() {
        let id = model.model_id.trim();
        if !valid_model_id(id) {
            return Some("Use a provider/model ID for every model");
        }
        if models
            .iter()
            .take(index)
            .any(|prior| prior.model_id.trim() == id)
        {
            return Some("A pack cannot list the same model twice");
        }
    }
    None
}

#[component]
pub(super) fn PackEditor(
    initial: Option<ModelPack>,
    packs: Vec<ModelPack>,
    model_ids: Vec<String>,
    busy: bool,
    on_save: EventHandler<ModelPack>,
    on_cancel: EventHandler<()>,
) -> Element {
    let mut name = use_signal(|| {
        initial
            .as_ref()
            .map_or_else(String::new, |pack| pack.name.clone())
    });
    let mut models = use_signal(|| {
        initial
            .as_ref()
            .map_or_else(|| vec![empty_model()], |pack| pack.models.clone())
    });
    let mut error = use_signal(|| None::<&'static str>);
    let id = initial.as_ref().map(|pack| pack.id.clone());
    let problem =
        name_error(&name.read(), &packs, id.as_deref()).or_else(|| models_error(&models.read()));
    let submit = move |event: FormEvent| {
        event.prevent_default();
        if busy || problem.is_some() {
            return;
        }
        let Some(id) = id.clone().or_else(|| {
            web_sys::window()
                .and_then(|window| window.crypto().ok())
                .map(|crypto| crypto.random_uuid())
        }) else {
            error.set(Some("Could not create a new pack ID"));
            return;
        };
        on_save.call(ModelPack {
            id,
            name: name.read().trim().to_owned(),
            models: models
                .read()
                .iter()
                .map(|model| PackModel {
                    model_id: model.model_id.trim().to_owned(),
                    thinking_level: model.thinking_level.clone(),
                })
                .collect(),
        });
    };
    rsx! {
        form { class: "pack-editor", "aria-label": "Model pack editor", onsubmit: submit,
            SectionHeader { title: if initial.is_some() { "Edit model pack" } else { "New model pack" } }
            Field { id: "pack-name".to_owned(), label: "Pack name".to_owned(),
                input { id: "pack-name", value: name(), disabled: busy, autofocus: true, oninput: move |event| name.set(event.value()) }
            }
            datalist { id: "pack-model-catalog",
                for id in &model_ids {
                    option { key: "{id}", value: "{id}" }
                }
            }
            for (index, model) in models.read().iter().enumerate() {
                PackEditorRow { key: "{index}", index, model: model.clone(), models, busy }
            }
            Actions {
                Button { icon: Some(Icon::Add), disabled: busy || models.read().len() >= MAX_MODELS,
                    onclick: move |_| models.write().push(empty_model()), "Add model" }
            }
            if let Some(message) = error().or(problem) {
                p { class: "muted", "{message}" }
            }
            Actions {
                Button { primary: true, submit: true, disabled: busy || problem.is_some(), "Save pack" }
                Button { disabled: busy, onclick: move |_| on_cancel.call(()), "Cancel" }
            }
        }
    }
}

#[component]
fn PackEditorRow(
    index: usize,
    model: PackModel,
    models: Signal<Vec<PackModel>>,
    busy: bool,
) -> Element {
    let mut models = models;
    let number = index + 1;
    let len = models.read().len();
    rsx! {
        fieldset { class: "model-row", disabled: busy,
            legend { "Model {number}" }
            div { class: "field-grid",
                Field { id: format!("pack-model-{index}"), label: format!("Model ID {number}"),
                    input { id: "pack-model-{index}", list: "pack-model-catalog",
                        placeholder: "provider/model", value: model.model_id,
                        oninput: move |event| if let Some(model) = models.write().get_mut(index) {
                            model.model_id = event.value();
                        } }
                }
                Field { id: format!("pack-thinking-{index}"), label: format!("Thinking level {number}"),
                    select { id: "pack-thinking-{index}", value: model.thinking_level,
                        onchange: move |event| if let Some(model) = models.write().get_mut(index) {
                            model.thinking_level = event.value();
                        },
                        for (value, label) in THINKING_LEVELS {
                            option { key: "{value}", value: "{value}", selected: model.thinking_level == value, "{label}" }
                        }
                    }
                }
            }
            Actions {
                button { class: "action", r#type: "button", disabled: index == 0, aria_label: format!("Move model {number} earlier"),
                    onclick: move |_| {
                        let mut draft = models.write();
                        if let Some(previous) = index.checked_sub(1).filter(|_| index < draft.len()) {
                            draft.swap(previous, index);
                        }
                    },
                    "Move earlier"
                }
                button { class: "action", r#type: "button", disabled: number >= len, aria_label: format!("Move model {number} later"),
                    onclick: move |_| {
                        let mut draft = models.write();
                        if number < draft.len() {
                            draft.swap(index, number);
                        }
                    },
                    "Move later"
                }
                button { class: "action", r#type: "button", disabled: len <= 1, aria_label: format!("Remove model {number}"),
                    onclick: move |_| {
                        let mut draft = models.write();
                        if draft.len() > 1 && index < draft.len() {
                            draft.remove(index);
                        }
                    },
                    "Remove model"
                }
            }
        }
    }
}
