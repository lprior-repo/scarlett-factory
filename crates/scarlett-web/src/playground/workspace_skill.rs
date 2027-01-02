use dioxus::prelude::*;
use serde::Deserialize;

use super::ProjectPage;
use crate::{api, workflow_runs::workflow_project};

#[component]
pub(crate) fn WorkspaceSkill(workspace_id: String, skill_name: String, project: Option<String>, path: Option<String>) -> Element {
    rsx! { ProjectPage { project, title: "Workspace skill", active: "agents", SkillContent { workspace_id, skill_name, path } } }
}

#[derive(Clone, Deserialize, PartialEq)]
struct Skill {
    name: String,
    description: String,
    instructions: String,
    #[serde(default)]
    references: Vec<String>,
}
fn skill_url(workspace: &str, skill: &str, path: Option<&str>) -> String {
    let base = format!("/api/workspaces/{}/skills/{}", api::encode(workspace), api::encode(skill));
    match path { Some(path) if !path.is_empty() => format!("{base}?path={}", api::encode(path)), _ => base }
}

#[component]
fn SkillContent(workspace_id: String, skill_name: String, path: Option<String>) -> Element {
    let project = workflow_project().0;
    let url = skill_url(&workspace_id, &skill_name, path.as_deref());
    let mut data = use_resource(move || {
        let project = project.clone(); let url = url.clone();
        async move { api::get_project::<serde_json::Value>(&url, &project).await }
    });
    rsx! { main { class: "workflow-history",
        match &*data.read() {
            None => rsx! { p { role: "status", "Loading skill…" } },
            Some(Err(error)) => rsx! { p { role: "alert", "{error}" } button { onclick: move |_| data.restart(), "Try again" } },
            Some(Ok(value)) => match serde_json::from_value::<Skill>(value.clone()) {
                Ok(skill) => rsx! { SkillDetails { skill, workspace_id: workspace_id.clone(), path: path.clone() } },
                Err(_) => rsx! { p { role: "alert", "Invalid skill response." } button { onclick: move |_| data.restart(), "Try again" } },
            },
        }
    } }
}

#[component]
fn SkillDetails(skill: Skill, workspace_id: String, path: Option<String>) -> Element {
    rsx! { h1 { "{skill.name}" } p { "{skill.description}" } pre { "{skill.instructions}" }
        h2 { "References" }
        if skill.references.is_empty() { p { "No references." } } else {
            ul { for reference in skill.references { li { key: "{reference}",
                ReferenceContent { workspace_id: workspace_id.clone(), skill_name: skill.name.clone(), path: path.clone(), reference: reference.clone() }
            } } }
        }
    }
}

#[derive(Deserialize)]
struct Reference { content: String }

#[component]
fn ReferenceContent(workspace_id: String, skill_name: String, path: Option<String>, reference: String) -> Element {
    let project = workflow_project().0;
    let mut opened = use_signal(|| false);
    let base = format!("/api/workspaces/{}/skills/{}/references/{}", api::encode(&workspace_id), api::encode(&skill_name), api::encode(&reference));
    let url = match path { Some(path) if !path.is_empty() => format!("{base}?path={}", api::encode(&path)), _ => base };
    let mut data = use_resource(move || {
        let project = project.clone(); let url = url.clone(); let load = opened();
        async move { if load { Some(api::get_project::<Reference>(&url, &project).await) } else { None } }
    });
    rsx! { button { aria_expanded: "{opened}", onclick: move |_| opened.set(!opened()), "{reference}" }
        if opened() { match &*data.read() {
            None | Some(None) => rsx! { p { role: "status", "Loading reference…" } },
            Some(Some(Err(error))) => rsx! { p { role: "alert", "{error}" } button { onclick: move |_| data.restart(), "Try again" } },
            Some(Some(Ok(file))) => rsx! { pre { "{file.content}" } },
        } }
    }
}
#[cfg(test)]
#[path = "workspace_skill_tests.rs"]
mod tests;
