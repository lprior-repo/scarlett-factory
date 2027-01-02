use std::collections::BTreeMap;

use dioxus::prelude::*;
use serde_json::Value;

use super::{
    client::{Choice, read_choices},
    model::{Draft, Entities, EntityConfig, ScorerConfig},
    rule_builder::DisplayConditions,
    section::Section,
    widgets::{
        FieldError, Listing, ListingState, Nothing, NumberInput, PageTitle, Search, Switch,
        use_editor, use_listing,
    },
};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Agents,
    Workflows,
}

impl Kind {
    fn entries(self, draft: &mut Draft) -> &mut Entities {
        match self {
            Self::Agents => &mut draft.agents,
            Self::Workflows => &mut draft.workflows,
        }
    }
}

pub(super) fn with_selected<T>(
    mut choices: Vec<Choice>,
    selected: &BTreeMap<String, T>,
) -> Vec<Choice> {
    for id in selected.keys() {
        if !choices.iter().any(|choice| choice.id == *id) {
            choices.push(Choice {
                id: id.clone(),
                name: format!("{id} (not available)"),
                description: String::new(),
            });
        }
    }
    choices
}

pub(super) fn matching(choices: Vec<Choice>, search: &str) -> Vec<Choice> {
    let search = search.to_lowercase();
    choices
        .into_iter()
        .filter(|choice| choice.name.to_lowercase().contains(&search))
        .collect()
}

pub(super) fn listed(listing: Listing, key: &str) -> Vec<Choice> {
    let listing = listing.read();
    let Some(loaded) = listing.as_ref() else {
        return Vec::new();
    };
    match loaded {
        Ok(raw) => read_choices(raw, key),
        Err(_) => Vec::new(),
    }
}

pub(super) fn starting(choice: &Choice) -> EntityConfig {
    EntityConfig {
        description: (!choice.description.is_empty()).then(|| choice.description.clone()),
        rules: None,
    }
}

pub(super) fn counted(text: &str, count: usize) -> String {
    if count == 0 {
        text.to_owned()
    } else {
        format!("{text} ({count} selected)")
    }
}

#[component]
pub(super) fn EntityRow(
    choice: Choice,
    config: Option<EntityConfig>,
    on_toggle: EventHandler<bool>,
    on_change: EventHandler<EntityConfig>,
    children: Element,
) -> Element {
    let schema = use_editor().session.read().shown().schema.clone();
    let selected = config.is_some();
    let config = match config {
        Some(config) => config,
        None => starting(&choice),
    };
    let (for_text, for_rules) = (config.clone(), config.clone());
    rsx! {
        li { class: "cms-entity",
            div { class: "cms-entity-text",
                strong { "{choice.name}" }
                if selected {
                    input { aria_label: "Description for {choice.name}", placeholder: "Describe when to use it",
                        value: match &config.description {
                            Some(description) => description.clone(),
                            None => String::new(),
                        },
                        oninput: move |event| on_change.call(EntityConfig { description: Some(event.value()), ..for_text.clone() }),
                    }
                } else if !choice.description.is_empty() {
                    span { class: "muted", "{choice.description}" }
                }
                {children}
            }
            if selected {
                DisplayConditions { name: choice.name.clone(), schema, rules: config.rules,
                    on_change: move |rules| on_change.call(EntityConfig { rules, ..for_rules.clone() }),
                }
            }
            Switch { label: choice.name, checked: selected, on_change: on_toggle }
        }
    }
}

#[component]
pub(super) fn AgentsSection() -> Element {
    rsx! {
        EntitySection { kind: Kind::Agents, section: Section::Agents, title: "Sub-Agents",
            subtitle: "Select sub-agents for this agent to delegate to.", available: "Available Agents",
            search_label: "Search agents", url: "/api/agents", list_key: "agents", nothing: "No agents available",
        }
    }
}

#[component]
pub(super) fn WorkflowsSection() -> Element {
    rsx! {
        EntitySection { kind: Kind::Workflows, section: Section::Workflows, title: "Workflows",
            subtitle: "Select workflows for this agent to use.", available: "Available Workflows",
            search_label: "Search workflows", url: "/api/workflows", list_key: "workflows", nothing: "No workflows available",
        }
    }
}

#[component]
fn EntitySection(
    kind: Kind,
    section: Section,
    title: &'static str,
    subtitle: &'static str,
    available: &'static str,
    search_label: &'static str,
    url: &'static str,
    list_key: &'static str,
    nothing: &'static str,
) -> Element {
    let editor = use_editor();
    let mut session = editor.session;
    let search = use_signal(String::new);
    let listing = use_listing(move || Some(url.to_owned()));
    let state = session.read();
    let selected = match kind {
        Kind::Agents => state.shown().agents.clone(),
        Kind::Workflows => state.shown().workflows.clone(),
    };
    let own = state.agent.clone().filter(|_| kind == Kind::Agents);
    let mut choices = with_selected(listed(listing, list_key), &selected);
    choices.retain(|choice| Some(&choice.id) != own.as_ref());
    let empty = choices.is_empty();
    let shown = matching(choices, &search.read());
    rsx! {
        PageTitle { title, subtitle: counted(subtitle, selected.len()) }
        FieldError { message: state.problem(section, "entity") }
        h3 { "{available}" }
        ListingState { listing, what: list_key,
            if empty {
                Nothing { title: nothing }
            } else {
                Search { label: search_label, value: search }
                if shown.is_empty() { p { class: "muted", role: "status", "No matches" } }
                ul { class: "cms-entities",
                    for choice in shown {
                        EntityRow { key: "{choice.id}", choice: choice.clone(), config: selected.get(&choice.id).cloned(),
                            on_toggle: {
                                let choice = choice.clone();
                                move |on| {
                                    let mut state = session.write();
                                    let entries = kind.entries(&mut state.draft);
                                    if on { entries.insert(choice.id.clone(), starting(&choice)); } else { entries.remove(&choice.id); }
                                }
                            },
                            on_change: {
                                let id = choice.id.clone();
                                move |config| { kind.entries(&mut session.write().draft).insert(id.clone(), config); }
                            },
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn ScorersSection() -> Element {
    let editor = use_editor();
    let mut session = editor.session;
    let search = use_signal(String::new);
    let listing = use_listing(|| Some("/api/scores/scorers".to_owned()));
    let state = session.read();
    let selected = state.shown().scorers.clone();
    let choices = with_selected(listed(listing, "scorers"), &selected);
    let empty = choices.is_empty();
    let shown = matching(choices, &search.read());
    rsx! {
        PageTitle { title: "Scorers", subtitle: counted("Configure scorers for evaluating agent responses.", selected.len()) }
        FieldError { message: state.problem(Section::Scorers, "entity") }
        FieldError { message: state.problem(Section::Scorers, "rate") }
        h3 { "Available Scorers" }
        ListingState { listing, what: "scorers",
            if empty {
                Nothing { title: "No scorers available" }
            } else {
                Search { label: "Search scorers", value: search }
                if shown.is_empty() { p { class: "muted", role: "status", "No matches" } }
                ul { class: "cms-entities",
                    for choice in shown {
                        EntityRow { key: "{choice.id}", choice: choice.clone(),
                            config: selected.get(&choice.id).map(|scorer| scorer.entity.clone()),
                            on_toggle: {
                                let choice = choice.clone();
                                move |on| {
                                    let mut state = session.write();
                                    if on {
                                        state.draft.scorers.insert(choice.id.clone(), ScorerConfig { entity: starting(&choice), rate: None });
                                    } else {
                                        state.draft.scorers.remove(&choice.id);
                                    }
                                }
                            },
                            on_change: {
                                let id = choice.id.clone();
                                move |entity| if let Some(scorer) = session.write().draft.scorers.get_mut(&id) { scorer.entity = entity; }
                            },
                            if let Some(scorer) = selected.get(&choice.id) {
                                Sampling { id: choice.id.clone(), name: choice.name.clone(), rate: scorer.rate }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Sampling(id: String, name: String, rate: Option<f64>) -> Element {
    let mut session = use_editor().session;
    let target = id.clone();
    let set = use_callback(move |rate: Option<f64>| {
        if let Some(scorer) = session.write().draft.scorers.get_mut(&target) {
            scorer.rate = rate;
        }
    });
    rsx! {
        fieldset { class: "cms-sampling",
            legend { "Sampling" }
            label {
                input { r#type: "radio", name: "sampling-{id}", checked: rate.is_none(), onchange: move |_| set.call(None) }
                "None (evaluate all)"
            }
            label {
                input { r#type: "radio", name: "sampling-{id}", checked: rate.is_some(), onchange: move |_| set.call(Some(0.1)) }
                "Ratio (percentage)"
            }
            if let Some(rate) = rate {
                NumberInput { id: "rate-{id}", label: "Sample Rate (0-1)", value: Some(rate), min: 0.0, max: 1.0, step: 0.1,
                    placeholder: "0.1", on_change: move |rate: Option<f64>| set.call(Some(match rate {
                        Some(rate) => rate,
                        None => 0.0,
                    })),
                }
            }
        }
    }
}
