//! Factory skills: the catalog, per-factory edits of built-in skills, and factory-created skills.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{ErrorNotice, Route, api};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
struct Stamp {
    #[serde(rename = "updatedBy", default)]
    updated_by: String,
    #[serde(rename = "updatedAt", default)]
    updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Skill {
    name: String,
    description: String,
    content: String,
    frontmatter: Option<Map<String, Value>>,
    error: Option<String>,
    origin: String,
    #[serde(rename = "builtIn")]
    built_in: bool,
    edited: Option<Stamp>,
    created: Option<Stamp>,
    #[serde(rename = "originalChanged")]
    original_changed: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Catalog {
    skills: Vec<Skill>,
    #[serde(rename = "canEdit", default)]
    can_edit: bool,
}

#[derive(Serialize)]
struct Content<'a> {
    content: &'a str,
}

#[derive(Serialize)]
struct NewSkillBody<'a> {
    name: &'a str,
    content: &'a str,
}

fn catalog_url(project_id: &str) -> String {
    format!("/web/factory/skills?projectId={}", api::encode(project_id))
}

fn skill_url(project_id: &str, name: Option<&str>) -> String {
    let base = format!("{}/skills", api::project_path(project_id));
    match name {
        Some(name) => format!("{base}/{}", api::encode(name)),
        None => base,
    }
}

/// The SKILL.md text for a skill: frontmatter naming it, then the body.
/// Extra frontmatter the catalog reported is kept; values are written as JSON, which is valid YAML.
fn compose(
    name: &str,
    description: &str,
    extra: Option<&Map<String, Value>>,
    body: &str,
) -> String {
    let quote = |text: &str| serde_json::to_string(text).unwrap_or_default();
    let mut document = format!("---\nname: {name}\ndescription: {}\n", quote(description));
    for (key, value) in extra.into_iter().flatten() {
        if key != "name" && key != "description" {
            document.push_str(&format!("{key}: {value}\n"));
        }
    }
    document.push_str("---\n\n");
    document.push_str(body);
    document
}

fn name_problem(name: &str) -> Option<&'static str> {
    let valid = !name.is_empty()
        && name.chars().count() <= 64
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        });
    (!valid).then_some(
        "Use lowercase letters and digits separated by single hyphens, at most 64 characters.",
    )
}

fn origin_label(skill: &Skill) -> String {
    match skill.origin.as_str() {
        "project" => "Created here".to_owned(),
        other if skill.built_in => format!("Built-in ({other})"),
        other => format!("Shared ({other})"),
    }
}

fn state_label(skill: &Skill) -> Option<&'static str> {
    if skill.created.is_some() {
        Some("created")
    } else if skill.edited.is_some() {
        Some("edited")
    } else {
        None
    }
}

#[component]
pub(super) fn Skills(project_id: String, name: Option<String>, create: bool) -> Element {
    let mut refresh = use_signal(|| 0_u32);
    let mut notice = use_signal(|| None::<(String, String)>);
    let catalog = use_resource(use_reactive!(|project_id| async move {
        let _ = refresh();
        api::get::<Catalog>(&catalog_url(&project_id)).await
    }));
    match &*catalog.read() {
        None => rsx! { p { role: "status", "Loading skills…" } },
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        Some(Ok(catalog)) => {
            let selected = name
                .as_deref()
                .and_then(|name| catalog.skills.iter().find(|skill| skill.name == name))
                .cloned();
            rsx! {
                h1 { "Skills" }
                p { class: "muted", "Instructions agents in this factory can follow." }
                div { class: "skills",
                    ul { class: "skill-list", aria_label: "Skills",
                        for skill in catalog.skills.iter() {
                            li { key: "{skill.name}",
                                Link {
                                    to: Route::SettingsSkill {
                                        project_id: project_id.clone(),
                                        name: skill.name.clone(),
                                    },
                                    class: if name.as_deref() == Some(skill.name.as_str()) { "active" } else { "" },
                                    "{skill.name}"
                                }
                                " "
                                span { class: "muted", "{origin_label(skill)}" }
                                if let Some(state) = state_label(skill) {
                                    " "
                                    span { class: "badge", "{state}" }
                                }
                            }
                        }
                        if catalog.skills.is_empty() {
                            li { class: "muted", "No skills yet." }
                        }
                    }
                    if catalog.can_edit {
                        Link {
                            to: Route::Settings { project_id: project_id.clone(), section: "new-skill".into() },
                            "New skill"
                        }
                    }
                    if create {
                        NewSkill {
                            project_id: project_id.clone(),
                            on_done: move |_| refresh += 1,
                        }
                    } else if let Some(skill) = selected {
                        SkillEditor {
                            key: "{skill.name}-{skill.content.len()}",
                            project_id: project_id.clone(),
                            skill,
                            can_edit: catalog.can_edit,
                            on_change: {
                                let current = name.clone();
                                move |message: String| {
                                notice.set(current.clone().map(|name| (name, message)));
                                refresh += 1;
                                }
                            },
                        }
                        if let Some((for_skill, message)) = notice() {
                            if name.as_deref() == Some(for_skill.as_str()) {
                                p { role: "status", "{message}" }
                            }
                        }
                    } else if let Some(name) = name {
                        p { role: "alert", "No skill named “{name}”." }
                    }
                }
            }
        }
    }
}

#[component]
fn SkillEditor(
    project_id: String,
    skill: Skill,
    can_edit: bool,
    on_change: EventHandler<String>,
) -> Element {
    let mut description = use_signal(|| skill.description.clone());
    let mut body = use_signal(|| skill.content.clone());
    let mut busy = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let navigator = use_navigator();
    let reverts = skill.origin != "project";
    let name = skill.name.clone();
    let save = {
        let (project_id, name, extra) =
            (project_id.clone(), name.clone(), skill.frontmatter.clone());
        move |_| {
            let (project_id, name, extra) = (project_id.clone(), name.clone(), extra.clone());
            spawn(async move {
                busy.set(true);
                failure.set(None);
                let document = compose(&name, &description.read(), extra.as_ref(), &body.read());
                let result = api::put::<Value>(
                    &skill_url(&project_id, Some(&name)),
                    &Content { content: &document },
                )
                .await;
                match result {
                    Ok(_) => on_change.call("Saved.".into()),
                    Err(error) => failure.set(Some(error.to_string())),
                }
                busy.set(false);
            });
        }
    };
    let remove = {
        let (project_id, name) = (project_id.clone(), name.clone());
        move |_| {
            let (project_id, name) = (project_id.clone(), name.clone());
            spawn(async move {
                busy.set(true);
                failure.set(None);
                match api::delete::<Value>(&skill_url(&project_id, Some(&name))).await {
                    Ok(_) if reverts => on_change.call("Reverted to the shipped skill.".into()),
                    Ok(_) => {
                        navigator.push(Route::Settings {
                            project_id,
                            section: "skills".into(),
                        });
                    }
                    Err(error) => failure.set(Some(error.to_string())),
                }
                busy.set(false);
            });
        }
    };
    rsx! {
        section { class: "settings-group", "aria-label": "{name}",
            h2 { "{name}" }
            p { class: "muted", "{origin_label(&skill)}" }
            if skill.original_changed == Some(true) {
                p { role: "status", "The shipped skill changed after this edit was saved." }
            }
            if let Some(error) = &skill.error {
                p { role: "alert", "{error}" }
            }
            label {
                "Description"
                input {
                    r#type: "text",
                    value: "{description}",
                    readonly: !can_edit,
                    oninput: move |event| description.set(event.value()),
                }
            }
            label {
                "Instructions"
                textarea {
                    rows: "16",
                    value: "{body}",
                    readonly: !can_edit,
                    oninput: move |event| body.set(event.value()),
                }
            }
            if let Some(message) = failure() {
                p { role: "alert", "{message}" }
            }
            if can_edit {
                button { disabled: busy(), onclick: save, "Save skill" }
                if reverts && (skill.edited.is_some()) {
                    button { disabled: busy(), onclick: remove, "Revert to shipped" }
                } else if !reverts {
                    button { disabled: busy(), onclick: remove, "Delete skill" }
                }
            }
        }
    }
}

#[component]
fn NewSkill(project_id: String, on_done: EventHandler<()>) -> Element {
    let mut name = use_signal(String::new);
    let mut description = use_signal(String::new);
    let mut body = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let navigator = use_navigator();
    let problem = name_problem(&name.read());
    let create = {
        let project_id = project_id.clone();
        move |_| {
            let project_id = project_id.clone();
            spawn(async move {
                busy.set(true);
                failure.set(None);
                let skill_name = name.read().clone();
                let document = compose(&skill_name, &description.read(), None, &body.read());
                let result = api::post::<Value>(
                    &skill_url(&project_id, None),
                    &NewSkillBody {
                        name: &skill_name,
                        content: &document,
                    },
                )
                .await;
                match result {
                    Ok(_) => {
                        on_done.call(());
                        navigator.push(Route::SettingsSkill {
                            project_id,
                            name: skill_name,
                        });
                    }
                    Err(error) => failure.set(Some(error.to_string())),
                }
                busy.set(false);
            });
        }
    };
    rsx! {
        section { class: "settings-group", "aria-label": "New skill",
            h2 { "New skill" }
            label {
                "Name"
                input { r#type: "text", value: "{name}", oninput: move |event| name.set(event.value()) }
            }
            if let Some(problem) = problem.filter(|_| !name.read().is_empty()) {
                p { class: "muted", "{problem}" }
            }
            label {
                "Description"
                input { r#type: "text", value: "{description}", oninput: move |event| description.set(event.value()) }
            }
            label {
                "Instructions"
                textarea { rows: "16", value: "{body}", oninput: move |event| body.set(event.value()) }
            }
            if let Some(message) = failure() {
                p { role: "alert", "{message}" }
            }
            button { disabled: busy() || problem.is_some(), onclick: create, "Create skill" }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn composed_documents_name_the_skill_and_keep_extra_metadata() {
        let extra = json!({"license": "MIT", "name": "ignored", "tags": ["a", "b"]});
        let document = compose(
            "deploy-checks",
            "Check a \"deploy\"",
            extra.as_object(),
            "Run the checks.\n",
        );
        assert_eq!(
            document,
            "---\nname: deploy-checks\ndescription: \"Check a \\\"deploy\\\"\"\nlicense: \"MIT\"\ntags: [\"a\",\"b\"]\n---\n\nRun the checks.\n"
        );
    }

    #[test]
    fn names_follow_the_server_pattern() {
        for good in ["a", "deploy-checks", "x1-y2-z3"] {
            assert_eq!(name_problem(good), None, "{good}");
        }
        for bad in ["", "Deploy", "-a", "a-", "a--b", "a_b", &"a".repeat(65)] {
            assert!(name_problem(bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn catalog_entries_decode_with_their_edit_state() {
        let catalog: Catalog = serde_json::from_value(json!({
            "skills": [
                {"name": "a", "description": "d", "content": "c", "origin": "bundled",
                 "builtIn": true, "edited": {"updatedBy": "u", "updatedAt": "t"}, "originalChanged": true},
                {"name": "b", "description": "", "content": "", "origin": "project",
                 "builtIn": false, "created": {"updatedBy": "u", "updatedAt": "t"}}
            ],
            "canEdit": true
        }))
        .expect("catalog should decode");
        assert!(catalog.can_edit);
        assert_eq!(state_label(&catalog.skills[0]), Some("edited"));
        assert_eq!(origin_label(&catalog.skills[0]), "Built-in (bundled)");
        assert_eq!(state_label(&catalog.skills[1]), Some("created"));
        assert_eq!(origin_label(&catalog.skills[1]), "Created here");
    }
}
