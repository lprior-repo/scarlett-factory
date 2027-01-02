use std::collections::HashSet;

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{EnvironmentPatch, RepositoryMembership, commit};
use crate::api::{self, encode};

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct SourceControlCatalog {
    installations: Vec<CatalogInstallation>,
    #[serde(default)]
    github_token_configured: bool,
    #[serde(default)]
    gitlab_token_configured: bool,
    gitlab_installation_id: Option<String>,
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
    #[serde(skip)]
    remote: bool,
}

#[derive(Deserialize)]
struct GithubRepositories {
    repos: Vec<GithubRepository>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GithubRepository {
    id: u64,
    full_name: String,
    default_branch: Option<String>,
    installation_storage_id: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct GitlabProjects {
    projects: Vec<GitlabProject>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct GitlabProject {
    id: String,
    project_id: String,
    project_path: String,
    default_branch: Option<String>,
    account_label: String,
    installation_storage_id: Option<String>,
}

#[derive(Deserialize)]
struct GitlabRegistration {
    project: GitlabProject,
}

impl SourceControlCatalog {
    fn include_remote<'a>(
        &mut self,
        provider: &str,
        rows: impl Iterator<Item = (&'a str, String, &'a str, &'a Option<String>)>,
    ) {
        let mut known: HashSet<_> = self
            .installations
            .iter()
            .flat_map(|i| {
                i.repositories
                    .iter()
                    .map(|r| (i.id.clone(), r.slug.clone()))
            })
            .collect();
        for (installation_id, id, slug, default_branch) in rows {
            if let Some(installation) = self
                .installations
                .iter_mut()
                .find(|i| i.id == installation_id && i.integration_id == provider)
                && known.insert((installation.id.clone(), slug.to_owned()))
            {
                installation.repositories.push(CatalogRepository {
                    id,
                    slug: slug.to_owned(),
                    default_branch: default_branch.clone(),
                    link_id: None,
                    remote: true,
                });
            }
        }
    }

    fn include_github(&mut self, remote: &GithubRepositories) {
        if self.github_token_configured {
            self.include_remote(
                "github",
                remote.repos.iter().map(|r| {
                    (
                        r.installation_storage_id.as_str(),
                        r.id.to_string(),
                        r.full_name.as_str(),
                        &r.default_branch,
                    )
                }),
            );
        }
    }

    fn include_gitlab(&mut self, remote: &GitlabProjects) {
        if self.gitlab_token_configured
            && let Some(installation) = self.gitlab_installation_id.clone()
        {
            self.include_remote(
                "gitlab",
                remote.projects.iter().map(|p| {
                    (
                        installation.as_str(),
                        p.project_id.clone(),
                        p.project_path.as_str(),
                        &p.default_branch,
                    )
                }),
            );
        }
    }
}

fn github_account<'a>(repositories: &'a [GithubRepository], account: &str) -> Option<&'a str> {
    repositories
        .iter()
        .find(|repository| repository.installation_storage_id == account)
        .or_else(|| repositories.first())
        .map(|repository| repository.installation_storage_id.as_str())
}

async fn connect_github() -> Result<GithubRepositories, String> {
    let response = gloo_net::http::Request::get("/auth/github/connect")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !response.url().ends_with("/?github=connected") {
        return Err("GitHub could not verify the configured account.".to_owned());
    }
    api::get("/web/github/repos")
        .await
        .map_err(|e| e.to_string())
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
    let mut remote = use_signal(|| None::<GithubRepositories>);
    let mut gitlab_projects = use_signal(|| None::<GitlabProjects>);
    let mut selected_gitlab = use_signal(String::new);
    let mut state = use_resource(use_reactive!(|base| async move {
        let mut catalog = api::get::<SourceControlCatalog>(&format!("{base}-catalog")).await?;
        if let Some(repos) = remote.read().as_ref() {
            catalog.include_github(repos);
        }
        if let Some(projects) = gitlab_projects.read().as_ref() {
            catalog.include_gitlab(projects);
        }
        Ok::<_, api::ApiError>(catalog)
    }));
    let mut account = use_signal(String::new);
    let mut repo = use_signal(String::new);
    let mut select_intake = use_signal(|| false);
    let mut select_gitlab = move |project: &GitlabProject| {
        selected_gitlab.set(project.id.clone());
        if let Some(id) = project.installation_storage_id.clone().or_else(|| {
            state
                .peek()
                .as_ref()?
                .as_ref()
                .ok()?
                .gitlab_installation_id
                .clone()
        }) {
            account.set(id);
            repo.set(project.project_path.clone());
        }
    };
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
                Ok(response) => {
                    state.restart();
                    if let Some(id) = response["projectRepository"]["repositoryId"].as_str() {
                        repo.set(id.to_owned());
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
                .find(|r| r.id == *repo.read() || r.slug == *repo.read())
                .or_else(|| repositories.first());
            let connections = format!("{base}-connections");
            rsx! {
                if catalog.gitlab_token_configured {
                    button {
                        r#type: "button", disabled, "data-gitlab-discovery-load": "true",
                        onclick: move |_| async move {
                            if *saving.peek() || state.pending() { return; }
                            saving.set(true);
                            failure.set(None);
                            match api::get::<GitlabProjects>("/web/gitlab/projects").await {
                                Ok(projects) => {
                                    if let Some(project) = projects.projects.first() { select_gitlab(project); }
                                    gitlab_projects.set(Some(projects));
                                }
                                Err(error) => {
                                    gitlab_projects.set(None);
                                    failure.set(Some(error.to_string()));
                                }
                            }
                            state.restart();
                            saving.set(false);
                        },
                        "Load GitLab projects"
                    }
                    if let Some(projects) = gitlab_projects.read().as_ref() {
                        if projects.projects.is_empty() {
                            p { role: "status", "No GitLab projects are available." }
                        } else {
                            label { r#for: "gitlab-project-discovery", "GitLab project" }
                            select {
                                id: "gitlab-project-discovery", disabled,
                                value: "{selected_gitlab}",
                                onchange: move |event| {
                                    let id = event.value();
                                    if let Some(project) = gitlab_projects.peek().as_ref()
                                        .and_then(|list| list.projects.iter().find(|p| p.id == id))
                                    {
                                        select_gitlab(project);
                                        failure.set(None);
                                    }
                                },
                                for project in &projects.projects {
                                    option { key: "{project.id}", value: "{project.id}", "{project.project_path} ({project.account_label})" }
                                }
                            }
                            if let Some(project) = projects.projects.iter().find(|project| project.id == *selected_gitlab.read()) {
                                if let Some(installation_id) = catalog.gitlab_installation_id.as_deref() {
                                    p { role: "status", "data-gitlab-registration": "{installation_id}", "GitLab installation available for this project." }
                                } else {
                                    button {
                                        r#type: "button", disabled, "data-gitlab-project-register": "{project.id}",
                                        onclick: move |_| async move {
                                            if *saving.peek() || state.pending() { return; }
                                            saving.set(true);
                                            failure.set(None);
                                            let body = json!({"sourceId": selected_gitlab()});
                                            match api::post::<GitlabRegistration>("/web/gitlab/projects/registration", &body).await {
                                                Ok(GitlabRegistration { project }) if project.id == selected_gitlab() && project.installation_storage_id.is_some() => {
                                                    select_gitlab(&project);
                                                    state.restart();
                                                }
                                                Ok(_) => failure.set(Some("GitLab returned an unexpected project.".to_owned())),
                                                Err(error) => failure.set(Some(error.to_string())),
                                            }
                                            saving.set(false);
                                        },
                                        "Register GitLab project"
                                    }
                                }
                            }
                        }
                    }
                }
                if catalog.github_token_configured {
                    button {
                        r#type: "button", disabled,
                        onclick: move |_| async move {
                            if *saving.peek() || state.pending() {return;}
                            saving.set(true);
                            failure.set(None);
                            match connect_github().await {
                                Ok(repos) => {
                                    let account_id = account.peek().clone();
                                    if let Some(selected) = github_account(&repos.repos, &account_id)
                                        && selected != account_id
                                    {
                                        account.set(selected.to_owned());
                                        repo.set(String::new());
                                    }
                                    remote.set(Some(repos));
                                }
                                Err(message) => {
                                    remote.set(None);
                                    failure.set(Some(message));
                                }
                            }
                            saving.set(false);
                        },
                        "Load GitHub repositories"
                    }
                }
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
                                if installation.integration_id == "github" {
                                    label {
                                        input { r#type: "checkbox", id: "source-control-issue-intake", disabled,
                                            checked: select_intake(), onchange: move |event| select_intake.set(event.checked()),
                                        }
                                        "Import incoming issues from this repository"
                                    }
                                }
                                button {
                                    r#type: "button", disabled, "data-source-control-link": "{repository.id}",
                                    onclick: {
                                        let path = format!("{connections}/{}/repositories", encode(connection));
                                        let include_issues = installation.integration_id == "github";
                                        let mut body = if repository.remote {
                                            json!({"repository":{"externalId":repository.id, "slug":repository.slug}})
                                        } else {
                                            json!({"repositoryId": repository.id})
                                        };
                                        if let Some(branch) = &repository.default_branch {
                                            body["branch"] = json!(branch);
                                        }
                                        move |_| {
                                            let mut body = body.clone();
                                            body["selectIntake"] = json!(include_issues && select_intake());
                                            save.call((path.clone(), body));
                                        }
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

    #[test]
    fn github_refresh_honors_token_and_current_installations() {
        let mut catalog: SourceControlCatalog = serde_json::from_value(json!({
            "installations": [{"id":"one","integrationId":"github","accountName":"acme","repositories":[]}]
        })).unwrap();
        let remote: GithubRepositories = serde_json::from_value(json!({"repos":[
            {"id":42,"fullName":"acme/private","installationStorageId":"one"},
            {"id":43,"fullName":"other/project","installationStorageId":"two"}
        ]}))
        .unwrap();
        catalog.include_github(&remote);
        assert!(catalog.installations[0].repositories.is_empty());
        catalog.github_token_configured = true;
        catalog.include_github(&remote);
        assert_eq!(catalog.installations[0].repositories.len(), 1);
        assert_eq!(
            catalog.installations[0].repositories[0].slug,
            "acme/private"
        );
        assert_eq!(github_account(&remote.repos, "two"), Some("two"));
        assert_eq!(github_account(&remote.repos, "removed"), Some("one"));
        assert_eq!(github_account(&[], "removed"), None);
    }

    #[test]
    fn gitlab_registration_shape_and_remote_repository_identity_are_preserved() {
        let registered: GitlabProject = serde_json::from_value(json!({
            "id": "encoded-source-id",
            "projectId": "9901",
            "projectPath": "gitlab-local/zeta",
            "defaultBranch": "main",
            "connectionId": "direct",
            "accountLabel": "gitlab.local",
            "installationStorageId": "installation-1"
        }))
        .unwrap();
        let mut catalog: SourceControlCatalog = serde_json::from_value(json!({
            "installations": [
                {"id":"installation-1","integrationId":"gitlab","accountName":"gitlab.local","repositories":[]},
                {"id":"installation-2","integrationId":"gitlab","accountName":"other","repositories":[]}
            ]
        }))
        .unwrap();
        let remote = GitlabProjects {
            projects: vec![registered],
        };
        catalog.include_gitlab(&remote);
        assert!(catalog.installations[0].repositories.is_empty());
        catalog.gitlab_token_configured = true;
        catalog.include_gitlab(&remote);
        assert!(catalog.installations[0].repositories.is_empty());
        catalog.gitlab_installation_id = Some("installation-1".to_owned());
        catalog.include_gitlab(&remote);
        let repository = &catalog.installations[0].repositories[0];
        assert_eq!(repository.id, "9901");
        assert_eq!(repository.slug, "gitlab-local/zeta");
        assert_eq!(repository.default_branch.as_deref(), Some("main"));
        assert!(repository.remote);
        assert!(catalog.installations[1].repositories.is_empty());
    }

    #[test]
    fn gitlab_remote_projection_does_not_duplicate_catalog_repositories() {
        let mut catalog: SourceControlCatalog = serde_json::from_value(json!({
            "installations": [{"id":"installation-1","integrationId":"gitlab","accountName":"gitlab.local","repositories":[
                {"id":"link-1","slug":"gitlab-local/zeta","defaultBranch":"main","linkId":"link-1"}
            ]}]
        }))
        .unwrap();
        let remote: GitlabProjects = serde_json::from_value(json!({"projects":[{
            "id":"encoded-source-id","projectId":"9901","projectPath":"gitlab-local/zeta",
            "defaultBranch":"main","accountLabel":"gitlab.local","installationStorageId":"installation-1"
        }]})).unwrap();
        catalog.gitlab_token_configured = true;
        catalog.gitlab_installation_id = Some("installation-1".to_owned());
        catalog.include_gitlab(&remote);
        assert_eq!(catalog.installations[0].repositories.len(), 1);
    }
}
