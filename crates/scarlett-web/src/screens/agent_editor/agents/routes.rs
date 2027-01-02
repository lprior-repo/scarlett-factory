use dioxus::prelude::*;

use super::{section::Section, shell::AgentEditor};
use crate::routes::Route;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Place {
    pub project: String,
    pub agent: Option<String>,
    pub section: Section,
    pub version: Option<String>,
}

impl Place {
    pub(super) fn route(&self) -> Route {
        let section = self.section.segments();
        let project = Some(self.project.clone());
        match &self.agent {
            None => Route::CreateAgent { section, project },
            Some(agent_id) => Route::EditAgent {
                agent_id: agent_id.clone(),
                section,
                project,
                versionId: self.version.clone(),
            },
        }
    }

    pub(super) fn at(&self, section: Section) -> Route {
        Self {
            section,
            ..self.clone()
        }
        .route()
    }

    pub(super) fn with_version(&self, version: Option<String>) -> Route {
        Self {
            version,
            ..self.clone()
        }
        .route()
    }
}

#[component]
pub(crate) fn CreateAgent(section: Vec<String>, project: Option<String>) -> Element {
    rsx! { Gate { agent: None, section, project, version: None } }
}

#[component]
pub(crate) fn EditAgent(
    agent_id: String,
    section: Vec<String>,
    project: Option<String>,
    versionId: Option<String>,
) -> Element {
    rsx! { Gate { agent: agent_id, section, project, version: versionId.filter(|version| !version.is_empty()) } }
}

#[component]
fn Gate(
    agent: Option<String>,
    section: Vec<String>,
    project: Option<String>,
    version: Option<String>,
) -> Element {
    let project = project.filter(|project| !project.trim().is_empty());
    let section = Section::parse(&section);
    let home = rsx! { Link { to: Route::Home {}, class: "action", "Choose a project" } };
    rsx! {
        document::Stylesheet { href: asset!("/src/screens/agent_editor/agents/agents.css") }
        match (project, section) {
            (None, _) => rsx! {
                main { class: "cms-message",
                    crate::ui::EmptyState { title: "Select a project",
                        description: "Agents belong to a project. Choose one to create or edit its agents.", child: home }
                }
            },
            (Some(_), None) => rsx! {
                main { class: "cms-message",
                    crate::ui::EmptyState { title: "This agent section does not exist", child: home }
                }
            },
            (Some(project), Some(section)) => rsx! { AgentEditor { place: Place { project, agent, section, version } } },
        }
    }
}
