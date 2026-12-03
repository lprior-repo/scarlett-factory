use dioxus::prelude::*;
use serde::Deserialize;

/// One linked repository from `environment.repositories`, in the server's position order.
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
pub(super) fn RepositoryInventory(repositories: Vec<EnvironmentRepository>) -> Element {
    rsx! {
        section { class: "settings-group", "aria-labelledby": "settings-repository-inventory",
            h2 { id: "settings-repository-inventory", "Linked repositories" }
            p { class: "muted", "Read-only. Repositories linked to this factory, in service order." }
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
                        }
                    }
                }
            }
        }
    }
}
