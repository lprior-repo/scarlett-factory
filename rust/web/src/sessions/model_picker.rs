use std::collections::HashSet;

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionAddress {
    session_id: String,
    resource_id: String,
    thread_id: String,
    model_id: String,
    #[serde(default)]
    settings: SessionSettings,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionSettings {
    thinking_level: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelCatalog {
    #[serde(default)]
    model_packs: Vec<ModelPack>,
    #[serde(default)]
    default_model_pack_id: Option<String>,
    #[serde(default)]
    model_selection: Value,
    #[serde(default)]
    models: Vec<CatalogModel>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelPack {
    id: String,
    name: String,
    #[serde(default)]
    models: Vec<PackModel>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackModel {
    model_id: String,
    thinking_level: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogModel {
    id: String,
    model_name: String,
    provider: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedSelection {
    model_selection: Value,
}

#[derive(Clone)]
struct Choice {
    key: String,
    label: String,
    selection: Value,
    disabled: bool,
}

struct SessionModels {
    address: SessionAddress,
    catalog: ModelCatalog,
}

async fn load(controller_id: &str, thread_id: &str) -> Result<SessionModels, String> {
    let overview_path = format!(
        "/api/agent-controller/code/sessions/{}?threadId={}",
        api::encode(controller_id),
        api::encode(thread_id),
    );
    let address = api::get::<SessionAddress>(&overview_path)
        .await
        .map_err(|error| error.to_string())?;
    if address.session_id != controller_id
        || address.thread_id != thread_id
        || address.resource_id.is_empty()
    {
        return Err("The current session address could not be verified.".to_owned());
    }
    let catalog_path = format!(
        "/web/config/models?resourceId={}&threadId={}&sessionId={}",
        api::encode(&address.resource_id),
        api::encode(&address.thread_id),
        api::encode(&address.session_id),
    );
    let catalog = api::get::<ModelCatalog>(&catalog_path)
        .await
        .map_err(|error| error.to_string())?;
    Ok(SessionModels { address, catalog })
}

/// The server saves "Factory default" as the factory's default model pack and refuses
/// it when no such pack is set, so the choice is only offered when one exists.
fn default_choice(catalog: &ModelCatalog) -> Choice {
    let has_default = catalog
        .default_model_pack_id
        .as_deref()
        .is_some_and(|id| catalog.model_packs.iter().any(|pack| pack.id == id));
    Choice {
        key: "default".to_owned(),
        label: if has_default {
            "Factory default".to_owned()
        } else {
            "Factory default (no default pack set)".to_owned()
        },
        selection: json!({"kind":"default"}),
        disabled: !has_default,
    }
}

fn choices(data: &SessionModels) -> Vec<Choice> {
    let mut options = vec![default_choice(&data.catalog)];
    options.extend(data.catalog.model_packs.iter().map(|pack| Choice {
        key: format!("pack:{}", pack.id),
        label: format!("Pack: {}", pack.name),
        selection: json!({"kind":"pack","packId":pack.id}),
        disabled: false,
    }));
    let mut seen = HashSet::new();
    for model in &data.catalog.models {
        if !seen.insert(model.id.as_str()) {
            continue;
        }
        let thinking = data
            .catalog
            .model_packs
            .iter()
            .flat_map(|pack| &pack.models)
            .find(|entry| entry.model_id == model.id)
            .and_then(|entry| entry.thinking_level.as_deref())
            .or(data.address.settings.thinking_level.as_deref())
            .unwrap_or("medium");
        options.push(Choice {
            key: format!("model:{}", model.id),
            label: format!("Model: {} · {}", model.model_name, model.provider),
            selection: json!({
                "kind":"model",
                "modelId":model.id,
                "thinkingLevel":thinking
            }),
            disabled: false,
        });
    }
    let selection = &data.catalog.model_selection;
    if selection["kind"] == "pack"
        && let Some(id) = selection["packId"].as_str()
        && !options
            .iter()
            .any(|choice| choice.key == format!("pack:{id}"))
    {
        options.push(Choice {
            key: format!("pack:{id}"),
            label: format!("Unavailable pack: {id}"),
            selection: json!({"kind":"pack","packId":id}),
            disabled: true,
        });
    }
    if selection["kind"] == "model"
        && !options
            .iter()
            .any(|choice| choice.key == format!("model:{}", data.address.model_id))
    {
        options.push(Choice {
            key: format!("model:{}", data.address.model_id),
            label: format!("Unavailable model: {}", data.address.model_id),
            selection: Value::Null,
            disabled: true,
        });
    }
    options
}

fn selected_key(data: &SessionModels) -> String {
    match data.catalog.model_selection["kind"].as_str() {
        Some("default") => "default".to_owned(),
        Some("pack") => data.catalog.model_selection["packId"]
            .as_str()
            .map(|id| format!("pack:{id}"))
            .unwrap_or_else(|| "default".to_owned()),
        _ => format!("model:{}", data.address.model_id),
    }
}

#[component]
pub(super) fn SessionModelPicker(controller_id: String, thread_id: String) -> Element {
    let mut data = use_resource({
        let controller_id = controller_id.clone();
        let thread_id = thread_id.clone();
        move || {
            let controller_id = controller_id.clone();
            let thread_id = thread_id.clone();
            async move { load(&controller_id, &thread_id).await }
        }
    });
    let mut draft = use_signal(|| None::<String>);
    let mut confirmed = use_signal(|| None::<String>);
    let mut saving = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let mut success = use_signal(|| None::<String>);
    match &*data.read() {
        None => rsx! {
            section { class: "session-model-picker", "data-testid": "session-model-picker",
                p { role: "status", "Loading session models…" }
            }
        },
        Some(Err(error)) => rsx! {
            section { class: "session-model-picker", "data-testid": "session-model-picker",
                p { role: "alert", "data-testid": "session-model-unavailable", "Session model selection is unavailable. {error}" }
                button {
                    r#type: "button",
                    "data-testid": "session-model-retry",
                    onclick: move |_| data.restart(),
                    "Retry model loading"
                }
            }
        },
        Some(Ok(data)) => {
            let choices = choices(data);
            let saved_key = confirmed().unwrap_or_else(|| selected_key(data));
            let choice = draft().unwrap_or_else(|| saved_key.clone());
            let changed = choice != saved_key;
            let resource_id = data.address.resource_id.clone();
            let session_id = data.address.session_id.clone();
            let thread_id = data.address.thread_id.clone();
            let selected_choice = choices.iter().find(|item| item.key == choice).cloned();
            rsx! {
                section { class: "session-model-picker", "data-testid": "session-model-picker", aria_busy: saving(),
                    label { r#for: "session-model-choice", "Session model" }
                    select {
                        id: "session-model-choice",
                        "data-testid": "session-model-choice",
                        value: "{choice}",
                        disabled: saving(),
                        onchange: move |event| {
                            draft.set(Some(event.value()));
                            failure.set(None);
                            success.set(None);
                        },
                        for option in &choices {
                            option { key: "{option.key}", value: "{option.key}", selected: option.key == choice, disabled: option.disabled, "{option.label}" }
                        }
                    }
                    button {
                        r#type: "button",
                        "data-testid": "session-model-save",
                        disabled: saving() || !changed || selected_choice.as_ref().is_none_or(|item| item.disabled),
                        onclick: move |_| {
                            let Some(selected) = selected_choice.clone() else { return };
                            if *saving.peek() || selected.disabled || selected.selection.is_null() { return; }
                            saving.set(true);
                            failure.set(None);
                            success.set(None);
                            let body = json!({
                                "resourceId":resource_id,
                                "sessionId":session_id,
                                "threadId":thread_id,
                                "selection":selected.selection.clone(),
                            });
                            let saved_key = selected.key;
                            spawn(async move {
                                match api::put::<SavedSelection>("/web/config/session-model", &body).await {
                                    Ok(response) => {
                                        let kind = response.model_selection["kind"].as_str().unwrap_or_default();
                                        let acknowledged = match kind {
                                            "default" => "default".to_owned(),
                                            "pack" => response.model_selection["packId"]
                                                .as_str()
                                                .map(|id| format!("pack:{id}"))
                                                .unwrap_or_else(|| saved_key.clone()),
                                            _ => saved_key.clone(),
                                        };
                                        confirmed.set(Some(acknowledged));
                                        draft.set(None);
                                        success.set(Some("Session model saved.".to_owned()));
                                    }
                                    Err(error) => failure.set(Some(error.to_string())),
                                }
                                saving.set(false);
                            });
                        },
                        if saving() { "Saving…" } else { "Save session model" }
                    }
                    if let Some(message) = failure() {
                        p { role: "alert", "data-testid": "session-model-error", "{message}" }
                    }
                    if let Some(message) = success() {
                        p { role: "status", "data-testid": "session-model-saved", "{message}" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(value: Value) -> ModelCatalog {
        serde_json::from_value(value).unwrap_or_else(|error| panic!("catalog: {error}"))
    }

    #[test]
    fn factory_default_needs_a_default_pack() {
        let without = default_choice(&catalog(json!({
            "modelPacks": [], "defaultModelPackId": null, "modelSelection": {"kind":"model"}, "models": []
        })));
        assert!(without.disabled);
        assert_eq!(without.label, "Factory default (no default pack set)");

        let missing = default_choice(&catalog(json!({
            "modelPacks": [{"id":"fast","name":"Fast","models":[]}],
            "defaultModelPackId": "gone",
            "models": []
        })));
        assert!(missing.disabled);

        let set = default_choice(&catalog(json!({
            "modelPacks": [{"id":"fast","name":"Fast","models":[]}],
            "defaultModelPackId": "fast",
            "models": []
        })));
        assert!(!set.disabled);
        assert_eq!(set.key, "default");
        assert_eq!(set.label, "Factory default");
        assert_eq!(set.selection, json!({"kind":"default"}));
    }
}
