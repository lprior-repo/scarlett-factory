use crate::api::project_path;
use dioxus::prelude::*;
use gloo_net::http::Request;
use serde::{Deserialize, Serialize};

use crate::{
    api::{self, ApiError},
    routes::Route,
    shell::ErrorNotice,
};

const NAME_MAX: usize = 200;
const DESCRIPTION_MAX: usize = 2000;

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct FactoryProject {
    name: String,
    description: Option<String>,
}

#[derive(Deserialize)]
struct ProjectResponse {
    project: FactoryProject,
}

#[derive(Deserialize)]
struct Failure {
    message: Option<String>,
    error: Option<String>,
}

#[derive(Serialize)]
struct DetailsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<Option<String>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Details {
    name: String,
    description: String,
}

impl Details {
    fn from_project(project: &FactoryProject) -> Self {
        Self {
            name: project.name.clone(),
            description: project.description.clone().unwrap_or_default(),
        }
    }
}

async fn load_details(project_id: String) -> (String, Result<FactoryProject, ApiError>) {
    let result = api::get::<ProjectResponse>(&project_path(&project_id))
        .await
        .map(|response| response.project);
    (project_id, result)
}

async fn save_details(project_id: &str, patch: &DetailsPatch) -> Result<FactoryProject, ApiError> {
    let response = Request::patch(&project_path(project_id))
        .header("accept", "application/json")
        .json(patch)?
        .send()
        .await?;
    if !response.ok() {
        let status = response.status();
        let message = response
            .json::<Failure>()
            .await
            .ok()
            .and_then(|failure| failure.message.or(failure.error));
        return Err(ApiError::Http { status, message });
    }
    Ok(response.json::<ProjectResponse>().await?.project)
}

async fn delete_factory(project_id: &str) -> Result<(), ApiError> {
    let response = Request::delete(&project_path(project_id))
        .header("accept", "application/json")
        .send()
        .await?;
    if !response.ok() {
        let status = response.status();
        let message = response
            .json::<Failure>()
            .await
            .ok()
            .and_then(|failure| failure.message.or(failure.error));
        return Err(ApiError::Http { status, message });
    }
    Ok(())
}

fn trim_text(text: &str) -> &str {
    text.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{0085}'))
}

fn normalize(description: &str) -> Option<&str> {
    let trimmed = trim_text(description);
    (!trimmed.is_empty()).then_some(trimmed)
}

fn name_problem(name: &str) -> Option<&'static str> {
    let trimmed = trim_text(name);
    if trimmed.is_empty() {
        Some("Enter a factory name.")
    } else if trimmed.encode_utf16().count() > NAME_MAX {
        Some("Factory names can be at most 200 characters.")
    } else {
        None
    }
}

fn description_problem(description: &str) -> Option<&'static str> {
    (trim_text(description).encode_utf16().count() > DESCRIPTION_MAX)
        .then_some("Descriptions can be at most 2000 characters.")
}

fn changed(name: &str, description: &str, saved: &Details) -> bool {
    trim_text(name) != saved.name || normalize(description) != normalize(&saved.description)
}

#[component]
pub(super) fn FactoryDetails(project_id: String) -> Element {
    let details = use_resource(use_reactive!(|project_id| async move {
        load_details(project_id).await
    }));
    match &*details.read() {
        Some((loaded_for, Ok(project))) if *loaded_for == project_id => rsx! {
            FactoryDetailsForm {
                key: "{project_id}",
                project_id: project_id.clone(),
                saved: Details::from_project(project),
            }
        },
        Some((loaded_for, Err(error))) if *loaded_for == project_id => {
            rsx! { ErrorNotice { message: error.to_string() } }
        }
        _ => rsx! { p { role: "status", "Loading factory details…" } },
    }
}

#[component]
fn FactoryDetailsForm(project_id: String, saved: Details) -> Element {
    let mut baseline = use_signal(|| saved.clone());
    let mut name = use_signal(|| saved.name.clone());
    let mut description = use_signal(|| saved.description.clone());
    let mut pending = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let mut status = use_signal(|| None::<String>);
    let mut confirming_delete = use_signal(|| false);
    let navigator = use_navigator();

    let name_error = name_problem(&name());
    let description_error = description_problem(&description());
    let dirty = changed(&name(), &description(), &baseline());
    let save_disabled = pending() || !dirty || name_error.is_some() || description_error.is_some();

    let submit = {
        let project_id = project_id.clone();
        move |event: FormEvent| {
            event.prevent_default();
            let draft_name = name();
            let draft_description = description();
            let saved = baseline();
            if pending()
                || name_problem(&draft_name).is_some()
                || description_problem(&draft_description).is_some()
                || !changed(&draft_name, &draft_description, &saved)
            {
                return;
            }
            let trimmed_name = trim_text(&draft_name);
            let next_description = normalize(&draft_description);
            let patch = DetailsPatch {
                name: (trimmed_name != saved.name).then(|| trimmed_name.to_owned()),
                description: (next_description != normalize(&saved.description))
                    .then(|| next_description.map(str::to_owned)),
            };
            let project_id = project_id.clone();
            pending.set(true);
            failure.set(None);
            status.set(None);
            spawn(async move {
                match save_details(&project_id, &patch).await {
                    Ok(project) => {
                        let next = Details::from_project(&project);
                        name.set(next.name.clone());
                        description.set(next.description.clone());
                        baseline.set(next);
                        status.set(Some("Factory details saved.".into()));
                    }
                    Err(error) => failure.set(Some(error.to_string())),
                }
                pending.set(false);
            });
        }
    };

    let cancel = move |_| {
        let saved = baseline();
        name.set(saved.name);
        description.set(saved.description);
        failure.set(None);
        status.set(None);
    };

    rsx! {
        section { class: "settings-group", "aria-labelledby": "settings-factory-details",
            h1 { id: "settings-factory-details", "Factory details" }
            p { class: "muted", "Name and description for this factory." }
            form { class: "factory-details-form", onsubmit: submit,
                label { r#for: "settings-factory-name", "Factory name" }
                input {
                    id: "settings-factory-name",
                    value: "{name}",
                    disabled: pending(),
                    aria_describedby: name_error.as_ref().map(|_| "settings-factory-name-error"),
                    "aria-invalid": if name_error.is_some() { "true" } else { "false" },
                    oninput: move |event| {
                        name.set(event.value());
                        status.set(None);
                    },
                }
                if let Some(message) = name_error {
                    p { id: "settings-factory-name-error", class: "error", role: "alert", "{message}" }
                }
                label { r#for: "settings-factory-description", "Description" }
                p { id: "settings-factory-description-hint", class: "muted", "Optional. Leave empty to clear the description." }
                textarea {
                    id: "settings-factory-description",
                    value: "{description}",
                    disabled: pending(),
                    aria_describedby: if description_error.is_some() {
                        "settings-factory-description-hint settings-factory-description-error"
                    } else {
                        "settings-factory-description-hint"
                    },
                    "aria-invalid": if description_error.is_some() { "true" } else { "false" },
                    oninput: move |event| {
                        description.set(event.value());
                        status.set(None);
                    },
                }
                if let Some(message) = description_error {
                    p { id: "settings-factory-description-error", class: "error", role: "alert", "{message}" }
                }
                if dirty {
                    p { class: "muted", "Unsaved changes." }
                }
                crate::ui::Actions {
                    crate::ui::Button { primary: true, submit: true, disabled: save_disabled, "Save factory details" }
                    crate::ui::Button { disabled: pending() || !dirty, onclick: cancel, "Cancel changes" }
                }
            }
            if let Some(message) = status() {
                p { id: "settings-factory-status", role: "status", "{message}" }
            }
            if let Some(message) = failure() {
                p { class: "error", role: "alert", "{message}" }
            }
            if confirming_delete() {
                section { class: "factory-delete-confirm confirmation", "data-testid": "factory-delete-confirm",
                    h2 { "Delete factory \"{saved.name}\"?" }
                    p { "This permanently deletes the factory {saved.name}, including its boards, work items, sessions, and settings. A factory can't be restored from here." }
                    button { r#type: "button", "data-testid": "factory-delete-cancel", disabled: pending(),
                        onclick: move |_| confirming_delete.set(false), "Cancel" }
                    button { class: "danger", r#type: "button", "data-testid": "factory-delete-submit", disabled: pending(),
                        onclick: move |_| {
                            if pending() {
                                return;
                            }
                            let project_id = project_id.clone();
                            confirming_delete.set(false);
                            pending.set(true);
                            failure.set(None);
                            status.set(None);
                            spawn(async move {
                                match delete_factory(&project_id).await {
                                    Ok(()) => {
                                        navigator.replace(Route::Home {});
                                    }
                                    Err(error) => {
                                        pending.set(false);
                                        failure.set(Some(error.to_string()));
                                    }
                                }
                            });
                        },
                        "Delete factory"
                    }
                }
            } else {
                crate::ui::Actions {
                    crate::ui::Button {
                        disabled: pending(),
                        test_id: "factory-delete",
                        onclick: move |_| {
                            failure.set(None);
                            status.set(None);
                            confirming_delete.set(true);
                        },
                        "Delete factory"
                    }
                }
            }
        }
    }
}
