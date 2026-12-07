//! A project's environment as a session or an environment build sees it
//! (`environment/session-environment.js`, `resolveProjectEnvironment`): every
//! `inEnvironment` link in position order, resolved to its repository, with one entry
//! per checkout directory, plus the project's name, setup command, workdir, and settings.

use std::collections::HashSet;

use serde_json::Value;

use crate::rows::{Link, ProjectRow, Repository};
use crate::workdir::repository_directory_name;

/// One environment repository, in position order.
#[derive(Clone, Debug, PartialEq)]
pub struct EnvironmentRepo {
    pub project_repository_id: String,
    pub repository_id: String,
    pub slug: String,
    /// The link's branch override when non-empty, else the repository default branch.
    pub default_branch: String,
    pub template_branch: String,
    pub position: i64,
    pub setup_command: Option<String>,
    pub teardown_command: Option<String>,
}

/// A link left out of the environment, with the reason the JS warns about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkippedLink {
    /// The link's repository row is missing.
    MissingRepository { project_repository_id: String },
    /// An earlier repository already checks out into the same directory.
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
    /// Set only when the project's workdir is absolute.
    pub working_directory: Option<String>,
    /// The project's sandbox settings; `{}` when unset.
    pub settings: Value,
}

/// JavaScript `String.prototype.trim`: ECMAScript WhiteSpace and LineTerminator.
/// Rust's `is_whitespace` also matches U+0085 and does not match U+FEFF; this corrects both.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
}

/// Resolve the project environment from its loaded rows. `links` is the project's
/// link listing (any order); `repositories` must contain every linked repository.
/// Returns the environment and the links skipped, in the order they were considered.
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
