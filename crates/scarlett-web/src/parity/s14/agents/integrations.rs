use std::collections::BTreeMap;

use dioxus::prelude::*;
use serde_json::Value;

use super::{
    client::Choice,
    entities::{listed, starting},
    model::EntityConfig,
    widgets::{Dialog, ListingState, Search, use_editor, use_listing},
};
use crate::{
    api::encode,
    ui::{Button, Field, Icon},
};

#[component]
pub(super) fn IntegrationTools() -> Element {
    let mut session = use_editor().session;
    let mut open = use_signal(|| None::<Choice>);
    let listing = use_listing(|| Some("/api/tool-providers".to_owned()));
    let selected = session.read().shown().integration_tools.clone();
    let providers = listed(listing, "providers");
    if providers.is_empty() && selected.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "cms-card", aria_label: "Integration Tools",
            h3 { "Integration Tools" }
            ul { class: "cms-entities",
                for provider in providers {
                    li { key: "{provider.id}", class: "cms-entity",
                        div { class: "cms-entity-text", strong { "{provider.name}" } span { class: "muted", "{provider.description}" } }
                        span { class: "cms-badge", {match selected.keys().filter(|id| id.split_once(':').is_some_and(|(owner, _)| owner == provider.id)).count() {
                            0 => "Available".to_owned(),
                            1 => "1 tool".to_owned(),
                            count => format!("{count} tools"),
                        }} }
                        Button { onclick: { let provider = provider.clone(); move |_| open.set(Some(provider.clone())) }, "Choose tools from {provider.name}" }
                    }
                }
                for (id, config) in selected {
                    li { key: "tool-{id}", class: "cms-entity",
                        div { class: "cms-entity-text",
                            strong { "{id}" }
                            input { aria_label: "Description for {id}", value: config.description.clone().unwrap_or_default(),
                                oninput: {
                                    let id = id.clone();
                                    move |event: FormEvent| if let Some(config) = session.write().draft.integration_tools.get_mut(&id) { config.description = Some(event.value()); }
                                },
                            }
                        }
                        button { r#type: "button", class: "cms-icon danger", aria_label: "Remove {id}",
                            onclick: move |_| { session.write().draft.integration_tools.remove(&id); },
                            {Icon::Cancel.draw()}
                        }
                    }
                }
            }
        }
        if let Some(provider) = open() { ProviderTools { provider, on_close: move |()| open.set(None) } }
    }
}

fn slugged(raw: &Value) -> Vec<Choice> {
    raw["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let slug = entry["slug"].as_str()?;
            Some(Choice {
                id: slug.to_owned(),
                name: entry["name"].as_str().unwrap_or(slug).to_owned(),
                description: entry["description"].as_str().unwrap_or_default().to_owned(),
            })
        })
        .collect()
}

#[component]
fn ProviderTools(provider: Choice, on_close: EventHandler<()>) -> Element {
    let mut session = use_editor().session;
    let mut toolkit = use_signal(String::new);
    let search = use_signal(String::new);
    let mut only_selected = use_signal(|| false);
    let id = provider.id.clone();
    let prefix = format!("{}:", provider.id);
    let start = prefix.clone();
    let mut picked = use_signal(|| {
        session
            .peek()
            .draft
            .integration_tools
            .iter()
            .filter(|(key, _)| key.starts_with(&start))
            .map(|(key, config)| (key.clone(), config.clone()))
            .collect::<BTreeMap<String, EntityConfig>>()
    });
    let base = format!("/api/tool-providers/{}", encode(&id));
    let toolkits_url = format!("{base}/toolkits");
    let toolkits = use_listing(move || Some(toolkits_url.clone()));
    let tools = use_listing(move || {
        let (toolkit, search) = (toolkit.read(), search.read());
        let mut query = Vec::new();
        if !toolkit.is_empty() {
            query.push(format!("toolkit={}", encode(&toolkit)));
        }
        if !search.trim().is_empty() {
            query.push(format!("search={}", encode(search.trim())));
        }
        Some(format!("{base}/tools?{}", query.join("&")))
    });
    let read = |listing: super::widgets::Listing| {
        listing
            .read()
            .as_ref()
            .and_then(|loaded| loaded.as_ref().ok())
            .map(slugged)
            .unwrap_or_default()
    };
    let kits = read(toolkits);
    let keyed = |choice: &Choice| format!("{prefix}{}", choice.id);
    let mut shown = read(tools);
    if only_selected() {
        shown.retain(|tool| picked.read().contains_key(&keyed(tool)));
    }
    let count = picked.read().len();
    let clear = prefix.clone();
    rsx! {
        Dialog { title: "Tools from {provider.name}", wide: true, on_close,
            if !kits.is_empty() {
                Field { id: "toolkit", label: "Toolkit",
                    select { id: "toolkit", value: "{toolkit}", onchange: move |event| toolkit.set(event.value()),
                        option { value: "", "All toolkits" }
                        for kit in kits { option { key: "{kit.id}", value: "{kit.id}", "{kit.name}" } }
                    }
                }
            }
            Search { label: "Search tools", value: search }
            div { class: "segments", role: "group", aria_label: "Show tools",
                button { r#type: "button", aria_pressed: (!only_selected()).to_string(), onclick: move |_| only_selected.set(false), "All" }
                button { r#type: "button", aria_pressed: only_selected().to_string(), onclick: move |_| only_selected.set(true), "Selected" }
            }
            ListingState { listing: tools, what: "tools",
                if shown.is_empty() { p { class: "muted", role: "status", "No tools found" } }
                ul { class: "cms-options",
                    for tool in shown {
                        li { key: "{tool.id}",
                            label {
                                input { r#type: "checkbox", checked: picked.read().contains_key(&keyed(&tool)),
                                    onchange: {
                                        let key = keyed(&tool);
                                        let tool = tool.clone();
                                        move |event: FormEvent| {
                                            if event.checked() {
                                                picked.write().entry(key.clone()).or_insert_with(|| starting(&tool));
                                            } else {
                                                picked.write().remove(&key);
                                            }
                                        }
                                    },
                                }
                                span { strong { "{tool.name}" } " " span { class: "muted", "{tool.description}" } }
                            }
                        }
                    }
                }
            }
            div { class: "actions",
                Button { onclick: move |_| on_close.call(()), "Cancel" }
                Button { primary: true,
                    onclick: move |_| {
                        let mut state = session.write();
                        state.draft.integration_tools.retain(|key, _| !key.starts_with(&clear));
                        state.draft.integration_tools.extend(picked.take());
                        drop(state);
                        on_close.call(());
                    },
                    {match count { 0 => "Use no tools".to_owned(), 1 => "Add 1 tool".to_owned(), count => format!("Add {count} tools") }}
                }
            }
        }
    }
}
