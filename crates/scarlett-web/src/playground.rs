use std::{fmt, str::FromStr};

use dioxus::prelude::*;

use crate::{api, routes::{Route, with_project}, screens::SelectedProject, shell::FactoryShell, workflow_runs::ProjectScope};

pub(crate) mod agents;
mod channels;
pub(crate) mod shared;
pub(crate) mod signup;
pub(crate) mod telemetry;
pub(crate) mod workflows;
pub(crate) mod workspace_skill;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod routed_tests;

macro_rules! route_tabs {
    ($name:ident { $($tab:ident => $path:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum $name { $($tab),+ }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(match self { $(Self::$tab => $path),+ })
            }
        }

        impl FromStr for $name {
            type Err = &'static str;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                match value { $($path => Ok(Self::$tab),)+ _ => Err("Unknown agent tab") }
            }
        }
    };
}

route_tabs!(AgentTab {
    Overview => "overview",
    Settings => "settings",
    Channels => "channels",
    Session => "session",
    Chat => "chat",
    Threads => "threads",
    Traces => "traces",
});
route_tabs!(ConversationTab { Session => "session", Chat => "chat", Threads => "threads" });

#[component]
fn ProjectPage(project: Option<String>, title: &'static str, active: &'static str, children: Element) -> Element {
    let route = use_route::<Route>();
    let effective = project.or_else(SelectedProject::current).filter(|project| !project.trim().is_empty());
    if let Some(project_id) = effective {
        let child = rsx! { ProjectScope { key: "{project_id}", project: project_id.clone(), {children} } };
        return rsx! { FactoryShell { project_id, active: active.to_owned(), board_context: false, child } };
    }
    rsx! { ProjectPicker { title, destination: route.to_string() } }
}

#[component]
fn ProjectPicker(title: &'static str, destination: String) -> Element {
    let mut projects = use_resource(api::projects);
    rsx! {
        main { class: "workflow-history",
            h1 { "{title}" }
            p { "Choose a project." }
            match &*projects.read() {
                None => rsx! { p { role: "status", "Loading projects…" } },
                Some(Err(error)) => rsx! {
                    p { role: "alert", "{error}" }
                    button { r#type: "button", onclick: move |_| projects.restart(), "Try again" }
                },
                Some(Ok(projects)) if projects.is_empty() => rsx! { Link { to: Route::Onboarding {}, "Create a project" } },
                Some(Ok(projects)) => rsx! {
                    ul { class: "factory-picker-list",
                        for project in projects {
                            li { key: "{project.id}", Link { to: with_project(&destination, &project.id), "{project.name}" } }
                        }
                    }
                },
            }
        }
    }
}
