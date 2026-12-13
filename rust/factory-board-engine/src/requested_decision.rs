use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkItemSource {
    GithubIssue,
    GithubPr,
    GitlabIssue,
    GitlabPr,
    LinearIssue,
    JiraIssue,
    IncidentioFollowUp,
    GithubDependabotAlert,
    VantaVulnerability,
    DetailFinding,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkedItemRef {
    pub work_item_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DecisionType {
    #[serde(rename = "upsertLinkedWorkItem")]
    UpsertLinkedWorkItem,
}

fn required_nullable<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(deserializer)
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestedDecision {
    #[serde(rename = "type")]
    pub decision_type: DecisionType,
    pub idempotency_key: String,
    pub board: String,
    pub source: WorkItemSource,
    pub source_key: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub url: Option<String>,
    pub stage: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub skip_rules: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attach_to: Option<LinkedItemRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closes_issue: Option<LinkedItemRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
}
