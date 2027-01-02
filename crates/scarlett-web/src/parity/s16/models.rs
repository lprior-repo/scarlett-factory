use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub type JsonObject = Map<String, Value>;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Pagination {
    pub total: i64,
    pub page: i64,
    pub per_page: Value,
    pub has_more: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Dataset {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub metadata: Option<BTreeMap<String, Value>>,
    pub input_schema: Option<JsonObject>,
    pub ground_truth_schema: Option<JsonObject>,
    pub request_context_schema: Option<JsonObject>,
    pub tags: Option<Vec<String>>,
    pub target_type: Option<String>,
    pub target_ids: Option<Vec<String>>,
    pub scorer_ids: Option<Vec<String>>,
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct DatasetItem {
    pub id: String,
    pub dataset_id: String,
    pub dataset_version: i64,
    pub external_id: Option<String>,
    pub input: Value,
    pub ground_truth: Option<Value>,
    pub expected_trajectory: Option<Value>,
    pub tool_mocks: Value,
    pub unmocked_tool_policy: Value,
    pub scorer_ids: Option<Vec<String>>,
    pub request_context: Option<BTreeMap<String, Value>>,
    pub metadata: Option<BTreeMap<String, Value>>,
    pub source: Value,
    pub created_at: String,
    pub updated_at: String,
    pub valid_to: Option<i64>,
    pub is_deleted: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Experiment {
    pub id: String,
    pub dataset_id: Option<String>,
    pub dataset_version: Option<i64>,
    pub agent_version: Option<String>,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub scorer_ids: Option<Vec<String>>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub metadata: Option<BTreeMap<String, Value>>,
    pub request_context: Option<Value>,
    pub status: String,
    pub total_items: i64,
    pub succeeded_count: i64,
    pub failed_count: i64,
    pub skipped_count: i64,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl Experiment {
    pub fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.id)
    }

    pub fn settled(&self) -> bool {
        matches!(self.status.as_str(), "completed" | "failed")
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Trace {
    pub trace_id: String,
    pub spans: Vec<Value>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ExperimentResult {
    pub id: String,
    pub experiment_id: String,
    pub item_id: String,
    pub item_dataset_version: Option<i64>,
    pub input: Value,
    pub ground_truth: Option<Value>,
    pub metadata: Option<BTreeMap<String, Value>>,
    pub expected_trajectory: Option<Value>,
    pub output: Value,
    pub error: Value,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub retry_count: i64,
    pub trace_id: Option<String>,
    pub status: Option<String>,
    pub tags: Option<Vec<String>>,
    pub comment: Option<String>,
    pub target_type: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct DatasetVersion {
    pub id: String,
    pub dataset_id: String,
    pub version: i64,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ReviewCount {
    pub experiment_id: String,
    pub total: i64,
    pub needs_review: i64,
    pub reviewed: i64,
    pub complete: i64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ComparisonResult {
    pub output: Value,
    pub scores: BTreeMap<String, Option<f64>>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ComparisonItem {
    pub item_id: String,
    pub input: Value,
    pub ground_truth: Value,
    pub results: BTreeMap<String, Option<ComparisonResult>>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Comparison {
    pub baseline_id: String,
    pub items: Vec<ComparisonItem>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Score {
    pub id: String,
    pub run_id: String,
    pub dataset_item_id: Option<String>,
    pub entity_id: Option<String>,
    pub scorer_id: Option<String>,
    pub score: Option<f64>,
    pub reason: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct DatasetPage {
    #[serde(default)]
    pub datasets: Vec<Dataset>,
    #[serde(default)]
    pub pagination: Pagination,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ItemPage {
    #[serde(default)]
    pub items: Vec<DatasetItem>,
    #[serde(default)]
    pub pagination: Pagination,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ExperimentPage {
    #[serde(default)]
    pub experiments: Vec<Experiment>,
    #[serde(default)]
    pub pagination: Pagination,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ResultPage {
    #[serde(default)]
    pub results: Vec<ExperimentResult>,
    #[serde(default)]
    pub pagination: Pagination,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct VersionPage {
    #[serde(default)]
    pub versions: Vec<DatasetVersion>,
    #[serde(default)]
    pub pagination: Pagination,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct HistoryPage {
    #[serde(default)]
    pub history: Vec<DatasetItem>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ReviewSummary {
    #[serde(default)]
    pub counts: Vec<ReviewCount>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ScorePage {
    #[serde(default)]
    pub scores: Vec<Score>,
    #[serde(default)]
    pub pagination: Pagination,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ExperimentSummary {
    pub experiment_id: String,
    pub status: String,
    pub total_items: i64,
    pub succeeded_count: i64,
    pub failed_count: i64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct TagProposal {
    pub item_id: String,
    pub tags: Vec<String>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ProposalPage {
    pub proposed_tags: Vec<TagProposal>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NewItem {
    pub input: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ground_truth: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<BTreeMap<String, Value>>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NewExperiment {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub target_type: String,
    pub target_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_context: Option<Value>,
}
