//! The validated `upsertLinkedWorkItem` decision the dispatcher receives, as `validateFactoryRuleDecision`
//! in `dist/rules/validation.js` returns it. Serde mirrors that object's JSON exactly: an optional key is
//! absent unless the shipped object carries it, and `url` is always present as a string or `null`.
//! Value-level rules (URL scheme, length bounds, metadata normalisation) stay in the validator, which
//! runs before a decision is stored; this type only admits objects of the validated shape.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

/// Work item sources the validator accepts, spelled as the shipped `WORK_ITEM_SOURCES`.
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

/// A reference to an existing card, as `linkedItemReference` validates it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkedItemRef {
    pub work_item_id: String,
}

/// The `type` tag of a linked-card decision. Only this literal deserializes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DecisionType {
    #[serde(rename = "upsertLinkedWorkItem")]
    UpsertLinkedWorkItem,
}

/// `url` is required in the shipped object: present as a string or as `null`, never absent.
fn required_nullable<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(deserializer)
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// A linked-card decision. `skipRules` appears only when true; `attachTo`, `closesIssue`, `description`
/// and `metadata` appear only when the shipped object has them. `claimKey` is never part of the output.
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
