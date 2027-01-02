use std::sync::Arc;

use super::configuration_store::{EnvironmentStore, McpServerStore};
use super::configuration_validation::{validate_environment, validate_mcp_replacement};
use super::*;

pub struct ConfigurationService {
    mcp: Arc<dyn McpServerStore>,
    environments: Arc<dyn EnvironmentStore>,
    host_processes: Arc<dyn HostProcessPolicy>,
}

impl ConfigurationService {
    pub fn new(
        mcp: Arc<dyn McpServerStore>,
        environments: Arc<dyn EnvironmentStore>,
        host_processes: Arc<dyn HostProcessPolicy>,
    ) -> Self {
        Self {
            mcp,
            environments,
            host_processes,
        }
    }

    pub async fn list_mcp(&self, scope: Scope) -> Result<Vec<McpServerView>, ConfigurationError> {
        Ok(self
            .mcp
            .list(scope)
            .await?
            .iter()
            .map(McpServerView::from)
            .collect())
    }

    pub async fn get_mcp(
        &self,
        scope: Scope,
        id: &str,
    ) -> Result<McpServerView, ConfigurationError> {
        let id = ConfigurationId::new(ConfigurationKind::McpServer, id)?;
        Ok(McpServerView::from(&self.mcp.get(scope, id).await?))
    }

    pub async fn create_mcp(
        &self,
        scope: Scope,
        draft: McpServerDraft,
    ) -> Result<McpServerView, ConfigurationError> {
        let id = ConfigurationId::new(ConfigurationKind::McpServer, draft.id.clone())?;
        let replacement = draft.replacement();
        validate_mcp_replacement(&replacement, self.host_processes.as_ref())?;
        Ok(McpServerView::from(
            &self.mcp.create(scope, id, replacement).await?,
        ))
    }

    pub async fn replace_mcp(
        &self,
        scope: Scope,
        id: &str,
        expected: ConfigurationRevision,
        replacement: McpServerReplace,
    ) -> Result<McpServerView, ConfigurationError> {
        let id = ConfigurationId::new(ConfigurationKind::McpServer, id)?;
        validate_mcp_replacement(&replacement, self.host_processes.as_ref())?;
        Ok(McpServerView::from(
            &self.mcp.replace(scope, id, expected, replacement).await?,
        ))
    }

    pub async fn delete_mcp(
        &self,
        scope: Scope,
        id: &str,
        expected: ConfigurationRevision,
    ) -> Result<(), ConfigurationError> {
        let id = ConfigurationId::new(ConfigurationKind::McpServer, id)?;
        self.mcp.delete(scope, id, expected).await
    }

    pub async fn list_environments(
        &self,
        scope: Scope,
    ) -> Result<Vec<Environment>, ConfigurationError> {
        self.environments.list(scope).await
    }

    pub async fn get_environment(
        &self,
        scope: Scope,
        id: &str,
    ) -> Result<Environment, ConfigurationError> {
        let id = ConfigurationId::new(ConfigurationKind::Environment, id)?;
        self.environments.get(scope, id).await
    }

    pub async fn create_environment(
        &self,
        scope: Scope,
        id: &str,
        settings: EnvironmentSettings,
    ) -> Result<Environment, ConfigurationError> {
        let id = ConfigurationId::new(ConfigurationKind::Environment, id)?;
        if id.as_str() == "local" {
            return Err(ConfigurationError::Reserved(id));
        }
        validate_environment(&settings)?;
        self.environments.create(scope, id, settings).await
    }

    pub async fn replace_environment(
        &self,
        scope: Scope,
        id: &str,
        expected: ConfigurationRevision,
        settings: EnvironmentSettings,
    ) -> Result<Environment, ConfigurationError> {
        let id = ConfigurationId::new(ConfigurationKind::Environment, id)?;
        if id.as_str() == "local" {
            return Err(ConfigurationError::Reserved(id));
        }
        validate_environment(&settings)?;
        self.environments
            .replace(scope, id, expected, settings)
            .await
    }

    pub async fn delete_environment(
        &self,
        scope: Scope,
        id: &str,
        expected: ConfigurationRevision,
    ) -> Result<(), ConfigurationError> {
        let id = ConfigurationId::new(ConfigurationKind::Environment, id)?;
        if id.as_str() == "local" {
            return Err(ConfigurationError::Reserved(id));
        }
        self.environments.delete(scope, id, expected).await
    }
}
