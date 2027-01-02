use std::collections::BTreeMap;

use dioxus::prelude::*;

mod agents;
mod api;
mod collections;
mod common;
mod http;
mod infrastructure;
mod model;
mod skills;
mod templates;
#[cfg(test)]
mod page_tests;

pub use agents::{agents_list, builder_root, create_agent, edit_agent, view_agent};
pub use api::{BuilderClient, ClientError, HttpTransport, RequestSpec, StreamEvent, Transport};
pub use collections::{favorites, library};
pub use common::{Load, parse_query};

#[component]
pub fn ProjectPicker(
    projects: Vec<crate::api::Project>,
    on_select: EventHandler<String>,
) -> Element {
    rsx! {
        main { class: "builder-root",
            section { class: "builder-empty", aria_labelledby: "builder-project-heading",
                h2 { id: "builder-project-heading", "Project required" }
                p { role: "status", "Choose a Factory project before opening Agent Builder." }
                label { r#for: "builder-project-picker", "Factory project" }
                select { id: "builder-project-picker", value: "",
                    onchange: move |event| {
                        let value = event.value();
                        if !value.is_empty() {
                            on_select.call(value);
                        }
                    },
                    option { value: "", "Choose a project" }
                    for project in &projects {
                        option { key: "{project.id}", value: "{project.id}", "{project.name}" }
                    }
                }
                if projects.is_empty() {
                    p { "No Factory projects are available." }
                }
            }
        }
    }
}
pub use infrastructure::infrastructure;
pub use model::*;
pub use skills::{create_skill, edit_skill, skills_list, view_skill};
pub use templates::{template_detail, templates_list};

#[component]
pub fn ProjectSwitcher(
    projects: Vec<crate::api::Project>,
    project_id: String,
    on_select: EventHandler<String>,
) -> Element {
    rsx! {
        div { class: "builder-project-switcher",
            label { r#for: "builder-project-switcher", "Factory project" }
            select {
                id: "builder-project-switcher",
                value: "{project_id}",
                onchange: move |event| {
                    let value = event.value();
                    if !value.is_empty() && value != project_id {
                        on_select.call(value);
                    }
                },
                for project in projects {
                    option { key: "{project.id}", value: "{project.id}", "{project.name}" }
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScreenKind {
    BuilderRoot,
    Agents,
    CreateAgent,
    EditAgent,
    ViewAgent,
    Skills,
    CreateSkill,
    EditSkill,
    ViewSkill,
    Favorites,
    Library,
    Infrastructure,
    Templates,
    Template,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AccessContext {
    pub authenticated: bool,
    pub auth_enabled: bool,
    pub user_id: Option<String>,
    pub can_write_agents: bool,
    pub can_write_skills: bool,
    pub can_use_favorites: bool,
    pub can_read_infrastructure: bool,
}

impl Default for AccessContext {
    fn default() -> Self {
        Self {
            authenticated: false,
            auth_enabled: true,
            user_id: None,
            can_write_agents: false,
            can_write_skills: false,
            can_use_favorites: false,
            can_read_infrastructure: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScreenContext {
    pub id: Option<String>,
    pub template_slug: Option<String>,
    pub query: BTreeMap<String, Vec<String>>,
    pub access: AccessContext,
}

impl ScreenContext {
    pub fn first(&self, key: &str) -> Option<&str> {
        self.query.get(key)?.first().map(String::as_str)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenDescriptor {
    pub kind: ScreenKind,
    pub path: &'static str,
}

#[derive(Clone, PartialEq)]
pub struct Registration {
    pub screens: [ScreenDescriptor; 14],
    pub client: BuilderClient,
}

pub fn registration(client: BuilderClient) -> Registration {
    use ScreenKind::*;
    Registration {
        screens: [
            ScreenDescriptor {
                kind: BuilderRoot,
                path: "/agent-builder",
            },
            ScreenDescriptor {
                kind: Agents,
                path: "/agent-builder/agents",
            },
            ScreenDescriptor {
                kind: CreateAgent,
                path: "/agent-builder/agents/create",
            },
            ScreenDescriptor {
                kind: EditAgent,
                path: "/agent-builder/agents/:id/edit",
            },
            ScreenDescriptor {
                kind: ViewAgent,
                path: "/agent-builder/agents/:id/view",
            },
            ScreenDescriptor {
                kind: Skills,
                path: "/agent-builder/skills",
            },
            ScreenDescriptor {
                kind: CreateSkill,
                path: "/agent-builder/skills/create",
            },
            ScreenDescriptor {
                kind: EditSkill,
                path: "/agent-builder/skills/:id/edit",
            },
            ScreenDescriptor {
                kind: ViewSkill,
                path: "/agent-builder/skills/:id/view",
            },
            ScreenDescriptor {
                kind: Favorites,
                path: "/agent-builder/favorite",
            },
            ScreenDescriptor {
                kind: Library,
                path: "/agent-builder/library",
            },
            ScreenDescriptor {
                kind: Infrastructure,
                path: "/agent-builder/infrastructure",
            },
            ScreenDescriptor {
                kind: Templates,
                path: "/templates",
            },
            ScreenDescriptor {
                kind: Template,
                path: "/templates/:templateSlug",
            },
        ],
        client,
    }
}

#[component]
pub fn ProjectScreen(
    registration: Registration,
    kind: ScreenKind,
    context: ScreenContext,
) -> Element {
    render(&registration, kind, context)
}

pub fn render(registration: &Registration, kind: ScreenKind, context: ScreenContext) -> Element {
    let client = registration.client.clone();
    match kind {
        ScreenKind::BuilderRoot => agents::builder_root(client, context),
        ScreenKind::Agents => agents::agents_list(client, context),
        ScreenKind::CreateAgent => agents::create_agent(client, context),
        ScreenKind::EditAgent => agents::edit_agent(client, context),
        ScreenKind::ViewAgent => agents::view_agent(client, context),
        ScreenKind::Skills => skills::skills_list(client, context),
        ScreenKind::CreateSkill => skills::create_skill(client, context),
        ScreenKind::EditSkill => skills::edit_skill(client, context),
        ScreenKind::ViewSkill => skills::view_skill(client, context),
        ScreenKind::Favorites => collections::favorites(client, context),
        ScreenKind::Library => collections::library(client, context),
        ScreenKind::Infrastructure => infrastructure::infrastructure(client, context),
        ScreenKind::Templates => templates::templates_list(client, context),
        ScreenKind::Template => templates::template_detail(client, context),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_exposes_every_contract_path_once() {
        let registration = registration(BuilderClient::new(
            std::sync::Arc::new(HttpTransport),
            "project-1",
        ));
        let paths = registration.screens.map(|screen| screen.path);
        assert_eq!(paths.len(), 14);
        assert!(paths.contains(&"/agent-builder/agents/:id/edit"));
        assert!(paths.contains(&"/agent-builder/skills/:id/view"));
        assert!(paths.contains(&"/templates/:templateSlug"));
        let mut unique = paths.to_vec();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), paths.len());
    }
}
