use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{EnvironmentPatch, RepositoryMembership, commit};
use crate::api::{self, encode};

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct SourceControlCatalog {
    installations: Vec<CatalogInstallation>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct CatalogInstallation {
    id: String,
    integration_id: String,
    account_name: String,
    connection_id: Option<String>,
    repositories: Vec<CatalogRepository>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct CatalogRepository {
    id: String,
    slug: String,
    default_branch: Option<String>,
    link_id: Option<String>,
}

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

#[component]
pub(super) fn SourceControlRepositories(project_id: String, on_saved: EventHandler<()>) -> Element {
    let base = format!(
        "/web/factory/projects/{}/source-control",
        encode(&project_id)
    );
    let mut state = use_resource(use_reactive!(|base| async move {
        api::get::<SourceControlCatalog>(&format!("{base}-catalog")).await
    }));
    let mut account = use_signal(String::new);
    let mut repo = use_signal(String::new);
    let mut saving = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let disabled = saving() || state.pending();
    let save = use_callback(move |(path, body): (String, Value)| {
        if *saving.peek() || state.pending() {
            return;
        }
        saving.set(true);
        failure.set(None);
        spawn(async move {
            match api::post::<Value>(&path, &body).await {
                Ok(_) => {
                    state.restart();
                    if body.get("repositoryId").is_some() {
                        on_saved.call(());
                    }
                }
                Err(error) => failure.set(Some(error.to_string())),
            }
            saving.set(false);
        });
    });
    let body = match &*state.read() {
        None => rsx! { p { role: "status", "Loading installations…" } },
        Some(Err(error)) => rsx! {
            p { class: "error", role: "alert", "Couldn’t load installations. {error}" }
            button { r#type: "button", disabled, onclick: move |_| state.restart(), "Retry" }
        },
        Some(Ok(catalog)) => {
            let installations = &catalog.installations;
            let selected = installations
                .iter()
                .find(|i| i.id == *account.read())
                .or_else(|| installations.first());
            let repositories = selected.map_or(&[][..], |i| i.repositories.as_slice());
            let repository = repositories
                .iter()
                .find(|r| r.id == *repo.read())
                .or_else(|| repositories.first());
            let connections = format!("{base}-connections");
            rsx! {
                if let Some(installation) = selected {
                    label { r#for: "source-control-installation", "Installation" }
                    select {
                        id: "source-control-installation", disabled,
                        value: "{installation.id}",
                        onchange: move |event| {
                            account.set(event.value());
                            repo.set(String::new());
                            failure.set(None);
                        },
                        for item in installations {
                            option { key: "{item.id}", value: "{item.id}", "{item.account_name} ({item.integration_id})" }
                        }
                    }
                    if let Some(connection) = &installation.connection_id {
                        p { role: "status", "data-source-control-connected": "true", "{installation.account_name} is connected." }
                        if let Some(repository) = repository {
                            label { r#for: "source-control-repository", "Repository" }
                            select {
                                id: "source-control-repository", disabled,
                                value: "{repository.id}",
                                onchange: move |event| {
                                    repo.set(event.value());
                                    failure.set(None);
                                },
                                for item in repositories {
                                    option { key: "{item.id}", value: "{item.id}", "{item.slug}" }
                                }
                            }
                            if let Some(link) = &repository.link_id {
                                p { role: "status", "Repository linked. Use this ID in the repository map. "
                                    code { "data-source-control-link-id": "{link}", "{link}" }
                                }
                            } else {
                                button {
                                    r#type: "button", disabled, "data-source-control-link": "{repository.id}",
                                    onclick: {
                                        let path = format!("{connections}/{}/repositories", encode(connection));
                                        let mut body = json!({"repositoryId": repository.id, "selectIntake": false});
                                        if let Some(branch) = &repository.default_branch {
                                            body["branch"] = json!(branch);
                                        }
                                        move |_| save.call((path.clone(), body.clone()))
                                    },
                                    if saving() { "Linking…" } else { "Link repository" }
                                }
                            }
                        } else {
                            p { role: "status", "No repositories are available for this installation." }
                        }
                    } else {
                        button {
                            r#type: "button", disabled, "data-source-control-connect": "{installation.id}",
                            onclick: {
                                let body = json!({"integrationId": installation.integration_id, "installationId": installation.id});
                                move |_| save.call((connections.clone(), body.clone()))
                            },
                            if saving() { "Connecting…" } else { "Connect installation" }
                        }
                    }
                } else {
                    p { role: "status", "No source control installations are available to this factory." }
                }
            }
        }
    };
    rsx! {
        section { class: "settings-group source-control-setup", "aria-labelledby": "settings-source-control-repositories",
            h2 { id: "settings-source-control-repositories", "Connect a repository" }
            {body}
            if let Some(message) = failure() {
                p { class: "error", role: "alert", "{message}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_control_catalog_and_linked_connection_shapes_decode() {
        let catalog: SourceControlCatalog = serde_json::from_value(json!({
            "installations": [{
                "id": "installation-1",
                "integrationId": "github",
                "accountName": "acme",
                "connectionId": "connection-1",
                "repositories": [{
                    "id": "repository-1",
                    "slug": "acme/example",
                    "defaultBranch": null,
                    "linkId": "link-1"
                }]
            }]
        }))
        .expect("catalog response should decode");
        let installation = &catalog.installations[0];
        assert_eq!(installation.connection_id.as_deref(), Some("connection-1"));
        assert_eq!(installation.repositories[0].default_branch, None);
        assert_eq!(
            installation.repositories[0].link_id.as_deref(),
            Some("link-1")
        );
    }
}
