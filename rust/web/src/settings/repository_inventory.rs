use dioxus::prelude::*;
use serde::Deserialize;

use super::{EnvironmentPatch, RepositoryMembership, commit};

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct EnvironmentRepository {
    project_repository_id: String,
    slug: Option<String>,
    default_branch: Option<String>,
    in_environment: bool,
    last_build_status: BuildStatus,
    last_build_error: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum BuildStatus {
    Unbuilt,
    Configured,
    Failed,
}

impl BuildStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Unbuilt => "Not built",
            Self::Configured => "Configured",
            Self::Failed => "Build failed",
        }
    }
}

impl EnvironmentRepository {
    fn membership(&self) -> &'static str {
        if self.in_environment {
            "Active"
        } else {
            "Excluded"
        }
    }
}

#[component]
pub(super) fn RepositoryInventory(
    project_id: String,
    repositories: Vec<EnvironmentRepository>,
    on_saved: EventHandler<()>,
) -> Element {
    let pending = use_signal(|| false);
    let failure = use_signal(|| None);
    let toggle = use_callback(move |membership| {
        spawn(commit(
            project_id.clone(),
            EnvironmentPatch::Repositories([membership]),
            pending,
            failure,
            on_saved,
        ));
    });
    rsx! {
        section { class: "settings-group", "aria-labelledby": "settings-repository-inventory",
            h2 { id: "settings-repository-inventory", "Linked repositories" }
            if let Some(message) = failure() {
                p { class: "error", role: "alert", "{message}" }
            }
            if repositories.is_empty() {
                p { role: "status", "No repositories are linked to this factory." }
            } else {
                ul { class: "repository-inventory",
                    for repository in repositories {
                        li {
                            key: "{repository.project_repository_id}",
                            "data-membership": "{repository.membership()}",
                            if let Some(slug) = repository.slug.as_deref() {
                                p { strong { "{slug}" } }
                            } else {
                                p { strong { class: "muted", "Repository details unavailable" } }
                            }
                            dl {
                                dt { "Default branch" }
                                dd { "{repository.default_branch.as_deref().unwrap_or(\"Unavailable\")}" }
                                dt { "Environment" }
                                dd { "{repository.membership()}" }
                                dt { "Build" }
                                dd { "{repository.last_build_status.label()}" }
                            }
                            if repository.last_build_status == BuildStatus::Failed {
                                if let Some(error) = repository.last_build_error.as_deref() {
                                    p { class: "error", role: "alert", "{error}" }
                                }
                            }
                            if let Some(slug) = repository.slug.as_deref() {
                                button {
                                    r#type: "button",
                                    "data-repository-toggle": "{slug}",
                                    disabled: pending(),
                                    onclick: {
                                        let id = repository.project_repository_id.clone();
                                        move |_| toggle.call(RepositoryMembership {
                                            project_repository_id: id.clone(),
                                            in_environment: !repository.in_environment,
                                        })
                                    },
                                    if repository.in_environment { "Exclude from environment" } else { "Include in environment" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
