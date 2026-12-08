//! Port of `integrations/gitlab/version-control.js`, narrowed to the operations Factory calls for
//! pull requests and repository access. Context resolution and storage are injected traits, so
//! this module carries no host, database, or credential wiring of its own.

mod inputs;
mod mapping;
mod ops;
mod validate;

pub use inputs::{
    GetPullRequestInput, InstallationInput, ListPullRequestsInput, RegisterInstallationInput,
    RegisterRepositoriesInput, RepositoryInput, RepositoryRef,
};
pub use ops::VersionControl;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::api::{GitLabApiClient, GitLabClientError};
use factory_integration_core::Failure;

/// Error from a version-control operation. `status` mirrors the HTTP-style status the JS raised;
/// `None` is a plain error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcError {
    pub status: Option<u16>,
    pub message: String,
}

impl VcError {
    pub fn plain(message: impl Into<String>) -> Self {
        Self {
            status: None,
            message: message.into(),
        }
    }

    pub fn with_status(status: u16, message: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            message: message.into(),
        }
    }
}

impl From<Failure> for VcError {
    fn from(failure: Failure) -> Self {
        Self::plain(failure.0)
    }
}

impl From<GitLabClientError> for VcError {
    fn from(error: GitLabClientError) -> Self {
        match error {
            GitLabClientError::Api(api) => match api.status {
                Some(status) => Self::with_status(status, api.message),
                None => Self::plain(api.message),
            },
            other => Self::plain(other.to_string()),
        }
    }
}

/// A resolved GitLab context for one connection (the JS `contextForConnection` result).
pub struct VcContext<'a> {
    pub host: String,
    pub connection: Value,
    pub web_base_url: Option<String>,
    pub api: GitLabApiClient<'a>,
    /// Mints the clone credential; `None` when the connection cannot expose one.
    pub repository_access_token: Option<Box<dyn Fn() -> Result<String, VcError> + 'a>>,
}

/// Resolves a connection into a GitLab context.
pub trait VersionControlContexts {
    /// `stored_host` is the host recorded on a stored installation, when there is one.
    fn context_for(
        &self,
        connection: &Value,
        stored_host: Option<&str>,
    ) -> Result<VcContext<'_>, VcError>;
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredInstallation {
    pub provider_metadata: Value,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredRepository {
    pub installation_id: String,
    pub external_id: String,
    pub slug: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallationUpsert {
    pub org_id: String,
    pub connected_by_user_id: String,
    pub external_id: String,
    pub account_name: String,
    pub account_type: String,
    pub provider_metadata: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryUpsert {
    pub installation_id: String,
    pub external_id: String,
    pub slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_metadata: Option<Value>,
}

/// Source-control storage (the JS `sourceControlStorage()` installations and repositories).
pub trait VersionControlStore {
    fn find_installation_by_external_id(
        &self,
        org_id: &str,
        external_id: &str,
    ) -> Result<Option<StoredInstallation>, VcError>;
    fn upsert_installation(&self, input: &InstallationUpsert) -> Result<Value, VcError>;
    fn get_installation(
        &self,
        org_id: &str,
        id: &str,
    ) -> Result<Option<StoredInstallation>, VcError>;
    fn get_repository(&self, org_id: &str, id: &str) -> Result<Option<StoredRepository>, VcError>;
    fn upsert_repository(&self, org_id: &str, input: &RepositoryUpsert) -> Result<Value, VcError>;
}
