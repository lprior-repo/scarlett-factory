use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};

use crate::reconcile::intake_discovery::IntakeSelection;

pub const SEED_GITHUB_ISSUE_SOURCES_MIGRATION: &str =
    "seed_github_issue_sources_from_linked_repositories";

#[async_trait]
pub trait GithubIntakeSelection: Send + Sync {
    async fn github_selection(&self, org_id: &str) -> Result<Option<IntakeSelection>, String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalRepositoryKey {
    pub installation_external_id: String,
    pub repository_external_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedTarget {
    pub org_id: String,
    pub project_repository_id: String,
    pub repository_id: String,
}

#[async_trait]
pub trait ProjectRepositoryLinks: Send + Sync {
    async fn list_configured_external_keys(&self) -> Result<Vec<ExternalRepositoryKey>, String>;
    async fn list_by_external_repository(
        &self,
        key: &ExternalRepositoryKey,
    ) -> Result<Vec<LinkedTarget>, String>;
}

#[async_trait]
pub trait RepositorySlugs: Send + Sync {
    async fn repository_slug(
        &self,
        org_id: &str,
        repository_id: &str,
    ) -> Result<Option<String>, String>;
}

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
