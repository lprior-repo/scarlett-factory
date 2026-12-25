use async_trait::async_trait;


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
