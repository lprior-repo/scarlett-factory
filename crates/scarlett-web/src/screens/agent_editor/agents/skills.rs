use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    client::{Call, Choice, Transport, Verb},
    entities::{counted, listed, matching, with_selected},
    model::{SkillConfig, Strategy},
    widgets::{
        Dialog, FieldError, Listing, ListingState, Nothing, PageTitle, Search, Switch, use_editor,
        use_listing,
    },
};
use crate::ui::{Button, Field, Icon};

const SKILLS: &str = "/api/stored/skills";

#[component]
pub(super) fn SkillsSection() -> Element {
    let editor = use_editor();
    let mut session = editor.session;
    let search = use_signal(String::new);
    let mut adding = use_signal(|| false);
    let mut listing = use_listing(|| Some(format!("{SKILLS}?perPage=100")));
    let selected = session.read().shown().skills.clone();
    let skills = with_selected(listed(listing, "skills"), &selected);
    let empty = skills.is_empty();
    let shown = matching(skills, &search.read());
    rsx! {
        PageTitle { title: "Skills", subtitle: counted("Give your agent specialized knowledge by using skills.", selected.len()),
            Button { icon: Icon::Add, onclick: move |_| adding.set(true), "Add a skill" }
        }
        ListingState { listing, what: "skills",
            if empty {
                Nothing { title: "No skills available", description: "Create a skill to give your agent specialized knowledge.",
                    child: rsx! { Button { icon: Icon::Add, onclick: move |_| adding.set(true), "Add a skill" } },
                }
            } else {
                Search { label: "Search skills", value: search }
                if shown.is_empty() { p { class: "muted", role: "status", "No matches" } }
                ul { class: "cms-entities",
                    for skill in shown {
                        li { key: "{skill.id}", class: "cms-entity",
                            div { class: "cms-entity-text",
                                strong { "{skill.name}" }
                                span { class: "muted", if skill.description.is_empty() { "No description" } else { "{skill.description}" } }
                                if let Some(config) = selected.get(&skill.id) {
                                    StrategyPicker { id: skill.id.clone(), name: skill.name.clone(), config: config.clone() }
                                }
                            }
                            Switch { label: skill.name.clone(), checked: selected.contains_key(&skill.id),
                                on_change: move |on| {
                                    let mut state = session.write();
                                    if on {
                                        let description = (!skill.description.is_empty()).then(|| skill.description.clone());
                                        state.draft.skills.insert(skill.id.clone(), SkillConfig { description, ..SkillConfig::default() });
                                    } else {
                                        state.draft.skills.remove(&skill.id);
                                    }
                                },
                            }
                        }
                    }
                }
            }
        }
        if adding() {
            AddSkill { on_close: move |()| adding.set(false), on_created: move |()| { adding.set(false); listing.restart(); } }
        }
    }
}

#[component]
fn StrategyPicker(id: String, name: String, config: SkillConfig) -> Element {
    let mut session = use_editor().session;
    let value = match config.strategy {
        None => "",
        Some(Strategy::Latest) => "latest",
        Some(Strategy::Live) => "live",
    };
    rsx! {
        label { class: "cms-line", "Version"
            select { aria_label: "Version of {name}", value,
                onchange: move |event| if let Some(skill) = session.write().draft.skills.get_mut(&id) {
                    skill.strategy = match event.value().as_str() {
                        "latest" => Some(Strategy::Latest),
                        "live" => Some(Strategy::Live),
                        _ => None,
                    };
                },
                option { value: "", selected: value.is_empty(), "Default" }
                option { value: "latest", selected: value == "latest", "Latest" }
                option { value: "live", selected: value == "live", "Live" }
            }
        }
        if let Some(pin) = &config.pin { span { class: "muted", "Pinned to {pin}" } }
    }
}

pub(super) fn skill_files(name: &str, instructions: &str) -> Value {
    let lowered = name.to_lowercase();
    let slug = lowered
        .split(|letter: char| !(letter.is_ascii_lowercase() || letter.is_ascii_digit()))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    json!([{
        "id": "root",
        "name": if slug.is_empty() { "untitled" } else { slug.as_str() },
        "type": "folder",
        "children": [
            {"id": "skill-md", "name": "SKILL.md", "type": "file", "content": instructions},
            {"id": "license-md", "name": "LICENSE.md", "type": "file", "content": ""},
            {"id": "references", "name": "references", "type": "folder", "children": []},
            {"id": "scripts", "name": "scripts", "type": "folder", "children": []},
            {"id": "assets", "name": "assets", "type": "folder", "children": []}
        ]
    }])
}

fn available_places(workspaces: Listing) -> Vec<Choice> {
    let loaded = workspaces.read();
    let archived: Vec<&str> = match loaded.as_ref() {
        Some(Ok(raw)) => raw
            .get("workspaces")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|workspace| workspace.get("status").and_then(Value::as_str) == Some("archived"))
            .filter_map(|workspace| workspace.get("id").and_then(Value::as_str))
            .collect(),
        Some(Err(_)) | None => Vec::new(),
    };
    listed(workspaces, "workspaces")
        .into_iter()
        .filter(|workspace| !archived.contains(&workspace.id.as_str()))
        .collect()
}

#[derive(Clone, Copy)]
struct SkillSignals {
    name: Signal<String>,
    description: Signal<String>,
    instructions: Signal<String>,
    public: Signal<bool>,
    problem: Signal<Option<String>>,
    busy: Signal<bool>,
}

async fn create_skill(
    mut editor: super::widgets::Editor,
    title: String,
    about: String,
    text: String,
    workspace: Option<String>,
    mut signals: SkillSignals,
    on_created: EventHandler<()>,
) {
    let files = skill_files(&title, &text);
    let created = editor
        .net()
        .send(Call::send(
            Verb::Post,
            SKILLS,
            json!({
                "name": title,
                "description": about,
                "visibility": if (signals.public)() { "public" } else { "private" },
                "instructions": text,
                "files": files,
            }),
        ))
        .await;
    signals.busy.set(false);
    match created {
        Ok(created) => {
            if let Some(id) = created.get("id").and_then(Value::as_str) {
                let mut state = editor.session.write();
                state.draft.skills.insert(
                    id.to_owned(),
                    SkillConfig {
                        description: Some(about),
                        ..SkillConfig::default()
                    },
                );
                if let Some(workspace) = workspace {
                    state.draft.workspace = Some(json!({"type": "id", "workspaceId": workspace}));
                }
            }
            on_created.call(());
        }
        Err(failure) => {
            signals
                .problem
                .set(Some(format!("Failed to create skill: {failure}")));
        }
    }
}

fn submit_skill(
    editor: super::widgets::Editor,
    workspace: Option<String>,
    mut signals: SkillSignals,
    on_created: EventHandler<()>,
) {
    let (title, about, text) = (
        signals.name.read().trim().to_owned(),
        signals.description.read().trim().to_owned(),
        (signals.instructions)(),
    );
    let missing = if title.is_empty() {
        Some("Name is required")
    } else if about.is_empty() {
        Some("Description is required")
    } else if text.trim().is_empty() {
        Some("Instructions are required")
    } else {
        None
    };
    if let Some(missing) = missing {
        signals.problem.set(Some(missing.into()));
        return;
    }
    signals.problem.set(None);
    signals.busy.set(true);
    spawn(create_skill(
        editor, title, about, text, workspace, signals, on_created,
    ));
}

#[component]
fn WorkspaceField(
    places: Vec<Choice>,
    workspace: Option<String>,
    mut chosen: Signal<Option<String>>,
) -> Element {
    let selected = match &workspace {
        Some(workspace) => workspace.clone(),
        None => String::new(),
    };
    rsx! {
        if places.is_empty() {
            p { class: "muted", "No workspace available. The skill will be saved to the database only." }
        } else {
            Field { id: "skill-workspace", label: "Workspace",
                select { id: "skill-workspace", value: "{selected}", onchange: move |event| chosen.set(Some(event.value())),
                    option { value: "", selected: workspace.is_none(), "No workspace" }
                    for place in places {
                        option { key: "{place.id}", value: "{place.id}", selected: workspace.as_ref() == Some(&place.id), "{place.name}" }
                    }
                }
            }
            p { class: "muted", "The skill files are stored with the skill. Writing them into the workspace filesystem is not available." }
        }
    }
}

#[component]
fn AddSkill(on_close: EventHandler<()>, on_created: EventHandler<()>) -> Element {
    let editor = use_editor();
    let workspaces = use_listing(|| Some("/api/stored/workspaces?perPage=100".to_owned()));
    let mut name = use_signal(String::new);
    let mut description = use_signal(String::new);
    let mut instructions = use_signal(String::new);
    let mut public = use_signal(|| false);
    let mut chosen = use_signal(|| None::<String>);
    let mut problem = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let workspace_ready = matches!(&*workspaces.read(), Some(Ok(_)));
    let places = available_places(workspaces);
    let workspace = chosen().or_else(|| match places.as_slice() {
        [only] => Some(only.id.clone()),
        _ => None,
    });
    let workspace = workspace.filter(|id| !id.is_empty());
    let submit_workspace = workspace.clone();
    let signals = SkillSignals {
        name,
        description,
        instructions,
        public,
        problem,
        busy,
    };
    let submit = move |event: FormEvent| {
        event.prevent_default();
        if busy() || !workspace_ready {
            return;
        }
        submit_skill(editor, submit_workspace.clone(), signals, on_created);
    };
    rsx! {
        Dialog { title: "Add Skill", description: "Describe what your skill should do", wide: true, on_close,
            form { class: "form-stack", novalidate: true, onsubmit: submit,
                Field { id: "skill-name", label: "Name",
                    input { id: "skill-name", value: "{name}", oninput: move |event| name.set(event.value()) }
                }
                Field { id: "skill-description", label: "Description",
                    input { id: "skill-description", value: "{description}", oninput: move |event| description.set(event.value()) }
                }
                Field { id: "skill-instructions", label: "Instructions",
                    textarea { id: "skill-instructions", class: "cms-code", rows: "8", value: "{instructions}", oninput: move |event| instructions.set(event.value()) }
                }
                Field { id: "skill-visibility", label: "Visibility",
                    select { id: "skill-visibility", value: if public() { "public" } else { "private" }, onchange: move |event| public.set(event.value() == "public"),
                        option { value: "private", selected: !public(), "Private" }
                        option { value: "public", selected: public(), "Public" }
                    }
                }
                ListingState { listing: workspaces, what: "workspaces",
                    WorkspaceField { places, workspace, chosen }
                }
                FieldError { message: problem() }
                div { class: "actions",
                    Button { onclick: move |_| on_close.call(()), "Cancel" }
                    Button { primary: true, submit: true, disabled: busy() || !workspace_ready, if busy() { "Creating..." } else { "Create skill" } }
                }
            }
        }
    }
}
