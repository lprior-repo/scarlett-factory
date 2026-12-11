mod keys;

use serde_json::{Map, Value};

use super::{NULL, field, present, string_list, string_value};
use keys::{
    GITHUB_REPOSITORY, GITLAB_REPOSITORY, first_string, github_key, gitlab_key, issue_key_prefix,
    key_group,
};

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

const MATCHED: [Adapter; 6] = [
    Adapter::Github,
    Adapter::Gitlab,
    Adapter::Jira,
    Adapter::Linear,
    Adapter::Slack,
    Adapter::Incidentio,
];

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

    fn owns(self, key: &str) -> bool {
        SHARED_KEYS.contains(&key) || self.own_keys().contains(&key)
    }
}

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

pub(super) struct Normalized {
    pub key: Option<String>,
    pub state: Option<String>,
    pub metadata: Option<Value>,
    pub labels: Vec<String>,
    pub author: Option<String>,
    pub provider: Option<Value>,
}

fn merged_state(facts: &Value) -> Option<String> {
    if matches!(field(facts, "merged"), Some(Value::Bool(true))) {
        return Some("merged".to_owned());
    }
    string_value(field(facts, "state"))
}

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
