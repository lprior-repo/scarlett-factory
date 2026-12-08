//! Port of `@mastra/factory` `dist/integrations/github/issue-intake.js`: the shared GitHub
//! issue-intake helpers. [`github_issue_intake_selected`] decides whether issues opened in a
//! repository become new cards (only repositories the org selected in Work Intake do);
//! [`linked_github_slugs_by_org`] and [`linked_github_project_repository_ids`] group the
//! repositories linked to Factory projects as intake source ids and links.
//!
//! Selection compares case-insensitively, matching JavaScript `toLowerCase()`. Orgs and slugs
//! keep first-read order, as the JavaScript `Map` and `Set` do, and each org's exact slugs
//! are deduplicated. A link whose repository row is missing is skipped. The intake selection is
//! read for the GitHub integration only. Errors arrive here already reduced to their message:
//! the JavaScript `instanceof Error ? message : String(error)` happens at the boundary.

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};

use crate::intake_discovery::IntakeSelection;

/// The migration name the GitHub issue-source seed carries, from
/// `SEED_GITHUB_ISSUE_SOURCES_MIGRATION`.
pub const SEED_GITHUB_ISSUE_SOURCES_MIGRATION: &str =
    "seed_github_issue_sources_from_linked_repositories";

/// The org's GitHub intake selection, read from the Work Intake config.
#[async_trait]
pub trait GithubIntakeSelection: Send + Sync {
    /// The org's GitHub selection; `None` when the config carries no GitHub entry, which the
    /// JavaScript `github?.enabled` check treats as disabled.
    async fn github_selection(&self, org_id: &str) -> Result<Option<IntakeSelection>, String>;
}

/// One configured GitHub repository key, as the project-repository store returns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalRepositoryKey {
    pub installation_external_id: String,
    pub repository_external_id: String,
}

/// One Factory project-repository link. Only the org and the repository ids are read; the
/// link's Factory project id is not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedTarget {
    pub org_id: String,
    pub project_repository_id: String,
    pub repository_id: String,
}

/// The project-repository store: configured external keys and the Factory links per key.
#[async_trait]
pub trait ProjectRepositoryLinks: Send + Sync {
    async fn list_configured_external_keys(&self) -> Result<Vec<ExternalRepositoryKey>, String>;
    async fn list_by_external_repository(
        &self,
        key: &ExternalRepositoryKey,
    ) -> Result<Vec<LinkedTarget>, String>;
}

/// The repository store: a repository's slug by org and repository id. A missing row yields
/// `None`; the shared read skips it, as the JavaScript truthiness check does.
#[async_trait]
pub trait RepositorySlugs: Send + Sync {
    async fn repository_slug(
        &self,
        org_id: &str,
        repository_id: &str,
    ) -> Result<Option<String>, String>;
}

/// Walks linked repositories in key and link order, as the JavaScript async generator does.
async fn for_each_linked_github_repository(
    links: &dyn ProjectRepositoryLinks,
    repositories: &dyn RepositorySlugs,
    mut visit: impl FnMut(LinkedTarget, String),
) -> Result<(), String> {
    for key in links.list_configured_external_keys().await? {
        for target in links.list_by_external_repository(&key).await? {
            if let Some(slug) = repositories
                .repository_slug(&target.org_id, &target.repository_id)
                .await?
            {
                visit(target, slug);
            }
        }
    }
    Ok(())
}

/// Whether issues opened in `repositoryName` become new cards: only repositories the org
/// selected in Work Intake do. Selection is case-insensitive; a missing config, a disabled
/// integration or null `sourceIds` select nothing.
pub async fn github_issue_intake_selected(
    intake: &dyn GithubIntakeSelection,
    org_id: &str,
    repository_name: &str,
) -> Result<bool, String> {
    let synced = match intake.github_selection(org_id).await? {
        Some(selection) if selection.enabled => selection.source_ids.unwrap_or_default(),
        _ => Vec::new(),
    };
    let slug = repository_name.to_lowercase();
    Ok(synced
        .iter()
        .any(|source_id| source_id.to_lowercase() == slug))
}

/// Every repository linked to a Factory project, grouped by org, as intake source ids.
/// Orgs appear in first-read order and each org's slugs in first-read order, deduplicated,
/// as the JavaScript `Map` and `Set` insertion order does.
pub async fn linked_github_slugs_by_org(
    links: &dyn ProjectRepositoryLinks,
    repositories: &dyn RepositorySlugs,
) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut by_org = IndexMap::<_, IndexSet<_>>::new();
    for_each_linked_github_repository(links, repositories, |target, slug| {
        by_org.entry(target.org_id).or_default().insert(slug);
    })
    .await?;
    Ok(by_org
        .into_iter()
        .map(|(org_id, slugs)| (org_id, slugs.into_iter().collect()))
        .collect())
}

/// One Factory link per selected repository, so selecting it can bring in its open issues.
/// One is enough: the backlog it feeds reaches every project linked to that repository.
/// Selection is case-insensitive; for a selected slug the first link in `orgId` wins, links
/// of other orgs and links of unselected slugs are ignored, and a selected slug with no
/// link in `orgId` yields no id.
pub async fn linked_github_project_repository_ids(
    links: &dyn ProjectRepositoryLinks,
    repositories: &dyn RepositorySlugs,
    org_id: &str,
    slugs: &[String],
) -> Result<Vec<String>, String> {
    let mut id_by_slug: IndexMap<_, _> = slugs
        .iter()
        .map(|slug| (slug.to_lowercase(), String::new()))
        .collect();
    for_each_linked_github_repository(links, repositories, |target, slug| {
        if target.org_id == org_id
            && let Some(id) = id_by_slug.get_mut(&slug.to_lowercase())
            && id.is_empty()
        {
            *id = target.project_repository_id;
        }
    })
    .await?;
    Ok(id_by_slug
        .into_values()
        .filter(|id| !id.is_empty())
        .collect())
}
