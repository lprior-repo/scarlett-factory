use std::{borrow::Cow, collections::BTreeMap};

use dioxus::prelude::*;
use serde_json::Value;

use super::{
    client::Choice,
    entities::{listed, starting},
    model::EntityConfig,
    widgets::{Dialog, Listing, ListingState, Search, use_editor, use_listing},
};
use crate::{
    api::encode,
    ui::{Button, Field, Icon},
};

fn selection_label(count: usize) -> Cow<'static, str> {
    match count {
        0 => Cow::Borrowed("Available"),
        1 => Cow::Borrowed("1 tool"),
        count => Cow::Owned(format!("{count} tools")),
    }
}

#[component]
fn ProviderRow(provider: Choice, selected: usize, on_open: EventHandler<Choice>) -> Element {
    let chosen = provider.clone();
    rsx! {
        li { key: "{provider.id}", class: "cms-entity",
            div { class: "cms-entity-text", strong { "{provider.name}" } span { class: "muted", "{provider.description}" } }
            span { class: "cms-badge", "{selection_label(selected)}" }
            Button { onclick: move |_| { let chosen = chosen.clone(); on_open.call(chosen); }, "Choose tools from {provider.name}" }
        }
    }
}

#[component]
fn SelectedTool(id: String, description: Option<String>) -> Element {
    let mut session = use_editor().session;
    let value = match description {
        Some(description) => description,
        None => String::new(),
    };
    let edited = id.clone();
    rsx! {
        li { key: "tool-{id}", class: "cms-entity",
            div { class: "cms-entity-text",
                strong { "{id}" }
                input { aria_label: "Description for {id}", value: "{value}",
                    oninput: move |event: FormEvent| if let Some(config) = session.write().draft.integration_tools.get_mut(&edited) {
                        config.description = Some(event.value());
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

#[component]
pub(super) fn IntegrationTools() -> Element {
    let session = use_editor().session;
    let mut open = use_signal(|| None::<Choice>);
    let listing = use_listing(|| Some("/api/tool-providers".to_owned()));
    let providers = listed(listing, "providers");
    let state = session.read();
    let selected = &state.shown().integration_tools;
    if providers.is_empty() && selected.is_empty() && matches!(&*listing.read(), Some(Ok(_))) {
        return rsx! {};
    }
    rsx! {
        section { class: "cms-card", aria_label: "Integration Tools",
            h3 { "Integration Tools" }
            ListingState { listing, what: "tool providers", children: rsx! {} }
            ul { class: "cms-entities",
                for provider in providers {
                    ProviderRow {
                        key: "{provider.id}",
                        selected: selected.keys().filter(|id| id.split_once(':').is_some_and(|(owner, _)| owner == provider.id)).count(),
                        provider,
                        on_open: move |provider| open.set(Some(provider)),
                    }
                }
                for (id, config) in selected.iter() {
                    SelectedTool { key: "tool-{id}", id: id.clone(), description: config.description.clone() }
                }
            }
        }
        if let Some(provider) = open() { ProviderTools { provider, on_close: move |()| open.set(None) } }
    }
}

fn slugged(raw: &Value) -> Vec<Choice> {
    raw.get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let slug = entry.get("slug").and_then(Value::as_str)?;
            let name = match entry.get("name").and_then(Value::as_str) {
                Some(name) => name,
                None => slug,
            };
            let description = match entry.get("description").and_then(Value::as_str) {
                Some(description) => description,
                None => "",
            };
            Some(Choice {
                id: slug.to_owned(),
                name: name.to_owned(),
                description: description.to_owned(),
            })
        })
        .collect()
}

fn tools_url(base: &str, toolkit: &str, search: &str) -> String {
    let mut query = Vec::new();
    if !toolkit.is_empty() {
        query.push(format!("toolkit={}", encode(toolkit)));
    }
    if !search.trim().is_empty() {
        query.push(format!("search={}", encode(search.trim())));
    }
    format!("{base}/tools?{}", query.join("&"))
}

fn read_choices(listing: Listing) -> Vec<Choice> {
    let loaded = listing.read();
    match loaded.as_ref() {
        Some(Ok(raw)) => slugged(raw),
        Some(Err(_)) | None => Vec::new(),
    }
}

fn keyed(prefix: &str, choice: &Choice) -> String {
    format!("{prefix}{}", choice.id)
}

fn chosen_tools(session: &super::session::Session, prefix: &str) -> BTreeMap<String, EntityConfig> {
    session
        .draft
        .integration_tools
        .iter()
        .filter(|(key, _)| key.starts_with(prefix))
        .map(|(key, config)| (key.clone(), config.clone()))
        .collect()
}

#[component]
fn ToolOption(
    tool: Choice,
    tool_key: String,
    mut picked: Signal<BTreeMap<String, EntityConfig>>,
) -> Element {
    let checked = picked.read().contains_key(&tool_key);
    let changed = tool.clone();
    rsx! {
        li { key: "{tool.id}",
            label {
                input { r#type: "checkbox", checked,
                    onchange: move |event: FormEvent| {
                        if event.checked() {
                            picked.write().entry(tool_key.clone()).or_insert_with(|| starting(&changed));
                        } else {
                            picked.write().remove(&tool_key);
                        }
                    },
                }
                span { strong { "{tool.name}" } " " span { class: "muted", "{tool.description}" } }
            }
        }
    }
}

#[component]
fn ToolActions(
    count: usize,
    prefix: String,
    mut picked: Signal<BTreeMap<String, EntityConfig>>,
    on_close: EventHandler<()>,
) -> Element {
    let mut session = use_editor().session;
    let label = match count {
        0 => Cow::Borrowed("Use no tools"),
        1 => Cow::Borrowed("Add 1 tool"),
        count => Cow::Owned(format!("Add {count} tools")),
    };
    rsx! {
        div { class: "actions",
            Button { onclick: move |_| on_close.call(()), "Cancel" }
            Button { primary: true,
                onclick: move |_| {
                    let mut state = session.write();
                    state.draft.integration_tools.retain(|key, _| !key.starts_with(&prefix));
                    state.draft.integration_tools.extend(picked.take());
                    drop(state);
                    on_close.call(());
                },
                "{label}"
            }
        }
    }
}

#[component]
fn ProviderTools(provider: Choice, on_close: EventHandler<()>) -> Element {
    let session = use_editor().session;
    let mut toolkit = use_signal(String::new);
    let search = use_signal(String::new);
    let mut only_selected = use_signal(|| false);
    let prefix = format!("{}:", provider.id);
    let initial = chosen_tools(&session.peek(), &prefix);
    let mut picked = use_signal(|| initial);
    let base = format!("/api/tool-providers/{}", encode(&provider.id));
    let toolkits_url = format!("{base}/toolkits");
    let toolkits = use_listing(move || Some(toolkits_url.clone()));
    let tools = use_listing(move || {
        let (toolkit, search) = (toolkit.read(), search.read());
        Some(tools_url(&base, &toolkit, &search))
    });
    let kits = read_choices(toolkits);
    let mut shown = read_choices(tools);
    if only_selected() {
        shown.retain(|tool| picked.read().contains_key(&keyed(&prefix, tool)));
    }
    let count = picked.read().len();
    rsx! {
        Dialog { title: "Tools from {provider.name}", wide: true, on_close,
            ListingState { listing: toolkits, what: "toolkits",
                if !kits.is_empty() {
                    Field { id: "toolkit", label: "Toolkit",
                        select { id: "toolkit", value: "{toolkit}", onchange: move |event| toolkit.set(event.value()),
                            option { value: "", "All toolkits" }
                            for kit in kits { option { key: "{kit.id}", value: "{kit.id}", "{kit.name}" } }
                        }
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
                        ToolOption { key: "{tool.id}", tool_key: keyed(&prefix, &tool), tool, picked }
                    }
                }
            }
            ToolActions { count, prefix, picked, on_close }
        }
    }
}
