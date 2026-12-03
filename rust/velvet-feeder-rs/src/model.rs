use chrono::{DateTime, SecondsFormat, Utc};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub(crate) const PROJECT: &str = "25f2524e-439f-4a78-b524-c13801228534";
pub(crate) const LEGACY: &str = "21db83eb-7ae8-4284-a973-e454bb48c0ef";
pub(crate) const MODELS: [&str; 2] = [
    "local-5090/qwen3.8-27b-uncensored",
    "local-3090/qwen3.8-27b-uncensored",
];
pub(crate) const ACTOR: &str = "scarlett-factory";
pub(crate) const OWNER: &str = "Lewis";

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct State {
    pub settled: IndexMap<String, Settlement>,
    pub retried: IndexMap<String, String>,
    pub reported: IndexMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push_pending: Option<bool>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Settlement {
    Closed,
    Released,
    Flagged,
}

#[derive(Deserialize)]
pub(crate) struct Bead {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub priority: i64,
    pub issue_type: String,
    pub status: String,
    pub assignee: Option<String>,
    pub created_at: String,
}

#[derive(Deserialize)]
pub(crate) struct BeadOwner {
    pub assignee: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct CardRef {
    pub id: String,
    pub revision: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Card {
    #[serde(flatten)]
    pub reference: CardRef,
    pub title: String,
    pub metadata: Option<Value>,
    stages: Vec<String>,
    stage_history: Option<Vec<Map<String, Value>>>,
    work_item: Option<WorkItem>,
}

#[derive(Deserialize)]
struct WorkItem {
    sources: Option<Vec<Source>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Source {
    source_type: String,
    url: Option<String>,
    metadata: Option<Value>,
}

impl Card {
    pub fn model(&self) -> Option<&str> {
        self.metadata.as_ref()?.get("workerModelId")?.as_str()
    }

    pub fn has_stage(&self, stage: &str) -> bool {
        self.stages.iter().any(|current| current == stage)
    }

    pub fn active(&self) -> bool {
        self.uses_gpu() || self.has_stage("review") || self.has_stage("pr-review")
    }

    pub fn uses_gpu(&self) -> bool {
        self.has_stage("planning") || self.has_stage("execute")
    }

    pub fn entered_after(&self, date: &str) -> bool {
        let Some(decision) = timestamp(date) else {
            return false;
        };
        let mut entered: Option<i64> = None;
        for entry in self
            .stage_history
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter(|entry| !entry.contains_key("exitedAt"))
        {
            let Some(valid) = entry
                .get("enteredAt")
                .and_then(Value::as_str)
                .and_then(timestamp)
            else {
                return false;
            };
            entered = Some(entered.map_or(valid, |current| current.max(valid)));
        }
        decision < entered.unwrap_or_default()
    }

    pub fn merged_pull_request(&self) -> Option<&str> {
        let source = self
            .work_item
            .as_ref()?
            .sources
            .as_deref()?
            .iter()
            .find(|source| {
                source.source_type == "pull-request"
                    && source
                        .metadata
                        .as_ref()
                        .and_then(|metadata| metadata.get("merged"))
                        .and_then(Value::as_bool)
                        == Some(true)
            })?;
        source.url.as_deref().or(Some("a merged pull request"))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Decision {
    pub id: String,
    pub work_item_id: Option<String>,
    pub role: Option<String>,
    pub status: String,
    pub can_retry: Option<bool>,
    pub failure_code: Option<String>,
    pub last_error: Option<String>,
    pub created_at: String,
}

impl Decision {
    pub fn in_flight(&self) -> bool {
        matches!(self.status.as_str(), "pending" | "leased" | "retry")
    }
}

fn timestamp(date: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(date)
        .ok()
        .map(|value| value.timestamp_millis())
}

pub(crate) fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(crate) fn prefix(text: &str, mut units: usize) -> &str {
    // Factory strings use UTF-16 lengths. Rust sends complete Unicode scalars.
    for (at, ch) in text.char_indices() {
        let Some(remaining) = units.checked_sub(ch.len_utf16()) else {
            return text.get(..at).unwrap_or_default();
        };
        units = remaining;
    }
    text
}
