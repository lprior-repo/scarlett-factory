use dioxus::prelude::*;

use super::{
    client::Choice,
    entities::{listed, starting, with_selected},
    integrations::IntegrationTools,
    mcp::McpClients,
    model::EntityConfig,
    rule_builder::DisplayConditions,
    rules::RuleGroup,
    section::Section,
    widgets::{FieldError, ListingState, Menu, MenuItem, PageTitle, use_editor, use_listing},
};
use crate::ui::Icon;

#[component]
pub(super) fn ToolsSection() -> Element {
    let editor = use_editor();
    let mut session = editor.session;
    let listing = use_listing(|| Some("/api/tools".to_owned()));
    let state = session.read();
    let draft = state.shown();
    let schema = draft.schema.clone();
    let tools = with_selected(listed(listing, "tools"), &draft.tools);
    let mut chosen = Vec::new();
    let mut free = Vec::new();
    for tool in tools {
        match draft.tools.get(&tool.id) {
            Some(config) => chosen.push((tool, config.description.clone(), config.rules.clone())),
            None => free.push(tool),
        }
    }
    rsx! {
        PageTitle { title: "Tools", subtitle: "Choose the tools this agent can call.",
            if !free.is_empty() {
                Menu { label: "Add tools", text: "Add tools", icon: Icon::Add,
                    for tool in free.clone() {
                        MenuItem { key: "{tool.id}",
                            onclick: { let tool = tool.clone(); move |()| { session.write().draft.tools.insert(tool.id.clone(), starting(&tool)); } },
                            strong { "{tool.name}" }
                            if !tool.description.is_empty() { span { class: "muted", "{tool.description}" } }
                        }
                    }
                }
            }
        }
        FieldError { message: state.problem(Section::Tools, "entity") }
        FieldError { message: state.problem(Section::Tools, "mcp") }
        ListingState { listing, what: "tools",
            if chosen.is_empty() {
                p { class: "muted", if free.is_empty() { "No tools available" } else { "None selected" } }
            }
            ul { class: "cms-entities",
                for (tool, description, rules) in chosen {
                    ToolRow { key: "{tool.id}", tool, description, rules, schema: schema.clone() }
                }
            }
        }
        McpClients {}
        IntegrationTools {}
    }
}

#[component]
fn ToolRow(
    tool: Choice,
    description: Option<String>,
    rules: Option<RuleGroup>,
    schema: Option<serde_json::Value>,
) -> Element {
    let mut session = use_editor().session;
    let id = tool.id.clone();
    rsx! {
        li { class: "cms-entity",
            div { class: "cms-entity-text",
                strong { "{tool.name}" }
                input { aria_label: "Description for {tool.name}", placeholder: "Describe when to use it",
                    value: match description {
                        Some(description) => description,
                        None => String::new(),
                    },
                    oninput: move |event: FormEvent| {
                        if let Some(config) = session.write().draft.tools.get_mut(&id) {
                            config.description = Some(event.value());
                        }
                    },
                }
            }
            DisplayConditions { name: tool.name.clone(), schema, rules,
                on_change: {
                    let id = tool.id.clone();
                    move |rules| if let Some(config) = session.write().draft.tools.get_mut(&id) {
                        *config = EntityConfig { rules, ..std::mem::take(config) };
                    }
                },
            }
            button { r#type: "button", class: "cms-icon danger", aria_label: "Remove {tool.name}",
                onclick: { let id = tool.id.clone(); move |_| { session.write().draft.tools.remove(&id); } },
                {Icon::Cancel.draw()}
            }
        }
    }
}
