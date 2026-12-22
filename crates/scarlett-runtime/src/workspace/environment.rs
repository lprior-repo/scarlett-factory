use std::collections::HashSet;

use serde_json::Value;

use crate::workspace::rows::{Link, ProjectRow, Repository};
use crate::workspace::workdir::repository_directory_name;

#[derive(Clone, Debug, PartialEq)]
pub struct EnvironmentRepo {
    pub project_repository_id: String,
    pub repository_id: String,
    pub slug: String,
    pub default_branch: String,
    pub template_branch: String,
    pub position: i64,
    pub setup_command: Option<String>,
    pub teardown_command: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkippedLink {
    MissingRepository {
        project_repository_id: String,
    },
    DuplicateDirectory {
        project_repository_id: String,
        slug: String,
        directory: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectEnvironment {
    pub factory_name: String,
    pub repos: Vec<EnvironmentRepo>,
    pub workspace_setup_command: Option<String>,
    pub working_directory: Option<String>,
    pub settings: Value,
}

pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
}

pub fn resolve_project_environment(
    project: &ProjectRow,
    links: &[Link],
    repositories: &[Repository],
) -> (ProjectEnvironment, Vec<SkippedLink>) {
    let mut in_environment: Vec<&Link> = links.iter().filter(|link| link.in_environment).collect();
    in_environment.sort_by(|a, b| {
        a.position
            .cmp(&b.position)
            .then(a.created_at_ms.cmp(&b.created_at_ms))
    });

    let mut repos = Vec::new();
    let mut skipped = Vec::new();
    let mut directories = HashSet::new();
    for link in in_environment {
        let Some(repository) = repositories.iter().find(|r| r.id == link.repository_id) else {
            skipped.push(SkippedLink::MissingRepository {
                project_repository_id: link.id.clone(),
            });
            continue;
        };
        let directory = repository_directory_name(&repository.slug);
        if !directories.insert(directory.clone()) {
            skipped.push(SkippedLink::DuplicateDirectory {
                project_repository_id: link.id.clone(),
                slug: repository.slug.clone(),
                directory,
            });
            continue;
        }
        let default_branch = match link.branch.as_deref() {
            Some(branch) if !branch.is_empty() => branch.to_owned(),
            _ => repository.default_branch.clone(),
        };
        repos.push(EnvironmentRepo {
            project_repository_id: link.id.clone(),
            repository_id: repository.id.clone(),
            slug: repository.slug.clone(),
            default_branch,
            template_branch: repository.default_branch.clone(),
            position: link.position,
            setup_command: link.setup_command.clone(),
            teardown_command: link.teardown_command.clone(),
        });
    }

    let working_directory = project
        .sandbox_working_directory
        .as_deref()
        .map(js_trim)
        .filter(|dir| dir.starts_with('/'))
        .map(str::to_owned);
    let workspace_setup_command = project
        .workspace_setup_command
        .as_deref()
        .map(js_trim)
        .filter(|command| !command.is_empty())
        .map(str::to_owned);

    (
        ProjectEnvironment {
            factory_name: project.name.clone(),
            repos,
            workspace_setup_command,
            working_directory,
            settings: match &project.sandbox_settings {
                Some(settings) if !settings.is_null() => settings.clone(),
                _ => Value::Object(serde_json::Map::new()),
            },
        },
        skipped,
    )
}
