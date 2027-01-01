use std::fmt::{self, Display};

use gloo_net::http::{Request, Response};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::models::{
    Activation, ModelConfig, ProviderList, ScorePage, ScorerMap, ScorerVersion, StoredScorer,
    SystemPackages, VersionList,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientError {
    Transport(String),
    Http { status: u16, message: String },
    Decode(String),
}

impl ClientError {
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http { status, .. } => Some(*status),
            _ => None,
        }
    }

    pub fn is_transport(&self) -> bool {
        matches!(self, Self::Transport(_))
    }
}

impl Display for ClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(message) | Self::Decode(message) => formatter.write_str(message),
            Self::Http { message, .. } => formatter.write_str(message),
        }
    }
}

#[derive(Deserialize)]
struct Failure {
    message: Option<String>,
    error: Option<String>,
}

async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, ClientError> {
    if response.ok() {
        return response
            .json()
            .await
            .map_err(|error| ClientError::Decode(error.to_string()));
    }
    let status = response.status();
    let message = response
        .json::<Failure>()
        .await
        .ok()
        .and_then(|failure| failure.message.or(failure.error))
        .unwrap_or_else(|| format!("Request failed with HTTP {status}"));
    Err(ClientError::Http { status, message })
}

async fn send(request: Request) -> Result<Response, ClientError> {
    request
        .send()
        .await
        .map_err(|error| ClientError::Transport(error.to_string()))
}

async fn get<T: DeserializeOwned>(url: &str, project_id: Option<&str>) -> Result<T, ClientError> {
    let mut request = Request::get(url).header("accept", "application/json");
    if let Some(project_id) = project_id {
        request = request.header("X-Scarlett-Project", project_id);
    }
    decode(
        send(
            request
                .build()
                .map_err(|error| ClientError::Transport(error.to_string()))?,
        )
        .await?,
    )
    .await
}

async fn mutate<T: DeserializeOwned, B: Serialize>(
    request: gloo_net::http::RequestBuilder,
    body: &B,
    project_id: &str,
) -> Result<T, ClientError> {
    let request = request
        .header("accept", "application/json")
        .header("X-Scarlett-Project", project_id)
        .json(body)
        .map_err(|error| ClientError::Transport(error.to_string()))?;
    decode(send(request).await?).await
}

fn stored_path(id: &str) -> String {
    format!("/api/stored/scorers/{}", encode(id))
}

pub fn encode(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).to_string()
}

pub fn query(pairs: &[(&str, String)]) -> String {
    let encoded = pairs
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    (!encoded.is_empty())
        .then(|| format!("?{encoded}"))
        .unwrap_or_default()
}

pub async fn system_packages() -> Result<SystemPackages, ClientError> {
    get("/api/system/packages", None).await
}

pub async fn list_scorers(project_id: &str) -> Result<ScorerMap, ClientError> {
    get("/api/scores/scorers", Some(project_id)).await
}

pub async fn get_scorer(
    project_id: &str,
    id: &str,
) -> Result<Option<super::models::ScorerEntry>, ClientError> {
    get(
        &format!("/api/scores/scorers/{}", encode(id)),
        Some(project_id),
    )
    .await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityType {
    All,
    Agent,
    Workflow,
}

impl EntityType {
    fn as_str(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Agent => Some("AGENT"),
            Self::Workflow => Some("WORKFLOW"),
        }
    }
}

fn scores_path(
    scorer_id: &str,
    page: usize,
    entity: Option<&str>,
    entity_type: EntityType,
) -> String {
    let mut pairs = vec![
        ("page", page.to_string()),
        ("perPage", super::PER_PAGE.to_string()),
    ];
    if let Some(kind) = entity_type.as_str() {
        pairs.push(("entityType", kind.to_owned()));
        if let Some(entity) = entity.filter(|entity| *entity != "all" && !entity.is_empty()) {
            pairs.push(("entityId", entity.to_owned()));
        }
    }
    format!("/api/scores/scorer/{}{}", encode(scorer_id), query(&pairs))
}

pub async fn list_scores(
    project_id: &str,
    scorer_id: &str,
    page: usize,
    entity: Option<&str>,
    entity_type: EntityType,
) -> Result<ScorePage, ClientError> {
    get(
        &scores_path(scorer_id, page, entity, entity_type),
        Some(project_id),
    )
    .await
}

pub async fn providers(project_id: &str) -> Result<ProviderList, ClientError> {
    get("/api/agents/providers", Some(project_id)).await
}

pub async fn stored_scorer(project_id: &str, id: &str) -> Result<StoredScorer, ClientError> {
    get(
        &format!("{}?status=draft", stored_path(id)),
        Some(project_id),
    )
    .await
}

pub async fn scorer_versions(project_id: &str, id: &str) -> Result<VersionList, ClientError> {
    get(
        &format!(
            "{}/versions{}",
            stored_path(id),
            query(&[
                ("orderBy[direction]", "DESC".to_owned()),
                ("perPage", "100".to_owned()),
            ])
        ),
        Some(project_id),
    )
    .await
}

pub async fn scorer_version(
    project_id: &str,
    id: &str,
    version_id: &str,
) -> Result<ScorerVersion, ClientError> {
    get(
        &format!("{}/versions/{}", stored_path(id), encode(version_id)),
        Some(project_id),
    )
    .await
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScorerPayload {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "type")]
    pub scorer_type: String,
    pub model: ModelConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    pub score_range: super::models::ScoreRange,
    pub default_sampling: super::models::Sampling,
}

pub async fn create_scorer(
    project_id: &str,
    payload: &ScorerPayload,
) -> Result<StoredScorer, ClientError> {
    mutate(Request::post("/api/stored/scorers"), payload, project_id).await
}

pub async fn update_scorer(
    project_id: &str,
    id: &str,
    payload: &ScorerPayload,
) -> Result<StoredScorer, ClientError> {
    mutate(Request::patch(&stored_path(id)), payload, project_id).await
}

pub async fn activate_version(
    project_id: &str,
    id: &str,
    version_id: &str,
) -> Result<Activation, ClientError> {
    mutate(
        Request::post(&format!(
            "{}/versions/{}/activate",
            stored_path(id),
            encode(version_id)
        )),
        &serde_json::json!({}),
        project_id,
    )
    .await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishStage {
    DraftSave,
    VersionLookup,
    Activation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishFailure {
    pub stage: PublishStage,
    pub message: String,
    pub outcome_unknown: bool,
}

impl Display for PublishFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.stage {
            PublishStage::DraftSave => write!(
                formatter,
                "The draft could not be saved: {}. No publication was attempted.",
                self.message
            ),
            PublishStage::VersionLookup => write!(
                formatter,
                "Draft was saved, but its latest version could not be loaded: {}. Retry Publish to activate the latest draft.",
                self.message
            ),
            PublishStage::Activation => write!(
                formatter,
                "Draft was saved, but publication failed: {}. Retry Publish to activate the latest draft.",
                self.message
            ),
        }
    }
}

pub async fn publish_latest(
    project_id: &str,
    id: &str,
    payload: &ScorerPayload,
) -> Result<(), PublishFailure> {
    update_scorer(project_id, id, payload)
        .await
        .map_err(|error| PublishFailure {
            stage: PublishStage::DraftSave,
            message: error.to_string(),
            outcome_unknown: error.is_transport(),
        })?;
    let versions = scorer_versions(project_id, id)
        .await
        .map_err(|error| PublishFailure {
            stage: PublishStage::VersionLookup,
            message: error.to_string(),
            outcome_unknown: error.is_transport(),
        })?;
    let Some(latest) = versions.versions.first() else {
        return Err(PublishFailure {
            stage: PublishStage::VersionLookup,
            message: "Draft was saved, but no version is available to publish.".to_owned(),
            outcome_unknown: false,
        });
    };
    activate_version(project_id, id, &latest.id)
        .await
        .map_err(|error| PublishFailure {
            stage: PublishStage::Activation,
            message: error.to_string(),
            outcome_unknown: error.is_transport(),
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_percent_encodes_and_omits_empty_values() {
        assert_eq!(
            query(&[
                ("entityId", "a b/c".to_owned()),
                ("entityType", String::new())
            ]),
            "?entityId=a%20b%2Fc"
        );
    }

    #[test]
    fn agent_filter_includes_type_and_all_omits_both() {
        assert_eq!(EntityType::Agent.as_str(), Some("AGENT"));
        assert_eq!(EntityType::All.as_str(), None);
    }

    #[test]
    fn every_score_page_preserves_the_selected_entity_type() {
        let first = scores_path("scorer/1", 0, Some("workflow 1"), EntityType::Workflow);
        let next = scores_path("scorer/1", 2, Some("workflow 1"), EntityType::Workflow);
        assert_eq!(
            first,
            "/api/scores/scorer/scorer%2F1?page=0&perPage=25&entityType=WORKFLOW&entityId=workflow%201"
        );
        assert_eq!(
            next,
            "/api/scores/scorer/scorer%2F1?page=2&perPage=25&entityType=WORKFLOW&entityId=workflow%201"
        );
        assert_eq!(
            scores_path("scorer", 1, None, EntityType::All),
            "/api/scores/scorer/scorer?page=1&perPage=25"
        );
    }

    #[test]
    fn draft_lookup_uses_the_mounted_resource_path_without_an_extra_slash() {
        assert_eq!(
            format!("{}?status=draft", stored_path("tone judge")),
            "/api/stored/scorers/tone%20judge?status=draft"
        );
    }

    #[test]
    fn publish_failure_does_not_claim_an_unsaved_draft_was_saved() {
        let failure = PublishFailure {
            stage: PublishStage::DraftSave,
            message: "storage unavailable".to_owned(),
            outcome_unknown: false,
        };
        let message = failure.to_string();
        assert!(message.contains("could not be saved"));
        assert!(!message.contains("Draft was saved"));
    }

    #[test]
    fn publish_failure_distinguishes_version_lookup_from_activation() {
        let lookup = PublishFailure {
            stage: PublishStage::VersionLookup,
            message: "versions unavailable".to_owned(),
            outcome_unknown: false,
        }
        .to_string();
        let activation = PublishFailure {
            stage: PublishStage::Activation,
            message: "activation unavailable".to_owned(),
            outcome_unknown: false,
        }
        .to_string();
        assert!(lookup.contains("latest version could not be loaded"));
        assert!(activation.contains("publication failed"));
    }

    #[test]
    fn payload_omits_empty_optional_fields() {
        let payload = ScorerPayload {
            name: "Tone".to_owned(),
            description: None,
            scorer_type: "llm-judge".to_owned(),
            model: ModelConfig {
                provider: "openai".to_owned(),
                name: "gpt".to_owned(),
            },
            instructions: None,
            score_range: super::super::models::ScoreRange { min: 0.0, max: 1.0 },
            default_sampling: super::super::models::Sampling::None,
        };
        let value = serde_json::to_value(payload).unwrap();
        assert!(value.get("description").is_none());
        assert_eq!(
            value["defaultSampling"],
            serde_json::json!({"type": "none"})
        );
    }
}
