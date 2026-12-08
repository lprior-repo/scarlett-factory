//! The work-item provider adapters (`work-items/providers`): the key, state, labels, author,
//! provider and repository a card with an external source maps onto, and the provider metadata
//! that moves to the work item.

mod keys;

use serde_json::{Map, Value};

use super::{NULL, field, present, string_list, string_value};
use keys::{
    GITHUB_REPOSITORY, GITLAB_REPOSITORY, first_string, github_key, gitlab_key, issue_key_prefix,
    key_group,
};

/// The adapters a card's source can map to. Factory's native work has no source, so it has none.
#[derive(Clone, Copy)]
pub(super) enum Adapter {
    Github,
    Gitlab,
    Jira,
    Linear,
    Slack,
    Incidentio,
    Custom,
}

/// The adapters matched by a source's `integrationId`, in the original's order.
const MATCHED: [Adapter; 6] = [
    Adapter::Github,
    Adapter::Gitlab,
    Adapter::Jira,
    Adapter::Linear,
    Adapter::Slack,
    Adapter::Incidentio,
];

/// `SHARED_PROVIDER_METADATA_KEYS`: the provider facts every provider may report.
const SHARED_KEYS: [&str; 16] = [
    "assignee",
    "assignees",
    "author",
    "createdAt",
    "creator",
    "externalSourceMissingAt",
    "identifier",
    "issueRef",
    "labels",
    "labelColors",
    "number",
    "priority",
    "sourceCreatedAt",
    "state",
    "stateType",
    "updatedAt",
];

impl Adapter {
    /// The `provider` name this adapter reports, which a source's `integrationId` must equal to
    /// match it.
    fn name(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Gitlab => "gitlab",
            Self::Jira => "jira",
            Self::Linear => "linear",
            Self::Slack => "slack",
            Self::Incidentio => "incidentio",
            Self::Custom => "custom",
        }
    }

    /// The provider keys this adapter owns beyond the shared ones.
    fn own_keys(self) -> &'static [&'static str] {
        match self {
            Self::Github => &[
                "githubRepositoryId",
                "githubIssueNumber",
                "githubPullRequestNumber",
                "githubAssigneesUpdatedAt",
                "githubLabelsUpdatedAt",
                "draft",
                "merged",
                "headBranch",
                "baseBranch",
                "requestedReviewers",
                "closesWorkItemIds",
            ],
            Self::Gitlab => &[
                "gitlabHost",
                "gitlabProjectId",
                "gitlabIssueIid",
                "gitlabMergeRequestIid",
                "draft",
                "merged",
                "headBranch",
                "baseBranch",
                "requestedReviewers",
                "closesWorkItemIds",
            ],
            Self::Jira => &["key", "site", "project"],
            Self::Linear => &[
                "linearIssueId",
                "linearProjectId",
                "linearState",
                "linearStateType",
                "linearAssignee",
                "linearCreator",
                "linearPriority",
                "linearTeam",
                "team",
                "teamKey",
            ],
            Self::Incidentio => &[
                "incident",
                "incidentioIncidentId",
                "incidentioItemType",
                "incidentioState",
                "incidentioStateType",
                "incidentioPriority",
                "incidentioAssignee",
                "incidentioDescription",
                "source",
            ],
            Self::Slack | Self::Custom => &[],
        }
    }

    /// Whether a provider key moves to the work item under this adapter.
    fn owns(self, key: &str) -> bool {
        SHARED_KEYS.contains(&key) || self.own_keys().contains(&key)
    }
}

/// `adapter_for`: the adapter for a source. A `slack-thread` is Slack whatever its integration;
/// any other source takes the adapter its integration names, else the custom one.
pub(super) fn adapter_for(source: &Value) -> Adapter {
    if field(source, "type").and_then(Value::as_str) == Some("slack-thread") {
        return Adapter::Slack;
    }
    let integration = field(source, "integrationId").and_then(Value::as_str);
    MATCHED
        .into_iter()
        .find(|adapter| Some(adapter.name()) == integration)
        .unwrap_or(Adapter::Custom)
}

/// What an adapter maps a source and its metadata onto (`toSource`).
pub(super) struct Normalized {
    pub key: Option<String>,
    pub state: Option<String>,
    pub metadata: Option<Value>,
    pub labels: Vec<String>,
    pub author: Option<String>,
    pub provider: Option<Value>,
}

/// `mergedState`: a merged pull or merge request reads as `merged`, else its state.
fn merged_state(facts: &Value) -> Option<String> {
    if matches!(field(facts, "merged"), Some(Value::Bool(true))) {
        return Some("merged".to_owned());
    }
    string_value(field(facts, "state"))
}

/// `toSource(source, metadata)` for a source; `metadata` is the card's metadata, when it has any.
pub(super) fn normalize(adapter: Adapter, source: &Value, metadata: Option<&Value>) -> Normalized {
    let facts = present(metadata).unwrap_or(&NULL);
    let key = match adapter {
        Adapter::Github => github_key(source, facts),
        Adapter::Gitlab => gitlab_key(source, facts),
        Adapter::Jira => first_string(facts, &["identifier", "key"]),
        Adapter::Linear | Adapter::Incidentio | Adapter::Custom => {
            string_value(field(facts, "identifier"))
        }
        Adapter::Slack => None,
    };
    let state = match adapter {
        Adapter::Github | Adapter::Gitlab => merged_state(facts),
        Adapter::Linear => first_string(facts, &["linearState", "state"]),
        Adapter::Incidentio => first_string(facts, &["incidentioState", "state"]),
        Adapter::Jira | Adapter::Custom => string_value(field(facts, "state")),
        Adapter::Slack => None,
    };
    let author = match adapter {
        Adapter::Jira | Adapter::Incidentio => first_string(facts, &["author", "creator"]),
        Adapter::Linear => first_string(facts, &["author", "creator", "linearCreator"]),
        _ => string_value(field(facts, "author")),
    };
    let provider_metadata = metadata
        .and_then(Value::as_object)
        .map(|object| {
            object
                .iter()
                .filter(|(name, _)| adapter.owns(name))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect::<Map<String, Value>>()
        })
        .filter(|owned| !owned.is_empty())
        .map(Value::Object);
    let provider = match adapter {
        Adapter::Slack | Adapter::Custom => field(source, "integrationId").cloned(),
        named => Some(Value::String(named.name().to_owned())),
    };
    Normalized {
        key,
        state,
        metadata: provider_metadata,
        labels: string_list(field(facts, "labels")),
        author,
        provider,
    }
}

/// `repository`: the repository a card's stored key and provider metadata name. Slack, incident.io
/// and custom sources name none.
pub(super) fn repository(
    adapter: Adapter,
    key: Option<&Value>,
    provider_metadata: &Value,
) -> Option<String> {
    match adapter {
        Adapter::Github => key_group(&GITHUB_REPOSITORY, key),
        Adapter::Gitlab => key_group(&GITLAB_REPOSITORY, key),
        Adapter::Jira => {
            string_value(field(provider_metadata, "project")).or_else(|| issue_key_prefix(key))
        }
        Adapter::Linear => string_value(field(provider_metadata, "linearTeam"))
            .or_else(|| string_value(field(provider_metadata, "teamKey")))
            .or_else(|| issue_key_prefix(key)),
        Adapter::Slack | Adapter::Incidentio | Adapter::Custom => None,
    }
}
