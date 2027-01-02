mod address;
mod api;
mod conditions;
mod content;
mod create;
mod edit;
mod fields;
mod list;
mod menu;
mod model;
mod placeholders;
mod query;
mod rules;
mod schema;
mod search;
mod shortcut;
#[cfg(test)]
mod tests;
mod values;
mod variables;
mod widgets;

use dioxus::prelude::*;

use crate::{routes::Route, shell::FactoryShell};
use model::Direction;

const CSS: &str = include_str!("prompts/prompts.css");

#[component]
pub(crate) fn SharedPromptList(project_id: String) -> Element {
    rsx! {
        style { {CSS} }
        list::PromptList { project_id, direction: None }
    }
}

#[component]
pub(crate) fn Prompts(project_id: String, sort: Option<String>, dir: Option<String>) -> Element {
    let direction = Direction::from_address(sort.as_deref(), dir.as_deref());
    frame(
        &project_id,
        rsx! {
            for project in [project_id.clone()] {
                list::PromptList { key: "{project}", project_id: project, direction }
            }
        },
    )
}

#[component]
pub(crate) fn CreatePrompt(project_id: String) -> Element {
    frame(
        &project_id,
        rsx! {
            for project in [project_id.clone()] {
                create::CreateScreen { key: "{project}", project_id: project }
            }
        },
    )
}

#[component]
#[expect(
    non_snake_case,
    reason = "the versionId query parameter is part of the page address"
)]
pub(crate) fn EditPrompt(
    project_id: String,
    prompt_block_id: String,
    versionId: Option<String>,
) -> Element {
    frame(
        &project_id,
        rsx! {
            for (project , block) in [(project_id.clone(), prompt_block_id)] {
                edit::EditScreen { key: "{project}/{block}", project_id: project, block_id: block, version_id: versionId.clone() }
            }
        },
    )
}

#[component]
pub(crate) fn PromptsWithoutProject() -> Element {
    rsx! {
        style { {CSS} }
        main { class: "prompt-page", "data-testid": "prompts-project-required",
            h1 { "Prompts" }
            widgets::Problem {
                title: "Choose a project",
                detail: "Prompts belong to a project. Open a project to see its prompts.",
                Link { to: Route::Home {}, class: "action primary", "Choose a project" }
            }
        }
    }
}

fn frame(project_id: &str, page: Element) -> Element {
    if project_id.trim().is_empty() {
        return rsx! { PromptsWithoutProject {} };
    }
    let child = rsx! {
        style { {CSS} }
        {page}
    };
    rsx! { FactoryShell { project_id: project_id.to_owned(), active: "work".to_string(), child } }
}
