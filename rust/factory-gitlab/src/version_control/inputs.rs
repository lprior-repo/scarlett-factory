use serde::{Deserialize, Deserializer};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListPullRequestsInput {
    pub connection: Value,
    pub source_id: String,
    #[serde(default, deserialize_with = "present_value")]
    pub cursor: Option<Value>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub include_drafts: Option<Value>,
}

fn present_value<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetPullRequestInput {
    pub connection: Value,
    pub source_id: String,
    pub pull_request_id: Value,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallationInput {
    pub external_id: String,
    pub account_name: String,
    pub account_type: String,
    #[serde(default)]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterInstallationInput {
    pub org_id: String,
    pub user_id: String,
    pub installation: InstallationInput,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryInput {
    pub external_id: String,
    pub slug: String,
    #[serde(default)]
    pub default_branch: Option<String>,
    #[serde(default)]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterRepositoriesInput {
    pub org_id: String,
    pub installation_id: String,
    pub repositories: Vec<RepositoryInput>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryRef {
    pub org_id: String,
    pub repository_id: String,
}
