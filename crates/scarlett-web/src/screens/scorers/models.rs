use std::collections::BTreeMap;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScorerConfig {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default, rename = "type")]
    pub scorer_type: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Scorer {
    pub config: ScorerConfig,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScorerEntry {
    pub scorer: Scorer,
    #[serde(default)]
    pub sampling: Option<Value>,
    #[serde(default)]
    pub agent_ids: Vec<String>,
    #[serde(default)]
    pub agent_names: Vec<String>,
    #[serde(default)]
    pub workflow_ids: Vec<String>,
    #[serde(default)]
    pub is_registered: bool,
    pub source: String,
}

pub type ScorerMap = IndexMap<String, ScorerEntry>;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SystemPackages {
    #[serde(default)]
    pub cms_enabled: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ProviderList {
    #[serde(default)]
    pub providers: Vec<Provider>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Provider {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub models: Vec<ProviderModel>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ProviderModel {
    Name(String),
    Detailed {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default, rename = "modelId")]
        model_id: Option<String>,
    },
}

impl ProviderModel {
    pub fn name(&self) -> &str {
        match self {
            Self::Name(name) => name,
            Self::Detailed { id, name, model_id } => id
                .as_deref()
                .or(name.as_deref())
                .or(model_id.as_deref())
                .unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct ModelConfig {
    pub provider: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct ScoreRange {
    pub min: f64,
    pub max: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Sampling {
    None,
    Ratio { rate: f64 },
}

impl Default for Sampling {
    fn default() -> Self {
        Self::None
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StoredScorer {
    pub id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub active_version_id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "llm_judge", rename = "type")]
    pub scorer_type: String,
    #[serde(default)]
    pub model: Option<ModelConfig>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub score_range: Option<ScoreRange>,
    #[serde(default)]
    pub default_sampling: Option<Sampling>,
    #[serde(default)]
    pub resolved_version_id: Option<String>,
    #[serde(default)]
    pub has_draft: Option<bool>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

fn llm_judge() -> String {
    "llm-judge".to_owned()
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScorerVersion {
    pub id: String,
    #[serde(default)]
    pub scorer_definition_id: String,
    #[serde(default)]
    pub version_number: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "llm_judge", rename = "type")]
    pub scorer_type: String,
    #[serde(default)]
    pub model: Option<ModelConfig>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub score_range: Option<ScoreRange>,
    #[serde(default)]
    pub default_sampling: Option<Sampling>,
    #[serde(default)]
    pub change_message: Option<String>,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct VersionList {
    #[serde(default)]
    pub versions: Vec<ScorerVersion>,
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub pagination: Option<Pagination>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Pagination {
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub page: usize,
    #[serde(default)]
    pub per_page: usize,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ScorePage {
    #[serde(default)]
    pub pagination: Pagination,
    #[serde(default)]
    pub scores: Vec<ScoreRow>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreRow {
    pub id: String,
    #[serde(default)]
    pub scorer_id: String,
    #[serde(default)]
    pub entity_id: Option<String>,
    #[serde(default)]
    pub entity_type: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub score: Value,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub input: Option<Value>,
    #[serde(default)]
    pub output: Option<Value>,
    #[serde(default)]
    pub trace_id: Option<String>,
    #[serde(default)]
    pub span_id: Option<String>,
    #[serde(default)]
    pub preprocess_prompt: Option<String>,
    #[serde(default)]
    pub analyze_prompt: Option<String>,
    #[serde(default)]
    pub generate_score_prompt: Option<String>,
    #[serde(default)]
    pub generate_reason_prompt: Option<String>,
    #[serde(flatten)]
    pub additional: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Activation {
    pub success: bool,
    #[serde(default)]
    pub active_version_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn decodes_upstream_scorer_map() {
        let value = json!({
            "quality": {
                "scorer": {"config": {"id": "quality", "name": "Quality", "description": "Measures quality", "type": "trajectory"}},
                "agentIds": ["support-bot"],
                "agentNames": ["Support"],
                "workflowIds": [],
                "isRegistered": true,
                "source": "code"
            }
        });
        let decoded: ScorerMap = serde_json::from_value(value).unwrap();
        let scorer = &decoded["quality"];
        assert_eq!(scorer.scorer.config.name.as_deref(), Some("Quality"));
        assert_eq!(scorer.agent_ids, ["support-bot"]);
        assert!(scorer.is_registered);
    }

    #[test]
    fn scorer_map_decoding_preserves_json_insertion_order() {
        let decoded: ScorerMap = serde_json::from_value(json!({
            "z-id": {
                "scorer": {"config": {"id": "z-id", "name": "Alpha", "description": "", "type": "trajectory"}},
                "agentIds": [], "agentNames": [], "workflowIds": [], "isRegistered": true, "source": "code"
            },
            "a-id": {
                "scorer": {"config": {"id": "a-id", "name": "Zulu", "description": "", "type": "trajectory"}},
                "agentIds": [], "agentNames": [], "workflowIds": [], "isRegistered": true, "source": "code"
            }
        }))
        .unwrap();
        assert_eq!(
            decoded.keys().map(String::as_str).collect::<Vec<_>>(),
            ["z-id", "a-id"]
        );
    }

    #[test]
    fn decodes_nullable_score_and_stored_scorer() {
        let score: ScoreRow = serde_json::from_value(json!({
            "id": "s1", "scorerId": "quality", "entityId": "a1", "runId": "r1",
            "score": null, "output": null, "createdAt": "2027-01-01T10:20:30Z"
        }))
        .unwrap();
        assert!(score.score.is_null());
        assert_eq!(score.entity_id.as_deref(), Some("a1"));
        let stored: StoredScorer = serde_json::from_value(json!({
            "id": "tone-judge", "status": "draft", "name": "Tone judge", "type": "llm-judge",
            "model": {"provider": "openai", "name": "gpt-5-mini"},
            "defaultSampling": {"type": "ratio", "rate": 0.5}
        }))
        .unwrap();
        assert_eq!(stored.default_sampling, Some(Sampling::Ratio { rate: 0.5 }));
    }

    #[test]
    fn decodes_string_and_detailed_provider_models() {
        let providers: ProviderList = serde_json::from_value(json!({"providers": [
            {"id": "one", "label": "One", "models": ["a", {"id": "b"}]}
        ]}))
        .unwrap();
        assert_eq!(providers.providers[0].models[0].name(), "a");
        assert_eq!(providers.providers[0].models[1].name(), "b");
    }
}
