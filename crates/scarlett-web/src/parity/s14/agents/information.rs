use dioxus::prelude::*;
use serde_json::Value;

use super::{
    section::Section,
    widgets::{FieldError, Listing, ListingState, PageTitle, use_editor, use_listing},
};
use crate::ui::Field;

#[component]
pub(super) fn InformationSection() -> Element {
    let mut session = use_editor().session;
    let state = session.read();
    let draft = state.shown();
    let problem = |field| state.problem(Section::Information, field);
    let (provider_problem, model_problem) = (problem("provider"), problem("model"));
    rsx! {
        PageTitle { title: "Identity", subtitle: "Define your agent's name, description, and model." }
        Field { id: "agent-name", label: "Name",
            input { id: "agent-name", placeholder: "My Agent", required: true, value: "{draft.name}",
                aria_invalid: problem("name").is_some().to_string(),
                oninput: move |event| session.write().draft.name = event.value(),
            }
            FieldError { message: problem("name") }
        }
        Field { id: "agent-description", label: "Description",
            textarea { id: "agent-description", rows: "3", placeholder: "Describe what this agent does", value: "{draft.description}",
                aria_invalid: problem("description").is_some().to_string(),
                oninput: move |event| session.write().draft.description = event.value(),
            }
            FieldError { message: problem("description") }
        }
        h3 { "Model Configuration" }
        ModelFields { id: "agent", provider: draft.model.provider.clone(), model: draft.model.name.clone(),
            provider_problem, model_problem,
            on_change: move |(provider, name): (String, String)| {
                let mut state = session.write();
                state.draft.model.provider = provider;
                state.draft.model.name = name;
            },
        }
    }
}

pub(super) struct Provider {
    pub id: String,
    pub label: String,
    pub models: Vec<String>,
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key)
}

pub(super) fn providers(listing: Listing) -> Vec<Provider> {
    let listing = listing.read();
    let Some(Ok(raw)) = &*listing else {
        return Vec::new();
    };
    field(raw, "providers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|provider| {
            let id = field(provider, "id")?.as_str()?;
            let name = match field(provider, "name").and_then(Value::as_str) {
                Some(name) => name,
                None => id,
            };
            Some(Provider {
                id: id.to_owned(),
                label: if field(provider, "connected") == Some(&Value::Bool(false)) {
                    format!("{name} (not connected)")
                } else {
                    name.to_owned()
                },
                models: field(provider, "models")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|model| {
                        model
                            .as_str()
                            .or_else(|| field(model, "id").and_then(Value::as_str))
                    })
                    .map(str::to_owned)
                    .collect(),
            })
        })
        .collect()
}

#[component]
pub(super) fn ModelFields(
    id: String,
    provider: String,
    model: String,
    provider_problem: Option<String>,
    model_problem: Option<String>,
    on_change: EventHandler<(String, String)>,
) -> Element {
    let listing = use_listing(|| Some("/api/agents/providers".to_owned()));
    let known = providers(listing);
    let models = match known.iter().find(|entry| entry.id == provider) {
        Some(entry) => entry.models.clone(),
        None => Vec::new(),
    };
    let listed = known.iter().any(|entry| entry.id == provider);
    let (held_provider, held_model) = (provider.clone(), model.clone());
    rsx! {
        ListingState { listing, what: "model providers",
            div { class: "field-grid",
                Field { id: "{id}-provider", label: "Provider",
                    select { id: "{id}-provider", value: "{provider}", aria_invalid: provider_problem.is_some().to_string(),
                        onchange: move |event| {
                            let next = event.value();
                            let name = if next == held_provider { held_model.clone() } else { String::new() };
                            on_change.call((next, name));
                        },
                        option { value: "", selected: provider.is_empty(), "Select a provider" }
                        if !provider.is_empty() && !listed { option { value: "{provider}", selected: true, "{provider}" } }
                        for entry in &known {
                            option { key: "{entry.id}", value: "{entry.id}", selected: entry.id == provider, "{entry.label}" }
                        }
                    }
                    FieldError { message: provider_problem.clone() }
                }
                Field { id: "{id}-model", label: "Model",
                    input { id: "{id}-model", list: "{id}-models", placeholder: "Select or type a model", value: "{model}",
                        aria_invalid: model_problem.is_some().to_string(), autocomplete: "off",
                        oninput: { let provider = provider.clone(); move |event: FormEvent| on_change.call((provider.clone(), event.value())) },
                    }
                    datalist { id: "{id}-models",
                        for name in models { option { key: "{name}", value: "{name}" } }
                    }
                    FieldError { message: model_problem.clone() }
                }
            }
        }
    }
}
